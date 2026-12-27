//! The engine against a mail server that misbehaves (tests/mailserver/chaos.py, which
//! needs Python 3.10 or later; without one these tests say so and pass).
//!
//! `random_changes_and_failures_end_in_step` makes random changes from the app and from "another
//! device" while connections drop, answers are lost and the app is restarted, then lets the
//! server behave and compares the two mailboxes message by message. Its seed is printed; play one
//! again, or run for longer, with:
//!
//!   HOSTILE_SEED=123 HOSTILE_ROUNDS=400 cargo test -p inbox-engine --test hostile random -- --nocapture

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command as Program, Stdio},
    time::{Duration, Instant},
};

use inbox_api::{AccountInput, Answer, BackfillState, Command, ComposeMode, DraftFields, Event, Fault, ImapInput, Key, LocalClock, MailAction, NetworkPath, SmtpServer, SyncState, Tls, Trouble};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::Store;
use serde_json::{Value, json};
use zeroize::Zeroizing;

const USER: &str = "bea@mail.test";

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        // Counted: a Mac's clock tells whole microseconds, and two tests that began in the same one
        // shared a mailbox and a server's certificate.
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("aplos-hostile-{name}-{}-{stamp}-{n}", std::process::id()));
        std::fs::create_dir(&dir).expect("a folder of its own");
        Self(dir)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    child: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
    ports: Value,
    /// Where its error output goes, for the test that finds it gone.
    said: PathBuf,
}
/// Why the mail server ended: its last words, in the failure itself.
fn last_words(said: &Path) -> String {
    let all = std::fs::read(said).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let lines: Vec<&str> = all.lines().collect();
    format!("the mail server said:\n{}", lines[lines.len().saturating_sub(25)..].join("\n"))
}
impl Server {
    /// None: no Python here.
    fn start(folder: &Folder, seed: u64, caps: Option<&str>) -> Option<Self> {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mailserver/chaos.py");
        for python in ["python3", "python"] {
            let recent = Program::new(python).args(["-c", "import sys; sys.exit(sys.version_info < (3, 10))"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            if !recent.is_ok_and(|s| s.success()) {
                continue;
            }
            let mut c = Program::new(python);
            c.arg("-B").arg(&script).args(["--seed", &seed.to_string(), "--state"]).arg(folder.0.join("server"));
            if let Some(caps) = caps {
                c.arg(format!("--caps={caps}"));
            }
            let said = folder.0.join("server-said.log");
            let errors = std::fs::File::create(&said).expect("the server's log");
            let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(errors).spawn().expect("chaos.py");
            let to = child.stdin.take();
            let mut from = BufReader::new(child.stdout.take().expect("stdout"));
            let mut line = String::new();
            if !from.read_line(&mut line).is_ok_and(|n| n > 0) {
                let _ended = child.wait();
                panic!("chaos.py ended before it began; {}", last_words(&said));
            }
            return Some(Self { child, to, from, ports: serde_json::from_str(&line).expect("the server's ports"), said });
        }
        eprintln!("SKIPPED: the hostile mail server needs Python 3.10 or later");
        None
    }
    fn ask(&mut self, command: Value) -> Value {
        let sent = writeln!(self.to.as_mut().expect("stdin"), "{command}");
        let mut line = String::new();
        if sent.is_err() || !self.from.read_line(&mut line).is_ok_and(|n| n > 0) {
            panic!("no answer to {command}; {}", last_words(&self.said));
        }
        let answer: Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!(answer["ok"], json!(true), "{command}: {answer}");
        answer
    }
    /// How many of a command it has had, and how often it made this trouble.
    fn count(&mut self, command: &str) -> u64 {
        self.ask(json!({"do": "stats"}))["stats"]["commands"][command].as_u64().unwrap_or(0)
    }
    fn made(&mut self, trouble: &str) -> u64 {
        self.ask(json!({"do": "stats"}))["faults"][trouble].as_u64().unwrap_or(0)
    }
    /// How often SMTP accepted the message.
    fn sent(&mut self, mid: &str) -> usize {
        self.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").iter().filter(|s| s["message_id"].as_str().is_some_and(|m| m.trim_matches(['<', '>']) == mid)).count()
    }
    fn others(&mut self, n: u64) {
        self.ask(json!({"do": "others", "user": USER, "n": n}));
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        drop(self.to.take());
        let _killed = self.child.kill();
        let _ended = self.child.wait();
    }
}

/// A message as both sides have it: folder, UIDVALIDITY, UID, seen, flagged.
type Row = (String, u32, u32, bool, bool);

struct App {
    engine: Option<Engine>,
    profile: PathBuf,
    account: String,
    poll: Duration,
    /// The person's other computers.
    peers: Option<std::sync::Arc<dyn inbox_engine::mesh::Peers>>,
}
impl App {
    fn added(folder: &Folder, server: &Server, poll: Duration) -> Self {
        Self::add(folder, server, poll, false)
    }
    fn add(folder: &Folder, server: &Server, poll: Duration, sends: bool) -> Self {
        let mut app = Self { engine: None, profile: folder.0.join("profile"), account: String::new(), poll, peers: None };
        app.start();
        app.join(server, sends);
        app
    }
    /// Its one account: this server's.
    fn join(&mut self, server: &Server, sends: bool) {
        let port = |name: &str| u16::try_from(server.ports[name].as_u64().expect("port")).expect("port");
        self.ask(Command::Add(AccountInput::Imap(ImapInput {
            name: "bea".into(),
            host: "127.0.0.1".into(),
            user: USER.into(),
            port: port("imap_tls"),
            tls: Tls::Implicit,
            password: Zeroizing::new("app-pass-1234".into()),
            test_ca: Some(server.ports["cert"].as_str().expect("cert").into()),
            fixture_secret_file: true,
            smtp: sends.then(|| SmtpServer { host: "127.0.0.1".into(), port: port("smtp_tls"), tls: Tls::Implicit, chosen: true }),
            receive_only: !sends,
        })))
        .expect("added");
        let Ok(Answer::Directory(d)) = self.ask(Command::Directory) else { panic!("no directory") };
        self.account = d.accounts.first().expect("the account").info.id.clone();
    }
    fn start(&mut self) {
        let mut options = Options::new(&self.profile);
        options.fixture = true;
        options.demo = false;
        options.poll_interval = self.poll;
        options.network_path = NetworkPath::Unmetered;
        options.peers.clone_from(&self.peers);
        let mut engine = Engine::start(options, || {}).expect("start");
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < until, "the engine didn't start");
            match engine.try_event() {
                Some(Event::Ready) => break,
                Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
        self.engine = Some(engine);
    }
    fn restart(&mut self) {
        self.engine.take().expect("running").join();
        self.start();
    }
    fn ask(&mut self, command: Command) -> Result<Answer, Fault> {
        let engine = self.engine.as_mut().expect("running");
        let id = engine.submit(command)?;
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(Instant::now() < until, "no answer");
            match engine.try_event() {
                Some(Event::Reply { id: got, result }) if got == id => return result,
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }
    /// A message written and sent, as the app does it: its number here.
    fn send(&mut self, subject: &str) -> i64 {
        let begin = Command::BeginDraft { from: None, account: self.account.clone(), mode: ComposeMode::New, parent: None, id: None, went: false };
        let Ok(Answer::Draft(d)) = self.ask(begin) else { panic!("no draft") };
        let fields = DraftFields { to: vec!["cid@mail.test".into()], cc: vec![], bcc: vec![], subject: subject.into(), body: "Hello".into() };
        let Ok(Answer::Draft(d)) = self.ask(Command::SaveDraft { from: None, id: d.id, revision: d.revision, fields }) else { panic!("not saved") };
        match self.ask(Command::SendDraft { id: d.id, revision: d.revision }) {
            Ok(Answer::Submission(o)) => o.id,
            other => panic!("not sent: {other:?}"),
        }
    }
    /// Its state and its Message-ID.
    fn sending(&mut self, op: i64) -> (String, String) {
        match self.ask(Command::Outgoing(op)) {
            Ok(Answer::Submission(o)) => (o.state.clone(), o.mid.trim_matches(['<', '>']).to_owned()),
            other => panic!("outgoing: {other:?}"),
        }
    }
    fn state(&mut self) -> (SyncState, Option<Trouble>, u64) {
        let Ok(Answer::Directory(d)) = self.ask(Command::Directory) else { panic!("no directory") };
        let a = d.accounts.iter().find(|a| a.info.id == self.account).expect("the account");
        (a.sync.clone(), a.trouble, d.revision)
    }
    fn store(&self) -> Store {
        Store::open(&self.profile, false).expect("the local mailbox")
    }
    fn rows(&self) -> BTreeSet<Row> {
        self.store()
            .known(&self.account)
            .expect("known")
            .into_iter()
            .map(|(place, entry, unread, starred, _)| {
                let mut end = entry.rsplit(':');
                let uid = end.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let validity = end.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                (folder_name(&place), validity, uid, !unread, starred)
            })
            .collect()
    }
    /// Until the local mailbox is the server's and nothing waits to be sent to it.
    fn in_step(&mut self, server: &mut Server, limit: Duration, what: &str) {
        let until = Instant::now() + limit;
        // What it was doing meanwhile, each once: a run that never ends well should say why.
        let mut seen = Vec::<String>::new();
        loop {
            let dump = server.ask(json!({"do": "dump", "user": USER}));
            let (there, here) = (server_rows(&dump), self.rows());
            let waiting = self.store().pending_changes(&self.account).expect("pending");
            let (state, trouble, _) = self.state();
            let doing = match &state { SyncState::Syncing { .. } => "Syncing".to_owned(), s => format!("{s:?} {:?}", trouble.map(|t| (t.kind, t.reason))) };
            if seen.last() != Some(&doing) && seen.len() < 40 {
                seen.push(doing);
            }
            if there == here && waiting == 0 && trouble.is_none() && state == SyncState::Idle {
                return;
            }
            if Instant::now() >= until {
                let show = |a: &BTreeSet<Row>, b: &BTreeSet<Row>| a.difference(b).take(12).map(|r| format!("{r:?}")).collect::<Vec<_>>().join("\n    ");
                panic!(
                    "{what}: not in step after {limit:?}: {state:?} {trouble:?}, {waiting} changes waiting, {} there, {} here\n  only on the server:\n    {}\n  only here:\n    {}\n  {}\n  meanwhile: {}",
                    there.len(), here.len(), show(&there, &here), show(&here, &there), server.ask(json!({"do": "stats"}))["faults"], seen.join(" > "),
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
fn folder_name(place: &str) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    let name = place.rsplit(':').next().unwrap_or_default();
    URL_SAFE_NO_PAD.decode(name).ok().and_then(|v| String::from_utf8(v).ok()).unwrap_or_else(|| place.to_owned())
}
fn server_rows(dump: &Value) -> BTreeSet<Row> {
    let folders: BTreeMap<String, Value> = serde_json::from_value(dump["folders"].clone()).expect("folders");
    folders
        .into_iter()
        .flat_map(|(name, f)| {
            let validity = f["validity"].as_u64().expect("validity") as u32;
            f["messages"].as_array().expect("messages").iter().map(|m| (name.clone(), validity, m[0].as_u64().expect("uid") as u32, m[1] == json!(true), m[2] == json!(true))).collect::<Vec<_>>()
        })
        .collect()
}

/// xorshift64*: the test's own dice, the same everywhere.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, below: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % below.max(1)
    }
}

fn random_run(seed: u64, rounds: usize, caps: Option<&str>) {
    eprintln!("HOSTILE_SEED={seed} HOSTILE_ROUNDS={rounds} caps={caps:?}");
    let folder = Folder::new("random");
    let Some(mut server) = Server::start(&folder, seed, caps) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 60}));
    let mut app = App::added(&folder, &server, Duration::from_millis(100));
    app.in_step(&mut server, Duration::from_secs(60), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut last_op = None;
    let mut done = (0, 0);
    let mut twice = String::new();
    for round in 0..rounds {
        let chance = |d: &mut Dice| if d.roll(3) == 0 { d.roll(12) as f64 / 100.0 } else { 0.0 };
        let faults = json!({
            "do": "chaos", "drop_before": chance(&mut dice), "drop_after": chance(&mut dice), "cut": chance(&mut dice),
            "stall": chance(&mut dice) / 4.0, "stall_ms": 300, "busy": chance(&mut dice), "bye": chance(&mut dice),
        });
        server.ask(faults);
        server.others(1 + dice.roll(8) as u64);
        done.0 += 1;
        for _ in 0..dice.roll(5) {
            let known = app.store().known(&app.account).expect("known");
            if known.is_empty() {
                break;
            }
            let (place, entry, ..) = known[dice.roll(known.len())].clone();
            let Some(conversation) = app.store().conversation_for(&app.account, &entry).expect("conversation") else { continue };
            let action = match dice.roll(8) {
                0 | 1 => MailAction::Read(dice.roll(2) == 0),
                2 => MailAction::Star(dice.roll(2) == 0),
                3 | 4 => MailAction::Archive,
                5 => MailAction::Trash,
                6 => {
                    let to = known[dice.roll(known.len())].0.clone();
                    MailAction::Move { collection: to }
                }
                _ => {
                    if let Some(op) = last_op.take() {
                        // A change made elsewhere meanwhile may rightly refuse it.
                        let _undone = app.ask(Command::UndoMail(op));
                    }
                    continue;
                }
            };
            let revision = app.state().2;
            // Refused where it doesn't apply (archiving what is archived) or the list moved on.
            if let Ok(Answer::Action(op)) = app.ask(Command::SubmitMail { key: Key::new(&app.account, conversation), scope: place, revision, action, seen: vec![] }) {
                last_op = Some(op);
                done.1 += 1;
            }
        }
        match dice.roll(30) {
            0 => app.restart(),
            1 => {
                app.ask(Command::NetworkChanged(NetworkPath::Offline)).expect("offline");
                server.others(5);
                std::thread::sleep(Duration::from_millis(100));
                app.ask(Command::NetworkChanged(NetworkPath::Unmetered)).expect("online");
            }
            _ => std::thread::sleep(Duration::from_millis(dice.roll(150) as u64)),
        }
        if round % 25 == 24 || round + 1 == rounds {
            server.ask(json!({"do": "calm"}));
            let _checked = app.ask(Command::CheckNow(None));
            app.in_step(&mut server, Duration::from_secs(60), &format!("seed {seed}, round {round}"));
            let dump = server.ask(json!({"do": "dump", "user": USER}));
            // (`cut_and_changed`: twice for the one reason that is known. chaos.py, class Cut.)
            assert_eq!((&dump["lost"], &dump["doubled"]), (&json!([]), &json!([])), "seed {seed}, round {round}: mail lost or doubled on the server (known and allowed: {}, {})", dump["cut_and_changed"], dump["cuts"]);
            let there = dump["cut_and_changed"].as_array().map_or(0, Vec::len);
            twice = format!("moves cut off and not finished: {}, with a change there before the next look: {}, emails there twice for that: {there}", dump["cuts"][0], dump["cuts"][1]);
        }
    }
    eprintln!("in step after {} rounds and {} changes made here; {twice}; faults: {}", done.0, done.1, server.ask(json!({"do": "stats"}))["faults"]);
}
fn seed() -> u64 {
    std::env::var("HOSTILE_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or_else(|| u64::from(std::process::id()) ^ (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_secs()) % 100_000))
}
fn rounds() -> usize {
    std::env::var("HOSTILE_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(50)
}

#[test]
fn random_changes_and_failures_end_in_step() {
    random_run(seed(), rounds(), None);
}
/// CONDSTORE without QRESYNC: what was deleted is never named.
#[test]
fn random_changes_without_qresync_end_in_step() {
    random_run(seed(), rounds(), Some("-QRESYNC"));
}
/// Neither, and no MOVE: every round reads the folders' flags.
#[test]
fn random_changes_on_a_plain_server_end_in_step() {
    random_run(seed(), rounds(), Some("-QRESYNC,-CONDSTORE,-MOVE,-ENABLE"));
}

/// Periodic head checks during a deep sync round must wait a full interval after each check
/// finishes rather than re-firing back-to-back and starving backfill behind `link.busy`.
#[test]
fn deep_sync_is_not_starved_by_periodic_head_checks() {
    let folder = Folder::new("deep-head-starve");
    let Some(mut server) = Server::start(&folder, 1, Some("-QRESYNC,-IDLE")) else { return };
    for i in 0..100 {
        server.ask(json!({"do": "put", "user": USER, "in": "Archive", "raw": format!(
            "From: Arch <a@mail.test>\r\nTo: {USER}\r\nSubject: Arch {i}\r\nMessage-ID: <arch-{i}@mail.test>\r\nDate: {{now}}\r\n\r\nBody {i}\r\n"
        )}));
    }
    let mut app = App::added(&folder, &server, Duration::from_millis(100));
    app.in_step(&mut server, Duration::from_secs(30), "initial sync");
    server.ask(json!({"do": "folder", "user": USER, "validity": "Archive"}));
    let _ = app.ask(Command::SyncPages { account: app.account.clone(), max_pages: 2 });
    let _ = server.ask(json!({"do": "order"}));
    server.ask(json!({"do": "chaos", "slow_ms": 50}));
    let started = Instant::now();
    let _checked = app.ask(Command::CheckNow(None));
    app.in_step(&mut server, Duration::from_secs(60), "deep backfill with slow head checks");
    let elapsed = started.elapsed();
    let order = server.ask(json!({"do": "order"}));
    let cmds = order["order"].as_array().expect("order");
    let inbox_examines = cmds
        .iter()
        .filter(|e| e.as_str().is_some_and(|s| s.ends_with(": EXAMINE INBOX")))
        .count() as u64;
    let inbox_body_fetches = cmds
        .iter()
        .filter(|e| {
            e.as_str()
                .is_some_and(|s| s.starts_with("INBOX: UID FETCH ") && s.contains("BODY.PEEK["))
        })
        .count() as u64;
    // Exclude INBOX body-prefetch EXAMINEs (which issue UID FETCH BODY.PEEK[...]); the remainder
    // are the sync round's own EXAMINE and periodic head checks. With a 2 s interval measured from
    // completion, head checks stay bounded instead of spinning back-to-back every ~150 ms.
    let head_examines = inbox_examines.saturating_sub(inbox_body_fetches);
    let max_examines = (elapsed.as_secs() / 2) + 4;
    assert!(
        head_examines <= max_examines,
        "periodic head checks spun during deep sync: {head_examines} non-prefetch EXAMINE INBOX commands in {elapsed:?} (limit {max_examines})"
    );
}

/// One message gone and one come between two looks: the count is the same and the mail isn't.
#[test]
fn a_message_that_takes_a_deleted_ones_place_is_fetched() {
    let folder = Folder::new("swap");
    let Some(mut server) = Server::start(&folder, 1, Some("-QRESYNC,-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 5}));
    let mut app = App::added(&folder, &server, Duration::from_secs(600));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "swap", "user": USER}));
    app.ask(Command::Sync(app.account.clone())).expect("a round");
    app.in_step(&mut server, Duration::from_secs(20), "one deleted, one new");
}

/// A login code is read once its whole email is here (`words_are_here`), so all of a new one is fetched
/// with nobody opening it: also on a network where nothing is read ahead.
#[test]
fn a_new_emails_text_comes_though_nobody_opens_it() {
    let folder = Folder::new("text");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 5}));
    let mut app = App::added(&folder, &server, Duration::from_millis(500));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::NetworkChanged(NetworkPath::Metered)).expect("the network");
    let entries = |app: &App| app.store().known(&app.account).expect("known").into_iter().map(|(_, entry, ..)| entry).collect::<BTreeSet<_>>();
    let before = entries(&app);
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    let (mut began, mut new) = (Instant::now(), None);
    loop {
        if new.is_none() {
            new = entries(&app).difference(&before).next().cloned();
            began = if new.is_some() { Instant::now() } else { began };
        }
        if new.as_ref().is_some_and(|e| app.store().words_are_here(&app.account, e).expect("its parts")) {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(20), "{}", if new.is_some() { "its text never came" } else { "the email never came" });
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("its text came {:?} after its row", began.elapsed());
}

/// A folder this account may not open (shared by a colleague, a leftover) is that folder's
/// trouble: the inbox stays in step, listens for new mail and announces it.
#[test]
fn a_folder_that_cannot_be_opened_holds_nothing_else_back() {
    let folder = Folder::new("refused");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "folder", "user": USER, "make": "Shared"}));
    server.ask(json!({"do": "quirk", "refuse": ["Shared"]}));
    let mut app = App::added(&folder, &server, Duration::from_secs(30));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    assert!(server.made("refused folder") > 0, "the folder was tried");
    // New mail comes by IDLE, well before the next poll.
    let until = Instant::now() + Duration::from_secs(10);
    while server.count("IDLE") == 0 {
        assert!(Instant::now() < until, "nothing listens for new mail");
        std::thread::sleep(Duration::from_millis(20));
    }
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    app.in_step(&mut server, Duration::from_secs(20), "new mail while a folder is refused");
    let (arrivals, _) = app.store().arrivals(0, 10).expect("arrivals");
    assert_eq!(arrivals.len(), 1, "new mail is announced");
    // And it is done: not in its first download for good, nor going round for the closed folder.
    let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
    let whole = d.accounts.iter().find(|a| a.info.id == app.account).map(|a| a.backfill);
    assert_eq!(whole, Some(BackfillState::Complete), "still downloading for a folder that can't be opened");
    // Each round asks for the closed folder once. (Not every EXAMINE: the previews of the inbox are
    // read by it too, and on a busy machine still are.) One round may be an ordinary check.
    let rounds = server.made("refused folder");
    std::thread::sleep(Duration::from_secs(8));
    let more = server.made("refused folder") - rounds;
    assert!(more <= 1, "it keeps going round while a folder is refused: {more} rounds in 8 seconds");
}

