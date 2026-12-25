//! What new rules may do to a mailbox older ones sorted: bring mail closer, from one tab to another,
//! and nothing else. The engine does it at each start, before the list appears; here one start is killed
//! in the middle.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic, clippy::print_stdout)]

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use inbox_api::mail::MailAction;
use inbox_api::triage::{HomeSection, SidebarBucket, SortedAgain, TriageCatchupScope, TriageFeedback};
use inbox_api::{AccountInput, AiConfigPatch, AiProviderId, Answer, Command, Event, ImapInput, Key, LocalClock, NetworkPath, SenderChoiceKind, Tls};
use inbox_engine::ai::heuristic::{TRIAGE_VERSION, classify, snapshot_thread};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::Store;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use zeroize::Zeroizing;

const OWN: &str = "jordan.ellis@postbox.example";
const DAY_MS: i64 = 86_400_000;
type Place = (SidebarBucket, Option<HomeSection>);

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}

/// A mail server on this computer that takes the password and writes down every command it is sent.
struct Server {
    port: u16,
    ca: PathBuf,
    /// Past the set-up it lets nobody read a folder, so the made-up mail stays as it is.
    busy: Arc<AtomicBool>,
    asked: Arc<Mutex<BTreeMap<String, usize>>>,
    _runtime: tokio::runtime::Runtime,
}

impl Server {
    fn start(folder: &Path) -> Self {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
        let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()]).expect("params").self_signed(&key).expect("cert");
        let ca = folder.join("ca.pem");
        std::fs::write(&ca, cert.pem()).expect("ca");
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).expect("key"))
            .expect("server");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("runtime");
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let (busy, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(BTreeMap::new())));
        let (is_busy, count) = (busy.clone(), asked.clone());
        runtime.spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (acceptor, is_busy, count) = (acceptor.clone(), is_busy.clone(), count.clone());
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(socket).await else { return };
                    let mut stream = BufReader::new(tls);
                    let _hello = stream.get_mut().write_all(b"* OK ready\r\n").await;
                    let mut line = String::new();
                    while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
                        let tag = line.split_whitespace().next().unwrap_or("*").to_owned();
                        let verb = line.split_whitespace().skip(1).find(|w| !w.eq_ignore_ascii_case("UID")).unwrap_or("").to_ascii_uppercase();
                        *count.lock().expect("count").entry(verb.clone()).or_insert(0) += 1;
                        let reply = match verb.as_str() {
                            "CAPABILITY" => format!("* CAPABILITY IMAP4rev1 MOVE\r\n{tag} OK done\r\n"),
                            "LOGIN" | "NOOP" | "ID" | "LOGOUT" => format!("{tag} OK done\r\n"),
                            _ if is_busy.load(Ordering::SeqCst) => format!("{tag} NO [INUSE] busy, try again later\r\n"),
                            "LIST" => format!("* LIST () \"/\" INBOX\r\n{tag} OK done\r\n"),
                            "EXAMINE" | "SELECT" => format!("* FLAGS (\\Seen)\r\n* 0 EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 1] ok\r\n{tag} OK [READ-ONLY] done\r\n"),
                            "SEARCH" => format!("* SEARCH\r\n{tag} OK done\r\n"),
                            "STATUS" => format!("* STATUS INBOX (UNSEEN 0)\r\n{tag} OK done\r\n"),
                            _ => format!("{tag} OK done\r\n"),
                        };
                        if stream.get_mut().write_all(reply.as_bytes()).await.is_err() || stream.get_mut().flush().await.is_err() {
                            return;
                        }
                        line.clear();
                    }
                });
            }
        });
        Self { port, ca, busy, asked, _runtime: runtime }
    }

    /// What it was asked, but for the commands that only sign in and look.
    fn changes(&self) -> BTreeMap<String, usize> {
        const LOOKS: &[&str] = &["CAPABILITY", "LOGIN", "NOOP", "ID", "LOGOUT", "LIST", "LSUB", "EXAMINE", "SELECT", "SEARCH", "STATUS", "FETCH", "IDLE", "DONE", "NAMESPACE", "ENABLE", "CLOSE", "UNSELECT"];
        self.asked.lock().expect("asked").iter().filter(|(v, _)| !LOOKS.contains(&v.as_str())).map(|(v, n)| (v.clone(), *n)).collect()
    }

    fn said(&self) -> String {
        format!("{:?}", self.asked.lock().expect("asked"))
    }
}

