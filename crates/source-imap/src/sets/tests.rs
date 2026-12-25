//! Sets against a made-up Gmail that keeps All Mail, Trash and labels, and notes what it is asked.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use super::*;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex as Lock},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const ALL: &str = "[Gmail]/All Mail";
const TRASH: &str = "[Gmail]/Trash";
const GENERATION: u32 = 7;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Mail {
    id: u64,
    uid: u32,
    /// All Mail or Trash.
    home: &'static str,
    labels: BTreeSet<String>,
    flags: BTreeSet<String>,
}
/// Words, whether it is done first, and which of those with the words (from 1).
type Cut = (&'static str, bool, usize);
#[derive(Default)]
struct Gmail {
    mail: Vec<Mail>,
    generation: u32,
    said: Vec<String>,
    sign_ins: usize,
    /// Any STORE that names this number is refused.
    refuse: Option<u32>,
    /// And the connection closed with it.
    hang_up: bool,
    /// The connection goes at a command with these words, the first or a later one: after it was
    /// done (true), or before.
    cut: Option<Cut>,
}
fn uids(set: &str) -> BTreeSet<u32> {
    set.split(',').flat_map(|p| {
        let mut ends = p.split(':').filter_map(|n| n.parse::<u32>().ok());
        let first = ends.next().unwrap();
        first..=ends.next().unwrap_or(first)
    }).collect()
}
fn list(line: &str) -> Vec<String> {
    let inner = &line[line.rfind('(').unwrap() + 1..line.rfind(')').unwrap()];
    inner.split(' ').map(|w| w.trim_matches('"').to_owned()).collect()
}
impl Gmail {
    fn answer(&mut self, line: &str, open: &mut String) -> (String, String) {
        let words: Vec<&str> = line.split(' ').collect();
        let done = "OK done".to_owned();
        match (words[1], words.get(2).copied().unwrap_or_default()) {
            ("CAPABILITY", _) => ("* CAPABILITY IMAP4rev1 UIDPLUS MOVE X-GM-EXT-1\r\n".into(), done),
            ("LOGIN", _) => {
                self.sign_ins += 1;
                (String::new(), done)
            }
            ("LIST", _) => {
                let folders = [("", "INBOX"), ("\\All", ALL), ("\\Trash", TRASH), ("\\Junk", "[Gmail]/Spam"), ("", "Work"), ("", "Home")];
                (folders.iter().map(|(a, n)| format!("* LIST ({a}) \"/\" \"{n}\"\r\n")).collect(), done)
            }
            (how @ ("SELECT" | "EXAMINE"), _) => {
                *open = line.splitn(3, ' ').nth(2).unwrap().trim_matches('"').to_owned();
                let n = self.mail.iter().filter(|m| m.home == open.as_str()).count();
                let data = format!("* {n} EXISTS\r\n* OK [UIDVALIDITY {}] numbers\r\n* OK [PERMANENTFLAGS (\\Seen \\Flagged)] flags\r\n", self.generation);
                (data, if how == "SELECT" { "OK [READ-WRITE] done".into() } else { "OK [READ-ONLY] done".into() })
            }
            ("UID", "SEARCH") => {
                let id: u64 = words.last().unwrap().parse().unwrap();
                let hits: String = self.mail.iter().filter(|m| m.id == id && m.home == open.as_str()).map(|m| format!(" {}", m.uid)).collect();
                (format!("* SEARCH{hits}\r\n"), done)
            }
            ("UID", "FETCH") => {
                let set = uids(words[3]);
                let one = |m: &Mail| {
                    let labels: Vec<String> = m.labels.iter().map(|l| if l.starts_with('\\') { l.clone() } else { format!("\"{l}\"") }).collect();
                    let flags: Vec<&str> = m.flags.iter().map(String::as_str).collect();
                    format!("* {} FETCH (X-GM-THRID {} X-GM-MSGID {} X-GM-LABELS ({}) UID {} FLAGS ({}))\r\n", m.uid, m.id, m.id, labels.join(" "), m.uid, flags.join(" "))
                };
                (self.mail.iter().filter(|m| m.home == open.as_str() && set.contains(&m.uid)).map(one).collect(), done)
            }
            ("UID", "STORE") => {
                let set = uids(words[3]);
                if self.refuse.is_some_and(|u| set.contains(&u)) {
                    return (String::new(), "NO not that".into());
                }
                let add = words[4].starts_with('+');
                let flags = words[4].contains("FLAGS");
                for m in self.mail.iter_mut().filter(|m| m.home == open.as_str() && set.contains(&m.uid)) {
                    let these = if flags { &mut m.flags } else { &mut m.labels };
                    for l in list(line) {
                        if add { these.insert(l); } else { these.remove(&l); }
                    }
                }
                (String::new(), done)
            }
            _ => (String::new(), "BAD what is that".into()),
        }
    }
}
async fn serve(listener: tokio::net::TcpListener, tls: tokio_rustls::TlsAcceptor, gmail: Arc<Lock<Gmail>>) {
    while let Ok((socket, _)) = listener.accept().await {
        let Ok(stream) = tls.accept(socket).await else { return };
        let mut stream = BufReader::new(stream);
        let _hello = stream.get_mut().write_all(b"* OK ready\r\n").await;
        let (mut line, mut open) = (String::new(), String::new());
        while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
            let asked = std::mem::take(&mut line);
            let asked = asked.trim_end();
            let (reply, last) = {
                let mut g = gmail.lock().unwrap();
                g.said.push(asked.to_owned());
                let cut = g.cut.take_if(|(what, _, nth)| {
                    *nth -= usize::from(asked.contains(*what));
                    *nth == 0
                });
                if matches!(cut, Some((_, false, _))) {
                    break;
                }
                let (data, end) = g.answer(asked, &mut open);
                if cut.is_some() {
                    break;
                }
                let tag = asked.split(' ').next().unwrap();
                (format!("{data}{tag} {end}\r\n"), g.hang_up && end.starts_with("NO"))
            };
            let _sent = stream.get_mut().write_all(reply.as_bytes()).await;
            let _sent = stream.get_mut().flush().await;
            if last {
                break;
            }
        }
    }
}
/// Sign in once and do this.
fn signed_in<T>(gmail: &Arc<Lock<Gmail>>, work: impl AsyncFnOnce(&Imap) -> T) -> T {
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
        tokio::spawn(serve(listener, tokio_rustls::TlsAcceptor::from(Arc::new(config)), gmail.clone()));
        let config = Config {
            name: "acc".into(),
            host: "127.0.0.1".into(),
            port,
            tls: Tls::Implicit,
            user: format!("sets-{port}@mail.test"),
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
fn set(gmail: &Arc<Lock<Gmail>>, op: &s::BoundOperation, members: &[s::SetMember]) -> Result<s::SetReport> {
    signed_in(gmail, async |source: &Imap| s::Source::apply_alike(source, op.clone(), members.to_vec(), s::SetProgress::default()).await)
}
fn words(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|l| (*l).to_owned()).collect()
}
/// `n` mails in the inbox, with other labels of their own that nothing here may touch.
fn inbox(n: u32) -> Arc<Lock<Gmail>> {
    let mail = (1..=n).map(|i| Mail {
        id: id(i),
        uid: i * 3,
        home: ALL,
        labels: if i % 2 == 0 { words(&["\\Inbox", "Home", "\\Important"]) } else { words(&["\\Inbox"]) },
        flags: if i % 5 == 0 { words(&["\\Seen", "$Kept"]) } else { words(&["$Kept"]) },
    });
    Arc::new(Lock::new(Gmail { mail: mail.collect(), generation: GENERATION, ..Gmail::default() }))
}
fn id(i: u32) -> u64 {
    9_000_000_000 + u64::from(i)
}
fn folder(name: &str) -> String {
    format!("acc:box:{}", b64(name))
}
fn at(home: &str, uid: u32) -> String {
    format!("{}:{GENERATION}:{uid}", folder(home))
}
fn members(range: std::ops::RangeInclusive<u32>) -> Vec<s::SetMember> {
    range.map(|i| s::SetMember { key: format!("acc:gm:{}", id(i)), location: at(ALL, i * 3), look: false }).collect()
}
fn op(action: s::Action, memberships: &[(&str, bool)], key: &str) -> s::BoundOperation {
    s::BoundOperation {
        id: "1".into(),
        action,
        targets: vec![s::Target { key: key.into(), revision: None }],
        memberships: memberships.iter().map(|(f, on)| s::MembershipChange { entry: key.into(), collection: folder(f), before: !on, desired: *on }).collect(),
    }
}
fn done() -> s::BoundOperation {
    op(s::Action::RemoveMembership(folder("INBOX")), &[("INBOX", false), (ALL, true)], "acc:gm:9000000001")
}
fn to_work() -> s::BoundOperation {
    op(s::Action::AddMembership(folder("Work")), &[("Work", true), ("INBOX", false), (ALL, true)], "acc:gm:9000000001")
}
/// What was asked once signed in, and forget it.
fn asked(gmail: &Arc<Lock<Gmail>>) -> Vec<String> {
    let said = std::mem::take(&mut gmail.lock().unwrap().said);
    let from = said.iter().position(|l| l.contains(" LIST ")).unwrap() + 1;
    said[from..].to_vec()
}
fn mail(gmail: &Arc<Lock<Gmail>>) -> Vec<Mail> {
    gmail.lock().unwrap().mail.clone()
}

#[test]
fn many_mails_take_one_sign_in_and_four_commands_and_end_as_one_at_a_time() {
    for n in [2, 10, 200] {
        let (by_set, by_one) = (inbox(n), inbox(n));
        let report = set(&by_set, &done(), &members(1..=n)).unwrap();
        assert!(!report.refused && report.failed.is_none());
        assert!(report.members.iter().all(|o| *o == SetOutcome::Changed));
        assert_eq!((asked(&by_set).len(), by_set.lock().unwrap().sign_ins), (4, 1), "{n} mails");
        signed_in(&by_one, async |source: &Imap| {
            for m in members(1..=n) {
                let one = op(s::Action::RemoveMembership(folder("INBOX")), &[("INBOX", false), (ALL, true)], &m.key);
                s::Source::apply(source, one).await.unwrap();
            }
        });
        // And each is looked up and read before and after, which isn't counted here.
        assert_eq!(asked(&by_one).len(), 4 * n as usize);
        assert_eq!(mail(&by_set), mail(&by_one));
        assert!(mail(&by_set).iter().all(|m| !m.labels.contains("\\Inbox") && m.labels.contains("Home") == ((m.uid / 3) % 2 == 0)));
    }
}
/// Told before each command's worth is sent, and once stopped nothing more is.
#[test]
fn a_set_that_was_stopped_sends_nothing_more() {
    let gmail = inbox(300);
    let progress = s::SetProgress::default();
    let all = members(1..=300);
    let report = signed_in(&gmail, async |source: &Imap| s::Source::apply_alike(source, done(), all.clone(), progress.clone()).await).unwrap();
    assert!(report.failed.is_none());
    assert_eq!(progress.stop().len(), 300);

    let gmail = inbox(300);
    let before = mail(&gmail);
    let progress = s::SetProgress::default();
    assert!(progress.stop().is_empty(), "nothing was sent yet");
    let report = signed_in(&gmail, async |source: &Imap| s::Source::apply_alike(source, done(), all.clone(), progress.clone()).await).unwrap();
    assert!(matches!(report.failed, Some(Error::Offline)));
    assert!(report.members.iter().all(|o| *o == SetOutcome::Untouched));
    assert!(asked(&gmail).iter().all(|l| !l.contains(" STORE ")));
    assert_eq!(mail(&gmail), before);

}
/// Only what was in a command may have been changed: not a mail beside it that is as wanted already, nor
/// one that is left out before any is looked at, nor a whole command's worth before it that needed none.
#[test]
fn what_a_set_leaves_out_doesnt_count_as_sent() {
    for (already, lost) in [(vec![2, 260], None), (vec![], Some(1)), ((1..=250).collect::<Vec<u32>>(), None), ((2..=250).collect(), Some(1))] {
        let gmail = inbox(300);
        for i in &already {
            gmail.lock().unwrap().mail[*i as usize - 1].labels.remove("\\Inbox");
        }
        let mut all = members(1..=300);
        if let Some(i) = lost {
            // Its number is from before the mailbox was numbered anew.
            all[i as usize - 1].location = format!("{}:{}:{}", folder(ALL), GENERATION - 1, i * 3);
        }
        let progress = s::SetProgress::default();
        signed_in(&gmail, async |source: &Imap| s::Source::apply_alike(source, done(), all.clone(), progress.clone()).await).unwrap();
        let sent: BTreeSet<usize> = (0..300).filter(|n| !already.contains(&(*n as u32 + 1)) && lost != Some(*n as u32 + 1)).collect();
        assert_eq!(progress.stop(), sent, "{lost:?}");
    }
}
#[test]
fn labels_are_added_before_others_go_and_a_set_is_no_longer_than_its_most() {
    let gmail = inbox(600);
    let report = set(&gmail, &to_work(), &members(1..=600)).unwrap();
    assert!(report.members.iter().all(|o| *o == SetOutcome::Changed));
    let asked = asked(&gmail);
    // One SELECT, and four commands for each 250.
    assert_eq!(asked.len(), 13);
    let stores: Vec<&String> = asked.iter().filter(|l| l.contains(" STORE ")).collect();
    assert!(stores.iter().step_by(2).all(|l| l.contains("+X-GM-LABELS (\"Work\")")));
    assert!(stores.iter().skip(1).step_by(2).all(|l| l.contains("-X-GM-LABELS (\\Inbox)")));
    assert!(asked.iter().all(|l| l.len() < 8000));
}
#[test]
fn a_number_that_is_not_the_expected_mails_is_never_changed() {
    let gmail = inbox(8);
    {
        let mut g = gmail.lock().unwrap();
        // 2 is gone, 3 is in Trash under another number, and 4's number is somebody else's.
        g.mail[2].home = TRASH;
        g.mail[2].uid = 90;
        g.mail[3].id = 1;
        g.mail.remove(1);
    }
    let before = mail(&gmail);
    let mut these = members(1..=8);
    // 5's was given before the mailbox was numbered anew, 6's is in another mailbox, 7's is nonsense.
    these[4].location = format!("{}:{}:15", folder(ALL), GENERATION - 1);
    these[5].location = at("INBOX", 18);
    these[6].location = String::new();
    let report = set(&gmail, &done(), &these).unwrap();
    use SetOutcome::{Changed, Elsewhere};
    assert_eq!(report.members, [Changed, Elsewhere, Elsewhere, Elsewhere, Elsewhere, Elsewhere, Elsewhere, Changed]);
    for (was, is) in before.iter().zip(mail(&gmail)) {
        assert_eq!(*was != is, [id(1), id(8)].contains(&is.id));
    }
    let asked = asked(&gmail);
    let store = asked.iter().find(|l| l.contains(" STORE ")).unwrap();
    assert!(store.contains(" 3,24 "), "{store}");
}
#[test]
fn a_mailbox_numbered_anew_is_left_alone() {
    let gmail = inbox(5);
    gmail.lock().unwrap().generation = GENERATION + 1;
    let before = mail(&gmail);
    let report = set(&gmail, &done(), &members(1..=5)).unwrap();
    assert!(report.members.iter().all(|o| *o == SetOutcome::Elsewhere));
    assert_eq!((mail(&gmail), asked(&gmail).len()), (before, 1));
}
#[test]
fn mail_that_stands_otherwise_is_said_so_and_not_sent() {
    let gmail = inbox(5);
    {
        let mut g = gmail.lock().unwrap();
        g.mail[0].labels = words(&["Work"]);
        g.mail[1].labels = words(&["\\Inbox", "Work"]);
    }
    let mut these = members(1..=5);
    these[2].look = true;
    these[0].look = true;
    let before = mail(&gmail);
    let report = set(&gmail, &to_work(), &these).unwrap();
    use SetOutcome::{Already, Before, Changed, Partly};
    assert_eq!(report.members, [Already, Partly, Before, Changed, Changed]);
    assert_eq!(mail(&gmail)[..3], before[..3]);
}
#[test]
fn a_refused_set_leaves_the_others_theirs() {
    let gmail = inbox(300);
    gmail.lock().unwrap().refuse = Some(30);
    let report = set(&gmail, &done(), &members(1..=300)).unwrap();
    assert!(report.refused && report.failed.is_none());
    assert!(report.members[..250].iter().all(|o| *o == SetOutcome::Untouched), "seen as they were");
    assert!(report.members[250..].iter().all(|o| *o == SetOutcome::Changed));
    // Refused, and the connection gone with it: still a refusal.
    let gmail = inbox(3);
    {
        let mut g = gmail.lock().unwrap();
        (g.refuse, g.hang_up) = (Some(3), true);
    }
    let report = set(&gmail, &done(), &members(1..=3)).unwrap();
    assert!(report.refused && report.members.iter().all(|o| *o == SetOutcome::Unsure));
}
#[test]
fn a_connection_lost_at_any_step_is_finished_by_asking_again() {
    use SetOutcome::{Already, Changed, Unsure, Untouched};
    let steps = [
        (("UID FETCH", false, 1), Untouched, Changed),
        (("UID FETCH", true, 1), Untouched, Changed),
        (("STORE", false, 1), Unsure, Changed),
        (("STORE", true, 1), Unsure, Already),
        (("UID FETCH", false, 2), Unsure, Already),
        (("UID FETCH", true, 2), Unsure, Already),
    ];
    for (cut, first, then) in steps {
        let gmail = inbox(6);
        gmail.lock().unwrap().cut = Some(cut);
        let report = set(&gmail, &done(), &members(1..=6)).unwrap();
        assert!(matches!(report.failed, Some(Error::Offline)), "{cut:?}");
        assert!(report.members.iter().all(|o| *o == first), "{cut:?}: {:?}", report.members);
        let report = set(&gmail, &done(), &members(1..=6)).unwrap();
        assert!(report.members.iter().all(|o| *o == then), "{cut:?}: {:?}", report.members);
        assert!(mail(&gmail).iter().all(|m| !m.labels.contains("\\Inbox")));
    }
    // At the SELECT nothing was sent, and that is an error. Between two labels a mail is in both.
    let gmail = inbox(3);
    gmail.lock().unwrap().cut = Some(("SELECT", true, 1));
    assert!(matches!(set(&gmail, &done(), &members(1..=3)), Err(Error::Offline)));
    let gmail = inbox(3);
    gmail.lock().unwrap().cut = Some(("-X-GM-LABELS", false, 1));
    assert!(set(&gmail, &to_work(), &members(1..=3)).unwrap().members.iter().all(|o| *o == Unsure));
    assert!(mail(&gmail).iter().all(|m| m.labels.contains("\\Inbox") && m.labels.contains("Work")));
    assert!(set(&gmail, &to_work(), &members(1..=3)).unwrap().members.iter().all(|o| *o == SetOutcome::Partly));
}
#[test]
fn trash_and_spam_are_never_changed_as_a_set() {
    for name in [TRASH, "[Gmail]/Spam"] {
        for on in [true, false] {
            let gmail = inbox(3);
            let change = op(s::Action::AddMembership(folder(name)), &[(name, on), ("INBOX", !on)], "acc:gm:9000000001");
            let report = set(&gmail, &change, &members(1..=3)).unwrap();
            assert!(report.refused && report.members.iter().all(|o| *o == SetOutcome::Untouched));
            assert!(asked(&gmail).is_empty());
        }
    }
    // Labels are changed in All Mail alone.
    let gmail = inbox(1);
    let there = [s::SetMember { key: "acc:gm:9000000001".into(), location: at("INBOX", 3), look: false }];
    assert!(matches!(set(&gmail, &done(), &there), Err(Error::Unsupported)));
}
#[test]
fn read_and_star_go_the_same_way_in_trash_too() {
    for home in [ALL, TRASH] {
        let gmail = inbox(20);
        gmail.lock().unwrap().mail.iter_mut().for_each(|m| m.home = home);
        let before = mail(&gmail);
        let mut these = members(1..=20);
        these.iter_mut().zip(1..).for_each(|(m, i)| m.location = at(home, i * 3));
        let report = set(&gmail, &op(s::Action::SetRead(true), &[], ""), &these).unwrap();
        for (i, o) in (1..).zip(&report.members) {
            assert_eq!(*o, if i % 5 == 0 { SetOutcome::Already } else { SetOutcome::Changed });
        }
        assert_eq!(asked(&gmail).len(), 4);
        set(&gmail, &op(s::Action::SetStar(true), &[], ""), &these).unwrap();
        set(&gmail, &op(s::Action::SetStar(false), &[], ""), &these[..10]).unwrap();
        for ((was, is), i) in before.iter().zip(mail(&gmail)).zip(1..) {
            let want = if i <= 10 { words(&["\\Seen", "$Kept"]) } else { words(&["\\Seen", "\\Flagged", "$Kept"]) };
            assert_eq!((&is.flags, &is.labels), (&want, &was.labels));
        }
    }
}