/// A folder that can't be opened isn't updated, and the places say so of that folder alone, once
/// it has been refused twice; opened again, they say no more.
#[test]
fn a_folder_that_cannot_be_opened_is_told_apart() {
    let folder = Folder::new("refused-told");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "folder", "user": USER, "make": "Shared"}));
    let mut app = App::added(&folder, &server, Duration::from_millis(300));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    let refused = |app: &mut App| {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        d.boxes.iter().filter(|b| b.refused).map(|b| b.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(refused(&mut app), Vec::<String>::new());
    for (quirk, told) in [(json!(["Shared"]), vec!["Shared".to_owned()]), (json!([]), vec![])] {
        server.ask(json!({"do": "quirk", "refuse": quirk}));
        let until = Instant::now() + Duration::from_secs(20);
        while refused(&mut app) != told {
            assert!(Instant::now() < until, "refusing {quirk}: {:?}", refused(&mut app));
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A non-Inbox folder whose SEARCH/FETCH fails (not just EXAMINE refused) must keep its saved
/// checkpoint, mark the round incomplete, back off with growing pauses instead of hammering on
/// every round, and surface that folder as not updating until a retry succeeds.
#[test]
fn non_inbox_folder_error_is_incomplete_named_and_backs_off() {
    let folder = Folder::new("deferred-folder");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "folder", "user": USER, "make": "Receipts"}));
    server.ask(json!({"do": "put", "user": USER, "in": "Receipts", "raw":
        "From: Shop <shop@mail.test>\r\nTo: bea@mail.test\r\nSubject: Receipt 1\r\nMessage-ID: <rcpt-1@mail.test>\r\nDate: {now}\r\n\r\nFirst receipt\r\n"
    }));
    let mut app = App::added(&folder, &server, Duration::from_millis(800));
    app.in_step(&mut server, Duration::from_secs(30), "initial sync");

    let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
    let receipts_id = d.boxes.iter().find(|b| b.name == "Receipts").expect("Receipts box").id.clone();
    let cp_before = app.store().progress(&app.account, &receipts_id).expect("progress before");
    assert!(cp_before.checkpoint.as_deref().is_some_and(|c| c.contains(':')), "expected valid checkpoint: {cp_before:?}");

    // Deliver a 2nd message in Receipts and deny UID SEARCH UID 2: so only Receipts hits
    // PageEnd::Deferred with serverRefused (while INBOX and snippet fetches stay unaffected).
    server.ask(json!({"do": "put", "user": USER, "in": "Receipts", "raw":
        "From: Shop <shop@mail.test>\r\nTo: bea@mail.test\r\nSubject: Receipt 2\r\nMessage-ID: <rcpt-2@mail.test>\r\nDate: {now}\r\n\r\nSecond receipt\r\n"
    }));
    server.ask(json!({"do": "deny", "asked": "UID SEARCH UID 2:"}));

    // Round 1 fails Receipts: round must NOT report complete, and checkpoint must be preserved.
    let Ok(Answer::Synced(d1)) = app.ask(Command::Sync(app.account.clone())) else { panic!("sync 1") };
    assert!(!d1.complete, "round with a failed non-Inbox folder must not claim complete");
    let cp_after = app.store().progress(&app.account, &receipts_id).expect("progress after");
    assert_eq!(cp_after.checkpoint, cp_before.checkpoint, "Deferred must not overwrite saved checkpoint");
    assert_eq!(cp_after.continuation.as_deref(), Some("retry"));
    assert_eq!(server.made("denied"), 1, "expected Receipts command to be denied once");

    // Let the engine's own background rounds run: after the 800ms pause, fail #2 surfaces
    // Receipts as not updating (and its pause doubles to 1.6s, so the next 800ms round skips it).
    let refused_names = |app: &mut App| {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        d.boxes.iter().filter(|b| b.refused).map(|b| b.name.clone()).collect::<Vec<_>>()
    };
    let until = Instant::now() + Duration::from_secs(12);
    while refused_names(&mut app) != vec!["Receipts".to_owned()] {
        assert!(Instant::now() < until, "Receipts was never surfaced as not updating: {:?}", refused_names(&mut app));
        std::thread::sleep(Duration::from_millis(40));
    }
    let denied_2 = server.made("denied");
    assert_eq!(denied_2, 2, "expected exactly 2 denied attempts before surfacing");
    // Wait longer than one 800ms poll round (1.0s), shorter than the 1.6s doubled pause:
    // background polling must skip Receipts during its growing pause.
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(server.made("denied"), denied_2, "folder should wait in its doubled pause instead of retrying every round");

    // Now clear the server fault and press Try again (`Command::Sync`), which must clear the
    // pause and recover Receipts immediately from its preserved checkpoint.
    server.ask(json!({"do": "deny", "asked": null}));
    let Ok(Answer::Synced(d3)) = app.ask(Command::Sync(app.account.clone())) else { panic!("sync 3") };
    assert!(d3.complete, "Command::Sync (Try again) must clear folder backoff and complete once recovered");
    assert_eq!(refused_names(&mut app), Vec::<String>::new());
    app.in_step(&mut server, Duration::from_secs(15), "Receipts recovered with Receipt 2");
}

/// Pressing Try again (`Command::Sync`) or Check now (`Command::CheckNow`) while a background
/// round is already under way and has already skipped a deferred folder must run one follow-up
/// round immediately instead of waiting for the next poll / backoff.
#[test]
fn try_again_mid_round_after_skipped_folder_runs_a_follow_up_round() {
    let folder = Folder::new("deferred-mid-round");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "folder", "user": USER, "make": "Receipts"}));
    server.ask(json!({"do": "folder", "user": USER, "make": "Zebra"}));
    server.ask(json!({"do": "put", "user": USER, "in": "Receipts", "raw":
        "From: Shop <shop@mail.test>\r\nTo: bea@mail.test\r\nSubject: Receipt 1\r\nMessage-ID: <mr-rcpt-1@mail.test>\r\nDate: {now}\r\n\r\nFirst receipt\r\n"
    }));
    server.ask(json!({"do": "put", "user": USER, "in": "Zebra", "raw":
        "From: Zoo <zoo@mail.test>\r\nTo: bea@mail.test\r\nSubject: Zebra 1\r\nMessage-ID: <mr-zebra-1@mail.test>\r\nDate: {now}\r\n\r\nFirst zebra\r\n"
    }));
    server.ask(json!({"do": "put", "user": USER, "in": "Zebra", "raw":
        "From: Zoo <zoo@mail.test>\r\nTo: bea@mail.test\r\nSubject: Zebra 2\r\nMessage-ID: <mr-zebra-2@mail.test>\r\nDate: {now}\r\n\r\nSecond zebra\r\n"
    }));
    let mut app = App::added(&folder, &server, Duration::from_secs(1));
    app.in_step(&mut server, Duration::from_secs(30), "initial sync");

    let refused_names = |app: &mut App| {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        d.boxes.iter().filter(|b| b.refused).map(|b| b.name.clone()).collect::<Vec<_>>()
    };

    // Fail Receipts six times so its backoff pause reaches 32s (far past the 1s poll interval
    // even on a busy machine) and it is surfaced as not updating.
    server.ask(json!({"do": "put", "user": USER, "in": "Receipts", "raw":
        "From: Shop <shop@mail.test>\r\nTo: bea@mail.test\r\nSubject: Receipt 2\r\nMessage-ID: <mr-rcpt-2@mail.test>\r\nDate: {now}\r\n\r\nSecond receipt\r\n"
    }));
    server.ask(json!({"do": "deny", "asked": "UID SEARCH UID 2:"}));
    for n in 1..=6 {
        let Ok(Answer::Synced(d)) = app.ask(Command::Sync(app.account.clone())) else { panic!("fail {n}") };
        assert!(!d.complete, "fail {n} must be incomplete");
    }
    assert_eq!(server.made("denied"), 6);
    assert_eq!(refused_names(&mut app), vec!["Receipts".to_owned()]);

    // Put a 3rd message in Zebra (UID 3, alphabetically after Receipts so it neither matches
    // `UID SEARCH UID 2:` nor runs before Receipts) and hold Zebra's UID SEARCH so the next
    // automatic background round is guaranteed to skip Receipts first and then pause in Zebra.
    server.ask(json!({"do": "put", "user": USER, "in": "Zebra", "raw":
        "From: Zoo <zoo@mail.test>\r\nTo: bea@mail.test\r\nSubject: Zebra 3\r\nMessage-ID: <mr-zebra-3@mail.test>\r\nDate: {now}\r\n\r\nThird zebra\r\n"
    }));
    server.ask(json!({"do": "hold", "asked": r"^UID SEARCH", "in": "Zebra", "user": USER}));
    let until = Instant::now() + Duration::from_secs(30);
    while server.made("held") == 0 {
        assert!(Instant::now() < until, "background round never reached Zebra");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(server.made("denied"), 6, "in-flight round must have skipped paused Receipts");

    // Clear the server fault and press Try again while the round is still held in Zebra.
    server.ask(json!({"do": "deny", "asked": null}));
    let (sync_id, dir_id) = {
        let engine = app.engine.as_mut().expect("running");
        let sync_id = engine.submit(Command::Sync(app.account.clone())).expect("submit Sync");
        let dir_id = engine.submit(Command::Directory).expect("submit Directory barrier");
        (sync_id, dir_id)
    };
    // Wait for the Directory barrier so Worker has definitely handled Command::Sync before let_go.
    let until = Instant::now() + Duration::from_secs(30);
    let mut sync_reply = None;
    loop {
        assert!(Instant::now() < until, "Directory barrier timed out");
        match app.engine.as_mut().expect("running").try_event() {
            Some(Event::Reply { id, result }) if id == dir_id => {
                assert!(result.is_ok(), "Directory barrier failed: {result:?}");
                break;
            }
            Some(Event::Reply { id, result }) if id == sync_id => {
                sync_reply = Some(result);
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    assert!(sync_reply.is_none(), "Sync must still be waiting on the held round");

    server.ask(json!({"do": "let_go"}));
    let until = Instant::now() + Duration::from_secs(30);
    let answer = loop {
        assert!(Instant::now() < until, "Try again never answered after let_go");
        match app.engine.as_mut().expect("running").try_event() {
            Some(Event::Reply { id, result }) if id == sync_id => break result,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    };
    let Ok(Answer::Synced(d)) = answer else { panic!("Try again failed: {answer:?}") };
    assert!(d.complete, "Try again pressed mid-round after a skipped folder must run a follow-up round and complete");
    assert_eq!(refused_names(&mut app), Vec::<String>::new());
    app.in_step(&mut server, Duration::from_secs(30), "Receipts recovered after mid-round Try again");
}

/// The server says no to the inbox at first and opens the other folders. The account is not whole
/// for that, and says something is wrong; once the inbox opens, its mail is here and all is well.
#[test]
fn an_inbox_refused_at_first_is_waited_for() {
    let folder = Folder::new("refused-inbox");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 5}));
    server.ask(json!({"do": "quirk", "refuse": ["INBOX"]}));
    let mut app = App::added(&folder, &server, Duration::from_millis(300));
    let told = |app: &mut App| {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        let a = d.accounts.iter().find(|a| a.info.id == app.account).expect("the account");
        (a.backfill, a.trouble)
    };
    // Until every other folder has been read, and the inbox refused more than once.
    let dump = server.ask(json!({"do": "dump", "user": USER}));
    let others = server_rows(&dump).into_iter().filter(|r| r.0 != "INBOX").collect::<BTreeSet<_>>();
    assert!(!others.is_empty(), "the seed has mail elsewhere");
    let until = Instant::now() + Duration::from_secs(20);
    while app.rows() != others || server.made("refused folder") < 3 || told(&mut app).1.is_none() {
        assert_ne!(told(&mut app).0, BackfillState::Complete, "called whole without its inbox");
        assert!(Instant::now() < until, "{:?}, {} refused", told(&mut app), server.made("refused folder"));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_ne!(told(&mut app).0, BackfillState::Complete, "called whole without its inbox");
    server.ask(json!({"do": "quirk", "refuse": []}));
    app.in_step(&mut server, Duration::from_secs(30), "once the inbox opens");
    assert!(app.rows().iter().any(|r| r.0 == "INBOX"), "its mail is here");
    let (whole, trouble) = told(&mut app);
    assert_eq!((whole, trouble.is_none()), (BackfillState::Complete, true));
}

/// A read mark that is wrong here, whatever made it so, is put right by the check of the counts: on
/// a server that only tells what has changed nothing else finds it. What the person changes
/// meanwhile stays as they made it.
#[test]
fn a_wrong_mark_is_put_right_by_the_check() {
    let folder = Folder::new("marks");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    let mut app = App::added(&folder, &server, Duration::from_secs(600));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    for place in ["INBOX", "Archive"] {
        server.ask(json!({"do": "silent", "user": USER, "in": place}));
    }
    app.ask(Command::Sync(app.account.clone())).expect("a round");
    app.restart();
    app.ask(Command::Sync(app.account.clone())).expect("a round after a start");
    let wrong = |app: &App, server: &mut Server| {
        let there = server_rows(&server.ask(json!({"do": "dump", "user": USER})));
        there.symmetric_difference(&app.rows()).filter(|r| r.0 == "INBOX" || r.0 == "Archive").count() / 2
    };
    assert_eq!(wrong(&app, &mut server), 2, "no round finds them");
    // The oldest of the three just delivered gets a star as the check goes on.
    let mut inbox: Vec<_> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").collect();
    inbox.sort_by_key(|k| std::cmp::Reverse(k.1.rsplit(':').next().and_then(|n| n.parse::<u32>().ok())));
    let (place, entry) = (inbox[2].0.clone(), inbox[2].1.clone());
    let conversation = app.store().conversation_for(&app.account, &entry).expect("conversation").expect("a conversation");
    let Ok(Answer::StepChecked(check)) = app.ask(Command::CheckStep { account: app.account.clone() }) else { panic!("no check") };
    assert_eq!((check.in_step, check.differences.len()), (false, 2), "{check:?}");
    assert!(app.change(&conversation, &place, &MailAction::Star(true)), "a star");
    app.in_step(&mut server, Duration::from_secs(10), "after the check");
    assert!(app.store().known(&app.account).expect("known").iter().any(|k| k.1 == entry && k.3), "the star stays");
    let Ok(Answer::StepChecked(check)) = app.ask(Command::CheckStep { account: app.account.clone() }) else { panic!("no check") };
    assert!(check.in_step, "{check:?}");
}

/// Mail that comes after a round has read the inbox and before the app listens again is told by
/// nobody: the server only reports what happens while somebody listens. (Found by the performance
/// track: a second mail three seconds after the first came a quarter of a minute late.)
#[test]
fn mail_that_comes_before_anyone_listens_is_not_missed() {
    let folder = Folder::new("unheard");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    // No round comes by itself in this test's time.
    let mut app = App::added(&folder, &server, Duration::from_secs(600));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "chaos", "slow_ms": 150}));
    let asked = |server: &mut Server| server.ask(json!({"do": "stats"}))["signed_in"].as_array().expect("sign-ins").iter().map(|s| (s["until"].as_f64().unwrap_or(0.0), s["last"].as_str().unwrap_or("").to_owned())).collect::<Vec<_>>();
    // It listens: told of the first mail, it goes round the folders.
    let until = Instant::now() + Duration::from_secs(20);
    while !asked(&mut server).iter().any(|(_, last)| last.starts_with("IDLE")) {
        assert!(Instant::now() < until, "nobody listens");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(400));
    let before = asked(&mut server).iter().map(|s| s.0).fold(0.0, f64::max);
    server.ask(json!({"do": "deliver", "user": USER}));
    // Past the inbox, the second comes.
    while !asked(&mut server).iter().any(|(at, last)| *at > before && last.starts_with("EXAMINE") && !last.contains("INBOX")) {
        assert!(Instant::now() < until, "no round came for the first mail");
        std::thread::sleep(Duration::from_millis(5));
    }
    server.ask(json!({"do": "deliver", "user": USER}));
    app.in_step(&mut server, Duration::from_secs(10), "the second mail");
    // And once it is in, the app only listens.
    server.ask(json!({"do": "calm"}));
    let quiet = |server: &mut Server| server.ask(json!({"do": "stats"}))["signed_in"].as_array().expect("sign-ins").iter().map(|s| s["asked"].as_u64().unwrap_or(0)).sum::<u64>();
    // (On a busy computer the last round ends late: it has ten times two seconds to come to rest.)
    let asks = (0..10).map(|_| {
        let then = quiet(&mut server);
        std::thread::sleep(Duration::from_secs(2));
        quiet(&mut server) - then
    });
    let mut last = 0;
    assert!(asks.inspect(|n| last = *n).any(|n| n <= 5), "it goes on asking: {last} questions in two seconds");
}

/// A quick look at new mail that answers late doesn't bring an older read mark back. Its answer is
/// kept while another device turns the mark and a whole round takes that in; the round has gone on
/// from there, so what the late answer put back would stay wrong for good.
#[test]
fn a_look_that_answers_late_leaves_the_newer_read_mark() {
    for seen in [true, false] {
        let folder = Folder::new("late-look");
        let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
        let mut app = App::added(&folder, &server, Duration::from_secs(600));
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        // A look is made beside a round that is under way: here one that is past the inbox.
        server.ask(json!({"do": "chaos", "slow_ms": 250}));
        let round = app.engine.as_mut().expect("running").submit(Command::Sync(app.account.clone())).expect("a round");
        let until = Instant::now() + Duration::from_secs(20);
        while !server.ask(json!({"do": "stats"}))["signed_in"].as_array().expect("sign-ins").iter().any(|s| s["last"].as_str().is_some_and(|l| l.starts_with("EXAMINE") && l.contains("Archive"))) {
            assert!(Instant::now() < until, "round {round} never got past the inbox");
            std::thread::sleep(Duration::from_millis(5));
        }
        // (Only the look asks for new mail by its day, so only its answer is kept.)
        server.ask(json!({"do": "hold", "asked": r"^UID FETCH .*HEADER", "after": r"^UID SEARCH .*SINCE", "in": "INBOX", "user": USER}));
        server.ask(json!({"do": "deliver", "user": USER, "seen": seen}));
        app.ask(Command::CheckNow(None)).expect("a look");
        let until = Instant::now() + Duration::from_secs(20);
        while server.made("held") == 0 {
            assert!(Instant::now() < until, "nobody looked for the new mail");
            std::thread::sleep(Duration::from_millis(5));
        }
        server.ask(json!({"do": "calm"}));
        server.ask(json!({"do": "mark", "user": USER, "in": "INBOX", "seen": !seen}));
        while matches!(app.state().0, SyncState::Syncing { .. }) {
            std::thread::sleep(Duration::from_millis(5));
        }
        app.ask(Command::Sync(app.account.clone())).expect("the next round");
        app.in_step(&mut server, Duration::from_secs(10), "after the round, the look still waiting");
        server.ask(json!({"do": "let_go"}));
        std::thread::sleep(Duration::from_millis(700));
        // Neither another round nor a new start would find it.
        app.ask(Command::Sync(app.account.clone())).expect("another round");
        app.restart();
        app.ask(Command::Sync(app.account.clone())).expect("a round after the start");
        app.in_step(&mut server, Duration::from_secs(5), &format!("new mail {}, then turned", if seen { "read" } else { "unread" }));
    }
}

/// A LIST that leaves a folder out for once says nothing about the folder's mail.
#[test]
fn a_short_folder_list_takes_no_mail_away() {
    let folder = Folder::new("short");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    let mut app = App::added(&folder, &server, Duration::from_secs(600));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    let sent = app.rows().iter().filter(|r| r.0 == "Sent").count();
    assert!(sent > 0, "the seed has sent mail");
    server.ask(json!({"do": "quirk", "unlisted": ["Sent"], "one_list": 1}));
    app.ask(Command::Sync(app.account.clone())).expect("a round");
    assert!(server.made("short list") > 0, "the list was short");
    assert_eq!(app.rows().iter().filter(|r| r.0 == "Sent").count(), sent, "sent mail is still here");
    app.in_step(&mut server, Duration::from_secs(20), "after the short list");
    // Left out for good, and there all the same.
    server.ask(json!({"do": "quirk", "unlisted": ["Sent"]}));
    app.ask(Command::Sync(app.account.clone())).expect("a round");
    app.in_step(&mut server, Duration::from_secs(20), "while the folder stays unlisted");
}

/// Folder names no parser agrees on, and folders that are only names, don't keep an account out.
#[test]
fn odd_folder_names_do_not_keep_the_account_out() {
    let folder = Folder::new("names");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "folder", "user": USER, "make": "R&AOk-sum&AOk-s"}));
    server.ask(json!({"do": "folder", "user": USER, "make": "Odd \"quoted\" \\ name"}));
    server.ask(json!({"do": "quirk", "list_extra": ["* LIST () \"/\" \"Caf\u{e9}\"", "* LIST (\\NonExistent) \"/\" \"Gone\"", "* LIST (\\Noselect) \"/\" \"Parent\""]}));
    let mut app = App::added(&folder, &server, Duration::from_secs(30));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
}