/// An AI provider on this computer that only counts what it is sent.
fn provider() -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = format!("http://{}", listener.local_addr().expect("address"));
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { return };
            count.fetch_add(1, Ordering::SeqCst);
            let _ = sock.read(&mut [0; 4096]);
            let _ = sock.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (address, asked)
}

fn start(profile: &Path) -> Engine {
    let mut opts = Options::new(profile.to_owned());
    opts.fixture = true;
    opts.demo = false;
    opts.prefetch = false;
    opts.poll_interval = Duration::from_millis(500);
    opts.network_path = NetworkPath::Unmetered;
    let mut e = Engine::start(opts, || {}).expect("engine start");
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        assert!(Instant::now() < until, "the engine didn't start");
        match e.try_event() {
            Some(Event::Ready) => return e,
            Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn ask(e: &mut Engine, cmd: Command) -> Answer {
    let id = e.submit(cmd).expect("submit");
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < until, "no answer");
        match e.try_event() {
            Some(Event::Reply { id: rid, result }) if rid == id => return result.expect("ok"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

/// The mailbox once the engine has let go of it, a moment after it is closed.
fn open(profile: &Path) -> Store {
    for _ in 0..600 {
        if let Ok(mut st) = Store::open(profile, true) {
            st.enable_projection(0).expect("projection");
            return st;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the mailbox stayed in use")
}

fn text(m: &Value, k: &str) -> String {
    m[k].as_str().unwrap_or_default().to_owned()
}

fn changes(m: &Value, n: usize, at: i64, inbox: bool) -> [s::Change; 2] {
    let (id, body) = (format!("c{n}"), text(m, "text"));
    [
        s::Change::Conversation(s::Conversation { key: id.clone(), title: text(m, "subject"), last_ms: at, category: "People".into(), team: false }),
        s::Change::Entry(s::Entry {
            size_estimate: None,
            // As a mail server's folder names it: the folder, its validity and the message's number.
            key: format!("personal:{}:1:{}", if inbox { "inbox" } else { "all" }, n + 1),
            conversation: id,
            author: s::Actor { name: text(m, "from_name"), endpoint: Some(text(m, "from_addr")) },
            to: vec![s::Actor { name: String::new(), endpoint: Some(OWN.into()) }],
            cc: vec![],
            date_ms: at,
            preview: body.split_whitespace().take(60).collect::<Vec<_>>().join(" "),
            unread: true,
            starred: false,
            collections: if inbox { vec!["personal:inbox".into(), "personal:all".into()] } else { vec!["personal:all".into()] },
            parts: vec![],
            quoted: None,
            invite: None,
        }),
    ]
}

fn places(st: &Store, many: usize) -> Vec<Option<Place>> {
    let keys: Vec<(String, String)> = (0..many).map(|n| ("personal".to_owned(), format!("c{n}"))).collect();
    let mut rows = HashMap::new();
    for some in keys.chunks(500) {
        rows.extend(st.triage_rows(some).expect("rows"));
    }
    keys.iter().map(|k| rows.get(k).map(|r| (r.bucket, r.section))).collect()
}

fn moved(e: &mut Engine) -> Option<SortedAgain> {
    let Answer::TriageStatus(status) = ask(e, Command::TriageStatus) else { panic!("expected TriageStatus") };
    status.sorted_again
}

/// The app's part in the test below: it starts, and is killed while it does.
#[test]
#[ignore = "killed by new_rules_only_bring_mail_closer"]
fn starts_until_killed() {
    let profile = PathBuf::from(std::env::var_os("SORT_AGAIN_PROFILE").expect("a mailbox"));
    println!("STARTING");
    let _e = start(&profile);
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn new_rules_only_bring_mail_closer() {
    let many = 600;
    let set = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sorting/working.jsonl")).expect("the tuning mail");
    let mails: Vec<Value> = set.lines().map(|l| serde_json::from_str(l).expect("a mail")).collect();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let folder = Folder(std::env::temp_dir().join(format!("aplos-sort-again-{}-{stamp}", std::process::id())));
    std::fs::create_dir_all(&folder.0).expect("folder");
    let profile = folder.0.join("profile");
    let server = Server::start(&folder.0);
    let (address, provider_asked) = provider();

    // An account whose password the server takes, and an AI provider with a key.
    let mut e = start(&profile);
    ask(&mut e, Command::Add(AccountInput::Imap(ImapInput { name: "personal".into(), host: "127.0.0.1".into(), user: OWN.into(), port: server.port, tls: Tls::Implicit, password: Zeroizing::new("made-up-password".into()), test_ca: Some(server.ca.clone()), fixture_secret_file: true, smtp: None, receive_only: true })));
    ask(&mut e, Command::AiKeySet { provider: AiProviderId::OpenAi, key: "a-key-of-no-use".to_owned().into() });
    ask(&mut e, Command::AiConfigSet(AiConfigPatch { provider: Some(AiProviderId::OpenAi), custom_base_url: Some(address), auto_triage: Some(false), catchup_scope: Some(TriageCatchupScope::Everything), ..AiConfigPatch::default() }));
    drop(e);
    server.busy.store(true, Ordering::SeqCst);

    // Its mailbox, as the old rules left it.
    let mut st = open(&profile);
    assert_eq!(st.imap_accounts().expect("accounts")[0].name, "personal");
    let box_ = |key: &str, name: &str, role| s::Collection { key: key.into(), name: name.into(), role };
    let found = s::Discovery {
        account: "personal".into(),
        name: "Personal".into(),
        source_kind: "imap".into(),
        identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some(OWN.into()) },
        mark_hue: 0.5,
        filing: s::Filing::Folders,
        capabilities: vec![(s::Feature::Archive, s::Support::Native)],
        stream: "main".into(),
        collections: vec![box_("personal:inbox", "Inbox", s::Role::Inbox), box_("personal:all", "All Mail", s::Role::All)],
        label_colors: vec![],
    };
    st.register(&found).expect("folders");
    // The person lets the app change mail there, as in the installed app: nothing but the engine
    // itself keeps a change from being sent.
    let folders: Vec<s::WritableFolder> = ["personal:inbox", "personal:all"].into_iter().map(|id| s::WritableFolder { id: id.into(), read: true, star: true }).collect();
    st.set_write_folders("personal", None, None, &folders).expect("writes");
    let now = LocalClock::now().now_ms;
    // One sender the person called important.
    st.set_sender_choice("personal", &text(&mails[42 % mails.len()], "from_addr"), Some(SenderChoiceKind::Important), now).expect("choice");
    // Every tenth is done with: out of the inbox.
    let done_with = |n: usize| n % 10 == 9;
    for (page, ns) in (0..many).collect::<Vec<_>>().chunks(1_000).enumerate() {
        let all = ns.iter().flat_map(|n| changes(&mails[n % mails.len()], *n, now - 60_000 - *n as i64 * DAY_MS / 70, !done_with(*n))).collect();
        st.ingest("personal", "main", s::ChangePage { changes: all, end: s::PageEnd::Complete(page.to_string()) }).expect("ingest");
    }
    let mut old = vec![];
    for n in 0..many {
        let snap = snapshot_thread(&st, "personal", &format!("c{n}")).expect("snapshot").expect("a conversation");
        let mut rec = classify(&snap, now).record;
        rec.prompt_version = 1;
        // One in six stood elsewhere, as measured on the tuning mail.
        if n % 6 == 0 {
            (rec.bucket, rec.section) = (SidebarBucket::Home, Some(if rec.section == Some(HomeSection::Updates) { HomeSection::NeedsYou } else { HomeSection::Updates }));
        }
        old.push(rec);
        if old.len() == 200 || n + 1 == many {
            for rec in old.drain(..) {
                st.put_thread_triage(&rec, None, now).expect("sort");
            }
        }
    }

    // What the person chose besides: this one doesn't need them, that one does, and a sender's mail
    // belongs elsewhere from now on.
    let chosen = [(12, None, Some(HomeSection::Updates), false), (18, None, Some(HomeSection::NeedsYou), false), (24, Some(SidebarBucket::Newsletters), None, true), (30, Some(SidebarBucket::EverythingElse), None, false), (36, None, Some(HomeSection::NeedsYou), true)];
    for (n, bucket, section, remember_sender) in chosen {
        st.set_triage_override(&TriageFeedback { thread_key: Key::new("personal", format!("c{n}")), bucket, section, treatment: None, remember_sender }, now).expect("move");
    }
    let before = places(&st, many);
    // Done is done: the list shows none of it, before or after.
    let in_inbox = |st: &Store| -> BTreeMap<String, (bool, bool)> {
        let keys: Vec<(String, String)> = (0..many).map(|n| ("personal".to_owned(), format!("c{n}"))).collect();
        keys.chunks(500).flat_map(|some| st.cards_for("@inboxes", some).expect("cards")).map(|c| (c.id, (c.unread, c.starred))).collect()
    };
    // (Receipts & Records holds archived mail too, by design.)
    let done_in_a_tab = |st: &Store| -> usize {
        let done: Vec<(String, String)> = (0..many).filter(|n| done_with(*n)).map(|n| ("personal".to_owned(), format!("c{n}"))).collect();
        ["@home", "@bucket:newsletters", "@bucket:everything_else"].iter().map(|tab| done.chunks(500).map(|some| st.cards_for(tab, some).expect("cards").len()).sum::<usize>()).sum()
    };
    assert_eq!(done_in_a_tab(&st), 0, "the made-up mailbox isn't as meant");
    let inbox_before = in_inbox(&st);
    assert!((0..many).all(|n| inbox_before.contains_key(&format!("c{n}")) != done_with(n)), "the made-up mailbox isn't as meant");
    // Mail that tries to instruct a model stays as it is, whatever the rules.
    let left_alone: Vec<bool> = (0..many).map(|n| st.triage_record("personal", &format!("c{n}")).expect("read").expect("sorted").0.prompt_injection_suspected).collect();
    st.checkpoint().expect("checkpoint");
    drop(st);

    // The update's first start, killed in the middle of it: no goodbye, as when the battery runs out.
    let began = Instant::now();
    let revs = |st: &Store| (0..many).map(|n| st.triage_record("personal", &format!("c{n}")).expect("read").filter(|(r, _)| r.prompt_version == TRIAGE_VERSION).map(|(_, rev)| rev)).collect::<Vec<_>>();
    let mut by_then = vec![];
    for wait in [500, 700, 900, 1_200, 1_600] {
        let mut first_start = std::process::Command::new(std::env::current_exe().expect("this program"))
            .args(["starts_until_killed", "--exact", "--ignored", "--nocapture"])
            .env("SORT_AGAIN_PROFILE", &profile)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("a second process");
        let said = std::io::BufReader::new(first_start.stdout.take().expect("its words"));
        assert!(std::io::BufRead::lines(said).map_while(Result::ok).any(|l| l.contains("STARTING")), "it never started");
        std::thread::sleep(Duration::from_millis(wait));
        first_start.kill().expect("kill");
        let _ended = first_start.wait().expect("ended");
        by_then = revs(&open(&profile));
        if by_then.iter().any(Option::is_some) {
            println!("killed {wait} ms after it began");
            break;
        }
    }
    let first = by_then.iter().flatten().count();
    assert!(first > 0 && first < many, "not killed in the middle: {first} of {many}");

    // The starts after it go on where it was. What each says of itself is what it moved.
    let needs = |p: &Option<Place>| p.is_some_and(|(b, s)| b == SidebarBucket::Home && s == Some(HomeSection::NeedsYou));
    let mut starts = vec![];
    loop {
        let then = places(&open(&profile), many);
        let mut e = start(&profile);
        let said = moved(&mut e);
        drop(e);
        let st = open(&profile);
        let now_there = places(&st, many);
        let came = then.iter().zip(&now_there).enumerate().filter(|(n, (b, a))| !done_with(*n) && !needs(b) && needs(a)).count() as u64;
        let left = st.outdated_triage_targets(TRIAGE_VERSION, TriageCatchupScope::Everything, &std::collections::BTreeSet::new(), LocalClock::now().now_ms, 1).expect("outdated").len();
        assert_eq!(said.as_ref().map_or((0, 0), |s| (s.came, s.left)), (came, 0), "the line would be wrong");
        assert!(said.as_ref().is_none_or(|s| !s.done || left == 0), "it says all are sorted, and {left} isn't: {said:?}");
        starts.push(said);
        if left == 0 {
            break;
        }
        assert!(starts.len() < 40, "it never ended");
    }
    let took = began.elapsed();

    let st = open(&profile);
    let at_last = revs(&st);
    for (n, (then, last)) in by_then.iter().zip(&at_last).enumerate() {
        assert!(last.is_some() || left_alone[n], "c{n} kept the old rules' place");
        assert!(then.is_none() || then == last, "c{n} was sorted twice");
    }
    let after = places(&st, many);
    let count = |f: &dyn Fn(&Option<Place>, &Option<Place>) -> bool| before.iter().zip(&after).enumerate().filter(|(n, (b, a))| !done_with(*n) && f(b, a)).count();
    let (came, left) = (count(&|b, a| !needs(b) && needs(a)), count(&|b, a| needs(b) && !needs(a)));
    assert!(came > 0);
    // Older mail only comes closer: none of it leaves Needs you, and none leaves Home.
    let home = |p: &Option<Place>| p.is_some_and(|(b, _)| b == SidebarBucket::Home);
    let at = |p: &Option<Place>, s| p.is_some_and(|(_, at)| at == Some(s));
    assert_eq!((left, count(&|b, a| home(b) && !home(a)), count(&|b, a| at(b, HomeSection::NewPeople) && at(a, HomeSection::Updates))), (0, 0, 0), "mail was taken away from where the person saw it");
    assert_eq!(in_inbox(&st), inbox_before, "mail came back into the inbox, left it, or was marked");
    assert_eq!(done_in_a_tab(&st), 0, "mail the person is done with is in a tab again");
    // What the person chose is as it was.
    for (n, bucket, section, _) in chosen {
        let want = (bucket.unwrap_or(SidebarBucket::Home), section);
        assert_eq!((before[n], after[n]), (Some(want), Some(want)), "c{n}");
    }
    assert!(needs(&before[42]) && needs(&after[42]), "a sender the person called important: {:?} {:?}", before[42], after[42]);

    // And nobody was told anything.
    assert_eq!(st.pending_changes("personal").expect("queue"), 0, "a change waits to be sent to the mail server");
    assert!(st.outgoing_list("personal").expect("outgoing").is_empty());
    let changes = server.changes();
    assert!(changes.is_empty(), "the mail server was asked to change something: {changes:?}");
    assert_eq!(provider_asked.load(Ordering::SeqCst), 0, "an AI provider was sent mail");
    println!("{many} conversations sorted again in {:.0} s: {first} before the kill, then {} starts, {came} came into Needs you. {starts:?}. The mail server heard {}; the AI provider nothing.", took.as_secs_f64(), starts.len(), server.said());
    drop(st);

    // The same mailbox, once the person does mark one as read: a change waits for the server, so this
    // test could have told.
    let mut e = start(&profile);
    let mut said = vec![];
    for _ in 0..20 {
        let mut query = inbox_api::ViewQuery::new(inbox_api::PresetId::Column);
        query.route.all = true;
        let Answer::View(page) = ask(&mut e, Command::View(query)) else { panic!("expected View") };
        let key = page.rows.iter().find_map(|r| if let inbox_api::Row::Thread(t) = r { Some(t.key.clone()) } else { None }).expect("a row");
        let id = e.submit(Command::SubmitMail { key, scope: "@inboxes".into(), revision: page.revision, action: MailAction::Read(true), seen: vec![] }).expect("submit");
        let until = Instant::now() + Duration::from_secs(20);
        let answer = loop {
            assert!(Instant::now() < until, "no answer");
            match e.try_event() {
                Some(Event::Reply { id: rid, result }) if rid == id => break result,
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        };
        // Stale: the list moved on between being read and this.
        if matches!(answer, Ok(Answer::Action(_))) {
            break;
        }
        said.push(format!("{answer:?}"));
    }
    drop(e);
    let st = open(&profile);
    assert!(st.pending_changes("personal").expect("queue") > 0 || !server.changes().is_empty(), "this test can't tell whether anything is sent: {said:?}");
    assert_ne!(in_inbox(&st), inbox_before, "this test can't tell whether a mail is marked");
    println!("One mail marked as read on purpose: {} change waits for the server, and the inbox differs.", st.pending_changes("personal").expect("queue"));
}
