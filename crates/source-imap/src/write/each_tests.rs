//! Read and star on many Gmail messages, one of which is gone, moved or refused: against a made-up
//! server, with the queue worked off as the engine does it.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use super::*;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex as Lock},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const ALL: &str = "[Gmail]/All Mail";
const TRASH: &str = "[Gmail]/Trash";
const DRAFTS: &str = "[Gmail]/Drafts";
const SENT: &str = "[Gmail]/Sent Mail";
/// The engine groups from this many on (BATCH_MIN).
const GROUP: usize = 4;

struct Mail {
    n: u32,
    /// Its folder: All Mail or Trash, or the inbox of a server that isn't Gmail.
    home: &'static str,
    flags: BTreeSet<String>,
}
#[derive(Default)]
struct Server {
    gmail: bool,
    mail: Vec<Mail>,
    said: Vec<String>,
    sign_ins: usize,
    /// This message's flags can't be changed.
    refuse: Option<u32>,
    read_only: bool,
    /// The connection goes at this STORE (from 1), after it was done (true) or before.
    cut: Option<(usize, bool)>,
    /// The folders have been numbered anew so often, and will be at so many more SELECTs.
    anew: u32,
    anew_at: u32,
}
type Shared = Arc<Lock<Server>>;
impl Server {
    fn answer(&mut self, line: &str, open: &mut String) -> (String, String) {
        let words: Vec<&str> = line.split(' ').collect();
        let done = "OK done".to_owned();
        // "1:3,5" as well as "1,2,3,5".
        let ends = |range: &str| {
            let (from, to) = range.split_once(':').unwrap_or((range, range));
            from.parse::<u32>().unwrap()..=to.parse::<u32>().unwrap()
        };
        let set = || -> BTreeSet<u32> { words[3].split(',').flat_map(ends).collect() };
        match (words[1], words.get(2).copied().unwrap_or_default()) {
            ("CAPABILITY", _) => (format!("* CAPABILITY IMAP4rev1 UIDPLUS MOVE{}\r\n", if self.gmail { " X-GM-EXT-1" } else { "" }), done),
            ("LOGIN", _) => {
                self.sign_ins += 1;
                (String::new(), done)
            }
            ("LIST", _) if self.gmail => {
                let folders = [("", "INBOX"), ("\\All", ALL), ("\\Trash", TRASH), ("\\Junk", "[Gmail]/Spam"), ("\\Drafts", DRAFTS), ("\\Sent", SENT)];
                (folders.iter().map(|(a, n)| format!("* LIST ({a}) \"/\" \"{n}\"\r\n")).collect(), done)
            }
            ("LIST", _) => ("* LIST () \"/\" INBOX\r\n".into(), done),
            (how @ ("SELECT" | "EXAMINE"), _) => {
                *open = line.splitn(3, ' ').nth(2).unwrap().trim_matches('"').to_owned();
                let n = self.mail.iter().filter(|m| m.home == open.as_str()).count();
                let write = how == "SELECT" && !self.read_only;
                if how == "SELECT" && self.anew_at > 0 {
                    self.anew_at -= 1;
                    self.anew += 1;
                }
                let numbers = 7 + self.anew;
                let data = format!("* {n} EXISTS\r\n* OK [UIDVALIDITY {numbers}] numbers\r\n* OK [PERMANENTFLAGS (\\Seen \\Flagged)] flags\r\n");
                (data, if write { "OK [READ-WRITE] done".into() } else { "OK [READ-ONLY] done".into() })
            }
            ("UID", "SEARCH") => {
                let id: u32 = words.iter().rev().find_map(|w| w.parse().ok()).unwrap();
                let hits: String = self.mail.iter().filter(|m| m.n == id && m.home == open.as_str()).map(|m| format!(" {}", m.n)).collect();
                (format!("* SEARCH{hits}\r\n"), done)
            }
            ("UID", "FETCH") => {
                let set = set();
                let here = self.mail.iter().filter(|m| m.home == open.as_str() && set.contains(&m.n));
                (here.map(|m| format!("* {} FETCH (UID {} FLAGS ({}))\r\n", m.n, m.n, m.flags.iter().map(String::as_str).collect::<Vec<_>>().join(" "))).collect(), done)
            }
            ("UID", "STORE") => {
                let set = set();
                if self.refuse.is_some_and(|n| set.contains(&n)) {
                    return (String::new(), "NO not that one".into());
                }
                let flag = line[line.rfind('(').unwrap() + 1..].trim_end_matches(')').to_owned();
                for m in self.mail.iter_mut().filter(|m| m.home == open.as_str() && set.contains(&m.n)) {
                    if words[4].starts_with('+') { m.flags.insert(flag.clone()); } else { m.flags.remove(&flag); }
                }
                (String::new(), done)
            }
            _ => (String::new(), "BAD what is that".into()),
        }
    }
}
async fn serve(listener: tokio::net::TcpListener, tls: tokio_rustls::TlsAcceptor, server: Shared) {
    while let Ok((socket, _)) = listener.accept().await {
        let Ok(stream) = tls.accept(socket).await else { return };
        let mut stream = BufReader::new(stream);
        let _hello = stream.get_mut().write_all(b"* OK ready\r\n").await;
        let (mut line, mut open) = (String::new(), String::new());
        while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
            let asked = std::mem::take(&mut line);
            let asked = asked.trim_end();
            let reply = {
                let mut s = server.lock().unwrap();
                s.said.push(asked.to_owned());
                let cut = s.cut.take_if(|(nth, _)| {
                    *nth -= usize::from(asked.contains(" STORE "));
                    *nth == 0
                });
                if matches!(cut, Some((_, false))) {
                    break;
                }
                let (data, end) = s.answer(asked, &mut open);
                if cut.is_some() {
                    break;
                }
                format!("{data}{} {end}\r\n", asked.split(' ').next().unwrap())
            };
            let _sent = stream.get_mut().write_all(reply.as_bytes()).await;
            let _sent = stream.get_mut().flush().await;
        }
    }
}
/// Sign in once and do this.
fn signed_in<T>(server: &Shared, work: impl AsyncFnOnce(&Imap) -> T) -> T {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap().self_signed(&key).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap())
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve(listener, tokio_rustls::TlsAcceptor::from(Arc::new(config)), server.clone()));
        let config = Config {
            name: "acc".into(),
            host: "127.0.0.1".into(),
            port,
            tls: Tls::Implicit,
            user: format!("each-{port}@mail.test"),
            test_ca: None,
            fixture: false,
            xoauth2: false,
            writes: true,
            at: vec![],
        };
        let source = Imap::connect(&config, "made-up", vec![]).await.expect("signed in");
        work(&source).await
    })
}
/// `n` mails, without these.
fn gmail(n: u32, gone: &[u32]) -> Shared {
    let mail = (1..=n).filter(|i| !gone.contains(i)).map(|n| Mail { n, home: ALL, flags: BTreeSet::new() }).collect();
    Arc::new(Lock::new(Server { gmail: true, mail, ..Server::default() }))
}
fn read(keys: impl IntoIterator<Item = String>) -> s::BoundOperation {
    let targets = keys.into_iter().map(|key| s::Target { key, revision: None }).collect();
    s::BoundOperation { id: "1".into(), action: s::Action::SetRead(true), targets, memberships: vec![] }
}
fn key(n: &u32) -> String {
    format!("acc:gm:{n}")
}
fn seen(server: &Shared) -> Vec<u32> {
    server.lock().unwrap().mail.iter().filter(|m| m.flags.contains("\\Seen")).map(|m| m.n).collect()
}
/// How a group's answer was made: as it is now, or as it was, where one error was everybody's.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    Now,
    Before,
}
/// The queue of read marks for these mails, one connection a round as the engine works it off: four
/// and more together, fewer one at a time, and what isn't settled goes again. How each ended.
fn work_off(server: &Shared, mails: u32, rule: Rule) -> (BTreeMap<u32, &'static str>, Vec<u32>) {
    let mut left: Vec<u32> = (1..=mails).collect();
    let mut ended = BTreeMap::new();
    for _ in 0..12 {
        if left.is_empty() {
            break;
        }
        let now: Vec<u32> = if left.len() >= GROUP { left.clone() } else { vec![left[0]] };
        let op = read(now.iter().map(key));
        let result = signed_in(server, async |source: &Imap| match rule {
            Rule::Now => s::Source::apply(source, op).await,
            Rule::Before => source.gmail_apply(&op).await,
        });
        // For one alone, the endings mail::perform and finish_mail give.
        let outcomes: Vec<&str> = match result {
            Ok(report) => {
                assert_eq!(report.targets.iter().map(|t| t.key.clone()).collect::<Vec<_>>(), now.iter().map(key).collect::<Vec<_>>());
                report.targets.iter().map(|t| match t.outcome {
                    s::Outcome::Changed => "done",
                    s::Outcome::Gone => "gone",
                    s::Outcome::Denied => "refused",
                    s::Outcome::Conflict => "conflict",
                    s::Outcome::Uncertain => "again",
                    _ => panic!("no such outcome here"),
                }).collect()
            }
            // The engine takes this for numbers that are gone, one or many (batch::numbered_anew).
            Err(Error::InvalidCheckpoint) => vec!["gone"; now.len()],
            Err(e) if now.len() == 1 && e.not_found() => vec!["gone"],
            Err(Error::Refused) if now.len() == 1 => vec!["refused"],
            Err(_) => vec!["again"; now.len()],
        };
        for (n, outcome) in now.into_iter().zip(outcomes) {
            if outcome != "again" {
                left.retain(|l| *l != n);
                assert!(ended.insert(n, outcome).is_none());
            }
        }
    }
    (ended, left)
}
fn all_but(mails: u32, gone: &[u32], how: &'static str) -> BTreeMap<u32, &'static str> {
    (1..=mails).map(|n| (n, if gone.contains(&n) { how } else { "done" })).collect()
}

#[test]
fn a_mail_deleted_elsewhere_stopped_the_queue_and_now_ends_alone() {
    // Before: the same group failed every time, and none of the others was ever settled.
    for gone in [1, 3, 6] {
        let server = gmail(6, &[gone]);
        let (ended, left) = work_off(&server, 6, Rule::Before);
        assert_eq!((ended.len(), left.len(), server.lock().unwrap().sign_ins), (0, 6, 12));
    }
    // Now, with one missing (first, in the middle, last), two, and all of them.
    for gone in [&[1][..], &[3], &[6], &[2, 5], &[1, 2, 3, 4, 5, 6]] {
        let server = gmail(6, gone);
        let (ended, left) = work_off(&server, 6, Rule::Now);
        assert_eq!((ended, left), (all_but(6, gone, "gone"), vec![]), "{gone:?}");
        assert_eq!(server.lock().unwrap().sign_ins, 1);
        assert_eq!(seen(&server), (1..=6).filter(|n| !gone.contains(n)).collect::<Vec<_>>());
    }
}
#[test]
fn a_refused_mail_and_one_in_trash_leave_the_others_theirs() {
    let server = gmail(6, &[4]);
    {
        let mut s = server.lock().unwrap();
        s.refuse = Some(2);
        s.mail[4].home = TRASH;
    }
    let (ended, left) = work_off(&server, 6, Rule::Now);
    let mut want = all_but(6, &[2], "refused");
    want.insert(4, "gone");
    assert_eq!((ended, left), (want, vec![]));
    // The one in Trash (6) is marked there.
    assert_eq!(seen(&server), [1, 3, 5, 6]);
    // A mailbox that can't be written to: each is told so, as one alone is.
    let server = gmail(5, &[]);
    server.lock().unwrap().read_only = true;
    assert_eq!(work_off(&server, 5, Rule::Now), (all_but(5, &[1, 2, 3, 4, 5], "conflict"), vec![]));
}
#[test]
fn a_connection_lost_in_the_middle_keeps_what_was_done_and_the_rest_goes_again() {
    for (nth, done) in [(1, false), (1, true), (3, false), (3, true), (6, true)] {
        let server = gmail(7, &[2]);
        server.lock().unwrap().cut = Some((nth, done));
        let (ended, left) = work_off(&server, 7, Rule::Now);
        assert_eq!((ended, left), (all_but(7, &[2], "gone"), vec![]), "{nth} {done}");
        assert_eq!(seen(&server), [1, 3, 4, 5, 6, 7]);
        // Once more, not once for each: fewer than four left go one at a time.
        assert!(server.lock().unwrap().sign_ins <= 4);
    }
    // Lost at the first message: nothing is known, and that is an error as before.
    let server = gmail(5, &[]);
    server.lock().unwrap().cut = Some((1, false));
    let lost = signed_in(&server, async |source: &Imap| s::Source::apply(source, read((1..=5).map(|n| key(&n)))).await);
    assert!(matches!(lost, Err(Error::Offline)));
}
#[test]
fn the_server_is_asked_nothing_it_was_not_asked_before() {
    let mut said = vec![];
    for rule in [Rule::Before, Rule::Now] {
        let server = gmail(5, &[]);
        assert_eq!(work_off(&server, 5, rule), (all_but(5, &[], ""), vec![]));
        said.push(std::mem::take(&mut server.lock().unwrap().said).into_iter().filter(|l| !l.contains(" LOGIN ")).collect::<Vec<_>>());
    }
    assert_eq!(said[0], said[1]);
}
#[test]
fn three_mails_go_alone_as_before() {
    let mut said = vec![];
    for rule in [Rule::Before, Rule::Now] {
        let server = gmail(3, &[2]);
        assert_eq!(work_off(&server, 3, rule), (all_but(3, &[2], "gone"), vec![]));
        assert_eq!(server.lock().unwrap().sign_ins, 3);
        said.push(std::mem::take(&mut server.lock().unwrap().said).into_iter().filter(|l| !l.contains(" LOGIN ")).collect::<Vec<_>>());
    }
    assert_eq!(said[0], said[1]);
    // One alone still answers with the error itself, which decides how it ends.
    let server = gmail(3, &[2]);
    let gone = signed_in(&server, async |source: &Imap| s::Source::apply(source, read([key(&2)])).await);
    assert!(matches!(gone, Err(Error::Gone)));
}
#[test]
fn another_imap_server_gets_one_change_for_the_group_as_before() {
    let mail = [1, 2, 4, 5].map(|n| Mail { n, home: "INBOX", flags: BTreeSet::new() }).into();
    let server: Shared = Arc::new(Lock::new(Server { mail, ..Server::default() }));
    let inbox = format!("acc:box:{}", b64("INBOX"));
    let report = signed_in(&server, async |source: &Imap| s::Source::apply(source, read((1..=5).map(|n| format!("{inbox}:7:{n}")))).await.unwrap());
    let gone: Vec<bool> = report.targets.iter().map(|t| matches!(t.outcome, s::Outcome::Gone)).collect();
    assert_eq!(gone, [false, false, true, false, false]);
    assert!(report.targets.iter().filter(|t| matches!(t.outcome, s::Outcome::Changed)).count() == 4);
    assert_eq!(seen(&server), [1, 2, 4, 5]);
    let said = server.lock().unwrap().said.join("\n");
    assert_eq!((said.matches(" SELECT ").count(), said.matches(" FETCH ").count(), said.matches(" STORE ").count()), (1, 1, 1));
}

/// Gmail numbers its mailbox anew just as marks are sent: the mail is there all the same, under the
/// ID it always had. It was taken for gone, all of the group, and left the app.
#[test]
fn marks_sent_as_the_mailbox_is_numbered_anew_lose_no_mail() {
    // Once; again and again, longer than one try lasts; and for one mail alone.
    for (mails, times) in [(6, 1), (6, 2), (6, 7), (1, 1), (1, 4)] {
        let server = gmail(mails, &[]);
        server.lock().unwrap().anew_at = times;
        let (ended, left) = work_off(&server, mails, Rule::Now);
        assert_eq!((ended, left), (all_but(mails, &[], "done"), vec![]), "{mails} mails, {times} times");
        assert_eq!(seen(&server), (1..=mails).collect::<Vec<_>>());
    }
}

/// A draft that another program has sent is a draft no more: it was taken for one that stands, saved
/// anew, and sent a second time.
#[test]
fn a_draft_sent_from_elsewhere_is_no_draft_any_more() {
    let server = gmail(1, &[]);
    server.lock().unwrap().mail.push(Mail { n: 9, home: DRAFTS, flags: BTreeSet::new() });
    let stands = |server: &Shared| signed_in(server, async |s| s::Source::draft_of(s, &key(&9)).await.expect("asked").is_some());
    assert!(stands(&server));
    server.lock().unwrap().mail.last_mut().unwrap().home = SENT;
    assert!(!stands(&server));
}