/// A message the outgoing server puts off again and again waits by itself: mail still comes in,
/// and the message goes, once, when the server takes it.
#[test]
fn a_send_that_is_put_off_holds_up_no_mail() {
    let folder = Folder::new("putoff");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(500), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "reject": "451 4.3.0 Try again later"}));
    let op = app.send("Put off");
    // The undo time (10 s) runs out and the server says "later" at least twice.
    let until = Instant::now() + Duration::from_secs(60);
    while server.count("DATA") < 2 {
        assert!(Instant::now() < until, "it was never tried twice: {:?}", app.sending(op));
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = app.rows().len();
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    let until = Instant::now() + Duration::from_secs(10);
    while app.rows().len() < before + 3 {
        assert!(Instant::now() < until, "new mail waits behind the send: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    let (state, mid) = app.sending(op);
    assert_ne!(state, "accepted");
    assert_eq!(server.sent(&mid), 0);
    server.ask(json!({"do": "smtp", "reject": null}));
    let until = Instant::now() + Duration::from_secs(60);
    while app.sending(op).0 != "accepted" {
        assert!(Instant::now() < until, "it never went: {:?} {:?}", app.sending(op), app.state());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(server.sent(&mid), 1);
}

/// An account removed while an email of it is on its way out takes that along: the older mail of an
/// account added afterwards still comes in, all of it. (It gives way to a send for as long as there is
/// one, and waited for this one until the next start.)
#[test]
fn an_account_removed_in_the_middle_of_a_send_holds_up_no_other() {
    let (folder, second) = (Folder::new("removed"), Folder::new("removed-other"));
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let Some(mut other) = Server::start(&second, 2, None) else { return };
    other.ask(json!({"do": "deliver", "user": USER, "n": 600}));
    let mut app = App::add(&folder, &server, Duration::from_millis(500), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    // Hold SMTP MAIL FROM so the send stays in `submitting` deterministically until the account
    // is removed, rather than racing a fixed delay against a slow poll.
    server.ask(json!({"do": "hold", "asked": "^MAIL", "in": "smtp"}));
    let op = app.send("On its way");
    let until = Instant::now() + Duration::from_secs(60);
    while server.made("held") == 0 || app.sending(op).0 != "submitting" {
        assert!(Instant::now() < until, "it never went out: held={}, {:?}", server.made("held"), app.sending(op));
        std::thread::sleep(Duration::from_millis(20));
    }
    let removed = app.ask(Command::Remove(app.account.clone()));
    assert!(matches!(removed, Ok(Answer::Removed)), "{removed:?}");
    app.join(&other, false);
    app.in_step(&mut other, Duration::from_secs(120), "the older mail of the other account");
    server.ask(json!({"do": "let_go"}));
}

/// The store is found damaged and repaired while an email is on its way out, of which nothing has left:
/// it waits again and goes, once, and nobody is asked whether it went. In a process of its own, since
/// damage is noted for the whole process.
#[test]
fn a_repair_in_the_middle_of_a_send_leaves_it_waiting() {
    const OWN: &str = "HOSTILE_REPAIR";
    if std::env::var_os(OWN).is_none() {
        let own = Program::new(std::env::current_exe().expect("this program"))
            .args(["a_repair_in_the_middle_of_a_send_leaves_it_waiting", "--exact", "--nocapture"])
            .env(OWN, "1")
            .output()
            .expect("a process of its own");
        assert!(own.status.success(), "{}{}", String::from_utf8_lossy(&own.stdout), String::from_utf8_lossy(&own.stderr));
        return;
    }
    let folder = Folder::new("repaired");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(500), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    let op = app.send("On its way");
    server.ask(json!({"do": "chaos", "slow_ms": 3000}));
    let until = Instant::now() + Duration::from_secs(60);
    while app.sending(op).0 != "submitting" {
        assert!(Instant::now() < until, "it never went out: {:?}", app.sending(op));
        std::thread::sleep(Duration::from_millis(20));
    }
    inbox_api::state::note_damage();
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        if d.repaired.is_some() && !d.repairing {
            break;
        }
        assert!(Instant::now() < until, "never repaired");
        // (Asked of the engine's worker, which repairs on its next turn: a directory is read beside it.)
        let _state = app.sending(op);
        std::thread::sleep(Duration::from_millis(20));
    }
    server.ask(json!({"do": "calm"}));
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let (state, mid) = app.sending(op);
        assert!(!matches!(state.as_str(), "uncertain" | "unconfirmed"), "asked about: {state}");
        if state == "accepted" {
            assert_eq!(server.sent(&mid), 1);
            break;
        }
        assert!(Instant::now() < until, "it never went: {state}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Over a connection that drops, before the message is taken or after, nothing goes twice, what
/// the app calls sent was sent, and what it can't know it says ("unconfirmed").
#[test]
fn nothing_is_sent_twice_over_a_bad_connection() {
    let seed = seed();
    eprintln!("HOSTILE_SEED={seed}");
    let folder = Folder::new("sends");
    let Some(mut server) = Server::start(&folder, seed, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(200), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "chaos", "smtp_drop_before": 0.06, "smtp_drop_after": 0.06}));
    let ops: Vec<i64> = (0..12).map(|n| app.send(&format!("Message {n}"))).collect();
    let until = Instant::now() + Duration::from_secs(180);
    loop {
        let states: Vec<(String, String)> = ops.iter().map(|op| app.sending(*op)).collect();
        for (state, mid) in &states {
            let times = server.sent(mid);
            assert!(times <= 1, "seed {seed}: sent {times} times ({state})");
            assert!(state != "accepted" || times == 1, "seed {seed}: called sent, and it wasn't");
        }
        if states.iter().all(|(s, _)| s == "accepted" || s == "unconfirmed") {
            eprintln!("{} sent, {} for the person to look at", states.iter().filter(|s| s.0 == "accepted").count(), states.iter().filter(|s| s.0 == "unconfirmed").count());
            return;
        }
        assert!(Instant::now() < until, "seed {seed}: still going: {states:?} {:?}", app.state());
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// A draft begun in another program, with a file, and opened here without a network: the file stands
/// on it as missing, the draft isn't sent without it, and it is fetched once the network is back. (It
/// was left out without a word, the message went without it, and the copy that had it was removed.)
#[test]
fn a_draft_opened_without_a_network_keeps_its_files() {
    let folder = Folder::new("draft-files");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let raw = "From: Bea <bea@mail.test>\r\nTo: Cid <cid@mail.test>\r\nSubject: The lease\r\nMessage-ID: <lease@mail.test>\r\nDate: Wed, 23 Dec 2026 12:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b1\r\n\r\n--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHere it is.\r\n--b1\r\nContent-Type: application/pdf; name=\"lease.pdf\"\r\nContent-Disposition: attachment; filename=\"lease.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b1--\r\n";
    server.ask(json!({"do": "put", "user": USER, "in": "Drafts", "raw": raw}));
    let mut app = App::added(&folder, &server, Duration::from_millis(100));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let uid = |e: &str| e.rsplit(':').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
    let known = app.store().known(&app.account).expect("known");
    let entry = known.iter().filter(|k| folder_name(&k.0) == "Drafts").map(|k| k.1.clone()).max_by_key(|e| uid(e)).expect("the draft");
    let conversation = app.store().conversation_for(&app.account, &entry).expect("conversation").expect("its conversation");
    let key = Key::new(&app.account, conversation);
    app.ask(Command::Hydrate { key, message: entry.clone() }).expect("its text");

    app.ask(Command::NetworkChanged(NetworkPath::Offline)).expect("no network");
    let Ok(Answer::Draft(d)) = app.ask(Command::ContinueDraft { account: app.account.clone(), entry }) else { panic!("not opened") };
    assert!(d.fields.body.contains("Here it is."));
    let files: Vec<&str> = d.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(files, ["lease.pdf"], "the file is gone without a word");
    assert!(app.ask(Command::SendDraft { id: d.id.clone(), revision: d.revision }).is_err(), "never sent without it");

    app.ask(Command::NetworkChanged(NetworkPath::Unmetered)).expect("back");
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let Ok(Answer::Draft(d)) = app.ask(Command::GetDraft(d.id.clone())) else { panic!("no draft") };
        if format!("{:?}", d.attachments[0].state) == "Ready" {
            break;
        }
        assert!(Instant::now() < until, "never fetched: {:?}", d.attachments[0].state);
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What the screener holds comes back to the inbox with Yes, on an ordinary server too, which has
/// folders and no labels. (It stayed in the Archive, and out of the screener's list.)
#[test]
fn the_screener_gives_back_what_it_held() {
    let folder = Folder::new("screener");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::added(&folder, &server, Duration::from_millis(100));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    app.ask(Command::Screener { on: true }).expect("on");
    // Only who writes after that is new, and a mail's date knows no parts of a second.
    std::thread::sleep(Duration::from_millis(1_500));
    let raw = "From: Dana Lee <dana.lee@quietmail.example>\r\nTo: Bea <bea@mail.test>\r\nSubject: Coffee next week?\r\nMessage-ID: <dana-1@quietmail.example>\r\nDate: {now}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHi Bea,\r\n\r\nWe met at the choir on Sunday. Would you like to have a coffee next week?\r\n\r\nDana\r\n";
    server.ask(json!({"do": "put", "user": USER, "in": "INBOX", "raw": raw}));
    let at = |server: &mut Server| {
        let dump = server.ask(json!({"do": "dump", "user": USER}));
        let folders: BTreeMap<String, Value> = serde_json::from_value(dump["folders"].clone()).expect("folders");
        folders.into_iter().filter(|(_, f)| f["messages"].as_array().expect("messages").iter().any(|m| m[3].as_str().is_some_and(|m| m.contains("dana-1@")))).map(|(n, _)| n).collect::<Vec<_>>()
    };
    let until = Instant::now() + Duration::from_secs(20);
    while at(&mut server) != ["Archive"] {
        assert!(Instant::now() < until, "never held: in {:?}", at(&mut server));
        std::thread::sleep(Duration::from_millis(50));
    }
    let held = |app: &mut App| match app.ask(Command::ScreenedSenders) {
        Ok(Answer::Screened { senders, .. }) => senders.iter().map(|s| s.sender.clone()).collect::<Vec<_>>(),
        other => panic!("the screener: {other:?}"),
    };
    assert_eq!(held(&mut app), ["dana.lee@quietmail.example"]);
    let yes = Command::SenderChoice { account: app.account.clone(), sender: "dana.lee@quietmail.example".into(), choice: Some(inbox_api::SenderChoiceKind::Yes) };
    let said = app.ask(yes);
    let until = Instant::now() + Duration::from_secs(20);
    while at(&mut server) != ["INBOX"] {
        assert!(Instant::now() < until, "after Yes ({said:?}) it is in {:?}, and listed: {:?}", at(&mut server), held(&mut app));
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Every small job used to sign in for itself, 36 times in a new account's first five seconds, for
/// which a strict server locks people out. Now they share a few connections, and go on using them;
/// where the server ends one, the next is signed in at once.
#[test]
fn a_new_account_signs_in_only_a_few_times() {
    // At once, and as slowly as from a busy machine or a distant server, where more overlaps.
    for slow in [0, 150] {
        signs_in_only_a_few_times(slow);
    }
}
fn signs_in_only_a_few_times(slow: u64) {
    let folder = Folder::new("sign-ins");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 60}));
    server.ask(json!({"do": "chaos", "slow_ms": slow}));
    let began = Instant::now();
    let mut app = App::added(&folder, &server, Duration::from_millis(300));
    app.in_step(&mut server, Duration::from_secs(60), "the first sync");
    std::thread::sleep(Duration::from_secs(5).saturating_sub(began.elapsed()));
    let first = server.count("LOGIN");
    std::thread::sleep(Duration::from_secs(5));
    let later = server.count("LOGIN");
    let mut who = || serde_json::to_string_pretty(&server.ask(json!({"do": "stats"}))["signed_in"]).unwrap_or_default();
    eprintln!("answers after {slow} ms: signed in {first} times at first, {} in the next five seconds", later - first);
    // As many as may be open at once, and one to look at the server before it is added: four or five. On
    // a busy computer one more is let go before it was used, or as its preview is no longer wanted.
    assert!(first <= 7, "signed in {first} times in its first seconds, answers after {slow} ms: {}", who());
    assert!(later - first <= 1, "signed in {} times more while nothing happened: {}", later - first, who());
    // Every connection ended by the server: mail comes in all the same.
    server.ask(json!({"do": "chaos", "bye": 1.0}));
    std::thread::sleep(Duration::from_secs(1));
    server.ask(json!({"do": "calm"}));
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    app.in_step(&mut server, Duration::from_secs(30), "after the server ended every connection");
}

/// A mailbox just copied from elsewhere, 6,000 messages all of today: the first of them show
/// after a few questions to the server, not after the date of each has been asked for.
#[test]
fn a_large_new_mailbox_shows_its_first_mail_at_once() {
    let folder = Folder::new("large");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 6000}));
    // A distant server, so that each question counts.
    server.ask(json!({"do": "chaos", "slow_ms": 40}));
    let began = Instant::now();
    let mut app = App::added(&folder, &server, Duration::from_millis(500));
    let inbox = |app: &App| app.rows().iter().filter(|r| r.0 == "INBOX").map(|r| r.2).max();
    while inbox(&app).is_none() {
        assert!(began.elapsed() < Duration::from_secs(60), "nothing after a minute");
        std::thread::sleep(Duration::from_millis(5));
    }
    let asked = server.count("UID FETCH") + server.count("FETCH") + server.count("UID SEARCH");
    eprintln!("first mail after {:?} and {asked} questions", began.elapsed());
    assert!(asked <= 12, "{asked} questions before the first mail");
    let dump = server.ask(json!({"do": "dump", "user": USER}));
    let newest = server_rows(&dump).iter().filter(|r| r.0 == "INBOX").map(|r| r.2).max();
    assert_eq!(inbox(&app), newest, "the newest comes first");
    server.ask(json!({"do": "calm"}));
    // Closed and opened again on the way, it goes on from where it was.
    app.restart();
    app.in_step(&mut server, Duration::from_secs(400), "the rest of the mailbox");
    let dump = server.ask(json!({"do": "dump", "user": USER}));
    assert_eq!((&dump["lost"], &dump["doubled"]), (&json!([]), &json!([])));
}

/// The server takes a message, files the copy under a sender of its own and is gone before it
/// answers. The copy carries this send's Message-ID: it went, and Send again would send it twice.
#[test]
fn a_copy_filed_under_another_sender_is_not_sent_again() {
    let folder = Folder::new("rewritten");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(200), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "file_as": "Bea <relay@host.example>"}));
    let op = app.send("Rewritten");
    let until = Instant::now() + Duration::from_secs(60);
    let mid = loop {
        let (state, mid) = app.sending(op);
        if !matches!(state.as_str(), "held" | "submitting" | "uncertain") {
            assert_ne!(state, "unconfirmed", "said not to be in Sent, and Send again offered");
            break mid;
        }
        assert!(Instant::now() < until, "still {state}: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(server.made("filed as another") > 0);
    // Whatever is tried after it, one message arrived.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(server.sent(&mid), 1);
}

impl App {
    /// A send comes to this state, and how long it took. It is asked about it all the while.
    fn comes_to(&mut self, op: i64, state: &str, limit: Duration) {
        let until = Instant::now() + limit;
        loop {
            let now = self.sending(op).0;
            if now == state {
                return;
            }
            assert!(Instant::now() < until, "still {now}, not {state}: {:?}", self.state());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// "Send again", pressed until the account has a hand free for it.
    fn send_again(&mut self, op: i64) -> Result<Answer, Fault> {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            match self.ask(Command::RetrySend(op)) {
                Err(Fault::Full) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
                said => return said,
            }
        }
    }
    /// Rounds asked for, until the mailbox here says so.
    fn round_until(&mut self, what: &str, so: impl Fn(&Store, &str) -> bool) {
        let until = Instant::now() + Duration::from_secs(30);
        while !so(&self.store(), &self.account) {
            let said = self.ask(Command::Sync(self.account.clone()));
            assert!(Instant::now() < until, "{what}: never; {said:?}");
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    fn comes_to_by_asking(&mut self, op: i64, state: &str, limit: Duration) {
        let until = Instant::now() + limit;
        while self.sending(op).0 != state {
            let said = self.ask(Command::DriveOutgoing(op));
            assert!(Instant::now() < until, "not {state}: {said:?}");
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    fn check_again(&mut self, op: i64) -> String {
        match self.ask(Command::DriveOutgoing(op)) {
            Ok(Answer::Submission(o)) => o.state,
            other => panic!("check again: {other:?}"),
        }
    }
}

/// The server takes a message, is gone before it answers, and gives the copy in Sent a Message-ID of its
/// own. All the rest of it is the same, so it went: nobody is asked, and nothing goes twice.
#[test]
fn a_sent_copy_under_another_id_is_known_again() {
    let folder = Folder::new("renamed");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(200), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "new_id": true}));
    let op = app.send("Renamed");
    app.comes_to(op, "accepted", Duration::from_secs(60));
    assert!(server.made("filed under another id") > 0);
    assert_eq!(server.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").len(), 1);
}

/// The copy comes late: the question stands until then, whoever asks. As it comes, it is answered by
/// itself, and by "Check again" too.
#[test]
fn a_sent_copy_that_comes_late_answers_the_question() {
    for pressed in [false, true] {
        let folder = Folder::new("late-copy");
        let Some(mut server) = Server::start(&folder, 1, None) else { return };
        // Pressed: it doesn't look for mail by itself, so what answers is the press.
        let mut app = App::add(&folder, &server, if pressed { Duration::from_secs(3_600) } else { Duration::from_millis(200) }, true);
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
        let op = app.send("Late");
        app.comes_to(op, "unconfirmed", Duration::from_secs(60));
        assert_eq!(app.check_again(op), "unconfirmed", "there is no copy anywhere");
        server.ask(json!({"do": "file"}));
        if pressed {
            assert_eq!(app.check_again(op), "accepted", "it is in Sent");
        }
        app.comes_to(op, "accepted", Duration::from_secs(60));
        assert_eq!(server.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").len(), 1);
    }
}

/// Asked where nobody can look, there is no answer: "unconfirmed" would read as "looked, and it isn't in Sent", and the
/// person would write it once more.
#[test]
fn a_question_that_cannot_be_looked_into_is_not_answered() {
    let folder = Folder::new("cannot-look");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_secs(3_600), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
    let op = app.send("Nobody can look");
    app.comes_to(op, "unconfirmed", Duration::from_secs(60));
    assert_eq!(app.check_again(op), "unconfirmed", "looked for, and not there");
    app.ask(Command::NetworkChanged(NetworkPath::Offline)).expect("no network");
    assert!(matches!(app.ask(Command::DriveOutgoing(op)), Err(Fault::Offline)));
    app.ask(Command::NetworkChanged(NetworkPath::Unmetered)).expect("back");
    // The server takes the password no more.
    server.ask(json!({"do": "login", "as": "wrong-password"}));
    let until = Instant::now() + Duration::from_secs(60);
    while !matches!(app.ask(Command::DriveOutgoing(op)), Err(Fault::AuthRequired)) {
        assert!(Instant::now() < until, "still answered: {:?}, {:?}", app.ask(Command::DriveOutgoing(op)), app.state());
        let _round = app.ask(Command::CheckNow(Some(app.account.clone())));
        std::thread::sleep(Duration::from_millis(300));
    }
    assert_eq!(app.sending(op).0, "unconfirmed", "the question stays");
}

/// A question an earlier build left open ("this may already have been sent") is answered too: by itself,
/// or as the person says "Send anyway", which looks first. Only with no copy there does that send it.
#[test]
fn a_question_left_open_is_answered_before_anything_is_sent_again() {
    for (name, copy, anyway, went) in [("by-itself", true, false, 1), ("anyway", true, true, 1), ("anyway-gone", false, true, 2)] {
        let folder = Folder::new(name);
        let Some(mut server) = Server::start(&folder, 1, None) else { return };
        let mut app = App::add(&folder, &server, Duration::from_millis(200), true);
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
        let op = app.send("Left open");
        app.comes_to(op, "unconfirmed", Duration::from_secs(60));
        app.engine.take().expect("running").join();
        {
            let mut st = Store::open(&app.profile, true).expect("open");
            st.enable_projection(0).expect("projection");
            st.refuse_maybe_sent(op, None).expect("as an earlier build left it");
        }
        if copy {
            server.ask(json!({"do": "file"}));
        }
        app.start();
        if anyway {
            app.ask(Command::SendAnyway(op)).unwrap_or_else(|f| panic!("{name}: {f:?}"));
        }
        app.comes_to(op, "accepted", Duration::from_secs(40));
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(server.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").len(), went, "{name}");
    }
}

impl Server {
    /// NO to reading any whole message, or the one with this number; nothing else.
    fn deny_whole(&mut self, uid: Option<u64>) {
        let uid = uid.map_or_else(|| r"\S+".to_owned(), |n| n.to_string());
        self.ask(json!({"do": "deny", "asked": format!(r"^UID FETCH {uid} .*BODY(?!.*HEADER)(?!STRUCTURE)")}));
    }
    fn deny_nothing(&mut self) {
        self.ask(json!({"do": "deny", "asked": null}));
    }
    fn went(&mut self) -> usize {
        self.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").len()
    }
}

/// Two questions are open, and the first one's copy can't be read: the second is answered all the same.
#[test]
fn one_sent_copy_that_cannot_be_read_holds_up_no_other() {
    let folder = Folder::new("two-open");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    let ops = ["First", "Second"].map(|subject| {
        server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
        let op = app.send(subject);
        app.comes_to(op, "unconfirmed", Duration::from_secs(60));
        op
    });
    app.engine.take().expect("running").join();
    server.ask(json!({"do": "file"}));
    let dump = server.ask(json!({"do": "dump", "user": USER}));
    let first = dump["folders"]["Sent"]["messages"].as_array().expect("messages").iter().filter(|m| m[3].as_str().is_some_and(|m| m.contains("own-"))).map(|m| m[0].as_u64().expect("uid")).min().expect("the first copy");
    server.deny_whole(Some(first));
    app.start();
    app.comes_to(ops[1], "accepted", Duration::from_secs(40));
    assert!(server.made("denied") > 0, "the first was never asked for");
    assert_eq!(app.sending(ops[0]).0, "unconfirmed");
    server.deny_nothing();
    assert_eq!(app.check_again(ops[0]), "accepted");
    assert_eq!(server.went(), 2);
}

/// Much was sent since: an old question is answered all the same.
#[test]
fn an_old_sent_copy_is_found_behind_all_that_was_sent_since() {
    let folder = Folder::new("old-question");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
    let op = app.send("Long ago");
    app.comes_to(op, "unconfirmed", Duration::from_secs(60));
    app.engine.take().expect("running").join();
    server.ask(json!({"do": "file"}));
    // (Every second one is deleted again: a line of numbers that aren't in a row is a long one.)
    for n in 0..420 {
        server.ask(json!({"do": "put", "user": USER, "in": "Sent", "raw": format!("From: Bea <bea@mail.test>\r\nTo: Cid <cid@mail.test>\r\nSubject: Since {n}\r\nMessage-ID: <since-{n}@mail.test>\r\nDate: Fri, 25 Dec 2026 12:00:00 +0000\r\n\r\nHello\r\n")}));
    }
    for n in (0..420).step_by(2) {
        server.ask(json!({"do": "take", "user": USER, "in": "Sent", "mid": format!("since-{n}@mail.test")}));
    }
    // (A server that refuses a long line.)
    server.ask(json!({"do": "deny", "asked": r"^UID FETCH \S{450,}(?!.*(FLAGS|INTERNALDATE)).*DATE"}));
    app.start();
    app.comes_to(op, "accepted", Duration::from_secs(60));
    assert_eq!(server.made("denied"), 0, "all asked for in one line");
    assert_eq!(server.went(), 1);
}

/// "Send again", and the copy that is there can't be read just now: nothing was found out, so nothing is
/// sent. Once it can be read, it was sent.
#[test]
fn send_again_sends_nothing_when_the_look_fails() {
    let folder = Folder::new("again-unread");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
    let op = app.send("Once");
    app.comes_to(op, "unconfirmed", Duration::from_secs(60));
    server.deny_whole(None);
    server.ask(json!({"do": "file"}));
    let said = app.send_again(op);
    // (What is sent again waits ten seconds.)
    std::thread::sleep(Duration::from_secs(13));
    assert_eq!((app.sending(op).0.as_str(), server.went()), ("unconfirmed", 1), "{said:?}");
    assert!(!matches!(said, Ok(_) | Err(Fault::Full | Fault::Invalid)), "it did look, and says that it couldn't: {said:?}");
    assert!(server.made("denied") > 0, "it was never asked for");
    server.deny_nothing();
    assert_eq!(app.check_again(op), "accepted");
    assert_eq!(server.went(), 1);
}

/// "Send again" of one that may have gone, taken back before it goes: the first one may still have gone,
/// so the draft says so, and Send asks.
#[test]
fn send_again_taken_back_may_still_have_gone() {
    let folder = Folder::new("again-back");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
    let op = app.send("Once");
    app.comes_to(op, "unconfirmed", Duration::from_secs(60));
    let again = app.send_again(op);
    assert!(again.is_ok(), "{again:?}");
    let back = app.ask(Command::UndoSend(op));
    let Ok(Answer::Draft(d)) = back else { panic!("not taken back: {back:?}") };
    assert_eq!(d.went.as_deref(), Some(""));
    let Ok(Answer::Draft(kept)) = app.ask(Command::GetDraft(d.id.clone())) else { panic!("no draft") };
    assert_eq!(kept.went.as_deref(), Some(""), "kept with it");
    let Ok(Answer::Submission(o)) = app.ask(Command::SendDraft { id: d.id, revision: d.revision }) else { panic!("not taken") };
    app.comes_to(o.id, "rejected", Duration::from_secs(60));
    assert_eq!(server.went(), 1, "it went a second time without a question");
}

/// "Send again" finds nothing, and in the ten seconds before it goes the copy comes: it isn't sent.
/// Also where the app is closed and opened again in them.
#[test]
fn a_copy_that_comes_after_send_again_stops_it() {
    for closed in [false, true] {
        let folder = Folder::new("just-in-time");
        let Some(mut server) = Server::start(&folder, 1, None) else { return };
        // It doesn't look for mail by itself, so what finds the copy is the send.
        let mut app = App::add(&folder, &server, Duration::from_secs(3_600), true);
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
        let op = app.send("Just in time");
        app.comes_to(op, "unconfirmed", Duration::from_secs(60));
        app.send_again(op).expect("looked, and not there");
        assert_eq!(app.sending(op).0, "held");
        server.ask(json!({"do": "file"}));
        if closed {
            app.restart();
        }
        app.comes_to(op, "accepted", Duration::from_secs(40));
        assert_eq!(server.went(), 1, "closed: {closed}");
    }
}

/// While "Send again" still waits for the server, another look finds the copy. That it is in Sent is
/// proven, and the older answer, "nothing there", doesn't take it back.
#[test]
fn what_is_proven_is_not_taken_back() {
    let folder = Folder::new("proven");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_secs(3_600), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
    let op = app.send("Proven");
    app.comes_to(op, "unconfirmed", Duration::from_secs(60));
    server.ask(json!({"do": "hold", "asked": r"^UID SEARCH .*SINCE", "in": "Sent", "user": USER}));
    let until = Instant::now() + Duration::from_secs(20);
    while server.made("held") == 0 {
        assert!(Instant::now() < until, "it never looked");
        // (Not waited for: its answer comes when the server's does.)
        let _pressed = app.engine.as_mut().expect("running").submit(Command::RetrySend(op));
        std::thread::sleep(Duration::from_millis(200));
    }
    server.ask(json!({"do": "file"}));
    app.comes_to(op, "accepted", Duration::from_secs(30));
    let filing = |app: &App| app.store().outgoing(op).expect("the send").filing;
    assert_eq!(filing(&app), "confirmed");
    server.ask(json!({"do": "let_go"}));
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((app.sending(op).0.as_str(), filing(&app).as_str(), server.went()), ("accepted", "confirmed", 1));
}

/// "Send again" where the Sent folder has another name now: not there is something else than not
/// found, so nothing is sent and the person is asked. Also for an account that had none when it was
/// added, got one later and has none again now: there was one when the mail went. If the folder never
/// comes back, "Send anyway" sends.
#[test]
fn send_again_sends_nothing_when_the_sent_folder_is_gone() {
    let known = |st: &Store, a: &str| st.imap_sent_box(a).is_ok_and(|sent| !sent.is_empty());
    for (later, comes_back) in [(false, true), (true, true), (true, false)] {
        let folder = Folder::new("sent-renamed");
        let Some(mut server) = Server::start(&folder, 1, None) else { return };
        let (gone, back) = if later { (json!({"drop": "Sent"}), json!({"make": "Sent", "use": ["\\Sent"]})) } else { (json!({"rename": ["Sent", "Elsewhere"]}), json!({"rename": ["Elsewhere", "Sent"]})) };
        let change = |server: &mut Server, how: &Value| {
            let mut c = how.clone();
            (c["do"], c["user"]) = (json!("folder"), json!(USER));
            server.ask(c);
        };
        if later {
            change(&mut server, &gone);
        }
        let mut app = App::add(&folder, &server, Duration::from_secs(3_600), true);
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        if later {
            assert_eq!(app.store().sent_box(&app.account).expect("asked"), "", "it has none");
            change(&mut server, &back);
            app.round_until("the Sent folder is known", known);
        }
        server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
        let op = app.send("Renamed folder");
        app.comes_to(op, "unconfirmed", Duration::from_secs(60));
        server.ask(json!({"do": "file"}));
        change(&mut server, &gone);
        if later {
            app.round_until("no Sent folder is known", |st, a| !known(st, a));
            assert_eq!(app.store().sent_box(&app.account).expect("asked"), "", "it has none again");
        }
        let said = app.send_again(op);
        std::thread::sleep(Duration::from_secs(13));
        let asked = app.store().outgoing(op).expect("the send").failure;
        assert_eq!((app.sending(op).0.as_str(), server.went()), ("rejected", 1), "later {later}: {said:?}");
        assert!(matches!(asked, Some(inbox_api::SendFailure::MaybeSentElsewhere { entry: None })), "the person is asked: {asked:?}");
        if !comes_back {
            app.ask(Command::SendAnyway(op)).expect("sent anyway");
            app.comes_to(op, "accepted", Duration::from_secs(30));
            assert_eq!(server.went(), 2, "it goes when the person says so");
            continue;
        }
        change(&mut server, &back);
        if later {
            server.ask(json!({"do": "file"}));
        }
        app.ask(Command::Sync(app.account.clone())).expect("a round");
        app.round_until("the Sent folder is back", known);
        app.comes_to_by_asking(op, "accepted", Duration::from_secs(20));
        assert_eq!(server.went(), 1, "later {later}");
    }
}

/// Two copies with the Message-ID it was sent with (the server filed one, and another program too):
/// it went, and that isn't left unclear for ever.
#[test]
fn two_sent_copies_are_proof_too() {
    let folder = Folder::new("two-copies");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "twice": true}));
    let op = app.send("Twice there");
    app.comes_to(op, "accepted", Duration::from_secs(40));
    assert_eq!(server.went(), 1);
}

/// One word is different: that is another message, and the question stays the person's.
#[test]
fn a_sent_message_that_only_looks_like_it_answers_nothing() {
    let folder = Folder::new("look-alike");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(200), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    server.ask(json!({"do": "smtp", "new_id": true, "late": true}));
    let op = app.send("Alike");
    app.comes_to(op, "unconfirmed", Duration::from_secs(60));
    server.ask(json!({"do": "file", "words": ["Hello", "Hullo"]}));
    std::thread::sleep(Duration::from_secs(8));
    assert_eq!(app.check_again(op), "unconfirmed");
    // The right one beside it is found all the same.
    server.ask(json!({"do": "file"}));
    app.comes_to(op, "accepted", Duration::from_secs(12));
    assert_eq!(server.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").len(), 1);
}

impl App {
    /// The newest message of the inbox: its place, its key and its conversation.
    fn newest(&self) -> (String, String, String) {
        let (place, entry, ..) = self.store().known(&self.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").max_by_key(|k| k.1.rsplit(':').next().and_then(|n| n.parse::<u32>().ok())).expect("a message");
        let conversation = self.store().conversation_for(&self.account, &entry).expect("conversation").expect("has one");
        (place, entry, conversation)
    }
    /// What the person sees of these there, told with a change. (It is then taken at any
    /// revision: mail being sorted, eight at a time, makes the one just told an old one by the time it's asked.)
    fn saw(&mut self, scope: &str, keys: &[Key], action: &MailAction) -> Vec<inbox_api::Shown> {
        let stays = matches!(action, MailAction::Star(_) | MailAction::Read(_));
        let Ok(Answer::Summaries(rows)) = self.ask(Command::Summaries { scope: scope.to_owned(), keys: keys.to_vec() }) else { panic!("no rows") };
        rows.into_iter().map(|r| inbox_api::Shown { messages: Some(r.facts.messages), date_ms: r.facts.date, key: r.key, stays }).collect()
    }
    /// A change as the app makes it, asked again where the list has moved on.
    fn change(&mut self, conversation: &str, place: &str, action: &MailAction) -> bool {
        let seen = self.saw(place, &[Key::new(&self.account.clone(), conversation)], action);
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let revision = self.state().2;
            match self.ask(Command::SubmitMail { key: Key::new(&self.account, conversation), scope: place.to_owned(), revision, action: action.clone(), seen: seen.clone() }) {
                Ok(Answer::Action(_)) => return true,
                Ok(Answer::NoChange) => return false,
                Err(Fault::Stale) if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
                other => panic!("{action:?}: {other:?}"),
            }
        }
    }
}

/// The rule every order of work must keep: what the person last did stays until the server has been
/// asked after it was made. A round has asked for the inbox's flags and waits for the answer, which
/// is from before the star; the star is made and accepted; then the old answer comes. (Two things
/// keep it today, and either is enough: a change ends the round, and an answer from an earlier job
/// isn't taken. The answer must have news, here that the message was read on another device: a round
/// tells only what differs from what it knew, and then the whole of the message, star and all.)
#[test]
fn an_answer_from_before_a_star_does_not_take_it_away() {
    let folder = Folder::new("old-answer");
    let Some(mut server) = Server::start(&folder, 1, Some("-QRESYNC,-CONDSTORE,-ENABLE,-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    let mut app = App::added(&folder, &server, Duration::from_millis(400));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (place, entry, conversation) = app.newest();
    let starred = |app: &App| app.store().known(&app.account).expect("known").iter().any(|k| k.1 == entry && k.3);
    assert!(!starred(&app), "it has no star yet");
    server.ask(json!({"do": "hold", "asked": r"^UID FETCH \S*:\S* \( UID FLAGS", "in": "INBOX", "user": USER, "seen": true}));
    let until = Instant::now() + Duration::from_secs(20);
    while server.made("held") == 0 {
        assert!(Instant::now() < until, "no round asked for the inbox's flags");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.change(&conversation, &place, &MailAction::Star(true)), "starred");
    let until = Instant::now() + Duration::from_secs(20);
    while app.store().pending_changes(&app.account).expect("pending") > 0 || !starred(&app) {
        assert!(Instant::now() < until, "the star was never accepted: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(2));
    }
    let dump = server.ask(json!({"do": "dump", "user": USER}));
    assert_eq!(server_rows(&dump).iter().filter(|r| r.0 == "INBOX" && r.4).count(), app.rows().iter().filter(|r| r.0 == "INBOX" && r.4).count(), "the server has the star");
    server.ask(json!({"do": "let_go"}));
    // Taken away for a moment only (the next round puts it back) is taken away.
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        assert!(starred(&app), "an answer from before the star took it away");
        std::thread::sleep(Duration::from_millis(3));
    }
    app.in_step(&mut server, Duration::from_secs(20), "at the end");
}

/// A mail whose undo time is over doesn't wait for a look between two changes, however long the
/// server takes to answer that.
#[test]
fn a_mail_that_is_due_does_not_wait_for_a_look() {
    let folder = Folder::new("due");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 12}));
    let mut app = App::add(&folder, &server, Duration::from_secs(1), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let inbox: Vec<(String, String)> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").filter_map(|k| Some((k.0, app.store().conversation_for(&app.account, &k.1).ok()??))).collect();
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let mut turn = 0;
    // Whether a look is under way as the mail comes due depends on when the previous look ran; try
    // up to three mails to catch a look held strictly before `due`. Once held, stop flooding Star
    // changes and calm the server so SMTP runs at full speed: the mail must finish well before the
    // 10s `LOOK_LIMIT` timeout could have released the held look on its own.
    let held_to_sent = (1..=3).find_map(|mail| {
        // Slow enough that the next change is there before the last is made: looks go only between two.
        server.ask(json!({"do": "chaos", "slow_ms": 80}));
        let op = app.send("Its time comes");
        let Ok(Answer::Submission(o)) = app.ask(Command::Outgoing(op)) else { panic!("no mail") };
        let (due, looks, mut armed, mut held_at) = (o.due_ms, server.made("held"), false, None);
        while app.sending(op).0 != "accepted" {
            if held_at.is_none() {
                let (place, conversation) = &inbox[turn % inbox.len()];
                app.change(conversation, place, &MailAction::Star((turn / inbox.len()) % 2 == 0));
                turn += 1;
                if !armed && now() > due - 4_000 {
                    armed = true;
                    server.ask(json!({"do": "hold", "asked": r"^UID SEARCH .*SINCE", "in": "INBOX", "user": USER}));
                }
                if armed && server.made("held") > looks {
                    held_at = Some(now());
                    server.ask(json!({"do": "calm"}));
                }
            }
            assert!(now() < due + 30_000, "the mail never went");
            std::thread::sleep(Duration::from_millis(30));
        }
        let sent_at = now();
        let (late, looks) = (sent_at - due, server.made("held") - looks);
        // Nothing is kept back any more, and nothing will be.
        server.ask(json!({"do": "let_go"}));
        server.ask(json!({"do": "hold", "asked": "^nothing asks this", "in": "INBOX", "user": USER}));
        eprintln!("mail {mail}: {turn} changes so far, {looks} look kept back, held_at={held_at:?}, due={due}, sent {late} ms after due");
        held_at.filter(|&h| h < due).map(|h| sent_at - h)
    });
    let held_to_sent = held_to_sent.expect("couldn't be checked: for none of three mails a look was held before it came due");
    assert!(held_to_sent < 9_000, "the mail waited {held_to_sent} ms for the 10 s look timeout");
    server.ask(json!({"do": "calm"}));
    app.in_step(&mut server, Duration::from_secs(60), "at the end");
}

/// Not a check: how long new mail waits while a person works steadily, a change every PACE ms, on a
/// server that answers after PACE_SLOW ms. No change waits behind another then, so no look goes between
/// two, and each change ends the round that would have read the inbox.
/// `cargo test --test hostile steady_work -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn how_long_new_mail_waits_behind_steady_work() {
    let number = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let (pace, slow, idle) = (number("PACE", 1_500), number("PACE_SLOW", 100), number("PACE_IDLE", 0) == 1);
    let folder = Folder::new("steady");
    let Some(mut server) = Server::start(&folder, 1, (!idle).then_some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 12}));
    let mut app = App::added(&folder, &server, Duration::from_secs(15));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let inbox: Vec<(String, String)> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").filter_map(|k| Some((k.0, app.store().conversation_for(&app.account, &k.1).ok()??))).collect();
    server.ask(json!({"do": "chaos", "slow_ms": slow}));
    let (began, mut next, mut turn) = (Instant::now(), Instant::now(), 0);
    let (mut sent, mut late, mut busy, mut took) = (None, None, 0, vec![]);
    while began.elapsed() < Duration::from_secs(50) && late.is_none() {
        if Instant::now() >= next {
            let waiting = app.store().pending_changes(&app.account).expect("pending");
            busy += usize::from(waiting > 0);
            let (place, conversation) = &inbox[turn % inbox.len()];
            app.change(conversation, place, &MailAction::Star((turn / inbox.len()) % 2 == 0));
            (turn, next) = (turn + 1, next + Duration::from_millis(pace));
            took.push((Instant::now(), None));
        }
        if let Some((at, done @ None)) = took.last_mut() && app.store().pending_changes(&app.account).expect("pending") == 0 {
            *done = Some(at.elapsed());
        }
        if sent.is_none() && turn == 3 {
            sent = Some((Instant::now(), app.rows().len()));
            server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
        }
        if let Some((at, before)) = sent && app.rows().len() > before {
            late = Some(at.elapsed());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut each: Vec<Duration> = took.iter().filter_map(|t| t.1).collect();
    each.sort();
    let waited = late.map_or_else(|| format!("not here after {:.0?}, when the work stopped", sent.expect("sent").0.elapsed()), |l| format!("{l:.1?} late"));
    eprintln!("a change every {pace} ms, answers after {slow} ms, listening {idle}: a change takes {:.1?}, {busy} of {turn} met one still waiting; new mail {waited}", each.get(each.len() / 2).copied().unwrap_or_default());
    server.ask(json!({"do": "calm"}));
}

/// Not a check: how long new mail waits while single changes keep coming, on a server that answers
/// after CHANGES_SLOW ms. `cargo test --test hostile new_mail_waits -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn how_long_new_mail_waits_behind_changes() {
    let number = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let (count, slow) = (number("CHANGES", 60) as usize, number("CHANGES_SLOW", 40));
    let folder = Folder::new("waits");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 12}));
    let mut app = App::added(&folder, &server, Duration::from_secs(1));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let inbox: Vec<(String, String)> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").filter_map(|k| Some((k.0, app.store().conversation_for(&app.account, &k.1).ok()??))).collect();
    server.ask(json!({"do": "chaos", "slow_ms": slow}));
    let (began, mut made, mut arrives, mut here) = (Instant::now(), 0, None, None);
    let mut look = |app: &App, arrives: &Option<(Instant, usize)>| {
        if here.is_none() && let Some((at, before)) = arrives && app.rows().len() > *before { here = Some(at.elapsed()); }
        here
    };
    'all: for turn in 0..1000 {
        for (i, (place, conversation)) in inbox.iter().enumerate() {
            if made >= count { break 'all; }
            let on = (i / 2 + turn) % 2 == 0;
            made += usize::from(app.change(conversation, place, &if i % 2 == 0 { MailAction::Star(on) } else { MailAction::Read(on) }));
            if arrives.is_none() && began.elapsed() > Duration::from_millis(500) {
                arrives = Some((Instant::now(), app.rows().len()));
                server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
            }
            look(&app, &arrives);
        }
    }
    let making = began.elapsed();
    if arrives.is_none() {
        arrives = Some((Instant::now(), app.rows().len()));
        server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    }
    let waiting = app.store().pending_changes(&app.account).expect("pending");
    let until = Instant::now() + Duration::from_secs(60);
    let late = loop {
        if let Some(late) = look(&app, &arrives) { break late; }
        assert!(Instant::now() < until, "it never came");
        std::thread::sleep(Duration::from_millis(5));
    };
    eprintln!("{made} changes in {making:?}, {waiting} still waiting then, answers after {slow} ms: new mail late by {late:?}");
}

/// Changes go to the server before new mail is looked for, and while one kept coming after another
/// no new mail came in at all. Now it is looked for between two of them. Every change still gets
/// there, and what the person last did is what both sides have at the end.
#[test]
fn new_mail_comes_in_between_changes() {
    let folder = Folder::new("between");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 12}));
    let mut app = App::added(&folder, &server, Duration::from_secs(1));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    // The twelve just delivered, each a conversation of its own.
    let mut inbox: Vec<(String, String, String)> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").filter_map(|k| Some((k.0, k.1.clone(), app.store().conversation_for(&app.account, &k.1).ok()??))).collect();
    inbox.sort_by_key(|(_, entry, _)| std::cmp::Reverse(entry.rsplit(':').next().and_then(|n| n.parse::<u32>().ok())));
    inbox.truncate(12);
    // A distant server, so that changes are always waiting. On a busy computer they're made more
    // slowly than such a server takes them, so whenever none waits it gets slower still.
    let mut slow = 40;
    server.ask(json!({"do": "chaos", "slow_ms": slow}));
    // Usually a mail takes four or five seconds: five since the last look, the change under way, and the
    // look. On a busy computer it gets more: the fault was that it didn't come at all while changes kept
    // coming, and in this time it would still show.
    const LONGEST: Duration = Duration::from_secs(40);
    const MAILS: usize = 3;
    let began = Instant::now();
    let (mut made, mut sent, mut late, mut idle, mut mails) = (0, None::<(Instant, usize)>, None, false, 0);
    let mut last = BTreeMap::new();
    'all: for turn in 0..10_000 {
        for (i, (place, entry, conversation)) in inbox.iter().enumerate() {
            let on = (i / 2 + turn) % 2 == 0;
            let new = app.change(conversation, place, &if i % 2 == 0 { MailAction::Star(on) } else { MailAction::Read(on) });
            made += usize::from(new);
            if new && i % 2 == 0 {
                last.insert(entry.clone(), on);
            }
            // One from before this one still waits: then something has waited all the time since that one.
            let older = app.store().pending_changes(&app.account).expect("pending") > usize::from(new);
            if !older {
                idle = true;
                if slow < 640 && made > 1 {
                    slow *= 2;
                    server.ask(json!({"do": "chaos", "slow_ms": slow}));
                }
            }
            if late.is_none() && let Some((at, before)) = sent {
                if app.rows().len() > before {
                    // Between two changes is where it's looked for. With nothing waiting an ordinary round would
                    // bring it too, so a mail that met such a moment says nothing, and the next one counts.
                    if idle { sent = None } else { late = Some(at.elapsed()) }
                }
                if at.elapsed() > LONGEST || (sent.is_none() && mails == MAILS) {
                    break 'all;
                }
            }
            if older && late.is_none() && sent.is_none() && began.elapsed() > Duration::from_secs(1) {
                (sent, idle, mails) = (Some((Instant::now(), app.rows().len())), false, mails + 1);
                server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
            }
            if began.elapsed() > if late.is_some() { Duration::from_secs(16) } else { LONGEST * 4 } {
                break 'all;
            }
            if older {
                std::thread::sleep(Duration::from_millis(60));
            }
        }
    }
    eprintln!("{made} changes in {:?}, answers after {slow} ms at the end: mail {mails} late by {late:?}", began.elapsed());
    assert!(late.is_some() || sent.is_some(), "couldn't be checked: {mails} mails came, each at a time when no change was waiting");
    assert!(late.is_some(), "no new mail came in {LONGEST:?} while changes kept coming");
    server.ask(json!({"do": "calm"}));
    app.in_step(&mut server, Duration::from_secs(60), "once the changes stopped");
    let here: BTreeMap<String, bool> = app.store().known(&app.account).expect("known").into_iter().map(|k| (k.1, k.3)).collect();
    for (entry, on) in last {
        assert_eq!(here.get(&entry), Some(&on), "the last star of {entry}");
    }
}

/// With the password refused, what the person or the app itself changes meanwhile waits here: each
/// change tried the password again, and some servers lock an account for that. It goes once the
/// password is taken.
#[test]
fn a_change_never_tries_a_refused_password() {
    let folder = Folder::new("refused");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    let mut app = App::added(&folder, &server, Duration::from_millis(400));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (place, _, conversation) = app.newest();
    let refused = |server: &mut Server| server.made("login:wrong-password");
    server.ask(json!({"do": "login", "as": "wrong-password"}));
    let until = Instant::now() + Duration::from_secs(30);
    while app.state().0 != SyncState::SignInNeeded {
        assert!(Instant::now() < until, "never asked for the password: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(20));
    }
    let asked = refused(&mut server);
    assert!(app.change(&conversation, &place, &MailAction::Star(true)), "starred");
    assert!(app.change(&conversation, &place, &MailAction::Read(true)), "read");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(refused(&mut server), asked, "a change tried the password");
    app.restart();
    assert!(app.change(&conversation, &place, &MailAction::Archive), "archived");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(refused(&mut server), asked, "a change after a start tried the password");
    assert_eq!(app.state().0, SyncState::SignInNeeded);
    app.ask(Command::CheckNow(None)).expect("asked");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(refused(&mut server), asked + 1, "the person's press tries it once");
    server.ask(json!({"do": "login", "as": null}));
    app.ask(Command::CheckNow(None)).expect("asked again");
    app.in_step(&mut server, Duration::from_secs(20), "signed in again");
    let dump = server.ask(json!({"do": "dump", "user": USER}));
    let archived = dump["folders"]["Archive"]["messages"].as_array().expect("messages").iter().any(|m| m[3].as_str().is_some_and(|m| m.contains("chaos-3@")) && m[1] == json!(true) && m[2] == json!(true));
    assert!(archived, "what was changed meanwhile has reached the server");
}

/// An account with several addresses, and a second one with the same name before the @: each keeps its
/// own mail and its own addresses, and one address isn't both a further one here and an account there.
#[test]
fn a_second_account_of_the_same_name_beside_one_with_several_addresses() {
    let folder = Folder::new("two-beas");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    server.ask(json!({"do": "deliver", "user": "fox@mail.test", "n": 2}));
    let mut app = App::added(&folder, &server, Duration::from_millis(300));
    app.in_step(&mut server, Duration::from_secs(30), "the first account");
    let own = |address: &str| inbox_api::mail::OwnAddress { address: address.into(), name: None };
    let first = app.account.clone();
    app.ask(Command::ChangeAddresses { account: first.clone(), confirm: vec![own("bea@own.test")], drop: vec![] }).expect("a further address");
    // (One domain is all this server has. The name before the @ is the form's word for an account.)
    let second = |user: &str| {
        Command::Add(AccountInput::Imap(ImapInput {
            name: "bea".into(),
            host: "127.0.0.1".into(),
            user: user.into(),
            port: u16::try_from(server.ports["imap_tls"].as_u64().expect("port")).expect("port"),
            tls: Tls::Implicit,
            password: Zeroizing::new("app-pass-1234".into()),
            test_ca: Some(server.ports["cert"].as_str().expect("cert").into()),
            fixture_secret_file: true,
            smtp: None,
            receive_only: true,
        }))
    };
    let (other, again) = (second("fox@mail.test"), second(USER));
    app.ask(other).expect("the second account");
    assert!(matches!(app.ask(again), Err(Fault::Provider(p)) if p.reason == "accountAlreadyHere"), "the first one again");
    // (As long as it gets on. The test after this one starts ten apps at once, and on a small machine a page
    // that takes a tenth of a second alone takes some. Only what isn't in step yet counts: the first account
    // looks for new mail all the time, and would pass for progress.)
    let began = Instant::now();
    let (mut moved, mut last) = (began, vec![]);
    let accounts = loop {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        let here = |a: &inbox_api::Account| app.store().known(&a.info.id).expect("known").len();
        let missing: Vec<_> = d.accounts.iter().filter(|a| a.last_synced_ms.is_none() || here(a) < if a.info.id == first { 3 } else { 2 }).map(|a| (a.info.id.clone(), a.sync.clone(), here(a))).collect();
        if d.accounts.len() == 2 && missing.is_empty() {
            break d.accounts;
        }
        if missing != last {
            (moved, last) = (Instant::now(), missing);
        }
        if moved.elapsed() > Duration::from_secs(30) || began.elapsed() > Duration::from_secs(180) {
            let each = d.accounts.iter().map(|a| format!("{}: {:?}, trouble {:?}, synced {:?}, {} mails here", a.info.name, a.sync, a.trouble, a.last_synced_ms, app.store().known(&a.info.id).expect("known").len())).collect::<Vec<_>>();
            let stats = server.ask(json!({"do": "stats"}));
            panic!("both are in step: never\n  {}\n  sign-ins at the server, each with what was asked last: {}\n  open: {}", each.join("\n  "), stats["signed_in"], stats["open"]);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut names: Vec<&str> = accounts.iter().map(|a| a.info.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["bea", "fox@mail.test"]);
    let there = accounts.iter().find(|a| a.info.id != first).expect("the second").info.id.clone();
    let froms = |app: &App, a: &str| {
        let mut v = app.store().own_addresses(a).expect("addresses");
        v.sort_unstable();
        v.dedup();
        v
    };
    assert_eq!(froms(&app, &first), ["bea@mail.test", "bea@own.test"]);
    assert_eq!(froms(&app, &there), ["fox@mail.test"]);
    let taken = app.ask(Command::ChangeAddresses { account: first.clone(), confirm: vec![own("fox@mail.test")], drop: vec![] });
    assert!(matches!(&taken, Err(Fault::Provider(p)) if p.reason == "addressElsewhere"), "{taken:?}");
}

/// The provider wants an app password now, and a change is the first to hear it. That is the account's
/// trouble, not a no to the change: it waits, and goes once the password is taken.
#[test]
fn a_change_that_meets_a_refused_password_is_kept() {
    let folder = Folder::new("refused-first");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    let mut app = App::added(&folder, &server, Duration::from_secs(3_600));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (place, entry, conversation) = app.newest();
    // Another network: every connection is a new one, and the next to sign in is the change.
    app.ask(Command::NetworkChanged(NetworkPath::Offline)).expect("offline");
    server.ask(json!({"do": "login", "as": "gmail-app-password"}));
    app.ask(Command::NetworkChanged(NetworkPath::Unmetered)).expect("back");
    std::thread::sleep(Duration::from_secs(1));
    assert!(app.change(&conversation, &place, &MailAction::Star(true)), "starred");
    let until = Instant::now() + Duration::from_secs(30);
    let refused = |server: &mut Server| server.made("login:gmail-app-password");
    let waiting = |app: &App| app.store().pending_changes(&app.account).expect("pending");
    while app.state().1.and_then(|t| t.reason) != Some("signInUnsure") {
        assert!(waiting(&app) > 0, "the change was given up: {:?}", app.state());
        assert!(Instant::now() < until, "the change never heard of it: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_secs(1));
    // What is changed while that is waited out (half an hour here) doesn't try the password again.
    let once = refused(&mut server);
    assert!(app.change(&conversation, &place, &MailAction::Star(false)) && app.change(&conversation, &place, &MailAction::Star(true)), "changed on");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(refused(&mut server), once, "a change tried the password: {:?}", app.state());
    // The person looks for mail: now it is known what the server wants.
    app.ask(Command::CheckNow(None)).expect("asked");
    let until = Instant::now() + Duration::from_secs(10);
    while app.state().0 != SyncState::SignInNeeded {
        assert!(Instant::now() < until, "never asked for the password: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.state().1.and_then(|t| t.reason), Some("appPasswordRequired"));
    // (As the server has it. The person sees what waits laid over that.)
    let starred = |app: &App| app.store().known(&app.account).expect("known").iter().any(|k| k.1 == entry && k.3);
    assert!(waiting(&app) > 0, "the change was given up");
    assert!(!starred(&app), "it can't have reached the server");
    server.ask(json!({"do": "login", "as": null}));
    app.ask(Command::CheckNow(None)).expect("asked again");
    app.in_step(&mut server, Duration::from_secs(20), "signed in again");
    let until = Instant::now() + Duration::from_secs(20);
    while !starred(&app) || waiting(&app) > 0 {
        assert!(Instant::now() < until, "the star never reached the server: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// While a refused password is waited out, nothing but the round tries it: not a mail that is opened
/// and isn't here yet, not a draft that is saved to the account, not a search on the server. They hear
/// of the doubt, and work again once the password is taken.
#[test]
fn nothing_else_tries_a_password_that_is_waited_out() {
    let folder = Folder::new("waited-out");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    let mut app = App::added(&folder, &server, Duration::from_secs(3_600));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    // On a metered network the newest are listed, and their texts wait until they are opened.
    app.ask(Command::NetworkChanged(NetworkPath::Metered)).expect("metered");
    let before = app.store().known(&app.account).expect("known").len();
    server.ask(json!({"do": "deliver", "user": USER, "n": 80}));
    app.ask(Command::CheckNow(None)).expect("a round");
    let until = Instant::now() + Duration::from_secs(20);
    while app.store().known(&app.account).expect("known").len() == before || app.state().0 != SyncState::Idle {
        assert!(Instant::now() < until, "the newest of eighty more: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(20));
    }
    let mails: Vec<(Key, String)> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").filter_map(|k| Some((Key::new(&app.account, app.store().conversation_for(&app.account, &k.1).ok()??), k.1))).collect();
    let begin = Command::BeginDraft { from: None, account: app.account.clone(), mode: ComposeMode::New, parent: None, id: None, went: false };
    let Ok(Answer::Draft(d)) = app.ask(begin) else { panic!("no draft") };
    server.ask(json!({"do": "login", "as": "wrong-password"}));
    let refused = |server: &mut Server| server.made("login:wrong-password");
    let _refused = app.ask(Command::CheckNow(None));
    let until = Instant::now() + Duration::from_secs(20);
    while app.state().1.and_then(|t| t.reason) != Some("signInUnsure") {
        assert!(Instant::now() < until, "never refused: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    let once = refused(&mut server);
    let mut missing = None;
    for (key, message) in &mails {
        match app.ask(Command::Hydrate { key: key.clone(), message: message.clone() }) {
            Ok(_) => {}
            Err(Fault::Provider(p)) if p.reason == "signInUnsure" => missing = Some((key.clone(), message.clone())),
            other => panic!("opened: {other:?}"),
        }
    }
    let (key, message) = missing.expect("a mail whose text isn't here");
    let fields = DraftFields { to: vec!["cid@mail.test".into()], cc: vec![], bcc: vec![], subject: "Kept".into(), body: "Hello".into() };
    let Ok(Answer::Draft(d)) = app.ask(Command::SaveDraft { from: None, id: d.id, revision: d.revision, fields }) else { panic!("not saved here") };
    let drafts = |server: &mut Server| server.ask(json!({"do": "dump", "user": USER}))["folders"]["Drafts"]["messages"].as_array().map_or(0, Vec::len);
    let before = drafts(&mut server);
    let _saved = app.ask(Command::FlushDraft { id: d.id.clone() });
    let _found = app.ask(Command::SearchServer { text: "chaos".into(), scope: "@live".into(), limit: 10 });
    let _folders = app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None });
    // Nor does the window that comes and goes hurry it, or another network.
    for on in [true, false, true] {
        app.ask(Command::SetForeground(on)).expect("the window");
    }
    for path in [NetworkPath::Offline, NetworkPath::Unmetered] {
        app.ask(Command::NetworkChanged(path)).expect("the network");
    }
    let _reread = app.ask(Command::RetryUnreadable(None));
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(refused(&mut server), once, "the password was tried again");
    server.ask(json!({"do": "login", "as": null}));
    app.ask(Command::CheckNow(None)).expect("asked");
    app.in_step(&mut server, Duration::from_secs(20), "signed in again");
    app.ask(Command::Hydrate { key, message }).expect("its text");
    // The draft too: it is saved there within its next half minute.
    let until = Instant::now() + Duration::from_secs(45);
    while drafts(&mut server) == before {
        assert!(Instant::now() < until, "the draft was never saved");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Another of the person's Macs, linked with this one: off, or fetching the mail.
struct Linked {
    fetches: bool,
}
impl inbox_engine::mesh::Peers for Linked {
    fn me(&self) -> String {
        "this-mac".into()
    }
    fn roster(&self) -> Vec<inbox_engine::mesh::PeerSeen> {
        let on = self.fetches;
        vec![inbox_engine::mesh::PeerSeen { server: "other-mac".into(), kind: inbox_engine::mesh::ServerKind::Desktop, reachable: on, heard_ms: 0, heard_ago: on.then_some(Duration::ZERO), claims: vec![] }]
    }
    fn changes<'a>(&'a self, _: &'a str, _: &'a str, _: u64, _: Option<String>, _: Duration) -> inbox_engine::mesh::PeerCall<'a, inbox_engine::mesh::Page> {
        Box::pin(async { Err(inbox_engine::mesh::PeerError::Unreachable) })
    }
    fn body<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str, _: &'a str, _: bool) -> inbox_engine::mesh::PeerCall<'a, Vec<u8>> {
        Box::pin(async { Err(inbox_engine::mesh::PeerError::Unreachable) })
    }
    fn hand<'a>(&'a self, _: &'a str, _: &'a str, _: Vec<inbox_engine::mesh::HandedJob>) -> inbox_engine::mesh::PeerCall<'a, Vec<i64>> {
        Box::pin(async { Err(inbox_engine::mesh::PeerError::Unreachable) })
    }
    fn relay<'a>(&'a self, _: &'a str, _: inbox_engine::mesh::RelayedSend) -> inbox_engine::mesh::PeerCall<'a, inbox_engine::mesh::RelayAck> {
        Box::pin(async { Err(inbox_engine::mesh::PeerError::Unreachable) })
    }
    fn claim(&self, _: inbox_engine::mesh::Claim) {}
    fn preferred(&self, _: &str) -> Option<String> {
        None
    }
}
impl App {
    /// This Mac starts again as one of two, and fetches its mail once it has listened for the other.
    fn linked(&mut self, server: &mut Server) {
        self.engine.take().expect("running").join();
        self.peers = Some(std::sync::Arc::new(Linked { fetches: false }));
        self.start();
        self.one_more(server, "linked");
    }
    /// A mail that has just come there is here soon.
    fn one_more(&mut self, server: &mut Server, when: &str) {
        let before = self.rows().len();
        server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
        let until = Instant::now() + Duration::from_secs(45);
        while self.rows().len() <= before {
            assert!(Instant::now() < until, "{when}: no more mail comes: {:?}", self.state());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn reason(&mut self, limit: Duration, wanted: Option<&str>) {
        let until = Instant::now() + limit;
        while self.state().1.and_then(|t| t.reason) != wanted {
            assert!(Instant::now() < until, "never {wanted:?}: {:?}", self.state());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// The server turns the right password down for a moment, and in that moment this Mac sleeps or
    /// starts again. Then it takes it: the mail comes, and an email that waited goes.
    fn stopped_while_refused(name: &str, stop: impl Fn(&mut App, &mut Server)) {
        let folder = Folder::new(name);
        let Some(mut server) = Server::start(&folder, 1, None) else { return };
        server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
        // (A refusal is waited out for half of this, and then for twice as long as it.)
        let mut app = App::add(&folder, &server, Duration::from_secs(4), true);
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        app.linked(&mut server);
        let op = app.send("Waits for the password");
        server.ask(json!({"do": "login", "as": "wrong-password"}));
        app.reason(Duration::from_secs(20), Some("signInUnsure"));
        stop(&mut app, &mut server);
        app.one_more(&mut server, name);
        let until = Instant::now() + Duration::from_secs(45);
        while app.sending(op).0 != "accepted" {
            assert!(Instant::now() < until, "it never went: {:?} {:?}", app.sending(op), app.state());
            std::thread::sleep(Duration::from_millis(100));
        }
        let mid = app.sending(op).1;
        assert_eq!(server.sent(&mid), 1);
        app.reason(Duration::from_secs(10), None);
    }
}

/// With linked Macs nothing is fetched after a sleep before one look at the server was answered. That
/// look was kept out while a refused password was waited out, and only a round could end that: neither
/// ever came.
#[test]
fn a_linked_mac_that_slept_while_refused_goes_on() {
    App::stopped_while_refused("slept-refused", |app, server| {
        let mesh = app.engine.as_ref().expect("running").mesh();
        let run = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        run.block_on(mesh.leaving(inbox_engine::mesh::Why::Sleep));
        server.ask(json!({"do": "login", "as": null}));
        mesh.back();
    });
}
#[test]
fn a_linked_mac_that_started_again_while_refused_goes_on() {
    App::stopped_while_refused("restarted-refused", |app, server| {
        app.engine.take().expect("running").join();
        server.ask(json!({"do": "login", "as": null}));
        app.start();
    });
}

/// The person is asked, puts it right at the provider and presses Try again or Check for New Mail. A
/// linked Mac has let go of the account by then, and tries the kept password all the same: once.
#[test]
fn a_press_on_a_linked_mac_tries_the_kept_password() {
    for again in [true, false] {
        let folder = Folder::new(if again { "linked-again" } else { "linked-check" });
        let Some(mut server) = Server::start(&folder, 1, None) else { return };
        let mut app = App::added(&folder, &server, Duration::from_secs(1));
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        app.linked(&mut server);
        server.ask(json!({"do": "login", "as": "wrong-password"}));
        let refused = |server: &mut Server| server.made("login:wrong-password");
        let until = Instant::now() + Duration::from_secs(30);
        while app.state().0 != SyncState::SignInNeeded {
            assert!(Instant::now() < until, "never asked: {:?}", app.state());
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_secs(3));
        let once = refused(&mut server);
        std::thread::sleep(Duration::from_secs(8));
        assert_eq!(refused(&mut server), once, "tried by itself");
        let press = |app: &mut App| if again { app.ask(Command::Sync(app.account.clone())) } else { app.ask(Command::CheckNow(None)) };
        // In vain: one try, and an answer.
        assert_eq!(press(&mut app).is_err(), again);
        let until = Instant::now() + Duration::from_secs(10);
        while refused(&mut server) == once {
            assert!(Instant::now() < until, "the press tried nothing");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!((refused(&mut server), app.state().0), (once + 1, SyncState::SignInNeeded));
        server.ask(json!({"do": "login", "as": null}));
        let _pressed = press(&mut app);
        app.one_more(&mut server, "pressed");
        assert_eq!(app.state().1.map(|t| t.kind), None);
    }
}

impl App {
    /// A linked Mac whose password was refused until the person is asked. They press Try again, and the
    /// server takes four seconds to say no once more. Whatever comes after it is taken.
    fn pressed_and_waiting(folder: &Folder, server: &mut Server) -> App {
        let mut app = App::added(folder, server, Duration::from_secs(1));
        app.in_step(server, Duration::from_secs(30), "the first sync");
        app.linked(server);
        server.ask(json!({"do": "login", "as": "wrong-password"}));
        let until = Instant::now() + Duration::from_secs(30);
        while app.state().0 != SyncState::SignInNeeded {
            assert!(Instant::now() < until, "never asked: {:?}", app.state());
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_secs(2));
        server.ask(json!({"do": "login", "as": "wrong-password", "once_after_ms": 4_000}));
        let tried = server.made("login:wrong-password");
        let account = app.account.clone();
        app.engine.as_mut().expect("running").submit(Command::Sync(account)).expect("pressed");
        let until = Instant::now() + Duration::from_secs(10);
        while server.made("login:wrong-password") == tried {
            assert!(Instant::now() < until, "the press tried nothing");
            std::thread::sleep(Duration::from_millis(20));
        }
        app
    }
}

/// An account that is removed is signed out at once, not when its connections have waited long enough
/// for work that never comes. Another at the same server goes on with those it has.
#[test]
fn a_removed_account_is_signed_out_at_once() {
    const OTHER: &str = "fox@mail.test";
    let folder = Folder::new("signed-out");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    let mut app = App::added(&folder, &server, Duration::from_millis(500));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    let first = app.account.clone();
    app.ask(Command::Add(AccountInput::Imap(ImapInput {
        name: "fox".into(),
        host: "127.0.0.1".into(),
        user: OTHER.into(),
        port: u16::try_from(server.ports["imap_tls"].as_u64().expect("port")).expect("port"),
        tls: Tls::Implicit,
        password: Zeroizing::new("app-pass-1234".into()),
        test_ca: Some(server.ports["cert"].as_str().expect("cert").into()),
        fixture_secret_file: true,
        smtp: None,
        receive_only: true,
    })))
    .expect("the second account");
    let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
    app.account = d.accounts.iter().find(|a| a.info.id != first).expect("the second").info.id.clone();
    let until = Instant::now() + Duration::from_secs(30);
    while app.state().0 != SyncState::Idle || app.rows().is_empty() {
        assert!(Instant::now() < until, "the second account: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(3));
    let open = |server: &mut Server, user: &str| server.ask(json!({"do": "stats"}))["open"][user].as_u64().unwrap_or(0);
    assert!(open(&mut server, USER) > 0 && open(&mut server, OTHER) > 0, "both have connections that wait for more");
    let signed_in = server.count("LOGIN");
    app.ask(Command::Remove(first)).expect("removed");
    let until = Instant::now() + Duration::from_secs(5);
    while open(&mut server, USER) > 0 {
        assert!(Instant::now() < until, "{} still signed in", open(&mut server, USER));
        std::thread::sleep(Duration::from_millis(50));
    }
    let before = app.rows().len();
    server.ask(json!({"do": "deliver", "user": OTHER, "n": 1}));
    let until = Instant::now() + Duration::from_secs(20);
    while app.rows().len() <= before {
        assert!(Instant::now() < until, "the other account: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(server.count("LOGIN"), signed_in, "the other account signed in anew");
}

/// Two accounts can have one name: a copy from a linked Mac keeps its own. The new password goes to the
/// one it was given for, also where the other's name is that one's id.
#[test]
fn a_new_password_goes_to_the_account_it_was_given_for() {
    const OTHER: &str = "fox@mail.test";
    let folder = Folder::new("one-name");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::added(&folder, &server, Duration::from_secs(3_600));
    let first = app.account.clone();
    let port = u16::try_from(server.ports["imap_tls"].as_u64().expect("port")).expect("port");
    let cert: PathBuf = server.ports["cert"].as_str().expect("cert").into();
    // (Listed before the first one, by its id.)
    app.ask(Command::Add(AccountInput::Imap(ImapInput { name: "ant".into(), host: "127.0.0.1".into(), user: OTHER.into(), port, tls: Tls::Implicit, password: Zeroizing::new("app-pass-1234".into()), test_ca: Some(cert), fixture_secret_file: true, smtp: None, receive_only: true }))).expect("the second account");
    app.engine.take().expect("running").join();
    // (As a linked Mac's copy brings its name along: no rename would give it.)
    let mailbox = app.profile.join("inbox.sqlite").to_string_lossy().into_owned();
    server.ask(json!({"do": "same_name", "mailbox": mailbox, "account": "ant", "name": first}));
    app.start();
    // (Not the one it has: a connection signed in with that may answer, and no sign-in is seen.)
    let refused = app.ask(Command::SetImapPassword { account: first.clone(), password: Zeroizing::new("not-the-password".into()), outgoing: None });
    assert!(refused.is_err(), "{refused:?}");
    let tried = server.ask(json!({"do": "stats"}))["wrong"].clone();
    assert!(tried.as_array().is_some_and(|t| !t.is_empty() && t.iter().all(|who| who == USER)), "it went to the other one's server: {tried}");
    // By the name alone nobody can tell which: it is asked for by its id.
    assert!(app.ask(Command::SetImapPassword { account: "ant".into(), password: Zeroizing::new("app-pass-1234".into()), outgoing: None }).is_ok());
}

/// Microsoft's token page: whoever comes with a code is this address.
fn token_page(address: &'static str) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    let page = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let base = format!("http://{}", page.local_addr().expect("its address"));
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let who = URL_SAFE_NO_PAD.encode(json!({"email": address}).to_string());
        let body = json!({"access_token": "made-up", "refresh_token": "made-up-too", "expires_in": 3600, "id_token": format!("x.{who}.x")}).to_string();
        for mut asked in page.incoming().flatten() {
            let mut heard = vec![];
            let mut some = [0; 4096];
            // (To the end of what it sends: its length is in the headers.)
            while let Ok(n @ 1..) = asked.read(&mut some) {
                heard.extend_from_slice(&some[..n]);
                let text = String::from_utf8_lossy(&heard).to_ascii_lowercase();
                let long = text.split("content-length: ").nth(1).and_then(|l| l.split("\r\n").next()).and_then(|l| l.parse::<usize>().ok()).unwrap_or(0);
                if text.split_once("\r\n\r\n").is_some_and(|(_, rest)| rest.len() >= long) {
                    break;
                }
            }
            let _heard = write!(asked, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    base
}

/// A Microsoft account is being signed in again, its page open in the browser, and is removed meanwhile.
/// Then the page is finished: the account stays removed, and no other gets its sign-in.
#[test]
fn a_removed_account_is_not_brought_back_by_a_sign_in_still_open() {
    let folder = Folder::new("ms-removed");
    let Some(server) = Server::start(&folder, 1, None) else { return };
    let mut app = App { engine: None, profile: folder.0.join("profile"), account: String::new(), poll: Duration::from_secs(3_600), peers: None };
    app.start();
    let port = |name: &str| u16::try_from(server.ports[name].as_u64().expect("port")).expect("port");
    let authority = token_page(USER);
    let ask_in = |app: &mut App, name: &str| {
        let input = inbox_api::MicrosoftInput {
            name: name.into(),
            client: inbox_api::MicrosoftClient::Own { app: "00000000-0000-4000-8000-000000000000".into(), tenant: "common".into() },
            paste: true,
            authority: Some(authority.clone()),
            imap: Some(("127.0.0.1".into(), port("imap_tls"))),
            smtp: Some(("127.0.0.1".into(), port("smtp_tls"))),
            test_ca: Some(server.ports["cert"].as_str().expect("cert").into()),
        };
        let engine = app.engine.as_mut().expect("running");
        let id = engine.submit(Command::Add(AccountInput::Microsoft(input))).expect("begun");
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < until, "no page");
            match engine.try_event() {
                Some(Event::Authorization(page)) if page.request == id => {
                    let part = |name: &str| page.url.split(['?', '&']).find_map(|p| p.strip_prefix(&format!("{name}="))).expect("in the page's address").replace("%3A", ":").replace("%2F", "/");
                    return (id, format!("{}?code=made-up&state={}", part("redirect_uri"), part("state")));
                }
                Some(Event::Reply { id: got, result }) if got == id => panic!("{result:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    };
    let finish = |app: &mut App, (id, url): (u64, String)| {
        let engine = app.engine.as_mut().expect("running");
        engine.submit(Command::GoogleRedirect { request: id, url: Zeroizing::new(url) }).expect("pasted");
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < until, "no end");
            match engine.try_event() {
                Some(Event::Reply { id: got, result }) if got == id => return result,
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    };
    let accounts = |app: &mut App| {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        d.accounts.iter().filter(|a| a.info.kind != "synthetic").map(|a| (a.info.id.clone(), a.info.name.clone())).collect::<Vec<_>>()
    };
    let page = ask_in(&mut app, "Work");
    assert!(matches!(finish(&mut app, page), Ok(Answer::Connected)));
    let [(id, _)] = &accounts(&mut app)[..] else { panic!("one account") };
    // Signed in again by its new name, as any other is: its name stays.
    app.ask(Command::RenameAccount { account: id.clone(), name: "Office".into() }).expect("renamed");
    let page = ask_in(&mut app, "Office");
    assert!(matches!(finish(&mut app, page), Ok(Answer::Connected)));
    assert_eq!(accounts(&mut app), [(id.clone(), "Office".to_owned())]);
    // Removed with the page still open.
    let page = ask_in(&mut app, "Office");
    app.ask(Command::Remove(id.clone())).expect("removed");
    let ended = finish(&mut app, page);
    assert_eq!(accounts(&mut app), [], "it came back: {ended:?}");
    assert!(matches!(ended, Err(Fault::Stale)), "{ended:?}");
}

/// An invitation comes while Aplos runs, and nobody opens it: it can be accepted from its row. Then a
/// mail of its own calls the event off, not opened either: there's nothing to accept any more, and no
/// answer goes out, however it is asked for. (A calendar part without a name, as Outlook sends it.)
#[test]
fn invitations_are_read_as_they_come() {
    let folder = Folder::new("invited");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(500), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    let now = i64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("time").as_millis()).expect("ms");
    let mail = |kind: &str, sequence: u32| {
        let ics = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Test//EN\r\nMETHOD:{kind}\r\nBEGIN:VEVENT\r\nUID:kick@work.example\r\nSEQUENCE:{sequence}\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:20990110T100000Z\r\nDTEND:20990110T110000Z\r\nSUMMARY:Kick-off\r\nORGANIZER:mailto:ben@work.example\r\nATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{USER}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
        format!("From: Ben <ben@work.example>\r\nTo: {USER}\r\nSubject: Kick-off {kind}\r\nMessage-ID: <{kind}@work.example>\r\nDate: {{now}}\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nKick-off\r\n--b\r\nContent-Type: text/calendar; method={kind}; charset=utf-8\r\n\r\n{ics}--b--\r\n")
    };
    let known = |app: &App| app.store().known(&app.account).expect("known").into_iter().map(|k| k.1).collect::<BTreeSet<_>>();
    let before = known(&app);
    server.ask(json!({"do": "put", "user": USER, "in": "INBOX", "raw": mail("REQUEST", 0)}));
    let until = Instant::now() + Duration::from_secs(20);
    let invitation = loop {
        if let Some(e) = known(&app).difference(&before).next().cloned() && app.store().invitation_open(&app.account, &e, now).expect("asked") == Some(true) {
            break e;
        }
        assert!(Instant::now() < until, "it was never read: {:?}", known(&app).difference(&before).collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(50));
    };
    server.ask(json!({"do": "put", "user": USER, "in": "INBOX", "raw": mail("CANCEL", 1)}));
    let until = Instant::now() + Duration::from_secs(20);
    while app.store().invitation_open(&app.account, &invitation, now).expect("asked") != Some(false) {
        assert!(Instant::now() < until, "that it was called off was never read");
        std::thread::sleep(Duration::from_millis(50));
    }
    let key = Key::new(&app.account, app.store().conversation_for(&app.account, &invitation).expect("conversation").expect("has one"));
    let answer = app.ask(Command::RespondInvitation { key, message: invitation, uid: String::new(), instance: None, answer: inbox_api::InvitationAnswer::Accepted });
    assert!(matches!(&answer, Err(Fault::Provider(p)) if p.reason == "invitationOff"), "{answer:?}");
}

/// Try again was pressed, and then the new password given. The late no to the old one isn't held against
/// the new.
#[test]
fn a_late_no_to_the_old_password_says_nothing_of_the_new_one() {
    let folder = Folder::new("late-no");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::pressed_and_waiting(&folder, &mut server);
    app.ask(Command::SetImapPassword { account: app.account.clone(), password: Zeroizing::new("app-pass-1234".into()), outgoing: None }).expect("the new password");
    let until = Instant::now() + Duration::from_secs(7);
    while Instant::now() < until {
        let (state, trouble, _) = app.state();
        assert!(trouble.is_none() && state != SyncState::SignInNeeded, "{state:?} {trouble:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    app.one_more(&mut server, "with the new password");
}

/// Try again was pressed, and the Mac sleeps before the answer. Awake, the next press goes through.
#[test]
fn a_press_a_sleep_cut_off_stands_in_no_others_way() {
    let folder = Folder::new("press-slept");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::pressed_and_waiting(&folder, &mut server);
    let mesh = app.engine.as_ref().expect("running").mesh();
    let run = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    run.block_on(mesh.leaving(inbox_engine::mesh::Why::Sleep));
    mesh.back();
    std::thread::sleep(Duration::from_secs(1));
    // (Both presses wait till it is settled who fetches the mail, some 15 s. Then the first one's round
    // runs, and the other hears "already on it", which is an answer too: then once more.)
    let until = Instant::now() + Duration::from_secs(45);
    loop {
        match app.ask(Command::Sync(app.account.clone())) {
            Ok(_) => break,
            Err(Fault::Full) if Instant::now() < until => std::thread::sleep(Duration::from_millis(200)),
            other => panic!("{other:?}"),
        }
    }
    app.one_more(&mut server, "pressed after the sleep");
}

/// The other Mac fetches the mail. This one hears a refusal as it looks whether it could: it waits,
/// looks again at its time, and once the password is taken nothing of it is left.
#[test]
fn a_linked_mac_that_follows_forgets_a_refusal() {
    let folder = Folder::new("follows-refused");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_secs(8), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    // Mail whose text isn't here: on a metered network it waits until it is opened.
    app.ask(Command::NetworkChanged(NetworkPath::Metered)).expect("metered");
    let before = app.store().known(&app.account).expect("known").len();
    server.ask(json!({"do": "deliver", "user": USER, "n": 40}));
    app.ask(Command::CheckNow(None)).expect("a round");
    let until = Instant::now() + Duration::from_secs(20);
    while app.store().known(&app.account).expect("known").len() == before || app.state().0 != SyncState::Idle {
        assert!(Instant::now() < until, "the newest of forty more: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(20));
    }
    app.engine.take().expect("running").join();
    app.peers = Some(std::sync::Arc::new(Linked { fetches: true }));
    server.ask(json!({"do": "login", "as": "wrong-password"}));
    app.start();
    let leads = inbox_engine::mesh::Claim { account: app.account.clone(), server: "other-mac".into(), term: 7, role: inbox_engine::mesh::Role::Lead, signed_in: true, seq: 1, caught_up: true, release: false, final_seq: None, ready: true };
    let mesh = app.engine.as_ref().expect("running").mesh();
    mesh.heard(leads);
    app.reason(Duration::from_secs(30), Some("signInUnsure"));
    server.ask(json!({"do": "login", "as": null}));
    app.reason(Duration::from_secs(30), None);
    let mine = mesh.claims().into_iter().find(|c| c.account == app.account).expect("its claim");
    assert_eq!((mine.role, mine.signed_in), (inbox_engine::mesh::Role::Follow, true));
    // What this Mac does itself works again: a mail is opened (the other Mac hasn't its text), and one
    // written here goes.
    let fetched = server.count("UID FETCH");
    let known = app.store().known(&app.account).expect("known");
    for (_, entry, ..) in known.into_iter().filter(|k| folder_name(&k.0) == "INBOX") {
        let conversation = app.store().conversation_for(&app.account, &entry).expect("conversation").expect("has one");
        let key = Key::new(&app.account, conversation);
        app.ask(Command::Hydrate { key, message: entry }).expect("its text");
        if server.count("UID FETCH") > fetched {
            break;
        }
    }
    assert!(server.count("UID FETCH") > fetched, "nothing was read there");
    let op = app.send("Written on the one that follows");
    let until = Instant::now() + Duration::from_secs(45);
    while app.sending(op).0 != "accepted" {
        assert!(Instant::now() < until, "it never went: {:?} {:?}", app.sending(op), app.state());
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A start asks for the new mail first. Which folders may be written to is one question for each
/// folder, and with thirty of them the night's mail waited for all the answers. A folder that may
/// not be written to is asked about once, not in every round.
#[test]
fn a_start_asks_for_the_new_mail_before_every_folders_rights() {
    let folder = Folder::new("rights");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    for n in 0..30 {
        server.ask(json!({"do": "folder", "user": USER, "make": format!("Folder {n:02}")}));
    }
    server.ask(json!({"do": "quirk", "read_only": ["Folder 07"]}));
    let mut app = App::added(&folder, &server, Duration::from_millis(100));
    app.in_step(&mut server, Duration::from_secs(60), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let order = |server: &mut Server| server.ask(json!({"do": "order"}))["order"].as_array().expect("order").iter().map(|v| v.as_str().unwrap_or("").to_owned()).collect::<Vec<_>>();
    let rights = |asked: &[String]| asked.iter().filter(|c| c.contains(": SELECT ")).count();

    drop(app.engine.take().expect("running").join());
    server.ask(json!({"do": "deliver", "user": USER, "n": 5}));
    order(&mut server);
    app.start();
    app.in_step(&mut server, Duration::from_secs(30), "after a start");
    std::thread::sleep(Duration::from_millis(500));
    let asked = order(&mut server);
    let mail = asked.iter().position(|c| c.starts_with("INBOX: UID FETCH")).expect("the inbox was asked");
    assert!(rights(&asked[..mail]) == 0, "{} folders were asked about before the new mail: {:?}", rights(&asked[..mail]), &asked[..mail]);
    assert!(rights(&asked) >= 30, "the rights are asked for all the same: {}", rights(&asked));

    // Rounds go on, ten a second.
    std::thread::sleep(Duration::from_secs(2));
    let asked = order(&mut server);
    assert!(asked.iter().any(|c| c.contains(": EXAMINE ") || c.contains("STATUS")), "rounds went on: {asked:?}");
    assert!(rights(&asked) <= 3, "asked again without a reason: {}", rights(&asked));
}

/// New mail found between two changes can bring a change of its own (here the screener's): that one
/// goes next. It was begun twice, and the second begin called the account in trouble, with the first
/// still on its way.
#[test]
fn a_change_that_new_mail_brings_is_begun_once() {
    let folder = Folder::new("brings");
    let Some(mut server) = Server::start(&folder, 1, Some("-IDLE")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 8}));
    let mut app = App::added(&folder, &server, Duration::from_secs(1));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    app.ask(Command::Screener { on: true }).expect("on");
    std::thread::sleep(Duration::from_millis(1_500));
    let inbox: Vec<(String, String)> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").filter_map(|k| Some((k.0, app.store().conversation_for(&app.account, &k.1).ok()??))).take(8).collect();
    server.ask(json!({"do": "chaos", "slow_ms": 40}));
    let (began, mut strangers) = (Instant::now(), 0);
    let mut troubles = vec![];
    for turn in 0.. {
        for (i, (place, conversation)) in inbox.iter().enumerate() {
            let _made = app.change(conversation, place, &MailAction::Star((i + turn) % 2 == 0));
            if strangers < 6 && began.elapsed() > Duration::from_millis(1_000 + 2_000 * strangers) {
                strangers += 1;
                let raw = format!("From: New {strangers} <new{strangers}@stranger{strangers}.example>\r\nTo: Bea <bea@mail.test>\r\nSubject: Hello {strangers}\r\nMessage-ID: <stranger-{strangers}@x.example>\r\nDate: {{now}}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHi Bea, we met on Sunday. Coffee next week?\r\n");
                server.ask(json!({"do": "put", "user": USER, "in": "INBOX", "raw": raw}));
            }
            if let (SyncState::Retry { cause, .. }, ..) = app.state() {
                troubles.push(format!("{cause:?} after {:?}", began.elapsed()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if began.elapsed() > Duration::from_secs(20) {
            break;
        }
    }
    assert!(troubles.is_empty(), "in trouble with nothing wrong: {troubles:?}");
    server.ask(json!({"do": "calm"}));
    app.in_step(&mut server, Duration::from_secs(60), "once the changes stopped");
}

/// A draft begun in another program and open here; `mid` is the other program's.
struct Elsewhere {
    server: Server,
    app: App,
    draft: inbox_api::Draft,
    _folder: Folder,
}
const BEGUN: &str = "lease@mail.test";
impl Elsewhere {
    fn raw(mid: &str) -> String {
        format!("From: Bea <bea@mail.test>\r\nTo: Cid <cid@mail.test>\r\nSubject: The lease\r\nMessage-ID: <{mid}>\r\nDate: {{now}}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHere it is.\r\n")
    }
    fn opened(name: &str) -> Option<Self> {
        let folder = Folder::new(name);
        let mut server = Server::start(&folder, 1, None)?;
        server.ask(json!({"do": "put", "user": USER, "in": "Drafts", "raw": Self::raw(BEGUN)}));
        // (It looks for mail once, at first: whatever happens elsewhere, it hasn't seen.)
        let mut app = App::add(&folder, &server, Duration::from_secs(3_600), true);
        app.in_step(&mut server, Duration::from_secs(30), "the first sync");
        app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
        let known = app.store().known(&app.account).expect("known");
        // (The newest: there are others.)
        let uid = |e: &str| e.rsplit(':').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
        let entry = known.iter().filter(|k| folder_name(&k.0) == "Drafts").map(|k| k.1.clone()).max_by_key(|e| uid(e)).expect("the draft");
        let conversation = app.store().conversation_for(&app.account, &entry).expect("conversation").expect("its conversation");
        app.ask(Command::Hydrate { key: Key::new(&app.account, conversation), message: entry.clone() }).expect("its text");
        let Ok(Answer::Draft(draft)) = app.ask(Command::ContinueDraft { account: app.account.clone(), entry }) else { panic!("not opened") };
        assert_eq!(draft.fields.subject, "The lease");
        Some(Self { server, app, draft, _folder: folder })
    }
    /// The other program sends what it has: out of Drafts, into Sent, under this Message-ID.
    fn goes_out(&mut self, mid: &str) {
        self.gone();
        self.server.ask(json!({"do": "put", "user": USER, "in": "Sent", "raw": Self::raw(mid)}));
    }
    fn gone(&mut self) {
        self.server.ask(json!({"do": "take", "user": USER, "in": "Drafts", "mid": BEGUN}));
    }
    /// A line more, here.
    fn write(&mut self) {
        let mut fields = self.draft.fields.clone();
        fields.body.push_str("\nAnd the keys.");
        let Ok(Answer::Draft(d)) = self.app.ask(Command::SaveDraft { from: None, id: self.draft.id.clone(), revision: self.draft.revision, fields }) else { panic!("not kept") };
        self.draft = d;
    }
    /// The save to the account that follows, and what it says of the draft ("Gone": it is no more).
    fn saved(&mut self) -> String {
        self.app.ask(Command::FlushDraft { id: self.draft.id.clone() }).expect("saved now");
        self.after_the_save()
    }
    fn after_the_save(&mut self) -> String {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let said = match self.app.ask(Command::GetDraft(self.draft.id.clone())) {
                Ok(Answer::Draft(d)) => format!("{:?}", d.server),
                _ => return "Gone".into(),
            };
            let word = said.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_owned();
            if !matches!(word.as_str(), "Pending" | "Saving" | "Local") {
                return word;
            }
            assert!(Instant::now() < until, "never saved: {said}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// Send, and how it ends: "accepted", or why not.
    fn send(&mut self) -> String {
        match self.app.ask(Command::SendDraft { id: self.draft.id.clone(), revision: self.draft.revision }) {
            Ok(Answer::Submission(o)) => self.ends(o.id),
            _ => "no draft".into(),
        }
    }
    fn ends(&mut self, op: i64) -> String {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let Ok(Answer::Submission(o)) = self.app.ask(Command::Outgoing(op)) else { panic!("outgoing") };
            match (o.state.as_str(), &o.failure) {
                ("held" | "submitting" | "uncertain", _) => {}
                ("rejected", Some(inbox_api::SendFailure::SentElsewhere { .. })) => return "sent already".into(),
                ("rejected", Some(inbox_api::SendFailure::MaybeSentElsewhere { .. })) => return format!("asked {op}"),
                (state, _) => return state.to_owned(),
            }
            assert!(Instant::now() < until, "still {}: {:?}", o.state, self.app.state());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// The person says: send it anyway.
    fn anyway(&mut self, asked: &str) -> String {
        let op: i64 = asked.strip_prefix("asked ").and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("not asked: {asked}"));
        self.app.ask(Command::SendAnyway(op)).expect("anyway");
        self.ends(op)
    }
    /// The drafts here that have the line written here.
    fn kept(&mut self) -> usize {
        let Ok(Answer::DraftIds(ids)) = self.app.ask(Command::ListDrafts(self.app.account.clone())) else { panic!("no drafts") };
        ids.into_iter().filter(|id| matches!(self.app.ask(Command::GetDraft(id.clone())), Ok(Answer::Draft(d)) if d.fields.body.contains("And the keys."))).count()
    }
    /// Whether the other program's draft is still listed here.
    fn listed(&self) -> bool {
        let st = self.app.store();
        st.known(&self.app.account).expect("known").iter().any(|k| folder_name(&k.0) == "Drafts" && st.conversation_for(&self.app.account, &k.1).expect("conversation") == self.draft.thread)
    }
    /// How many went out from here.
    fn went(&mut self) -> usize {
        self.server.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").len()
    }
}

/// The other program sent it. Whether or not something was written here since, and whether or not that
/// was saved to the account, it doesn't go a second time. (The save made a new draft of it, and Send
/// took that for a draft nobody had sent.)
#[test]
fn a_draft_sent_from_elsewhere_is_not_sent_again() {
    let Some(mut e) = Elsewhere::opened("sent-as-it-was") else { return };
    e.goes_out(BEGUN);
    assert_eq!((e.send().as_str(), e.went()), ("sent already", 0), "nothing written since");
    let Ok(Answer::DraftIds(left)) = e.app.ask(Command::ListDrafts(e.app.account.clone())) else { panic!("no drafts") };
    assert!(left.is_empty(), "and nothing is kept");

    // The same when this one has heard of it, and the draft was saved here as it was (Send does).
    let Some(mut e) = Elsewhere::opened("sent-and-heard-of") else { return };
    e.goes_out(BEGUN);
    let thread = e.draft.thread.clone();
    let sent = |app: &App| app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "Sent").map(|k| k.1).find(|m| app.store().conversation_for(&app.account, m).expect("conversation") == thread);
    let until = Instant::now() + Duration::from_secs(30);
    let message = loop {
        e.app.ask(Command::CheckNow(None)).expect("looked");
        if let Some(m) = sent(&e.app) {
            break m;
        }
        assert!(Instant::now() < until, "never heard of it");
        std::thread::sleep(Duration::from_millis(100));
    };
    let conversation = e.draft.thread.clone().expect("its conversation");
    e.app.ask(Command::Hydrate { key: Key::new(&e.app.account, conversation), message }).expect("its text");
    let fields = e.draft.fields.clone();
    let Ok(Answer::Draft(d)) = e.app.ask(Command::SaveDraft { from: None, id: e.draft.id.clone(), revision: e.draft.revision, fields }) else { panic!("not kept") };
    e.draft = d;
    assert_eq!((e.send().as_str(), e.went()), ("sent already", 0), "heard of, nothing written since");
    let Ok(Answer::DraftIds(left)) = e.app.ask(Command::ListDrafts(e.app.account.clone())) else { panic!("no drafts") };
    assert!(left.is_empty(), "a second draft of what was sent");

    let Some(mut e) = Elsewhere::opened("sent-then-written") else { return };
    e.goes_out(BEGUN);
    e.write();
    assert_eq!((e.send().as_str(), e.went()), ("sent already", 0), "written, not saved to the account yet");
    assert_eq!((e.kept(), e.listed()), (1, false), "what was written here isn't lost, and is the one draft there is");

    let Some(mut e) = Elsewhere::opened("sent-then-saved") else { return };
    e.goes_out(BEGUN);
    e.write();
    let saved = e.saved();
    assert_eq!((e.send().as_str(), e.went()), ("no draft", 0), "written and saved: {saved}");
    assert_eq!(saved, "Gone", "it says that the draft was sent");
    assert_eq!((e.kept(), e.listed()), (1, false), "what was written here isn't lost, and is the one draft there is");

    // No network here while the other program sends it and a line is written.
    let Some(mut e) = Elsewhere::opened("sent-while-offline") else { return };
    e.app.ask(Command::NetworkChanged(NetworkPath::Offline)).expect("no network");
    e.goes_out(BEGUN);
    e.write();
    e.app.ask(Command::FlushDraft { id: e.draft.id.clone() }).expect("saved once it can be");
    e.app.ask(Command::NetworkChanged(NetworkPath::Unmetered)).expect("back");
    let saved = e.after_the_save();
    assert_eq!((e.send().as_str(), e.went()), ("no draft", 0), "back again: {saved}");
    assert_eq!(e.kept(), 1, "what was written here isn't lost");
}

impl Elsewhere {
    /// Saved here to the account, and another program sends just that, as it stands there.
    fn goes_out_as_saved(&mut self) {
        assert_eq!(self.saved(), "Saved");
        self.server.ask(json!({"do": "send_draft", "user": USER}));
    }
    /// A reply to the newest message in the Inbox, with a line of its own over what it quotes.
    fn replying(&mut self) {
        // (The one begun in the other program isn't needed.)
        self.app.ask(Command::DiscardDraft { id: self.draft.id.clone(), revision: self.draft.revision }).expect("put away");
        let uid = |e: &str| e.rsplit(':').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
        let entry = self.app.store().known(&self.app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").map(|k| k.1).max_by_key(|e| uid(e)).expect("a message");
        let conversation = self.app.store().conversation_for(&self.app.account, &entry).expect("conversation").expect("its conversation");
        self.app.ask(Command::Hydrate { key: Key::new(&self.app.account, conversation), message: entry.clone() }).expect("its text");
        let Ok(Answer::Draft(d)) = self.app.ask(Command::BeginDraft { from: None, account: self.app.account.clone(), mode: inbox_api::ComposeMode::Reply, parent: Some(entry), id: None, went: false }) else { panic!("no reply") };
        assert!(!d.quote.trim().is_empty(), "it quotes");
        self.draft = d;
        self.says("Here it is.\nAnd the keys.");
    }
    /// The words over the quote, saved here as the app saves them.
    fn says(&mut self, words: &str) {
        let fields = inbox_api::DraftFields { body: words.into(), ..self.draft.fields.clone() };
        let Ok(Answer::Draft(d)) = self.app.ask(Command::SaveDraftParts { id: self.draft.id.clone(), revision: self.draft.revision, fields, quote: self.draft.quote.clone(), from: None }) else { panic!("not kept") };
        self.draft = d;
    }
    fn drafts(&mut self) -> Vec<String> {
        let Ok(Answer::DraftIds(ids)) = self.app.ask(Command::ListDrafts(self.app.account.clone())) else { panic!("no drafts") };
        ids.into_iter().filter_map(|id| if let Ok(Answer::Draft(d)) = self.app.ask(Command::GetDraft(id)) { Some(d.authored_body().to_owned()) } else { None }).collect()
    }
}

/// Another program sends the draft word for word as it was saved from here. The app saves it once more
/// unchanged (a quit does), or the person presses Send: it went, and there is no second draft of it, which
/// one Send would have sent again. A word taken out here since is a correction, and stays.
#[test]
fn a_draft_sent_from_elsewhere_word_for_word_leaves_no_second_one() {
    let words = "Here it is.\nAnd the keys.";
    for reply in [false, true] {
        for then in ["saved", "sent", "corrected"] {
            let Some(mut e) = Elsewhere::opened(&format!("whole-{reply}-{then}")) else { return };
            if reply {
                e.replying();
            } else {
                e.write();
            }
            e.goes_out_as_saved();
            match then {
                "sent" => assert_eq!((e.send().as_str(), e.went()), ("sent already", 0), "reply {reply}"),
                _ => {
                    e.says(if then == "saved" { words } else { "Here it is.\nAnd keys." });
                    assert_eq!(e.saved(), "Gone", "reply {reply}, {then}");
                }
            }
            let left: Vec<String> = e.drafts().iter().map(|d| d.trim().to_owned()).collect();
            assert_eq!(left, if then == "corrected" { vec!["Here it is.\nAnd keys.".to_owned()] } else { vec![] }, "reply {reply}, {then}");
            assert_eq!(e.went(), 0);
        }
    }
}

/// Whatever was done here that the sent message doesn't show stays: words typed while the two are being
/// compared, somebody added in Bcc (Sent doesn't say whether they got it). Saved here twice before another
/// program sends it, it is still one draft, and goes.
#[test]
fn what_a_sent_draft_does_not_show_stays() {
    let words = "Here it is.\nAnd the keys.";
    let Some(mut e) = Elsewhere::opened("typed-meanwhile") else { return };
    e.write();
    e.goes_out_as_saved();
    e.says(words);
    e.server.ask(json!({"do": "hold", "asked": r"^UID FETCH .*PEEK", "after": "^EXAMINE", "in": "Sent", "user": USER}));
    e.app.ask(Command::FlushDraft { id: e.draft.id.clone() }).expect("saved now");
    let until = Instant::now() + Duration::from_secs(10);
    while e.server.made("held") == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    e.says(&format!("{words} One more."));
    e.server.ask(json!({"do": "let_go"}));
    assert_eq!(e.after_the_save(), "Gone");
    assert_eq!(e.drafts().iter().map(|d| d.trim()).collect::<Vec<_>>(), [format!("{words} One more.")], "typed while it was compared");

    let Some(mut e) = Elsewhere::opened("saved-twice") else { return };
    e.write();
    assert_eq!(e.saved(), "Saved");
    e.says(&format!("{words} One more."));
    e.goes_out_as_saved();
    e.says(&format!("{words} One more."));
    assert_eq!(e.saved(), "Gone");
    assert!(e.drafts().is_empty(), "saved twice before: {:?}", e.drafts());

    let Some(mut e) = Elsewhere::opened("bcc-since") else { return };
    e.write();
    e.goes_out_as_saved();
    let fields = inbox_api::DraftFields { bcc: vec!["eve@mail.test".into()], body: words.into(), ..e.draft.fields.clone() };
    let Ok(Answer::Draft(d)) = e.app.ask(Command::SaveDraftParts { id: e.draft.id.clone(), revision: e.draft.revision, fields, quote: String::new(), from: None }) else { panic!("not kept") };
    e.draft = d;
    assert_eq!(e.saved(), "DeletedElsewhere", "it says that it's gone there");
    assert_eq!(e.drafts().len(), 1, "Eve hasn't got it, as far as anybody knows");
    let asked = e.send();
    assert_eq!(e.went(), 0, "and nothing goes by itself: {asked}");
    assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1));
}

/// The other program sends other words and only marks the draft deleted. What stands there still is our own
/// draft: it proves nothing about what went, and the words here stay. Sent as it was, it goes all the same.
#[test]
fn a_draft_only_marked_deleted_is_not_what_went() {
    let words = "Here it is.\nAnd the keys.";
    for changed in [true, false] {
        let Some(mut e) = Elsewhere::opened(&format!("marked-{changed}")) else { return };
        e.write();
        assert_eq!(e.saved(), "Saved");
        let changes = if changed { json!([["And the keys.", "And the car."]]) } else { json!([]) };
        e.server.ask(json!({"do": "send_draft", "user": USER, "marks": true, "changed": changes}));
        e.says(words);
        assert_eq!(e.saved(), "Gone", "changed {changed}");
        let left: Vec<String> = e.drafts().iter().map(|d| d.trim().to_owned()).collect();
        assert_eq!(left, if changed { vec![words.to_owned()] } else { vec![] }, "changed {changed}");
    }
}

/// Found gone from the account because it was sent there, what was changed here stays as a draft. That one says
/// where it comes from for as long as it stands, also after a restart, and Send asks each time: with somebody
/// added in Bcc, with other words, and where the sent message can't be read.
#[test]
fn what_is_left_of_a_draft_sent_from_elsewhere_is_asked_about_each_time() {
    // (Whether a draft, or its row in Drafts, says that it may have gone.)
    let says = |v: serde_json::Value| v["went"].is_string() || v["went"] == json!(true);
    let one = |way: &str| {
        let Some(mut e) = Elsewhere::opened(&format!("left-{way}")) else { return };
        if matches!(way, "bcc-saved" | "unread") {
            e.write();
            e.goes_out_as_saved();
        } else {
            e.goes_out(BEGUN);
        }
        let mut fields = e.draft.fields.clone();
        match way {
            "words" => fields.body.push_str("\nAnd the car."),
            "unread" => drop(e.server.ask(json!({"do": "unread", "in": "Sent"}))),
            _ => fields.bcc = vec!["eve@mail.test".into()],
        }
        let Ok(Answer::Draft(d)) = e.app.ask(Command::SaveDraft { from: None, id: e.draft.id.clone(), revision: e.draft.revision, fields }) else { panic!("not kept") };
        e.draft = d;
        let said = e.saved();
        assert!(matches!(said.as_str(), "Gone" | "DeletedElsewhere" | "Waiting"), "{way}: {said}");
        let mut left = |e: &mut Elsewhere, when: &str| {
            let Ok(Answer::DraftIds(ids)) = e.app.ask(Command::ListDrafts(e.app.account.clone())) else { panic!("no drafts") };
            assert_eq!(ids.len(), 1, "{way}, {when}");
            let Ok(Answer::Draft(d)) = e.app.ask(Command::GetDraft(ids[0].clone())) else { panic!("no draft") };
            assert!(says(serde_json::to_value(&d).expect("json")), "{way}, {when}: the draft doesn't say it");
            let Ok(Answer::DraftRows(rows)) = e.app.ask(Command::DraftRows { account: Some(e.app.account.clone()), limit: 50 }) else { panic!("no rows") };
            let row = rows.iter().find(|r| r.id == d.id).expect("its row");
            assert!(says(serde_json::to_value(row).expect("json")), "{way}, {when}: Drafts doesn't say it");
            e.draft = d;
        };
        left(&mut e, "found");
        // Written in again, and saved to the account as any draft is.
        let mut fields = e.draft.fields.clone();
        fields.subject.push_str(", again");
        let Ok(Answer::Draft(d)) = e.app.ask(Command::SaveDraft { from: None, id: e.draft.id.clone(), revision: e.draft.revision, fields }) else { panic!("not kept") };
        e.draft = d;
        if said == "Gone" {
            assert_eq!(e.saved(), "Saved", "{way}");
        }
        left(&mut e, "written in again");
        e.app.restart();
        left(&mut e, "after a restart");
        let asked = e.send();
        assert_eq!(e.went(), 0, "{way}: it went by itself: {asked}");
        // Edit: the app begins a draft of its own with the words, and Send asks again.
        let op: i64 = asked.strip_prefix("asked ").and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{way}, not asked: {asked}"));
        e.app.ask(Command::DiscardHeldSend(op)).expect("ended");
        let begin = Command::BeginDraft { from: None, account: e.app.account.clone(), mode: ComposeMode::New, parent: None, id: Some(inbox_mail::new_id()), went: true };
        let Ok(Answer::Draft(d)) = e.app.ask(begin) else { panic!("no draft") };
        let Ok(Answer::Draft(d)) = e.app.ask(Command::SaveDraft { from: None, id: d.id, revision: d.revision, fields: e.draft.fields.clone() }) else { panic!("not kept") };
        e.draft = d;
        left(&mut e, "a draft again");
        let asked = e.send();
        assert_eq!(e.went(), 0, "{way}: it went by itself, the second time: {asked}");
        assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1), "{way}");
    };
    // (Two at a time: each has a mail server of its own.)
    std::thread::scope(|all| {
        for ways in [["bcc", "words"], ["bcc-saved", "unread"]] {
            all.spawn(move || ways.into_iter().for_each(one));
        }
    });
}

/// Such a draft given to another server, which never heard of it (the app went over to another of the
/// person's computers): it goes on saying so there, and Send asks.
#[test]
fn what_is_left_is_asked_about_on_another_server_too() {
    let Some(mut e) = Elsewhere::opened("carried") else { return };
    let fields = inbox_api::DraftFields { to: vec!["ben@mail.test".into()], subject: "The keys".into(), body: "Here it is.".into(), ..Default::default() };
    let put = Command::PutDraft { id: inbox_mail::new_id(), account: e.app.account.clone(), mode: ComposeMode::New, parent: None, from: None, revision: 3, fields, quote: String::new(), went: true };
    let Ok(Answer::Draft(d)) = e.app.ask(put) else { panic!("not taken") };
    assert!(d.went.is_some());
    e.draft = d;
    let asked = e.send();
    assert_eq!(e.went(), 0, "it went by itself: {asked}");
    assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1));
}

/// The message in Sent can't be read, so nobody can say whether these words are in it: the person is asked,
/// and what they say counts, once.
#[test]
fn a_sent_message_that_cannot_be_read_is_asked_about_once() {
    let Some(mut e) = Elsewhere::opened("unread") else { return };
    e.write();
    e.goes_out_as_saved();
    e.server.ask(json!({"do": "unread", "in": "Sent"}));
    let asked = e.send();
    assert_eq!(e.went(), 0, "it went by itself: {asked}");
    assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1));
    // The same on saving: tried again a few times, for it may be readable then. After that the draft stands, and
    // says that it's gone there.
    let Some(mut e) = Elsewhere::opened("unread-saved") else { return };
    e.write();
    e.goes_out_as_saved();
    e.server.ask(json!({"do": "unread", "in": "Sent"}));
    e.says("Here it is.\nAnd the keys.");
    let (mut said, mut waited) = (e.saved(), 0);
    while said == "Waiting" && waited < 40 {
        waited += 1;
        std::thread::sleep(Duration::from_millis(250));
        said = e.saved();
    }
    assert_eq!(said, "DeletedElsewhere", "the tries end");
    assert!(waited > 0, "it is tried again first");
    let tries = e.server.made("unread");
    assert!((2..=6).contains(&tries), "tried {tries} times");
    assert_eq!(e.drafts().len(), 1);
}

/// Many programs send under a new Message-ID. Then nobody can be sure, and the person is asked; also
/// after they kept a draft that was said to be gone. If they say so, it goes, once.
#[test]
fn a_draft_that_may_have_been_sent_from_elsewhere_is_asked_about() {
    let Some(mut e) = Elsewhere::opened("other-id") else { return };
    e.goes_out("another@mail.test");
    e.write();
    assert_eq!(e.saved(), "DeletedElsewhere");
    let asked = e.send();
    assert_eq!(e.went(), 0, "it went a second time by itself: {asked}");
    assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1));

    let Some(mut e) = Elsewhere::opened("other-id-kept") else { return };
    e.goes_out("another@mail.test");
    e.write();
    assert_eq!(e.saved(), "DeletedElsewhere");
    e.app.ask(Command::ResolveDraft { id: e.draft.id.clone(), keep: inbox_api::DraftKeep::Local }).expect("kept");
    assert_eq!(e.after_the_save(), "Saved");
    let asked = e.send();
    assert_eq!(e.went(), 0, "it went a second time by itself: {asked}");
    assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1));
}

/// The other program still had it open when it was saved from here, and sends what it had: the draft
/// saved from here stays in Drafts, and the message is in Sent all the same.
#[test]
fn a_draft_sent_from_elsewhere_after_it_was_saved_here_is_asked_about() {
    let Some(mut e) = Elsewhere::opened("sent-later") else { return };
    e.write();
    assert_eq!(e.saved(), "Saved");
    e.goes_out(BEGUN);
    let asked = e.send();
    assert_eq!(e.went(), 0, "it went a second time by itself: {asked}");
    assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1));
}

/// It goes out in the very moment it is being saved from here.
#[test]
fn a_draft_sent_from_elsewhere_while_it_is_saved_is_not_sent_again() {
    let Some(mut e) = Elsewhere::opened("sent-meanwhile") else { return };
    e.write();
    e.server.ask(json!({"do": "hold", "asked": r"^UID SEARCH UID", "in": "Drafts", "user": USER}));
    e.app.ask(Command::FlushDraft { id: e.draft.id.clone() }).expect("saved now");
    let until = Instant::now() + Duration::from_secs(10);
    while e.server.made("held") == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    e.goes_out("another@mail.test");
    e.server.ask(json!({"do": "let_go"}));
    let saved = e.after_the_save();
    let asked = e.send();
    assert_eq!(e.went(), 0, "it went a second time by itself: {saved}, {asked}");
    assert_eq!((e.anyway(&asked).as_str(), e.went()), ("accepted", 1));
}

/// Only deleted there, or moved: nothing was sent. The draft says that it is gone, and Send sends it.
#[test]
fn a_draft_only_deleted_elsewhere_can_be_sent() {
    let Some(mut e) = Elsewhere::opened("deleted") else { return };
    // Something else went to the same person, and an older message had the same subject.
    e.server.ask(json!({"do": "put", "user": USER, "in": "Sent", "raw": Elsewhere::raw("other@mail.test").replace("The lease", "The garden")}));
    e.gone();
    e.write();
    assert_eq!(e.saved(), "DeletedElsewhere");
    assert_eq!((e.send().as_str(), e.went()), ("accepted", 1));
}

impl App {
    /// The newest `n` conversations of the Inbox, and each one's Message-ID on the server.
    fn newest_of(&self, server: &mut Server, n: usize) -> (Vec<Key>, BTreeSet<String>) {
        let uid = |e: &str| e.rsplit(':').next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        let mut known: Vec<String> = self.store().known(&self.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").map(|k| k.1).collect();
        known.sort_by_key(|e| std::cmp::Reverse(uid(e)));
        known.truncate(n);
        let keys = known.iter().map(|e| Key::new(&self.account, self.store().conversation_for(&self.account, e).expect("conversation").expect("has one"))).collect();
        let dump = server.ask(json!({"do": "dump", "user": USER}));
        let uids: BTreeSet<u64> = known.iter().map(|e| uid(e)).collect();
        let ids = dump["folders"]["INBOX"]["messages"].as_array().expect("messages").iter().filter(|m| uids.contains(&m[0].as_u64().expect("uid"))).map(|m| m[3].as_str().expect("id").to_owned()).collect();
        (keys, ids)
    }
    fn change_all(&mut self, keys: &[Key], action: &MailAction) {
        self.change_in("@inboxes", keys, action);
    }
    /// The number to undo it by.
    fn change_in(&mut self, scope: &str, keys: &[Key], action: &MailAction) -> i64 {
        let seen = self.saw(scope, keys, action);
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let revision = self.state().2;
            match self.ask(Command::SubmitMailKeys { scope: scope.into(), revision, action: action.clone(), keys: keys.to_vec(), seen: seen.clone() }) {
                Err(Fault::Stale) if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
                Ok(Answer::Bulk { op, .. } | Answer::Action(op)) => return op,
                Ok(other) => panic!("{action:?} in {scope}: {other:?}"),
                Err(f) => panic!("{action:?}: {f:?}"),
            }
        }
    }
}
impl Server {
    /// Which of these messages are in this folder.
    fn has(&mut self, folder: &str, ids: &BTreeSet<String>) -> usize {
        let dump = self.ask(json!({"do": "dump", "user": USER}));
        dump["folders"][folder]["messages"].as_array().map_or(0, |l| l.iter().filter(|m| m[3].as_str().is_some_and(|m| ids.contains(m))).count())
    }
}

/// Four mails are done at once while the server can't be reached for a moment. Nothing of it was sent
/// yet, so nothing has changed elsewhere: they go when it is back, all of them. (That both sides agree
/// isn't enough: they do too when what the person did is dropped.)
#[test]
fn changes_made_while_the_server_is_away_arrive() {
    for (action, place) in [(MailAction::Archive, "Archive"), (MailAction::Trash, "Trash")] {
        for n in [4, 6] {
            let folder = Folder::new("away");
            let Some(mut server) = Server::start(&folder, 1, None) else { return };
            let mut app = App::added(&folder, &server, Duration::from_millis(300));
            app.in_step(&mut server, Duration::from_secs(30), "the first sync");
            app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
            server.ask(json!({"do": "deliver", "user": USER, "n": n}));
            app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
            let (keys, ids) = app.newest_of(&mut server, n);
            assert_eq!((keys.len(), ids.len()), (n, n));
            server.ask(json!({"do": "chaos", "drop_before": 1.0}));
            app.change_all(&keys, &action);
            std::thread::sleep(Duration::from_secs(2));
            server.ask(json!({"do": "calm"}));
            let until = Instant::now() + Duration::from_secs(40);
            while app.store().pending_changes(&app.account).expect("pending") > 0 {
                assert!(Instant::now() < until, "still on their way: {:?}", app.state());
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!((server.has(place, &ids), server.has("INBOX", &ids)), (n, 0), "{action:?} on {n}");
        }
    }
}

/// Five mails are archived together on a server that can't move. (Such a one copies them, and the originals are
/// taken away after that.)
fn five_archived(folder: &Folder, trouble: Value) -> Option<(Server, App, BTreeSet<String>)> {
    let mut server = Server::start(folder, 1, Some("-MOVE"))?;
    let mut app = App::added(folder, &server, Duration::from_millis(300));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    server.ask(json!({"do": "deliver", "user": USER, "n": 5}));
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (keys, ids) = app.newest_of(&mut server, 5);
    server.ask(trouble);
    app.change_all(&keys, &MailAction::Archive);
    Some((server, app, ids))
}

/// The server says it copied five and names only four copies. The fifth is nowhere but in its old folder:
/// that one stays, whatever becomes of the move.
#[test]
fn a_mail_the_server_only_says_it_copied_is_not_lost() {
    let folder = Folder::new("one-less");
    let Some((mut server, app, _)) = five_archived(&folder, json!({"do": "copy_one_less"})) else { return };
    let until = Instant::now() + Duration::from_secs(20);
    while server.made("copied one less") == 0 || app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(Instant::now() < until, "the move never ended");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(server.ask(json!({"do": "dump", "user": USER}))["lost"], json!([]));
}

/// The server makes the copies, marks the originals and won't take them away. They stay, so the mark comes
/// off again: another program that tidies up would take them.
#[test]
fn originals_that_stay_are_not_left_marked_as_deleted() {
    stay_unmarked("marked", json!({"do": "deny", "asked": "^UID EXPUNGE"}));
}

/// The same where the server says it has no more room: a refusal for good as well.
#[test]
fn originals_that_stay_for_want_of_room_are_not_left_marked_either() {
    stay_unmarked("marked-full", json!({"do": "deny", "asked": "^UID EXPUNGE", "says": "[OVERQUOTA] The mailbox is full."}));
}

fn stay_unmarked(name: &str, trouble: Value) {
    let folder = Folder::new(name);
    let Some((mut server, app, ids)) = five_archived(&folder, trouble) else { return };
    // (Refused together, each is looked at once more by itself: then too the mark comes off.)
    let until = Instant::now() + Duration::from_secs(30);
    while server.made("denied") == 0 || app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(Instant::now() < until, "the move never ended: {:?}", server.made("denied"));
        std::thread::sleep(Duration::from_millis(50));
    }
    server.ask(json!({"do": "tidy", "user": USER, "in": "INBOX"}));
    assert_eq!(server.has("INBOX", &ids), 5);
}

/// One mail is archived on a server that can't move: it is copied, and then the original is to go. That
/// fails as `trouble` says, and it is in one place all the same, soon.
fn archived_in_spite_of(name: &str, poll: Duration, wait: Duration, trouble: Value) {
    let folder = Folder::new(name);
    let Some(mut server) = Server::start(&folder, 1, Some("-MOVE")) else { return };
    let mut app = App::added(&folder, &server, poll);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    app.ask(Command::CheckNow(None)).expect("a round");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (keys, ids) = app.newest_of(&mut server, 1);
    let times = trouble["times"].as_u64().expect("how often");
    server.ask(trouble);
    app.change_all(&keys, &MailAction::Archive);
    let until = Instant::now() + wait;
    while server.made("next") < times || app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(Instant::now() < until, "in the inbox {}, archived {}: {:?}", server.has("INBOX", &ids), server.has("Archive", &ids), app.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((server.has("INBOX", &ids), server.has("Archive", &ids)), (0, 1));
}

/// One mail archived on a server that can't move, after `before` was done to it there, with this trouble.
/// Then other programs tidy up in both folders. How many are left, there and here.
fn archived_and_tidied(name: &str, before: Option<Value>, trouble: Option<Value>) -> Option<(usize, usize)> {
    archived_there(name, Some("-MOVE"), json!({"do": "deliver", "user": USER, "n": 1}), before, trouble)
}
/// The same for the mail that `arrives`, on a server with these abilities.
fn archived_there(name: &str, caps: Option<&str>, arrives: Value, before: Option<Value>, trouble: Option<Value>) -> Option<(usize, usize)> {
    let folder = Folder::new(name);
    let mut server = Server::start(&folder, 1, caps)?;
    let mut app = App::added(&folder, &server, Duration::from_secs(2));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    server.ask(arrives);
    app.ask(Command::CheckNow(None)).expect("a round");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (keys, ids) = app.newest_of(&mut server, 1);
    // (How often it is to happen, or the test shows nothing.)
    let troubles = trouble.as_ref().map_or(0, |t| t["times"].as_u64().unwrap_or(0) + t["then"][2].as_u64().unwrap_or(0));
    for ask in before.into_iter().chain(trouble) {
        server.ask(ask);
    }
    app.change_all(&keys, &MailAction::Archive);
    let until = Instant::now() + Duration::from_secs(30);
    while server.made("next") < troubles || app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(Instant::now() < until, "the move never ended: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    for at in ["INBOX", "Archive"] {
        server.ask(json!({"do": "tidy", "user": USER, "in": at}));
    }
    Some((server.has("INBOX", &ids), server.has("Archive", &ids)))
}

/// Cut off after the copy; and before the next try the copy is marked as deleted at another device. It
/// goes as that one tidies up: the original stays, for there is no other.
#[test]
fn an_original_stays_whose_copy_is_marked_as_deleted() {
    let trouble = json!({"do": "next", "asked": "^UID COPY", "how": "lose_marked", "times": 1});
    let Some(left) = archived_and_tidied("copy-marked", None, Some(trouble)) else { return };
    assert_eq!(left, (1, 0));
}

/// The same, cut off one step later: by then the original has a mark of its own, ours, and would go with it.
#[test]
fn an_original_that_stays_has_no_mark_left_of_ours() {
    let trouble = json!({"do": "next", "asked": "^UID STORE .*\\+FLAGS.*Deleted", "how": "lose_marked", "times": 1});
    let Some(left) = archived_and_tidied("both-marked", None, Some(trouble)) else { return };
    assert_eq!(left, (1, 0));
}

/// And the connection goes again, as that mark is to come off: the next look finds things as they were,
/// and takes it off then.
#[test]
fn a_mark_that_did_not_come_off_comes_off_at_the_next_look() {
    let trouble = json!({"do": "next", "asked": "^UID STORE .*\\+FLAGS.*Deleted", "how": "lose_marked", "times": 1, "then": ["^UID STORE .*-FLAGS.*Deleted", "cut", 1]});
    let Some(left) = archived_and_tidied("both-marked-cut", None, Some(trouble)) else { return };
    assert_eq!(left, (1, 0));
}

/// A mail without a Message-ID.
fn nameless() -> Value {
    json!({"do": "put", "user": USER, "in": "INBOX", "raw": format!("From: Ana <ana@shop.example>\r\nTo: {USER}\r\nSubject: No name\r\nDate: {{now}}\r\n\r\nHello.\r\n")})
}
/// Our mark is on the original, and the connection goes.
fn cut_after_our_mark(how: &str) -> Option<Value> {
    Some(json!({"do": "next", "asked": "^UID STORE .*\\+FLAGS.*Deleted", "how": how, "times": 1}))
}

/// Without a Message-ID nobody can say which copy is its own, so both stay. The original had our mark, and
/// went as another program tidied up; and the copy, as one of two, may be gone by then.
#[test]
fn an_original_without_a_message_id_stays_without_our_mark() {
    let Some(left) = archived_there("nameless", Some("-MOVE"), nameless(), None, cut_after_our_mark("lose")) else { return };
    assert_eq!(left, (1, 1));
}

/// The same where two there look like it.
#[test]
fn an_original_with_two_that_match_stays_without_our_mark() {
    let Some(left) = archived_and_tidied("two-match", None, cut_after_our_mark("lose_twice")) else { return };
    assert_eq!(left, (1, 2));
}

/// And where the folder it was to go to is deleted, with the copy in it: the original is all there is.
#[test]
fn an_original_whose_new_folder_is_deleted_stays_without_our_mark() {
    let Some(left) = archived_and_tidied("no-archive", None, cut_after_our_mark("lose_dropped")) else { return };
    assert_eq!(left, (1, 0));
}

/// Undo while a cut move is waiting and the copy in Archive was taken away elsewhere: the move is
/// canceled, and our "deleted" mark comes off the original so tidying up keeps it in the inbox.
#[test]
fn undo_while_cut_move_waits_and_copy_is_gone_clears_our_mark() {
    let folder = Folder::new("undo-cut-move-copy-gone");
    let Some(mut server) = Server::start(&folder, 1, Some("-MOVE")) else { return };
    let mut app = App::added(&folder, &server, Duration::from_secs(60));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    app.ask(Command::CheckNow(None)).expect("a round");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (keys, ids) = app.newest_of(&mut server, 1);

    // Cut right after marking the original \Deleted; the copy is in Archive and the move waits 5 s.
    server.ask(json!({"do": "next", "asked": "^UID STORE .*\\+FLAGS.*Deleted", "how": "lose", "times": 1}));
    let op = app.change_in("@inboxes", &keys, &MailAction::Archive);
    let cut_wait = Instant::now() + Duration::from_secs(15);
    while server.made("next") < 1 {
        assert!(Instant::now() < cut_wait, "cut never happened");
        std::thread::sleep(Duration::from_millis(25));
    }
    // While the cut move waits, another device removes the copy in Archive and the user presses Undo.
    let mid = ids.iter().next().expect("mid").trim_matches(['<', '>']);
    server.ask(json!({"do": "take", "user": USER, "in": "Archive", "mid": mid}));
    assert_eq!(server.has("Archive", &ids), 0, "copy must be gone from Archive before Undo");
    app.ask(Command::UndoMail(op)).expect("undone");

    let finish = Instant::now() + Duration::from_secs(20);
    while app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(Instant::now() < finish, "undone cut move never settled: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    for at in ["INBOX", "Archive"] {
        server.ask(json!({"do": "tidy", "user": USER, "in": at}));
    }
    assert_eq!((server.has("INBOX", &ids), server.has("Archive", &ids)), (1, 0));
}

/// A server that moves by itself is never asked to mark anything: a mark there is another program's, and
/// stays, also where the move is given up.
#[test]
fn a_mark_that_cannot_be_ours_stays() {
    let mark = json!({"do": "mark_deleted", "user": USER, "in": "INBOX", "n": 1});
    let trouble = json!({"do": "next", "asked": "^UID MOVE", "how": "cut", "times": 1});
    let Some(left) = archived_there("their-mark", None, nameless(), Some(mark), Some(trouble)) else { return };
    assert_eq!(left, (0, 0));
}

/// Another program had marked the mail as deleted, which nobody sees here. Archived, it is kept: the copy
/// doesn't have the mark.
#[test]
fn an_archived_mail_loses_a_mark_it_had() {
    let mark = json!({"do": "mark_deleted", "user": USER, "in": "INBOX", "n": 1});
    let Some(left) = archived_and_tidied("was-marked", Some(mark), None) else { return };
    assert_eq!(left, (0, 1));
}

/// The server is too busy to take the original away. It was left for the next try, and in both places
/// till then: for good, where the folder got new numbers meanwhile or another device moved the copy on.
#[test]
fn a_move_the_server_is_too_busy_to_finish_is_finished_at_once() {
    // (The next try would come in five minutes.)
    for (n, asked) in ["^UID STORE .*\\+FLAGS.*Deleted", "^UID EXPUNGE"].into_iter().enumerate() {
        archived_in_spite_of(&format!("busy-move-{n}"), Duration::from_secs(3_600), Duration::from_secs(15), json!({"do": "next", "asked": asked, "how": "busy", "times": 2}));
    }
}
/// A warning in the middle of it ("* NO [UNAVAILABLE]") is not the answer, which is still to come. Taken
/// for it and asked again, every command took the one before it's answer: a no to taking the original away
/// went unnoticed, and the original stayed there marked as deleted.
#[test]
fn a_warning_is_not_taken_for_the_answer() {
    let folder = Folder::new("warned-move");
    let Some((mut server, app, ids)) = five_archived(&folder, json!({"do": "next", "asked": "^UID STORE .*\\+FLAGS.*Deleted", "how": "warn", "times": 1})) else { return };
    server.ask(json!({"do": "deny", "asked": "^UID EXPUNGE"}));
    let until = Instant::now() + Duration::from_secs(30);
    while server.made("next") == 0 || server.made("denied") == 0 || app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(Instant::now() < until, "warned {}, refused {}: {:?}", server.made("next"), server.made("denied"), app.store().pending_changes(&app.account));
        std::thread::sleep(Duration::from_millis(50));
    }
    server.ask(json!({"do": "tidy", "user": USER, "in": "INBOX"}));
    assert_eq!(server.has("INBOX", &ids), 5, "marked as deleted, and nobody noticed that they stayed");
}
/// The connection goes between the two. The next try finds the copy, and takes the original away.
#[test]
fn a_move_cut_off_before_its_original_went_is_finished() {
    for (n, asked) in ["^UID COPY", "^UID STORE .*\\+FLAGS.*Deleted", "^UID EXPUNGE"].into_iter().enumerate() {
        archived_in_spite_of(&format!("cut-move-{n}"), Duration::from_secs(3), Duration::from_secs(60), json!({"do": "next", "asked": asked, "how": "lose", "times": 1}));
    }
}

/// After a cut move with no regular sync round due for an hour, the change backoff wakes the
/// account itself (first after 5 s) and finishes the move well before any regular round.
#[test]
fn a_cut_move_wakes_without_a_round_due() {
    let folder = Folder::new("cut-move-wake");
    let Some(mut server) = Server::start(&folder, 1, Some("-MOVE")) else { return };
    let mut app = App::added(&folder, &server, Duration::from_secs(3_600));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    app.ask(Command::CheckNow(None)).expect("a round");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (keys, ids) = app.newest_of(&mut server, 1);
    server.ask(json!({"do": "next", "asked": "^UID STORE .*\\+FLAGS.*Deleted", "how": "lose", "times": 1}));
    let started = Instant::now();
    app.change_all(&keys, &MailAction::Archive);
    let until = started + Duration::from_secs(30);
    while server.made("next") < 1 || app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(
            Instant::now() < until,
            "cut move did not wake and finish within 30 s (inbox {}, archive {}): {:?}",
            server.has("INBOX", &ids),
            server.has("Archive", &ids),
            app.state()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((server.has("INBOX", &ids), server.has("Archive", &ids)), (0, 1));
}

/// While a server stays away after a cut move, the retry pauses grow instead of hammering on a
/// fixed interval; once the server returns, the move finishes cleanly.
#[test]
fn a_cut_move_backs_off_while_the_server_stays_away() {
    let folder = Folder::new("cut-move-away");
    let Some(mut server) = Server::start(&folder, 1, Some("-MOVE")) else { return };
    // Fast poll (3 s -> 250 ms initial change wait, 500 ms, 1 s, 2 s...) so growing backoff is
    // measurable in a few seconds without sleeping minutes.
    let mut app = App::added(&folder, &server, Duration::from_secs(3));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    app.ask(Command::CheckNow(None)).expect("a round");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    let (keys, ids) = app.newest_of(&mut server, 1);
    server.ask(json!({"do": "next", "asked": "^UID STORE .*\\+FLAGS.*Deleted", "how": "lose", "times": 1}));
    app.change_all(&keys, &MailAction::Archive);
    let until = Instant::now() + Duration::from_secs(15);
    while server.made("next") < 1 {
        assert!(Instant::now() < until, "cut never happened");
        std::thread::sleep(Duration::from_millis(25));
    }
    // Keep the server away; record how many attempts arrive in the first 1.5 s vs the next 3.0 s.
    server.ask(json!({"do": "chaos", "drop_before": 1.0}));
    let t0 = server.made("drop_before");
    std::thread::sleep(Duration::from_millis(1500));
    let t1 = server.made("drop_before");
    std::thread::sleep(Duration::from_millis(3000));
    let t2 = server.made("drop_before");
    let first_window = t1 - t0;
    let second_window = t2 - t1;
    // Second window is twice as long as the first; under growing backoff it must not exceed a
    // modest count (no fixed-interval hammering or tight spin loop).
    assert!(
        second_window <= 4 && (first_window + second_window) <= 10,
        "tries should back off while server stays away: first 1.5s={first_window}, next 3.0s={second_window}"
    );
    server.ask(json!({"do": "calm"}));
    let finish = Instant::now() + Duration::from_secs(20);
    while app.store().pending_changes(&app.account).expect("pending") > 0 {
        assert!(Instant::now() < finish, "move did not finish after server returned: {:?}", app.state());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((server.has("INBOX", &ids), server.has("Archive", &ids)), (0, 1));
}

/// A mail went missing here in the very moment another was deleted there: the folder's count is right,
/// its change number too, and round after round says all is well. The first start of a build that knows
/// of it compares each folder whole, once.
#[test]
fn a_gap_nobody_notices_is_closed_at_the_first_start() {
    let folder = Folder::new("gap");
    let Some(mut server) = Server::start(&folder, 1, Some("-QRESYNC")) else { return };
    server.ask(json!({"do": "deliver", "user": USER, "n": 20}));
    // One was deleted there, so its number is free.
    server.ask(json!({"do": "take", "user": USER, "in": "INBOX", "mid": "chaos-7@shop.example"}));
    let mut app = App::added(&folder, &server, Duration::from_millis(200));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.engine.take().expect("running").join();
    let mut inbox: Vec<String> = app.store().known(&app.account).expect("known").into_iter().filter(|k| folder_name(&k.0) == "INBOX").map(|k| k.1).collect();
    inbox.sort_by_key(|e| e.rsplit(':').next().and_then(|n| n.parse::<u32>().ok()));
    let missing = inbox[inbox.len() - 2].clone();
    let number = |e: &str| e.rsplit(':').next().and_then(|n| n.parse::<u32>().ok()).expect("a number");
    let free = (number(&inbox[0])..number(&missing)).find(|n| !inbox.iter().any(|e| number(e) == *n)).expect("a free number");
    let place = missing.rsplit_once(':').expect("a key").0.to_owned();
    {
        // This one is missing here, and the deleted one is here still.
        let mut st = Store::open(&app.profile, true).expect("open");
        st.enable_projection(0).expect("projection");
        let conversation = st.conversation_for(&app.account, &inbox[0]).expect("conversation").expect("has one");
        let deleted = s::Entry {
            size_estimate: None,
            key: format!("{place}:{free}"),
            conversation,
            author: s::Actor { name: "Sender".into(), endpoint: Some("sender0@shop.example".into()) },
            to: vec![],
            cc: vec![],
            date_ms: 1_798_000_000_000,
            preview: "Deleted there".into(),
            unread: false,
            starred: false,
            collections: vec![place.rsplit_once(':').expect("a folder").0.to_owned()],
            parts: vec![],
            quoted: None,
            invite: None,
        };
        st.ingest_target(&app.account, vec![s::Change::RemoveEntry(missing.clone()), s::Change::Entry(deleted)]).expect("a gap");
    }
    let away = |app: &App| !app.store().known(&app.account).expect("known").iter().any(|k| k.1 == missing);
    app.start();
    std::thread::sleep(Duration::from_secs(5));
    assert!(away(&app), "it was noticed all the same: this test shows nothing");
    app.engine.take().expect("running").join();
    std::fs::remove_file(app.profile.join("folders-compared-1")).expect("compared once");
    let before = server.count("UID SEARCH") + server.count("SEARCH") + server.count("UID FETCH") + server.count("FETCH");
    app.start();
    app.in_step(&mut server, Duration::from_secs(20), "after one whole look");
    eprintln!("{} questions for it", server.count("UID SEARCH") + server.count("SEARCH") + server.count("UID FETCH") + server.count("FETCH") - before);
}

/// Done, and then something else with the same mails, all while the server is away: they end where the
/// person put them last. (The second change was taken for the first being taken back: neither was made,
/// and nobody was told.) For four at once, and for one whose connection goes in the very moment its move
/// is sent.
#[test]
fn a_second_change_made_while_the_server_is_away_arrives() {
    let inbox = |app: &App| app.store().known(&app.account).expect("known").into_iter().find(|k| folder_name(&k.0) == "INBOX").expect("a mail").0;
    let runs: Vec<_> = [4, 1].into_iter().flat_map(|n| ["Trash", "Projects", "INBOX", "Archive", "Trash after Undo"].map(|place| (n, place))).collect();
    std::thread::scope(|all| {
        for (n, place) in runs {
            all.spawn(move || {
                let folder = Folder::new("behind");
                let Some(mut server) = Server::start(&folder, 1, None) else { return };
                server.ask(json!({"do": "folder", "user": USER, "make": "Projects"}));
                server.ask(json!({"do": "deliver", "user": USER, "n": 5}));
                let mut app = App::added(&folder, &server, Duration::from_millis(400));
                app.in_step(&mut server, Duration::from_secs(60), "the first sync");
                app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
                app.in_step(&mut server, Duration::from_secs(60), "with changes allowed");
                let (keys, ids) = app.newest_of(&mut server, n);
                let here = inbox(&app);
                let first;
                if n == 1 {
                    // The folder is open for the move, and then the connection goes.
                    server.ask(json!({"do": "hold", "asked": "^UID FETCH", "after": "^SELECT", "in": "INBOX", "user": USER}));
                    first = app.change_in("@inboxes", &keys, &MailAction::Archive);
                    let until = Instant::now() + Duration::from_secs(30);
                    while server.made("held") == 0 {
                        assert!(Instant::now() < until, "the move never began");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    server.ask(json!({"do": "chaos", "drop_before": 1.0}));
                    server.ask(json!({"do": "let_go"}));
                } else {
                    server.ask(json!({"do": "chaos", "drop_before": 1.0}));
                    first = app.change_in("@inboxes", &keys, &MailAction::Archive);
                }
                std::thread::sleep(Duration::from_secs(1));
                // Taken back first, and then deleted.
                let undone = place == "Trash after Undo";
                let place = if undone { "Trash" } else { place };
                if undone {
                    app.ask(Command::UndoMail(first)).expect("undone");
                }
                let second = match place {
                    "Trash" | "Archive" => MailAction::Trash,
                    "INBOX" => MailAction::Move { collection: here },
                    _ => {
                        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
                        let to = d.boxes.iter().find(|b| b.name == place).unwrap_or_else(|| panic!("no {place}")).id.clone();
                        MailAction::Move { collection: to }
                    }
                };
                let op = app.change_in(if undone { "@inboxes" } else { "@archive" }, &keys, &second);
                if place == "Archive" {
                    // Taken back: they are done, as before.
                    app.ask(Command::UndoMail(op)).expect("undone");
                }
                std::thread::sleep(Duration::from_secs(1));
                server.ask(json!({"do": "calm"}));
                let until = Instant::now() + Duration::from_secs(60);
                while app.store().pending_changes(&app.account).expect("pending") > 0 {
                    assert!(Instant::now() < until, "{n} to {place}: still on their way: {:?}", app.state());
                    std::thread::sleep(Duration::from_millis(50));
                }
                let found: Vec<(&str, usize)> = ["INBOX", "Archive", "Trash", "Projects"].into_iter().map(|f| (f, server.has(f, &ids))).filter(|(_, n)| *n > 0).collect();
                assert_eq!(found, [(place, n)], "{n} to {place}, undone before: {undone}");
            });
        }
    });
}

/// Done, Delete or a reminder on a conversation that got a reply since the person looked: it stays whole, alone
/// or among others, however often and however late the change is tried. Older mail of it that is still being
/// downloaded is no reply.
#[test]
fn a_reply_nobody_has_seen_is_never_taken_along() {
    let folder = Folder::new("came-meanwhile");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::added(&folder, &server, Duration::from_millis(300));
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    server.ask(json!({"do": "deliver", "user": USER, "n": 3}));
    app.in_step(&mut server, Duration::from_secs(30), "three more");
    let (keys, _) = app.newest_of(&mut server, 3);
    let saw = |app: &mut App, key: &Key| app.saw("@inboxes", std::slice::from_ref(key), &MailAction::Archive).remove(0);
    let seen: Vec<_> = keys.iter().map(|k| saw(&mut app, k)).collect();
    let answers = |server: &mut Server, key: &Key, app: &App, mid: &str, ago: u64| {
        let entry = app.store().known(&app.account).expect("known").into_iter().map(|k| k.1).find(|e| app.store().conversation_for(&app.account, e).expect("conversation").as_deref() == Some(&key.id)).expect("its mail");
        let uid = entry.rsplit(':').next().and_then(|n| n.parse::<u64>().ok()).expect("its number");
        let dump = server.ask(json!({"do": "dump", "user": USER}));
        let to = dump["folders"]["INBOX"]["messages"].as_array().expect("messages").iter().find(|m| m[0].as_u64() == Some(uid)).and_then(|m| m[3].as_str()).expect("its id").trim_matches(['<', '>']).to_owned();
        server.ask(json!({"do": "put", "user": USER, "in": "INBOX", "ago": ago, "raw": format!("From: Ann <ann@shop.example>\r\nTo: {USER}\r\nSubject: Re: that\r\nMessage-ID: <{mid}>\r\nIn-Reply-To: <{to}>\r\nReferences: <{to}>\r\nDate: {{now}}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nWait!\r\n")}));
    };
    // The first gets a reply, dated the very second of the mail it answers; to the second an older mail of the
    // conversation is added.
    let now_ms = inbox_api::LocalClock::now().now_ms;
    let same = u64::try_from((now_ms / 1000 * 1000 - seen[0].date_ms) / 1000).unwrap_or(0);
    answers(&mut server, &keys[0], &app, "reply@shop.example", same);
    answers(&mut server, &keys[1], &app, "older@shop.example", 86_400);
    app.in_step(&mut server, Duration::from_secs(30), "a reply");
    assert_eq!([saw(&mut app, &keys[0]).messages, saw(&mut app, &keys[1]).messages], [Some(2), Some(2)], "both are in their conversations");
    // The newest is their own, sent back unread by a mailing list, and what they saw is dated by the mail before it:
    // it's no news, for there aren't more mails than they saw.
    let own = |messages| inbox_api::Shown { messages, date_ms: seen[1].date_ms - 1_000, ..seen[1].clone() };
    let news = |s: &inbox_api::Shown| app.store().unseen_mail(s).expect("looked").len();
    assert_eq!((news(&own(Some(2))), news(&own(Some(1)))), (0, 1));
    let came = |r: Result<Answer, Fault>| matches!(r, Err(Fault::Provider(p)) if p.reason == "cameMeanwhile");
    // Opening it had marked it read, before the reply was seen: only what was seen is. Else the reply would pass
    // for read, and go with the Done that follows. A star leaves the mail in its place, and is for all of it.
    for (action, how) in [(MailAction::Read(true), "read"), (MailAction::Star(true), "star")] {
        let stays = inbox_api::Shown { stays: true, ..seen[0].clone() };
        let one = Command::SubmitMail { key: keys[0].clone(), scope: "@inboxes".into(), revision: 1, action, seen: vec![stays.clone()] };
        assert!(matches!(app.ask(one), Ok(Answer::Action(_))), "{how}, at any revision");
        assert_eq!(app.store().unseen_mail(&stays).expect("looked").len(), 1, "the reply, and only it, is still unread after the {how}");
    }
    let revision = app.state().2;
    for action in [MailAction::Archive, MailAction::Trash] {
        let one = Command::SubmitMail { key: keys[0].clone(), scope: "@inboxes".into(), revision, action, seen: vec![seen[0].clone()] };
        assert!(came(app.ask(one)), "one alone");
    }
    let later = inbox_api::LocalClock::now().now_ms + 3_600_000;
    assert!(came(app.ask(Command::Snooze { key: keys[0].clone(), until_ms: later, seen: vec![seen[0].clone()] })), "a reminder");
    let until = Instant::now() + Duration::from_secs(20);
    let left = loop {
        let revision = app.state().2;
        match app.ask(Command::SubmitMailKeys { scope: "@inboxes".into(), revision, action: MailAction::Archive, keys: keys.clone(), seen: seen.clone() }) {
            Err(Fault::Stale) if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
            Ok(Answer::Bulk { conversations, left, .. }) => {
                assert_eq!(conversations, 2);
                break left;
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(left, [keys[0].clone()], "the one with the reply, and not the one with older mail");
    app.in_step(&mut server, Duration::from_secs(30), "two of three done");
    let ids = |of: &[&str]| of.iter().map(|m| format!("<{m}>")).collect::<BTreeSet<_>>();
    assert_eq!((server.has("INBOX", &ids(&["reply@shop.example"])), server.has("INBOX", &ids(&["older@shop.example"]))), (1, 0));
    // (As the app does: again where the list has moved on.)
    let taken = |app: &mut App, change: &dyn Fn(u64) -> Command| {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let revision = app.state().2;
            match app.ask(change(revision)) {
                Ok(Answer::Action(_)) => break,
                Err(Fault::Stale) if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
                other => panic!("{other:?}"),
            }
        }
    };
    // Asked again of all three: the others are done already, and what there is to say is that this one stays.
    let again = Command::SubmitMailKeys { scope: "@inboxes".into(), revision: 1, action: MailAction::Archive, keys: keys.clone(), seen: seen.clone() };
    assert!(came(app.ask(again)), "not that nothing changed");
    // Told what was seen, it's taken at once, however far the engine is by now.
    let star = |revision, seen| Command::SubmitMail { key: keys[0].clone(), scope: "@inboxes".into(), revision, action: MailAction::Star(false), seen };
    let now = saw(&mut app, &keys[0]);
    assert!(matches!(app.ask(star(1, vec![])), Err(Fault::Stale)), "not told");
    assert!(matches!(app.ask(star(1, vec![now])), Ok(Answer::Action(_))), "told");
    // A window or phone from before this doesn't say what was seen: it's served as it was.
    taken(&mut app, &|revision| serde_json::from_value(json!({"SubmitMail": {"key": keys[0], "scope": "@inboxes", "revision": revision, "action": {"Star": true}}})).expect("read"));
    // Read on another device meanwhile, the reply isn't news any more: it goes, whatever was seen here.
    server.ask(json!({"do": "read", "user": USER, "in": "INBOX", "mid": "reply@shop.example"}));
    app.in_step(&mut server, Duration::from_secs(30), "read on another device");
    taken(&mut app, &|revision| Command::SubmitMail { key: keys[0].clone(), scope: "@inboxes".into(), revision, action: MailAction::Archive, seen: vec![seen[0].clone()] });
    app.in_step(&mut server, Duration::from_secs(30), "done");
    assert_eq!(server.has("INBOX", &ids(&["reply@shop.example"])), 0);
}

/// An account with other addresses of the person's in its mailbox (iCloud: aliases, their own
/// domain). They're suggested from its mail, nothing goes from one before it's confirmed, a reply
/// goes from the address the mail came to, and one the server refuses is said and stays a draft.
#[test]
fn mail_to_another_address_of_theirs_is_answered_from_it() {
    let folder = Folder::new("addresses");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let (mine, not_set_up) = ("bea@fieldnote.example", "hello@fieldnote.example");
    server.ask(json!({"do": "smtp", "own": [USER, mine]}));
    let mut put = |into: &str, id: &str, from: &str, to: &str, cc: &str| {
        let raw = format!("From: {from}\r\nTo: {to}\r\n{cc}Subject: About {id}\r\nDate: {{now}}\r\nMessage-ID: <{id}@mail.test>\r\n\r\nCould you send me the plan?\r\n");
        server.ask(json!({"do": "put", "user": USER, "in": into, "raw": raw}));
    };
    put("Sent", "before", &format!("Bea Moss <{mine}>"), "ana@work.example", "");
    put("INBOX", "ask", "Cid <cid@mail.test>", mine, &format!("Cc: Dov <dov@mail.test>, {USER}\r\n"));
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    let account = app.account.clone();
    let suggested = |app: &mut App| match app.ask(Command::SuggestedAddresses { account: app.account.clone() }) {
        Ok(Answer::SuggestedAddresses(v)) => v.into_iter().map(|s| (s.address, s.name)).collect::<Vec<_>>(),
        other => panic!("suggestions: {other:?}"),
    };
    assert_eq!(suggested(&mut app), [(mine.to_owned(), "Bea Moss".to_owned())]);

    let entry = app.store().find_by_subject(&account, "About ask").expect("read").first().expect("the mail").0.clone();
    // A reply quotes its text, which may still be on its way ("hydrateOriginal"): read first, as the
    // app has it open.
    let key = Key::new(&account, &app.store().conversation_for(&account, &entry).expect("read").expect("conversation"));
    app.ask(Command::Hydrate { key, message: entry.clone() }).expect("read whole");
    let mut reply = |app: &mut App, from: Option<&str>| {
        app.ask(Command::BeginDraft { from: from.map(str::to_owned), account: account.clone(), mode: ComposeMode::ReplyAll, parent: Some(entry.clone()), id: None, went: false })
    };
    // Before: from the first address alone, and never from one only suggested.
    assert!(reply(&mut app, Some(mine)).is_err(), "sent from an address nobody confirmed");
    let d = match reply(&mut app, None) {
        Ok(Answer::Draft(d)) => d,
        other => panic!("no reply: {other:?}"),
    };
    assert_eq!(d.from.as_deref(), Some(USER));
    assert!(d.fields.to.iter().any(|t| t.contains(mine)), "the fault this is for: they'd write to themselves");

    let own = |address: &str, name: Option<&str>| inbox_api::mail::OwnAddress { address: address.into(), name: name.map(str::to_owned) };
    // All or none, and only whole, bare ones.
    let marked = vec![own(mine, None), own("<hello@fieldnote.example>", None)];
    assert!(app.ask(Command::ChangeAddresses { account: account.clone(), confirm: marked, drop: vec![] }).is_err());
    assert_eq!(suggested(&mut app).len(), 1);
    app.ask(Command::ChangeAddresses { account: account.clone(), confirm: vec![own(mine, Some("Bea Moss")), own(not_set_up, None)], drop: vec![] }).expect("confirmed");
    assert!(suggested(&mut app).is_empty());
    let Ok(Answer::Directory(dir)) = app.ask(Command::Directory) else { panic!("no directory") };
    let listed: Vec<&str> = dir.accounts[0].identities.iter().map(|i| i.address.as_str()).collect();
    assert_eq!(listed, [USER, mine, not_set_up], "what From lists, here and on the phone");

    let Ok(Answer::Draft(d)) = reply(&mut app, None) else { panic!("no reply") };
    assert_eq!(d.from.as_deref(), Some(mine), "from the address it came to");
    let everyone: Vec<&String> = d.fields.to.iter().chain(&d.fields.cc).collect();
    assert!(everyone.iter().all(|t| !t.contains(mine) && !t.contains(USER)) && everyone.len() == 2, "Cid and Dov: {everyone:?}");
    let refused = match reply(&mut app, Some(not_set_up)) {
        Ok(Answer::Draft(d)) => d,
        other => panic!("no reply: {other:?}"),
    };
    let ops: Vec<i64> = [&d, &refused]
        .into_iter()
        .map(|d| match app.ask(Command::SendDraft { id: d.id.clone(), revision: d.revision }) {
            Ok(Answer::Submission(o)) => o.id,
            other => panic!("not sent: {other:?}"),
        })
        .collect();
    let until = Instant::now() + Duration::from_secs(60);
    while app.sending(ops[0]).0 != "accepted" || app.sending(ops[1]).0 != "rejected" {
        assert!(Instant::now() < until, "{:?} {:?}", app.sending(ops[0]), app.sending(ops[1]));
        std::thread::sleep(Duration::from_millis(50));
    }
    let sent = server.ask(json!({"do": "sent"}))["sent"].clone();
    assert_eq!(sent.as_array().expect("sent").iter().map(|s| s["from"].as_str().expect("from")).collect::<Vec<_>>(), [mine], "one message, from it, and nothing from another in the refused one's place");
    let Ok(Answer::Submission(o)) = app.ask(Command::Outgoing(ops[1])) else { panic!("no outcome") };
    assert!(matches!(o.failure, Some(inbox_source::SendFailure::SenderNotAllowed)), "{:?}", o.failure);
    let Ok(Answer::Draft(kept)) = app.ask(Command::GetDraft(refused.id)) else { panic!("the draft is gone") };
    assert_eq!(kept.from.as_deref(), Some(not_set_up), "kept as it was written");
    // Said beside the address from now on, not beside the one that went.
    let Ok(Answer::Directory(dir)) = app.ask(Command::Directory) else { panic!("no directory") };
    let bad: Vec<_> = dir.accounts[0].identity_facts.iter().filter(|f| f.passed == Some(false)).map(|f| (f.address.as_str(), f.why.as_deref())).collect();
    assert_eq!(bad, [(not_set_up, Some("refused"))]);

    // It lasts, and one taken off again is neither in From nor suggested.
    app.restart();
    app.ask(Command::ChangeAddresses { account: account.clone(), confirm: vec![], drop: vec![mine.into()] }).expect("dropped");
    assert!(suggested(&mut app).is_empty());
    assert!(reply(&mut app, Some(mine)).is_err());
}

const ALIAS: &str = "bea@fieldnote.example";
fn put(server: &mut Server, into: &str, id: &str, from: &str, to: &str) {
    let raw = format!("From: {from}\r\nTo: {to}\r\nSubject: About {id}\r\nDate: {{now}}\r\nMessage-ID: <{id}@mail.test>\r\n\r\nCould you send me the plan?\r\n");
    server.ask(json!({"do": "put", "user": USER, "in": into, "raw": raw}));
}
impl App {
    fn addresses(&mut self, confirm: &[&str], drop: &[&str]) {
        let confirm = confirm.iter().map(|a| inbox_api::mail::OwnAddress { address: (*a).into(), name: None }).collect();
        self.ask(Command::ChangeAddresses { account: self.account.clone(), confirm, drop: drop.iter().map(|a| (*a).into()).collect() }).expect("changed");
    }
    fn entry(&self, subject: &str) -> String {
        self.store().find_by_subject(&self.account, subject).expect("read").first().expect("the mail").0.clone()
    }
    /// A new message from this address, saved.
    fn written(&mut self, from: &str, subject: &str) -> inbox_api::Draft {
        let begin = Command::BeginDraft { from: Some(from.into()), account: self.account.clone(), mode: ComposeMode::New, parent: None, id: None, went: false };
        let Ok(Answer::Draft(d)) = self.ask(begin) else { panic!("no draft") };
        let fields = DraftFields { to: vec!["cid@mail.test".into()], cc: vec![], bcc: vec![], subject: subject.into(), body: "Hello".into() };
        match self.ask(Command::SaveDraft { from: None, id: d.id, revision: d.revision, fields }) {
            Ok(Answer::Draft(d)) => d,
            other => panic!("not saved: {other:?}"),
        }
    }
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let until = Instant::now() + Duration::from_secs(60);
        while !done(self) {
            assert!(Instant::now() < until, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A message on its way (in its undo time, or scheduled) from an address that is taken off the account
/// meanwhile isn't sent, from that one or another: it's a draft again, as it was written.
#[test]
fn what_waits_from_an_address_taken_off_is_not_sent() {
    let folder = Folder::new("takenoff");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.addresses(&[ALIAS], &[]);
    let (held, later) = (app.written(ALIAS, "Held"), app.written(ALIAS, "Later"));
    let Ok(Answer::Submission(a)) = app.ask(Command::SendDraft { id: held.id.clone(), revision: held.revision }) else { panic!("not sent") };
    let at_ms = LocalClock::now().now_ms + 11_000;
    let Ok(Answer::Submission(b)) = app.ask(Command::SendLater { id: later.id.clone(), revision: later.revision, at_ms }) else { panic!("not scheduled") };
    app.addresses(&[], &[ALIAS]);
    app.until("both turned down", |app| [a.id, b.id].iter().all(|op| app.sending(*op).0 == "rejected"));
    assert_eq!(server.ask(json!({"do": "sent"}))["sent"], json!([]));
    for (op, d) in [(a.id, held), (b.id, later)] {
        let Ok(Answer::Submission(o)) = app.ask(Command::Outgoing(op)) else { panic!("no outcome") };
        assert!(matches!(o.failure, Some(inbox_source::SendFailure::SenderNotAllowed)), "{:?}", o.failure);
        let Ok(Answer::Draft(kept)) = app.ask(Command::GetDraft(d.id)) else { panic!("the draft is gone") };
        assert_eq!((kept.from.as_deref(), kept.fields.subject), (Some(ALIAS), d.fields.subject));
    }
}

/// A server that takes a From it doesn't know and sends from another says nothing: its copy in Sent
/// does, and then so does the app.
#[test]
fn a_from_the_server_puts_another_in_place_of_is_said() {
    let folder = Folder::new("rewritten");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.addresses(&[ALIAS], &[]);
    let fact = |app: &mut App| {
        let Ok(Answer::Directory(d)) = app.ask(Command::Directory) else { panic!("no directory") };
        d.accounts[0].identity_facts.iter().filter(|f| f.passed.is_some()).map(|f| (f.address.clone(), f.passed, f.why.clone())).collect::<Vec<_>>()
    };
    let send = |app: &mut App, from: &str, subject: &str| {
        let d = app.written(from, subject);
        let Ok(Answer::Submission(o)) = app.ask(Command::SendDraft { id: d.id, revision: d.revision }) else { panic!("not sent") };
        app.until("it goes", |app| app.sending(o.id).0 == "accepted");
    };
    server.ask(json!({"do": "smtp", "sends_as": USER}));
    send(&mut app, ALIAS, "As another");
    app.until("said of the address", |app| fact(app) == [(ALIAS.to_owned(), Some(false), Some("rewritten".to_owned()))]);
    // It isn't sent twice over it.
    assert_eq!(server.ask(json!({"do": "sent"}))["sent"].as_array().expect("sent").len(), 1);
    // The address is set up there: the next message goes out as it says, and the warning goes.
    server.ask(json!({"do": "smtp"}));
    send(&mut app, ALIAS, "As itself");
    app.until("taken back", |app| fact(app) == [(ALIAS.to_owned(), Some(true), None)]);
    // Turned down for its From: said of it, until one goes again. (Taken off meanwhile, nothing was
    // asked of the server, and nothing is said of the address.)
    server.ask(json!({"do": "smtp", "own": [USER]}));
    let d = app.written(ALIAS, "Turned down");
    let Ok(Answer::Submission(o)) = app.ask(Command::SendDraft { id: d.id, revision: d.revision }) else { panic!("not sent") };
    app.until("turned down", |app| app.sending(o.id).0 == "rejected");
    assert_eq!(fact(&mut app), [(ALIAS.to_owned(), Some(false), Some("refused".to_owned()))]);
    // (No copy in Sent says so: its folder isn't to be had.)
    server.ask(json!({"do": "quirk", "refuse": ["Sent"]}));
    server.ask(json!({"do": "smtp"}));
    send(&mut app, ALIAS, "Allowed now");
    app.until("taken back again", |app| fact(app) == [(ALIAS.to_owned(), Some(true), None)]);
}

/// What they sent from another address is answered from it, and a draft another program wrote from an
/// address that isn't confirmed here keeps it: it doesn't go, and doesn't go from another.
#[test]
fn a_draft_and_an_own_mail_keep_the_address_they_are_from() {
    let folder = Folder::new("keptfrom");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    put(&mut server, "Sent", "went", &format!("Bea <{ALIAS}>"), "Cid <cid@mail.test>");
    put(&mut server, "Drafts", "begun", "Bea <old@elsewhere.example>", "Cid <cid@mail.test>");
    let mut app = App::add(&folder, &server, Duration::from_millis(300), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.ask(Command::ConfigureImapWrites { account: app.account.clone(), archive: None, trash: None }).expect("changes allowed");
    app.in_step(&mut server, Duration::from_secs(30), "with changes allowed");
    app.addresses(&[ALIAS], &[]);
    let account = app.account.clone();
    let (went, begun) = (app.entry("About went"), app.entry("About begun"));
    let key = Key::new(&account, &app.store().conversation_for(&account, &went).expect("read").expect("conversation"));
    app.ask(Command::Hydrate { key, message: went.clone() }).expect("read whole");
    let Ok(Answer::Draft(d)) = app.ask(Command::BeginDraft { from: None, account: account.clone(), mode: ComposeMode::Reply, parent: Some(went), id: None, went: false }) else { panic!("no reply") };
    assert_eq!((d.from.as_deref(), d.fields.to.len()), (Some(ALIAS), 1));

    let mut d = None;
    app.until("the draft opens", |app| {
        let key = Key::new(&account, &app.store().conversation_for(&account, &begun).expect("read").expect("conversation"));
        let _read = app.ask(Command::Hydrate { key, message: begun.clone() });
        d = match app.ask(Command::ContinueDraft { account: account.clone(), entry: begun.clone() }) {
            Ok(Answer::Draft(d)) => Some(d),
            _ => None,
        };
        d.is_some()
    });
    let d = d.expect("the draft");
    let old = "old@elsewhere.example";
    assert_eq!(d.from.as_deref(), Some(old));
    // Written on, with its From given as the app gives it, it stays; sent, it is refused with why.
    let mut fields = d.fields.clone();
    fields.body = "And more".into();
    let Ok(Answer::Draft(d)) = app.ask(Command::SaveDraft { from: Some(old.into()), id: d.id, revision: d.revision, fields }) else { panic!("not saved") };
    assert_eq!(d.from.as_deref(), Some(old));
    let refused = app.ask(Command::SendDraft { id: d.id, revision: d.revision });
    assert!(matches!(refused, Err(Fault::Provider(p)) if p.reason == "fromNotConfirmed"), "{refused:?}");
    assert_eq!(server.ask(json!({"do": "sent"}))["sent"], json!([]));
}

/// An account just added has none of its mail here, and may have a great deal of it: which addresses
/// are the person's is known in a moment all the same, from the address lines of its newest mail.
#[test]
fn a_large_new_mailbox_says_its_addresses_before_its_mail_is_here() {
    let folder = Folder::new("askedearly");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    for n in 0..3 {
        put(&mut server, "Sent", &format!("from-alias-{n}"), &format!("Bea Moss <{ALIAS}>"), "ana@work.example");
    }
    server.ask(json!({"do": "deliver", "user": USER, "n": 6000}));
    // A distant server, so that each question counts.
    server.ask(json!({"do": "chaos", "slow_ms": 60}));
    let mut app = App::add(&folder, &server, Duration::from_secs(60), true);
    let added = Instant::now();
    let look = |app: &mut App, within_ms| match app.ask(Command::LookForAddresses { account: app.account.clone(), within_ms }) {
        Ok(Answer::SuggestedAddresses(v)) => v.into_iter().map(|s| (s.address, s.name, s.sent)).collect::<Vec<_>>(),
        other => panic!("the look: {other:?}"),
    };
    let found = look(&mut app, 2_500);
    let (took, here) = (added.elapsed(), app.rows().len());
    eprintln!("known {} ms after it was added, with {here} of 6,003 messages here", took.as_millis());
    assert_eq!(found, [(ALIAS.to_owned(), "Bea Moss".to_owned(), 3)]);
    assert!(took < Duration::from_millis(2_500), "{took:?}");
    assert!(here < 6_000, "the whole mailbox was read first");
    // Confirmed at once, with hardly any mail here; asked again, it isn't suggested any more.
    app.addresses(&[ALIAS], &[]);
    assert_eq!(look(&mut app, 2_500), []);
}

/// A server that takes its time holds nobody up: the answer is what there is by then, and the lines
/// still coming are there when it is asked again. The account isn't asked for them twice.
#[test]
fn a_slow_server_is_not_waited_for() {
    let folder = Folder::new("slowlines");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    put(&mut server, "Sent", "from-alias", &format!("Bea <{ALIAS}>"), "ana@work.example");
    let mut app = App::add(&folder, &server, Duration::from_secs(60), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    // As at the next start: nothing read ahead is left. The lines are held back until they're let go.
    app.restart();
    server.ask(json!({"do": "hold", "asked": "LIST-ID", "in": "Sent"}));
    server.ask(json!({"do": "order"}));
    let look = |app: &mut App, within_ms| match app.ask(Command::LookForAddresses { account: app.account.clone(), within_ms }) {
        Ok(Answer::SuggestedAddresses(v)) => v.len(),
        other => panic!("the look: {other:?}"),
    };
    assert_eq!(look(&mut app, 300), 0, "answered while they are held back");
    // The mail comes meanwhile, as ever.
    let before = app.rows().len();
    server.ask(json!({"do": "deliver", "user": USER, "n": 1}));
    app.ask(Command::CheckNow(None)).expect("looked");
    app.until("new mail", |app| app.rows().len() > before);
    server.ask(json!({"do": "let_go"}));
    assert_eq!(look(&mut app, 15_000), 1);
    let order = server.ask(json!({"do": "order"}))["order"].clone();
    let asked: Vec<&str> = order.as_array().expect("order").iter().filter_map(Value::as_str).filter(|c| c.starts_with("Sent") && c.contains("DELIVERED-TO")).collect();
    assert_eq!(asked.len(), 1, "asked for them twice: {asked:?}");
}

/// Someone who archives everything: what came to their other addresses is in the archive, beside
/// their own answers, whose readers aren't them.
#[test]
fn a_new_accounts_archive_is_looked_in_too() {
    let folder = Folder::new("askedarchive");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    for (n, from) in ["ana@work.example", "dov@bakery.example", "eli@school.example"].iter().enumerate() {
        put(&mut server, "Archive", &format!("kept-{n}"), from, ALIAS);
        put(&mut server, "Archive", &format!("answer-{n}"), &format!("Bea <{USER}>"), "cid@mail.test");
    }
    let mut app = App::add(&folder, &server, Duration::from_secs(60), true);
    match app.ask(Command::LookForAddresses { account: app.account.clone(), within_ms: 15_000 }) {
        Ok(Answer::SuggestedAddresses(v)) => assert_eq!(v.iter().map(|s| (s.address.as_str(), s.sent, s.received)).collect::<Vec<_>>(), [(ALIAS, 0, 3)]),
        other => panic!("the look: {other:?}"),
    }
}

/// The connection goes while the lines are being read: what had come is the answer, and no fault.
#[test]
fn a_look_cut_off_says_what_had_come() {
    let folder = Folder::new("cutlines");
    let Some(mut server) = Server::start(&folder, 1, None) else { return };
    put(&mut server, "Sent", "from-alias", &format!("Bea <{ALIAS}>"), "ana@work.example");
    put(&mut server, "INBOX", "mail", "Cid <cid@mail.test>", USER);
    let mut app = App::add(&folder, &server, Duration::from_secs(60), true);
    app.in_step(&mut server, Duration::from_secs(30), "the first sync");
    app.restart();
    server.ask(json!({"do": "hold", "asked": "LIST-ID", "in": "INBOX"}));
    let look = |app: &mut App, within_ms| match app.ask(Command::LookForAddresses { account: app.account.clone(), within_ms }) {
        Ok(Answer::SuggestedAddresses(v)) => v.len(),
        other => panic!("the look: {other:?}"),
    };
    app.until("Sent's lines", |app| look(app, 300) == 1);
    // Every answer from here on ends its connection.
    server.ask(json!({"do": "chaos", "drop_before": 1.0}));
    server.ask(json!({"do": "let_go"}));
    assert_eq!(look(&mut app, 15_000), 1);
}
