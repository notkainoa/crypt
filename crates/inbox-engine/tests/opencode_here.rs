//! OpenCode as the AI provider: this computer's own server found, started and connected to, and
//! nothing sent to it until the person asks. A stand-in answers as OpenCode 2.6.7 did when these
//! were written (Dec 25, 2026). Each test runs in a process of its own, for OpenCode is found by the
//! environment: XDG_STATE_HOME, PATH and the home folder.
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use inbox_api::{AiConfigPatch, AiProviderId, Answer, Command, Event, Fault, Key, OpenCode, OpenCodeHere, OpenCodeProblem};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::{ImapAccount, Store};

const PASSWORD: &str = "made-up-password";

/// Run the test `name` again in a process whose OpenCode can only be in `HOME_VAR`'s folder.
/// True in that process.
fn alone(name: &str) -> bool {
    if std::env::var_os("OPENCODE_TEST_HOME").is_some() {
        return true;
    }
    let home = std::env::temp_dir().join(format!("aplos-opencode-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("bin")).expect("home");
    std::fs::create_dir_all(home.join("state/opencode")).expect("state");
    let done = std::process::Command::new(std::env::current_exe().expect("this program"))
        .args(["--exact", name, "--nocapture"])
        .env("OPENCODE_TEST_HOME", &home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("LOCALAPPDATA", home.join("local"))
        .env("PATH", home.join("bin"))
        .env("OPENCODE_TEST_PATH", std::env::var_os("PATH").unwrap_or_default())
        // Whatever is installed on this computer, in the folders it is always looked for in too.
        .env("INBOX_TEST_OPENCODE_BIN", home.join("bin"))
        // Which jobs break, for the test that writes it.
        .env("INBOX_TEST_JOBS_BREAK", home.join("breaks"))
        .env_remove("SHELL")
        .envs((name == "clearing_the_key_turns_sorting_off_whatever_else_there_is").then_some(("OPENROUTER_API_KEY", "sk-from-the-environment")))
        .envs((name == "a_script_that_needs_the_shells_path_starts").then_some(("SHELL", "/bin/bash")))
        .status()
        .expect("run");
    let _ = std::fs::remove_dir_all(&home);
    assert!(done.success());
    false
}
fn home() -> PathBuf {
    std::env::var_os("OPENCODE_TEST_HOME").map(PathBuf::from).expect("home")
}
fn register(file: &Path, port: u16, pid: u64) {
    register_version(file, port, pid, "2.6.7");
}
fn register_version(file: &Path, port: u16, pid: u64, version: &str) {
    let text = format!(r#"{{"id":"x","version":"{version}","url":"http://127.0.0.1:{port}","pid":{pid},"password":"{PASSWORD}"}}"#);
    std::fs::write(file, text).expect("registration");
}
fn registration() -> PathBuf {
    home().join("state/opencode/service.json")
}
/// An `opencode` that prints `version`, and whose `service start` registers a server.
fn install(version: &str) {
    install_in(&home().join("bin"), version);
}
fn install_in(bin: &Path, version: &str) {
    std::fs::create_dir_all(bin).expect("folder");
    let ready = home().join("ready.json");
    let (name, text) = if cfg!(windows) {
        let path = |p: &Path| p.display().to_string().replace('/', "\\");
        let copy = format!("copy /y \"{}\" \"{}\" >nul", path(&ready), path(&registration()));
        ("opencode.cmd", format!("@echo off\r\nif \"%1\"==\"--version\" (echo {version}& exit /b 0)\r\nif \"%1 %2\"==\"service start\" ({copy}& exit /b 0)\r\nexit /b 3\r\n"))
    } else {
        ("opencode", format!("#!/bin/sh\n[ \"$1\" = --version ] && {{ echo '{version}'; exit 0; }}\n[ \"$1 $2\" = 'service start' ] && {{ /bin/cp '{}' '{}'; exit 0; }}\nexit 3\n", ready.display(), registration().display()))
    };
    let path = bin.join(name);
    std::fs::write(&path, text).expect("program");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
}

/// Who answers on a port.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Who {
    /// OpenCode: it refuses a stranger in its own words, and names its process to who knows it.
    #[default]
    OpenCode,
    /// Another program, which knows no such page.
    NotFound,
    /// Another program, which answers everything with a page of its own.
    Page,
    /// Another program with a sign-in of its own.
    SignIn,
    /// JSON, and no process in it.
    NoProcess,
    /// Another OpenCode, started since: another process.
    OtherProcess,
    /// It lets anyone in, and names the right process.
    LetsIn,
    /// It takes a call and never answers.
    Hangs,
    /// One that says OpenCode's words to a stranger, and then can't name the process.
    Copycat,
}
/// This program's process, which the stand-in names as its own.
fn me() -> u64 {
    std::process::id().into()
}

/// What the stand-in does, and what it was asked.
#[derive(Default)]
struct StandIn {
    who: Mutex<Who>,
    /// It has a model that writes and costs nothing.
    free_writer: bool,
    port: u16,
    /// Lists of models it answers with none, while it "starts".
    warming: AtomicUsize,
    /// Of those, only the full list: its sorting models are there at once.
    sorters_first: bool,
    /// Everything it was sent to read: path and body.
    asked: Mutex<Vec<(String, String)>>,
    /// Where every call went.
    paths: Mutex<Vec<String>>,
    /// Calls that brought the password.
    with_password: AtomicUsize,
    /// Calls of any kind.
    calls: AtomicUsize,
    /// How long it thinks about a mail, in ms.
    thinks: AtomicUsize,
}
impl StandIn {
    fn start(mut self) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        self.port = listener.local_addr().expect("address").port();
        let me = Arc::new(self);
        let one = me.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let one = one.clone();
                std::thread::spawn(move || one.answer(stream));
            }
        });
        me
    }
    fn answer(&self, mut stream: TcpStream) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if *self.who.lock().expect("who") == Who::Hangs {
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        let (head, body) = loop {
            let Ok(n) = stream.read(&mut buf) else { return };
            if n == 0 {
                return;
            }
            got.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&got).into_owned();
            let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
            let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
            if body.len() >= length {
                break (head.to_owned(), body.to_owned());
            }
        };
        let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
        let known = head.to_ascii_lowercase().contains("authorization: basic");
        self.paths.lock().expect("paths").push(path.clone());
        self.with_password.fetch_add(usize::from(known), Ordering::SeqCst);
        if !body.is_empty() {
            self.asked.lock().expect("asked").push((path.clone(), body));
        }
        let who = *self.who.lock().expect("who");
        let info = |pid: u64| format!(r#"{{"version":"2.6.7","pid":{pid},"urls":[],"paths":{{"tmp":""}}}}"#);
        let refusal = r#"{"_tag":"UnauthorizedError","message":"Authentication required"}"#;
        let (status, answer) = if who == Who::NotFound {
            (404, r#"{"error":"not found"}"#.to_owned())
        } else if who == Who::Page {
            (200, "<!doctype html><title>My shop</title>".to_owned())
        } else if who == Who::SignIn {
            (401, r#"{"error":"sign in"}"#.to_owned())
        } else if who == Who::NoProcess {
            (200, r#"{"version":"1.0.0"}"#.to_owned())
        } else if who == Who::OtherProcess {
            if known { (200, info(me() + 1)) } else { (401, refusal.to_owned()) }
        } else if who == Who::LetsIn {
            (200, info(me()))
        } else if !known {
            (401, refusal.to_owned())
        } else if who == Who::Copycat {
            (200, r#"{"data":[]}"#.to_owned())
        } else if path == "/api/info" {
            (200, info(me()))
        } else if path.starts_with("/api/model") {
            let warming = !(self.sorters_first && path.contains("decision")) && self.warming.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok();
            let free = r#"{"id":"big-pickle","providerID":"opencode","type":"chat","name":"Big Pickle","cost":[{"input":0,"output":0}]}"#;
            let own = r#"{"id":"plain-1","providerID":"mine","type":"chat","name":"Plain 1","cost":[{"input":1,"output":2}]}"#;
            let unpriced = r#"{"id":"plain-2","providerID":"mine","type":"chat","name":"Plain 2","cost":[]}"#;
            let at_home = r#"{"id":"small","providerID":"home","type":"chat","name":"Small","cost":[{"input":0,"output":0}]}"#;
            let sorter = r#"{"id":"jev-1.13-free","providerID":"opencode","type":"decision","name":"Jev 1.13 Free","cost":[{"input":0,"output":0}]}"#;
            (200, match path.as_str() {
                _ if warming => r#"{"data":[]}"#.to_owned(),
                "/api/model" if self.free_writer => format!(r#"{{"data":[{free},{own},{at_home}]}}"#),
                "/api/model" => format!(r#"{{"data":[{free},{own},{unpriced}]}}"#),
                _ => format!(r#"{{"data":[{sorter}]}}"#),
            })
        } else if path == "/api/session" {
            (200, r#"{"data":{"id":"s1"}}"#.to_owned())
        } else if path.contains("/api/session/") {
            if path.ends_with("/wait") {
                std::thread::sleep(Duration::from_millis(self.thinks.load(Ordering::SeqCst) as u64));
            }
            (200, r#"{"data":[]}"#.to_owned())
        } else {
            let decides = path.ends_with("/decisions");
            std::thread::sleep(Duration::from_millis(self.thinks.load(Ordering::SeqCst) as u64));
            let answer = if decides { r#"{"data":{"answers":[{"type":"predicate","probability":0.9},{"type":"choice","choice":"person","confidence":0.8}]}}"# } else { r#"{"data":{"text":"Yes, Friday works."}}"# };
            (200, answer.to_owned())
        };
        let _ = write!(stream, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
    }
    fn asked(&self) -> Vec<(String, String)> {
        self.asked.lock().expect("asked").clone()
    }
}

struct App {
    engine: Engine,
}
impl App {
    fn open() -> Self {
        Self::open_with(false)
    }
    /// `reads_ahead`: the text of new mail is fetched by itself, as in the app.
    fn open_with(reads_ahead: bool) -> Self {
        let dir = home().join("profile");
        if !dir.exists() {
            let mut st = Store::create(&dir, None, true).expect("create");
            st.init_credentials().expect("credentials");
            st.init_google().expect("google");
            st.init_outbox().expect("outbox");
            st.init_submissions().expect("submissions");
            st.init_attachments().expect("attachments");
            st.init_search().expect("search");
            st.enable_projection(0).expect("projection");
            // An account that is fetched from a server nobody can reach.
            let work = s::Discovery {
                account: "a".into(),
                name: "Work".into(),
                source_kind: "imap".into(),
                identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
                mark_hue: 0.5,
                filing: s::Filing::Folders,
                capabilities: vec![(s::Feature::Archive, s::Support::Native)],
                stream: "main".into(),
                collections: vec![s::Collection { key: "a:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox }, s::Collection { key: "a:all".into(), name: "All Mail".into(), role: s::Role::All }, s::Collection { key: "a:drafts".into(), name: "Drafts".into(), role: s::Role::Drafts }, s::Collection { key: "a:trash".into(), name: "Trash".into(), role: s::Role::Trash }],
                label_colors: vec![],
            };
            let server = ImapAccount {
                name: "a".into(),
                display: "Work".into(),
                host: "127.0.0.1".into(),
                port: closed_port(),
                tls: "implicit".into(),
                user: "jordan@work.example".into(),
                ca: None,
                credential: "none".into(),
                file: true,
                caps: String::new(),
                oauth: None,
                writes: true,
                imap_public: false,
                smtp_public: false,
            };
            st.add_imap(&server, &work).expect("account");
            st.arrivals_from("a", inbox_core::time::now_ms()).expect("arrivals");
        }
        // (An engine that was dropped lets go of the mailbox a moment later.)
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let mut options = Options::new(dir.clone());
            options.fixture = true;
            options.demo = false;
            options.prefetch = reads_ahead;
            options.network_path = inbox_api::NetworkPath::Unmetered;
            let mut app = Self { engine: Engine::start(options, || {}).expect("start") };
            let ready = app.until("ready", |e| match e {
                Event::Ready => Some(true),
                Event::StartupFailed(why) if Instant::now() > end => panic!("not started: {why:?}"),
                Event::StartupFailed(_) => Some(false),
                _ => None,
            });
            if ready {
                return app;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn until<T>(&mut self, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(25);
        loop {
            assert!(Instant::now() < end, "timed out: {what}");
            match self.engine.try_event() {
                Some(e) => {
                    if let Some(v) = f(e) {
                        return v;
                    }
                }
                None => std::thread::sleep(Duration::from_millis(3)),
            }
        }
    }
    fn ask(&mut self, command: Command) -> Answer {
        self.try_ask(command).expect("an answer")
    }
    fn try_ask(&mut self, command: Command) -> Result<Answer, Fault> {
        let id = self.engine.submit(command).expect("submit");
        self.until("an answer", |e| match e {
            Event::Reply { id: got, result } if got == id => Some(result),
            _ => None,
        })
    }
    fn opencode(&mut self, command: Command) -> OpenCode {
        match self.ask(command) {
            Answer::OpenCode(status) => status,
            other => panic!("not OpenCode's: {other:?}"),
        }
    }
    fn set(&mut self, patch: AiConfigPatch) -> inbox_api::AiConfigView {
        match self.ask(Command::AiConfigSet(patch)) {
            Answer::AiConfig(c) => c,
            other => panic!("not the settings: {other:?}"),
        }
    }
    fn config(&mut self) -> inbox_api::AiConfigView {
        match self.ask(Command::AiConfigGet) {
            Answer::AiConfig(c) => c,
            other => panic!("not the settings: {other:?}"),
        }
    }
    fn choose(&mut self) -> inbox_api::AiConfigView {
        self.set(AiConfigPatch { provider: Some(AiProviderId::OpenCode), ..AiConfigPatch::default() })
    }
}
impl App {
    /// OpenCode chosen and connected, this model picked for writing, and sorting by itself on.
    fn sorting(&mut self, writes: &str) {
        self.choose();
        assert!(self.opencode(CONNECT).on);
        self.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true });
        self.set(AiConfigPatch { chat_model: Some(writes.into()), auto_triage: Some(true), ..AiConfigPatch::default() });
    }
    /// Each way the app has to send mail to OpenCode, asked for once. How they are answered is
    /// not the matter here.
    fn everything_that_sends_mail(&mut self) {
        let key = Key::new("a", "c1");
        let draft = Command::WriteDraft { account: "a".into(), conversation: Some("c1".into()), message: None, to: vec![], draft: String::new(), instruction: None, signature: String::new() };
        let asks = [
            Command::AiDraftReply { thread_key: key.clone(), instruction: None, tone: None },
            draft,
            Command::SuggestReplies { account: "a".into(), conversation: "c1".into() },
            Command::TriageRetriage { thread_keys: vec![key], force: true },
            Command::AiChatSend(inbox_api::AiChatRequest { session_id: None, text: "When is lunch on Friday?".into(), scope: Default::default() }),
            Command::ReadRule("anything about lunch on Friday that sounds urgent goes first".into()),
            Command::AiTestProvider { provider: AiProviderId::OpenCode },
            Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true },
        ];
        for ask in asks {
            let _any = self.try_ask(ask);
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}
impl App {
    /// All that goes over the connection to OpenCode, asked for once: what `everything_that_sends_mail`
    /// asks, and a question and a search that found nothing.
    fn all_that_uses_the_connection(&mut self) {
        self.everything_that_sends_mail();
        let asks = [
            Command::Know(inbox_api::know::Know::Interpret { text: "mail about lunch on Friday".into() }),
        ];
        for ask in asks {
            let _any = self.try_ask(ask);
        }
        if let Answer::Know(inbox_api::know::KnowAnswer::Asked(asked)) = self.ask(Command::Know(inbox_api::know::Know::Ask { question: "When is lunch on Friday?".into() })) {
            // As the app says it, whatever the answer said of writing.
            let _any = self.try_ask(Command::Know(inbox_api::know::Know::Write { asked: inbox_api::know::Asked { can_write: true, ..asked } }));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    /// Unsubscribing by its agent, refused for want of a connection. (With one it gets as far as the
    /// list's page, which isn't there.)
    fn has_no_agent(&mut self) -> bool {
        let ask = Command::Unsubscribe { key: Key::new("a", "c1"), message: "e1".into(), how: inbox_api::UnsubscribeHow::Agent };
        matches!(self.try_ask(ask), Err(Fault::Provider(why)) if why.reason == "openCodeOff")
    }
    fn no_ai(&mut self) {
        assert!(self.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() }).off);
    }
}

/// "No AI" and OpenCode: connected before it, nothing goes over the connection, also after a restart,
/// and what is asked of the rules here still works.
#[test]
fn no_ai_ends_a_connection() {
    if !alone("no_ai_ends_a_connection") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.choose();
    assert!(app.opencode(CONNECT).on);
    app.set(AiConfigPatch { chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    drop(app);
    deliver();
    let mut app = App::open();
    app.all_that_uses_the_connection();
    let asked = it.asked().len();
    assert!(asked >= 4, "with it on, all of this is asked: {:?}", it.asked());
    assert!(!app.has_no_agent());
    app.no_ai();
    let calls = it.calls.load(Ordering::SeqCst);
    for restart in [false, true] {
        if restart {
            drop(app);
            app = App::open();
        }
        assert!(!app.opencode(Command::OpenCodeStatus).on && app.config().off, "restart: {restart}");
        app.all_that_uses_the_connection();
        assert!(app.has_no_agent());
        assert_eq!(it.calls.load(Ordering::SeqCst), calls, "restart: {restart}, {:?}", &it.asked()[asked..]);
    }
    let again = Command::TriageRunInbox { mode: inbox_api::TriageRunMode::RetriageAll, scope: None };
    app.try_ask(again).expect("the rules here sort again");
}

/// An agent that is unsubscribing just then is stopped, and what it said doesn't count.
#[test]
fn no_ai_stops_the_agent_that_unsubscribes() {
    if !alone("no_ai_stops_the_agent_that_unsubscribes") {
        return;
    }
    let it = StandIn { thinks: AtomicUsize::new(8000), ..StandIn::default() }.start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    assert!(app.opencode(CONNECT).on);
    drop(app);
    deliver();
    let mut app = App::open();
    let ask = Command::Unsubscribe { key: Key::new("a", "c1"), message: "e1".into(), how: inbox_api::UnsubscribeHow::Agent };
    let id = app.engine.submit(ask).expect("submit");
    let went = |end: &str| it.paths.lock().expect("paths").iter().any(|p| p.ends_with(end));
    let end = Instant::now() + Duration::from_secs(20);
    while !went("/wait") {
        assert!(Instant::now() < end, "the agent never started: {:?}", it.paths.lock().expect("paths"));
        std::thread::sleep(Duration::from_millis(10));
    }
    app.no_ai();
    let since = Instant::now();
    let answer = app.until("its answer", |e| match e {
        Event::Reply { id: got, result } if got == id => Some(result),
        _ => None,
    });
    assert!(matches!(&answer, Err(Fault::Provider(why)) if why.reason == "unsubscribeStopped") && since.elapsed() < Duration::from_secs(5), "{answer:?} after {:?}", since.elapsed());
    assert!(went("/interrupt"), "the agent goes on: {:?}", it.paths.lock().expect("paths"));
}

/// Chosen while the connection is still being made: it doesn't land after it, nor at the next start.
#[test]
fn no_ai_ends_a_connection_still_being_made() {
    if !alone("no_ai_ends_a_connection_still_being_made") {
        return;
    }
    let it = StandIn { warming: AtomicUsize::new(3), ..StandIn::default() }.start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.choose();
    app.set(AiConfigPatch { chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    let connecting = app.engine.submit(CONNECT).expect("submit");
    let end = Instant::now() + Duration::from_secs(10);
    while it.calls.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < end, "it never got that far");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.no_ai();
    let answer = app.until("the connection's answer", |e| match e {
        Event::Reply { id, result } if id == connecting => Some(result),
        _ => None,
    });
    assert!(!matches!(answer, Ok(Answer::OpenCode(OpenCode { on: true, .. }))), "{answer:?}");
    drop(app);
    deliver();
    let mut app = App::open();
    assert!(!app.opencode(Command::OpenCodeStatus).on && app.config().off);
    app.all_that_uses_the_connection();
    assert!(app.has_no_agent());
    assert_eq!(it.asked(), []);
}

/// Connecting under "No AI" is refused, whoever asks: the mark is the person's to take back.
#[test]
fn no_ai_refuses_a_connection() {
    if !alone("no_ai_refuses_a_connection") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenCode), chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    app.no_ai();
    let typed = Command::ConnectOpenCode { address: Some(format!("http://127.0.0.1:{}", it.port)), password: Some(PASSWORD.to_owned().into()) };
    for connect in [CONNECT, Command::StartOpenCode, typed] {
        let answer = app.try_ask(connect);
        assert!(matches!(&answer, Err(Fault::Provider(why)) if why.reason == "noAi"), "{answer:?}");
    }
    assert!(!app.opencode(Command::OpenCodeStatus).on && app.config().off);
    assert_eq!(it.calls.load(Ordering::SeqCst), 0);
    // Chosen again, it connects as ever.
    assert!(!app.choose().off);
    assert!(app.opencode(CONNECT).on);
}

/// A model that only sorts in place of one that writes: what came since OpenCode was connected isn't new,
/// and stays. So too by the command that names the sorting model.
#[test]
fn another_kind_of_model_begins_from_now() {
    if !alone("another_kind_of_model_begins_from_now") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let sorts_only = "opencode/jev-1.13-free";
    let pick: [Command; 2] = [
        Command::AiConfigSet(AiConfigPatch { triage_model: Some(sorts_only.into()), ..AiConfigPatch::default() }),
        Command::SetOpenCodeModel { provider: "opencode".into(), id: "jev-1.13-free".into() },
    ];
    let decided = |it: &StandIn| it.asked().iter().filter(|(path, _)| path.ends_with("/generate/decisions")).count();
    for (n, pick) in pick.into_iter().enumerate() {
        let mut app = App::open();
        app.choose();
        assert!(app.opencode(CONNECT).on);
        app.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true });
        app.set(AiConfigPatch { triage_model: Some("mine/plain-1".into()), auto_triage: Some(true), ..AiConfigPatch::default() });
        drop(app);
        deliver_some(2 * n + 1);
        let mut app = App::open();
        std::thread::sleep(Duration::from_millis(800));
        let before = decided(&it);
        app.ask(pick);
        std::thread::sleep(Duration::from_millis(2000));
        assert_eq!(decided(&it), before, "{n}: mail from before the change went out");
        drop(app);
        deliver_some(2 * n + 2);
        let app = App::open();
        let end = Instant::now() + Duration::from_secs(8);
        while decided(&it) == before && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(decided(&it), before + 1, "{n}: what comes from then on goes");
        drop(app);
    }
}

/// Clearing the key turns sorting off, also where the environment has another: the person sees that one
/// first, and nothing goes out with it before they say so.
#[test]
fn clearing_the_key_turns_sorting_off_whatever_else_there_is() {
    if !alone("clearing_the_key_turns_sorting_off_whatever_else_there_is") {
        return;
    }
    let it = StandIn::default().start();
    let mut app = App::open();
    let key = || Command::AiKeySet { provider: AiProviderId::OpenRouter, key: "sk-typed".to_owned().into() };
    app.ask(key());
    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenRouter), custom_base_url: Some(format!("http://127.0.0.1:{}", it.port)), auto_triage: Some(true), ..AiConfigPatch::default() });
    assert!(app.config().auto_triage);
    app.ask(Command::AiKeyClear { provider: AiProviderId::OpenRouter });
    let now = app.config();
    assert_eq!((now.key_source, now.auto_triage), (inbox_api::KeySource::Env, false));
    let calls = it.calls.load(Ordering::SeqCst);
    drop(app);
    deliver();
    let _app = App::open();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(it.calls.load(Ordering::SeqCst), calls);
}

/// A server on another computer is there again once OpenCode is chosen again: its address and password
/// stay, as the others' keys do. Disconnecting it forgets both, as ever.
#[test]
fn no_ai_keeps_the_way_to_another_server() {
    if !alone("no_ai_keeps_the_way_to_another_server") {
        return;
    }
    let it = StandIn::default().start();
    let mut app = App::open();
    app.choose();
    let there = format!("http://127.0.0.1:{}", it.port);
    let connect = |password: Option<&str>| Command::ConnectOpenCode { address: Some(there.clone()), password: password.map(|p| p.to_owned().into()) };
    assert!(app.opencode(connect(Some(PASSWORD))).on);
    app.no_ai();
    let seen = app.opencode(Command::OpenCodeStatus);
    assert_eq!((seen.on, seen.address.as_deref()), (false, Some(there.as_str())));
    app.choose();
    assert!(app.opencode(connect(None)).on, "its password is still kept");
    let seen = app.opencode(Command::DisconnectOpenCode);
    assert_eq!((seen.on, seen.address), (false, None));
    assert!(!app.opencode(connect(None)).on);
    // Forgotten as well once another is connected, here this computer's own.
    assert!(app.opencode(connect(Some(PASSWORD))).on);
    register(&registration(), it.port, me());
    assert!(app.opencode(CONNECT).on);
    app.opencode(Command::DisconnectOpenCode);
    assert!(!app.opencode(connect(None)).on);
    // And not only forgotten: kept while it isn't connected, it can be let go from there.
    assert!(app.opencode(connect(Some(PASSWORD))).on);
    app.no_ai();
    app.choose();
    assert_eq!(app.opencode(Command::DisconnectOpenCode).address, None);
    assert!(!app.opencode(connect(None)).on);
}

/// Both kept, as an earlier version leaves them when OpenCode is connected in it: "No AI" holds.
#[test]
fn no_ai_holds_at_a_start_with_a_connection_kept() {
    if !alone("no_ai_holds_at_a_start_with_a_connection_kept") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenCode), chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    assert!(app.opencode(CONNECT).on);
    drop(app);
    deliver();
    // (`deliver` has waited for the mailbox to be free.)
    Store::open(&home().join("profile"), true).expect("the mailbox").patch_ai_config(&AiConfigPatch { off: Some(true), ..AiConfigPatch::default() }, 1).expect("kept");
    let calls = it.calls.load(Ordering::SeqCst);
    let mut app = App::open();
    assert!(!app.opencode(Command::OpenCodeStatus).on && app.config().off);
    app.all_that_uses_the_connection();
    assert!(app.has_no_agent());
    assert_eq!(it.calls.load(Ordering::SeqCst), calls, "{:?}", it.asked());
}

/// A mail that arrived after OpenCode was connected, put into the mailbox while the app is closed.
fn deliver() {
    deliver_some(1);
}
fn deliver_some(many: usize) {
    // The engine lets go of the mailbox a moment after it is dropped.
    let end = Instant::now() + Duration::from_secs(10);
    let mut st = loop {
        match Store::open(&home().join("profile"), true) {
            Ok(st) => break st,
            Err(e) if Instant::now() > end => panic!("the mailbox stayed busy: {e:?}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let date_ms = inbox_core::time::now_ms();
    let words = "Are you free for lunch on Friday?";
    let changes = (1..=many)
        .flat_map(|n| {
            let conversation = format!("c{n}");
            [
                s::Change::Conversation(s::Conversation { key: conversation.clone(), title: "Lunch on Friday?".into(), last_ms: date_ms, category: "People".into(), team: false }),
                s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: format!("e{n}"),
                    conversation,
                    author: s::Actor { name: "Alex".into(), endpoint: Some(format!("alex@friends{}.example", if n == 1 { String::new() } else { n.to_string() })) },
                    to: vec![s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) }],
                    cc: vec![],
                    date_ms,
                    preview: words.into(),
                    unread: true,
                    starred: false,
                    collections: vec!["a:inbox".into(), "a:all".into()],
                    parts: vec![s::Part { charset: Some("utf-8".into()), cid: None, key: "body".into(), media_type: "text/plain".into(), filename: None, bytes: 33, size_estimated: false, downloadable: true }],
                    quoted: None,
                    invite: None,
                }),
            ]
        })
        .collect();
    st.ingest("a", "main", s::ChangePage { changes, end: s::PageEnd::Complete("2".into()) }).expect("ingest");
    for n in 1..=many {
        st.cache_message_parts("a", &format!("e{n}"), None, vec![("body".into(), words.as_bytes().to_vec(), Some(words.into()))], None, false).expect("text");
    }
    // The first has a list to unsubscribe from.
    let headers = s::MailHeaders { unsubscribe: Some("<https://127.0.0.1:1/unsubscribe>".into()), unsubscribe_post: false, bcc: vec![], delivery_addresses: Default::default(), mid: "<e1@friends.example>".into(), refs: vec![], reply_to: vec![], subject: "Lunch on Friday?".into(), signals: Default::default(), authenticated: None };
    st.remember_headers("a", "e1", &headers).expect("headers");
    st.checkpoint().expect("checkpoint");
}
/// Something done to the mailbox while the app is closed.
fn kept(f: impl FnOnce(&mut Store)) {
    let end = Instant::now() + Duration::from_secs(10);
    let mut st = loop {
        match Store::open(&home().join("profile"), true) {
            Ok(st) => break st,
            Err(e) if Instant::now() > end => panic!("the mailbox stayed busy: {e:?}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    f(&mut st);
    st.checkpoint().expect("checkpoint");
}
/// Answers the person began to the mail `deliver` brought and hasn't sent: one is in Drafts, one they threw
/// away.
fn begin_answers() {
    kept(begin_answers_in);
}
fn begin_answers_in(st: &mut Store) {
    let words = "Dear Alex, UNSENTWORD, I'd rather not say why.";
    let part = || s::Part { charset: Some("utf-8".into()), cid: None, key: "body".into(), media_type: "text/plain".into(), filename: None, bytes: words.len() as u64, size_estimated: false, downloadable: true };
    let draft = |key: &str, folder: &str| s::Entry {
        size_estimate: None,
        key: key.into(),
        conversation: "c1".into(),
        author: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
        to: vec![s::Actor { name: "Alex".into(), endpoint: Some("alex@friends.example".into()) }],
        cc: vec![],
        date_ms: inbox_core::time::now_ms() + 1_000,
        preview: words.into(),
        unread: false,
        starred: false,
        collections: vec![folder.into()],
        parts: vec![part()],
        quoted: None,
        invite: None,
    };
    st.ingest("a", "main", s::ChangePage { changes: vec![s::Change::Entry(draft("d1", "a:drafts")), s::Change::Entry(draft("d2", "a:trash"))], end: s::PageEnd::Complete("3".into()) }).expect("ingest");
    for key in ["d1", "d2"] {
        st.cache_message_parts("a", key, Some(vec![part()]), vec![("body".into(), words.as_bytes().to_vec(), Some(words.into()))], None, false).expect("text");
    }
    while st.search_backlog().unwrap_or(0) > 0 {
        st.index_some().expect("index");
    }
}
const CONNECT: Command = Command::ConnectOpenCode { address: None, password: None };

/// A port nothing listens on.
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("address").port()
}

/// What the person saw on Dec 25, 2026: OpenCode's server had ended and left its registration, and
/// Connect said nothing at all.
#[test]
fn a_registration_left_behind_is_not_a_server() {
    if !alone("a_registration_left_behind_is_not_a_server") {
        return;
    }
    register(&registration(), closed_port(), 4_000_000);
    // One where a person's own would be: no test may find that.
    install_in(&home().join(".opencode/bin"), "opencode v2.6.7");
    let mut app = App::open();
    let seen = app.opencode(CONNECT);
    assert!(!seen.on && seen.absent && seen.here == OpenCodeHere::Missing, "{seen:?}");
    install("opencode v2.6.7");
    let seen = app.opencode(Command::OpenCodeStatus);
    assert!(!seen.on && seen.absent && seen.here == OpenCodeHere::Stopped, "{seen:?}");
}

const IMPOSTORS: [Who; 8] = [Who::NotFound, Who::Page, Who::SignIn, Who::NoProcess, Who::LetsIn, Who::Hangs, Who::OtherProcess, Who::Copycat];
/// Those that say OpenCode's own words to a stranger.
fn copies(who: Who) -> bool {
    matches!(who, Who::OtherProcess | Who::Copycat)
}

/// Its port may be another program's by now, even while a process with its old number runs: that
/// program isn't OpenCode, isn't connected to, and is sent nothing. Only one that copies OpenCode's
/// own refusal is given the password.
#[test]
fn another_program_on_its_port_is_not_asked() {
    if !alone("another_program_on_its_port_is_not_asked") {
        return;
    }
    install("opencode v2.6.7");
    let mut app = App::open();
    for who in IMPOSTORS {
        let other = StandIn { who: Mutex::new(who), ..StandIn::default() }.start();
        register(&registration(), other.port, me());
        let seen = app.opencode(CONNECT);
        assert!(!seen.on && seen.absent && seen.here == OpenCodeHere::Stopped, "{who:?}: {seen:?}");
        let knows = other.with_password.load(Ordering::SeqCst);
        assert_eq!(knows > 0, copies(who), "{who:?} was given the password {knows} times");
        assert_eq!(other.asked(), [], "{who:?}");
    }
    // OpenCode's own words, and its process gone: what answers can't be it.
    let other = StandIn::default().start();
    register(&registration(), other.port, 4_000_000);
    assert!(!app.opencode(CONNECT).on);
    assert_eq!(other.with_password.load(Ordering::SeqCst), 0);
}

/// Connected, and then OpenCode ends and another program has its port: no mail goes there, by
/// itself or asked for, in the same run or after a restart, with its registration there or gone.
#[test]
fn a_program_that_takes_the_port_later_gets_no_mail() {
    if !alone("a_program_that_takes_the_port_later_gets_no_mail") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    install("opencode v2.6.7");
    let mut app = App::open();
    app.sorting("mine/plain-1");
    drop(app);
    deliver();
    it.asked.lock().expect("asked").clear();
    BEFORE.store(it.with_password.load(Ordering::SeqCst), Ordering::SeqCst);
    for (n, who) in IMPOSTORS.into_iter().enumerate() {
        *it.who.lock().expect("who") = who;
        let mut app = App::open();
        std::thread::sleep(Duration::from_millis(700));
        app.everything_that_sends_mail();
        let seen = app.opencode(Command::OpenCodeStatus);
        // (Looking gives it no password, so one that copies OpenCode's words is only found out when
        // something would be sent.)
        assert!(seen.on && (seen.here == OpenCodeHere::Stopped || copies(who)), "{who:?}: {seen:?}");
        let Answer::AiDraft(draft) = app.ask(Command::AiDraftReply { thread_key: Key::new("a", "c1"), instruction: None, tone: None }) else { panic!("no draft") };
        assert_eq!(draft.problem.as_deref(), Some("openCodeAway"), "{who:?}");
        if n == 0 {
            // The same with its registration gone.
            std::fs::remove_file(registration()).expect("remove");
            app.everything_that_sends_mail();
            register(&registration(), it.port, me());
        }
        assert_eq!(it.asked(), [], "{who:?} was sent mail");
        let given = it.with_password.load(Ordering::SeqCst) > BEFORE.load(Ordering::SeqCst);
        assert_eq!(given, copies(who), "{who:?} and the password");
        // Back again: the same asks reach it, in the same run.
        if n == 0 {
            *it.who.lock().expect("who") = Who::OpenCode;
            app.everything_that_sends_mail();
            assert!(it.asked().iter().any(|(_, body)| body.contains("lunch on Friday")), "OpenCode itself gets what is asked");
            *it.who.lock().expect("who") = who;
            it.asked.lock().expect("asked").clear();
            app.everything_that_sends_mail();
            assert_eq!(it.asked(), [], "{who:?} was sent mail by an app that was connected");
        }
        drop(app);
        BEFORE.store(it.with_password.load(Ordering::SeqCst), Ordering::SeqCst);
    }
}
static BEFORE: AtomicUsize = AtomicUsize::new(0);

/// Start runs OpenCode's own command, waits while its models load, and connects.
#[test]
fn start_starts_it_and_waits_for_its_models() {
    if !alone("start_starts_it_and_waits_for_its_models") {
        return;
    }
    let it = StandIn { warming: AtomicUsize::new(4), ..StandIn::default() }.start();
    register(&registration(), closed_port(), 4_000_000);
    register(&home().join("ready.json"), it.port, me());
    install("opencode v2.6.7");
    let mut app = App::open();
    let seen = app.opencode(Command::StartOpenCode);
    assert!(seen.on && !seen.absent && seen.here == OpenCodeHere::Running && seen.problem.is_none(), "{seen:?}");
    assert_eq!(seen.model.map(|m| m.id).as_deref(), Some("jev-1.13-free"));
}

/// Too old for this app, which 2.2 is the first not to be: said, with nothing started (before 2,
/// "service start" opened a folder of that name).
#[test]
fn an_older_opencode_is_said_and_not_started() {
    if !alone("an_older_opencode_is_said_and_not_started") {
        return;
    }
    let it = StandIn::default().start();
    register(&home().join("ready.json"), it.port, me());
    let mut app = App::open();
    for old in ["1.19.6", "opencode v2.0.0", "opencode v2.1.4"] {
        install(old);
        let seen = app.opencode(Command::StartOpenCode);
        assert!(!seen.on && seen.problem == Some(OpenCodeProblem::Old), "{old}: {seen:?}");
        assert!(!registration().exists(), "{old}");
    }
    // One of them runs: that isn't "not running", which Start would only leave as it is.
    register_version(&registration(), it.port, me(), "2.1.4");
    for ask in [Command::OpenCodeStatus, CONNECT, Command::StartOpenCode] {
        let seen = app.opencode(ask);
        assert!(!seen.on && seen.absent && seen.here == OpenCodeHere::Old, "{seen:?}");
    }
    assert_eq!(it.with_password.load(Ordering::SeqCst), 0);
    // It ended, and the first that works runs.
    register_version(&registration(), it.port, me(), "2.2.0");
    assert!(app.opencode(CONNECT).on);
}

/// Choosing it and connecting it ask it for nothing, even with sorting by itself on for the
/// provider before. What the person asks for then goes to the model they chose.
#[test]
fn connecting_sends_nothing_and_asking_reaches_the_chosen_model() {
    if !alone("connecting_sends_nothing_and_asking_reaches_the_chosen_model") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    assert!(app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() }).auto_triage);
    assert!(!app.choose().auto_triage, "choosing it leaves sorting by itself on");
    // On again by hand, before it was ever connected (how an earlier version left it).
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    let seen = app.opencode(CONNECT);
    assert!(seen.on && seen.sorting_off, "it says what it turned off: {seen:?}");
    assert!(!app.config().auto_triage, "connecting it leaves sorting by itself on");

    // The free model that refuses other apps isn't offered; the one that only sorts is marked.
    let Answer::AiModels(list) = app.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true }) else { panic!("no models") };
    let ids: Vec<_> = list.models.iter().map(|m| (m.id.as_str(), m.sorts_only)).collect();
    assert_eq!(ids, [("mine/plain-1", false), ("mine/plain-2", false), ("opencode/jev-1.13-free", true)]);
    // One costs and one's price isn't known, so neither is taken without being picked.
    let c = app.config();
    assert_eq!((c.triage_model.as_str(), c.chat_model.as_str()), ("opencode/jev-1.13-free", ""));
    app.set(AiConfigPatch { chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(it.asked(), [], "something was sent before anything was asked");

    let Answer::AiTestResult(test) = app.ask(Command::AiTestProvider { provider: AiProviderId::OpenCode }) else { panic!("no result") };
    assert!(test.ok, "{test:?}");
    let asked = it.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "/api/experimental/generate/text");
    assert!(asked[0].1.contains(r#""model":{"id":"plain-1","providerID":"mine"}"#), "{}", asked[0].1);

    // Connected once, a server that starts again needs no new choice: sorting stays as it was set.
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    let seen = app.opencode(CONNECT);
    assert!(seen.on && !seen.sorting_off, "{seen:?}");
    assert!(app.config().auto_triage);
}

/// New mail, and a mail that is opened, go to OpenCode only once sorting by itself is turned on.
#[test]
fn new_mail_waits_for_the_switch() {
    if !alone("new_mail_waits_for_the_switch") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.choose();
    assert!(app.opencode(CONNECT).on);
    app.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true });
    drop(app);
    deliver();
    let mut app = App::open();
    app.ask(Command::SuggestReplies { account: "a".into(), conversation: "c1".into() });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(it.asked(), [], "new mail went out with sorting by itself off");

    // Turned on, by whoever and however: what came before stays, and what comes from then on goes.
    app.set(AiConfigPatch { auto_triage: Some(true), chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(it.asked(), [], "mail from before it was turned on went out");
    drop(app);
    deliver_some(2);
    let mut app = App::open();
    let end = Instant::now() + Duration::from_secs(8);
    while it.asked().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let asked = it.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].0.ends_with("/generate/decisions") && asked[0].1.contains("lunch on Friday"), "{asked:?}");
    app.ask(Command::SuggestReplies { account: "a".into(), conversation: "c1".into() });
    assert!(it.asked().iter().any(|(path, _)| path.ends_with("/generate/text")), "no replies asked for with it on");
}

/// The setup says that only new mail goes, before "Turn on AI" is pressed there: what came between
/// connecting and that press isn't new.
#[test]
fn turned_on_from_now_what_came_before_stays() {
    if !alone("turned_on_from_now_what_came_before_stays") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.choose();
    assert!(app.opencode(CONNECT).on);
    app.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true });
    drop(app);
    deliver();
    let mut app = App::open();
    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenCode), auto_triage: Some(true), from_now: true, ..AiConfigPatch::default() });
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(it.asked(), [], "mail from before it was turned on went out");
    drop(app);
    // What comes from then on does, after a restart as well.
    deliver_some(2);
    let _app = App::open();
    let end = Instant::now() + Duration::from_secs(8);
    while it.asked().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    let asked = it.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    drop(_app);
    // Off for a while, and on again: what came meanwhile stays too.
    let mut app = App::open();
    app.set(AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() });
    drop(app);
    deliver_some(3);
    let mut app = App::open();
    app.set(AiConfigPatch { auto_triage: Some(true), from_now: true, ..AiConfigPatch::default() });
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(it.asked().len(), 1, "mail from while it was off went out");
}

/// What isn't asked for by a press waits for the switch, or stays within the day's limit.
#[test]
fn a_typed_rule_waits_and_suggested_replies_count() {
    if !alone("a_typed_rule_waits_and_suggested_replies_count") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.sorting("mine/plain-1");
    app.set(AiConfigPatch { auto_triage: Some(false), daily_token_cap: Some(10), ..AiConfigPatch::default() });
    let rule = || Command::ReadRule("anything about lunch on Friday that sounds urgent goes first".into());
    app.ask(rule());
    assert_eq!(it.asked(), [], "a rule went out as it was typed");
    drop(app);
    deliver();

    let mut app = App::open();
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    app.ask(rule());
    assert!(it.asked().iter().any(|(_, body)| body.contains("sounds urgent")), "with the switch on it is read");
    let replies = |it: &StandIn| it.asked().iter().filter(|(path, _)| path.ends_with("/generate/text")).count();
    app.ask(Command::SuggestReplies { account: "a".into(), conversation: "c1".into() });
    assert_eq!(replies(&it), 0, "past the day's limit");
    app.set(AiConfigPatch { daily_token_cap: Some(100_000), ..AiConfigPatch::default() });
    assert_eq!(app.config().daily_tokens_used, 0);
    app.ask(Command::SuggestReplies { account: "a".into(), conversation: "c1".into() });
    assert_eq!(replies(&it), 1);
    let used = app.config().daily_tokens_used;
    assert!((50..2_000).contains(&used), "{used} tokens counted");
}

/// A phone is told whether OpenCode sorts by the same question its switch goes by, and beside it whether it
/// writes: with a model that only sorts it is ready, turns on, and offers no Polish.
#[test]
fn a_phone_is_told_what_opencode_can_do() {
    if !alone("a_phone_is_told_what_opencode_can_do") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.choose();
    let phone = |app: &mut App, command: Command| {
        let id = app.engine.submit_from(command, inbox_engine::Asker::AnotherDevice).expect("submit");
        app.until("an answer", |e| match e {
            Event::Reply { id: got, result } if got == id => Some(result),
            _ => None,
        })
    };
    let told = |answer| match answer {
        Ok(Answer::AiConfig(c)) => (c.ready, c.writes, c.auto_triage),
        other => panic!("not the settings: {:?}", other.is_ok()),
    };
    assert_eq!(told(phone(&mut app, Command::AiConfigGet)), (Some(false), Some(false), false), "not connected");
    assert!(app.opencode(CONNECT).on);
    app.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true });
    app.set(AiConfigPatch { triage_model: Some("opencode/jev-1.13-free".into()), chat_model: Some(String::new()), ..AiConfigPatch::default() });
    assert_eq!(told(phone(&mut app, Command::AiConfigGet)), (Some(true), Some(false), false));
    let on = AiConfigPatch { auto_triage: Some(true), shown_company: Some("OpenCode".into()), ..AiConfigPatch::default() };
    assert_eq!(told(phone(&mut app, Command::AiConfigSet(on))), (Some(true), Some(false), true));
    app.set(AiConfigPatch { chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    assert_eq!(told(phone(&mut app, Command::AiConfigGet)), (Some(true), Some(true), true));
}

/// "Sort again" with a model that only sorts new mail says so, and leaves the mail as it is.
#[test]
fn sort_again_says_why_it_cannot() {
    if !alone("sort_again_says_why_it_cannot") {
        return;
    }
    let it = StandIn { free_writer: true, ..StandIn::default() }.start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.choose();
    let again = || Command::TriageRetriage { thread_keys: vec![Key::new("a", "c1")], force: true };
    let all = || Command::TriageRunInbox { mode: inbox_api::TriageRunMode::RetriageAll, scope: None };
    let why = |app: &mut App, c: Command| match app.try_ask(c) {
        Err(Fault::Provider(p)) => p.reason,
        other => panic!("no reason given: {:?}", other.is_ok()),
    };
    assert_eq!(why(&mut app, all()), "openCodeSortOff");
    assert!(app.opencode(CONNECT).on);
    app.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true });
    // (A model that writes and is said to cost nothing is taken by itself.)
    assert_eq!(app.config().chat_model, "home/small");
    drop(app);
    deliver();
    let mut app = App::open();
    for ask in [all(), again()] {
        assert_eq!(why(&mut app, ask), "openCodeSortsArrivals");
    }
    assert_eq!(it.asked(), []);
    // With one that writes, it is asked.
    app.set(AiConfigPatch { triage_model: Some("home/small".into()), ..AiConfigPatch::default() });
    app.ask(again());
    let end = Instant::now() + Duration::from_secs(10);
    while it.asked().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(it.asked().iter().any(|(path, body)| path.ends_with("/generate/text") && body.contains("lunch on Friday")), "{:?}", it.asked());
}

/// An app started from the Dock has a short PATH. An OpenCode that is a script for a program only
/// the person's shell knows runs all the same, and isn't called old.
#[cfg(unix)]
#[test]
fn a_script_that_needs_the_shells_path_starts() {
    use std::os::unix::fs::PermissionsExt;
    if !alone("a_script_that_needs_the_shells_path_starts") {
        return;
    }
    let it = StandIn::default().start();
    register(&home().join("ready.json"), it.port, me());
    install("opencode v2.6.7");
    // The script's own program, where only the shell's profile looks.
    let far = home().join("far");
    std::fs::create_dir_all(&far).expect("folder");
    std::os::unix::fs::symlink("/bin/sh", far.join("made-up-node")).expect("link");
    let script = home().join("bin/opencode");
    let text = std::fs::read_to_string(&script).expect("script").replacen("#!/bin/sh", "#!/usr/bin/env made-up-node", 1);
    std::fs::write(&script, text).expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let profile = format!("export PATH=\"{}:/usr/bin:/bin:$PATH\"\n", far.display());
    std::fs::write(home().join(".bash_profile"), profile).expect("profile");
    let mut app = App::open();
    let seen = app.opencode(Command::StartOpenCode);
    assert!(seen.on && seen.problem.is_none(), "{seen:?}");
}

/// Just started, OpenCode knows its own sorting model before what the person connected in it: the
/// list isn't taken for whole until that is there.
#[test]
fn a_list_that_is_not_whole_yet_is_asked_for_again() {
    if !alone("a_list_that_is_not_whole_yet_is_asked_for_again") {
        return;
    }
    let it = StandIn { warming: AtomicUsize::new(2), sorters_first: true, ..StandIn::default() }.start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.choose();
    assert!(app.opencode(CONNECT).on);
    let Answer::AiModels(list) = app.ask(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true }) else { panic!("no models") };
    assert!(list.models.iter().any(|m| m.id == "mine/plain-1"), "{:?}", list.models);
}

/// What the person wrote and hasn't sent is no mail: none of the ways to OpenCode takes it along.
#[test]
fn an_unsent_answer_goes_to_opencode_in_no_way() {
    if !alone("an_unsent_answer_goes_to_opencode_in_no_way") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.sorting("mine/plain-1");
    drop(app);
    deliver();
    begin_answers();
    // The draft gave the conversation its subject, before that was held back.
    kept(|st| {
        let named = s::Change::Conversation(s::Conversation { key: "c1".into(), title: "UNSENTWORD of the draft".into(), last_ms: inbox_core::time::now_ms() + 1_000, category: "People".into(), team: false });
        st.ingest("a", "main", s::ChangePage { changes: vec![named], end: s::PageEnd::Complete("4".into()) }).expect("ingest");
    });
    let mut app = App::open();
    app.all_that_uses_the_connection();
    app.ask(Command::AiComposeFromNotes { thread_key: Some(Key::new("a", "c1")), account: None, notes: "Friday suits me".into(), tone: Default::default(), subject: None, recipient: None });
    let asked = it.asked();
    assert!(asked.iter().filter(|(_, body)| body.contains("lunch on Friday")).count() > 3, "the mail itself goes: {asked:?}");
    assert!(!asked.iter().any(|(_, body)| body.contains("UNSENTWORD")), "{asked:?}");
}

/// Return in a search that found nothing asks no AI by name. Its words go to OpenCode only as what Aplos
/// does by itself may: with OpenCode chosen and sorting with it on, the AI on for some account the person
/// sees, within the day's limit, and not while OpenCode asked for a pause.
#[test]
fn a_search_goes_to_opencode_only_by_leave() {
    if !alone("a_search_goes_to_opencode_only_by_leave") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.sorting("mine/plain-1");
    let mut search = |app: &mut App| {
        it.asked.lock().expect("asked").clear();
        app.ask(Command::Know(inbox_api::know::Know::Interpret { text: "that private appointment in spring".into() }));
        it.asked().iter().filter(|(_, body)| body.contains("private appointment")).count()
    };
    // Hidden beside the person's own account, the demo's has the AI on: it isn't one they see.
    drop(app);
    kept(|st| {
        st.register(&s::Discovery {
            account: "demo".into(),
            name: "Demo".into(),
            source_kind: "synthetic".into(),
            identity: s::Actor { name: "Demo".into(), endpoint: Some("demo@demo.example".into()) },
            mark_hue: 0.1,
            filing: s::Filing::Labels,
            capabilities: vec![],
            stream: "main".into(),
            collections: vec![],
            label_colors: vec![],
        })
        .expect("demo");
    });
    let mut app = App::open();
    assert_eq!(search(&mut app), 1);
    let used = app.config().daily_tokens_used;
    assert!(used > 0, "what it took counts");
    app.set(AiConfigPatch { daily_token_cap: Some(used + 10), ..AiConfigPatch::default() });
    assert_eq!(search(&mut app), 0, "past the day's limit");
    assert_eq!(app.config().daily_tokens_used, used, "and nothing stays set aside");
    app.set(AiConfigPatch { daily_token_cap: Some(100_000), auto_triage: Some(false), ..AiConfigPatch::default() });
    assert_eq!(search(&mut app), 0, "sorting with AI is off");
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    assert_eq!(search(&mut app), 1);
    // OpenCode said when to ask again.
    let pause = |until: Option<i64>| {
        kept(|st| {
            let mut link = st.opencode().expect("link");
            link.until_ms = until;
            st.save_opencode(&link).expect("save");
        });
    };
    drop(app);
    pause(Some(inbox_core::time::now_ms() + 3_600_000));
    let mut app = App::open();
    assert_eq!(search(&mut app), 0, "OpenCode asked for a pause");
    drop(app);
    pause(None);
    let mut app = App::open();
    let on = |on: bool| AiConfigPatch { set_account_enabled: Some(("a".into(), on)), ..AiConfigPatch::default() };
    app.set(on(false));
    assert_eq!(search(&mut app), 0, "the AI is off for the only account");
    app.set(on(true));
    app.set(AiConfigPatch { provider: Some(AiProviderId::Gemini), ..AiConfigPatch::default() });
    assert_eq!(search(&mut app), 0, "another one is chosen");
}

/// Connected beside another provider, a draft and a question asked of OpenCode go to the model the
/// person picked for it, and nowhere while they picked none: its own default may cost.
#[test]
fn beside_another_provider_only_a_picked_model_writes() {
    if !alone("beside_another_provider_only_a_picked_model_writes") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    assert!(app.opencode(CONNECT).on);
    drop(app);
    deliver();
    let mut app = App::open();
    let draft = |app: &mut App| {
        let ask = Command::WriteDraft { account: "a".into(), conversation: Some("c1".into()), message: None, to: vec![], draft: String::new(), instruction: None, signature: String::new() };
        match app.ask(ask) {
            Answer::Written(w) => w,
            other => panic!("no draft: {other:?}"),
        }
    };
    assert_eq!(draft(&mut app).problem, Some(inbox_api::WriteProblem::NoModel));
    app.ask(Command::Know(inbox_api::know::Know::Interpret { text: "mail about lunch on Friday".into() }));
    // ... and a question says beforehand that nothing will be written, so nothing is waited for.
    let writes = |app: &mut App| match app.ask(Command::Know(inbox_api::know::Know::Ask { question: "When is lunch on Friday?".into() })) {
        Answer::Know(inbox_api::know::KnowAnswer::Asked(a)) => (a.sources.len(), a.can_write),
        other => panic!("no answer: {other:?}"),
    };
    assert_eq!(writes(&mut app), (1, false));
    assert!(!app.opencode(Command::OpenCodeStatus).writes);
    assert_eq!(it.asked(), [], "OpenCode's own default was asked");

    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenCode), chat_model: Some("mine/plain-1".into()), ..AiConfigPatch::default() });
    app.set(AiConfigPatch { provider: Some(AiProviderId::Gemini), ..AiConfigPatch::default() });
    assert_eq!(writes(&mut app), (1, true));
    assert!(app.opencode(Command::OpenCodeStatus).writes);
    assert_eq!(draft(&mut app).problem, None);
    let asked = it.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked.iter().all(|(_, body)| body.contains(r#""model":{"id":"plain-1","providerID":"mine"}"#)), "{asked:?}");
}

/// Something takes the calls on OpenCode's port and never answers. The engine waits for it only in
/// jobs of their own: what the person does meanwhile is done at once, whatever else was
/// asked for.
#[test]
fn a_port_that_never_answers_holds_nothing_up() {
    if !alone("a_port_that_never_answers_holds_nothing_up") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.sorting("mine/plain-1");
    drop(app);
    deliver();
    *it.who.lock().expect("who") = Who::Hangs;
    let mut app = App::open();
    let mut slowest = Duration::ZERO;
    let mut timed = |app: &mut App, ask: Command| {
        let began = Instant::now();
        let answer = app.try_ask(ask);
        slowest = slowest.max(began.elapsed());
        answer
    };
    let calls = || it.calls.load(Ordering::SeqCst);
    // The new mail is being read by itself, and everything the person can ask of it is asked.
    let end = Instant::now() + Duration::from_secs(10);
    while calls() == 0 {
        assert!(Instant::now() < end, "it was never called");
        assert!(timed(&mut app, Command::AiConfigGet).is_ok());
        std::thread::sleep(Duration::from_millis(5));
    }
    let key = Key::new("a", "c1");
    app.engine.submit(Command::AiDraftReply { thread_key: key.clone(), instruction: None, tone: None }).expect("submit");
    app.engine.submit(Command::WriteDraft { account: "a".into(), conversation: Some("c1".into()), message: None, to: vec![], draft: String::new(), instruction: None, signature: String::new() }).expect("submit");
    app.engine.submit(Command::SuggestReplies { account: "a".into(), conversation: "c1".into() }).expect("submit");
    app.engine.submit(Command::AiFetchModels { provider: AiProviderId::OpenCode, force_refresh: true }).expect("submit");
    app.engine.submit(Command::ReadRule("anything about lunch on Friday that sounds urgent goes first".into())).expect("submit");
    // Done goes to the thread that writes, which answers (here: that this account, without a server,
    // allows none) as soon as it is free. And something it does write.
    let mut query = inbox_api::ViewQuery::new(inbox_api::PresetId::Column);
    query.route.all = true;
    let Ok(Answer::View(page)) = timed(&mut app, Command::View(query)) else { panic!("no list") };
    let _refused = timed(&mut app, Command::SubmitMail { key, scope: "@inboxes".into(), revision: page.revision, action: inbox_api::MailAction::Archive, seen: vec![] });
    let kept = timed(&mut app, Command::AiConfigSet(AiConfigPatch { personal_context: Some("Lunch is at noon.".into()), ..AiConfigPatch::default() }));
    assert!(matches!(kept, Ok(Answer::AiConfig(c)) if c.auto_triage), "not saved");
    // And on, for as long as two of its answers may take.
    let end = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < end {
        assert!(timed(&mut app, Command::AiConfigGet).is_ok());
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("slowest answer {slowest:?}, {} calls to the port", calls());
    assert!(slowest < Duration::from_millis(700), "the engine stood still for {slowest:?}");
    assert_eq!(it.asked(), []);
}

/// Connected, with sorting by itself off and a model that writes picked for sorting: new mail,
/// scrolling and opening a mail are no reason for a call of any kind.
#[test]
fn with_sorting_off_nothing_calls_it() {
    if !alone("with_sorting_off_nothing_calls_it") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.sorting("mine/plain-1");
    app.set(AiConfigPatch { triage_model: Some("mine/plain-1".into()), auto_triage: Some(false), ..AiConfigPatch::default() });
    it.asked.lock().expect("asked").clear();
    drop(app);
    deliver();
    let before = it.calls.load(Ordering::SeqCst);
    let mut app = App::open();
    for seen in [vec!["c1".to_owned()], vec![], vec!["c1".to_owned()]] {
        app.ask(Command::VisibleScope { account: "a".into(), scope: "@inboxes".into() });
        app.ask(Command::RowsInView { account: "a".into(), conversations: seen });
        std::thread::sleep(Duration::from_millis(400));
    }
    app.ask(Command::SuggestReplies { account: "a".into(), conversation: "c1".into() });
    app.ask(Command::ReadRule("anything about lunch on Friday that sounds urgent goes first".into()));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(it.calls.load(Ordering::SeqCst), before, "OpenCode was called");
    // The same mail with the switch on: it is.
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    let end = Instant::now() + Duration::from_secs(10);
    while it.asked().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(it.asked().iter().any(|(_, body)| body.contains("lunch on Friday")), "with the switch on it is read");
}

/// Eight new mails, read four at a time: turning sorting off, or letting OpenCode go, stops those
/// that still wait for their turn.
#[test]
fn what_still_waits_stops_with_the_switch() {
    if !alone("what_still_waits_stops_with_the_switch") {
        return;
    }
    let it = StandIn { thinks: AtomicUsize::new(500), ..StandIn::default() }.start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.sorting("mine/plain-1");
    drop(app);
    deliver_some(8);
    let first_wave = || {
        let end = Instant::now() + Duration::from_secs(15);
        while it.asked().len() < 4 {
            assert!(Instant::now() < end, "only {} read", it.asked().len());
            std::thread::sleep(Duration::from_millis(3));
        }
    };
    let mut app = App::open();
    first_wave();
    app.set(AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() });
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(it.asked().len(), 4, "went on with sorting off");
    // On again, what comes from then on is read, not the rest; and Disconnect stops it as well.
    it.asked.lock().expect("asked").clear();
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(it.asked().len(), 0, "the rest went out after all");
    drop(app);
    deliver_some(16);
    let mut app = App::open();
    first_wave();
    app.opencode(Command::DisconnectOpenCode);
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(it.asked().len(), 4, "went on after Disconnect");
}

/// A mail whose reading breaks has no answer: it isn't asked about again and again (each time may cost), not
/// even when a whole turn of them breaks, after which the next one comes at once.
#[test]
fn mail_whose_reading_breaks_is_not_asked_about_over_and_over() {
    if !alone("mail_whose_reading_breaks_is_not_asked_about_over_and_over") {
        return;
    }
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open();
    app.sorting("mine/plain-1");
    drop(app);
    deliver_some(8);
    let breaks = home().join("breaks");
    std::fs::write(&breaks, "read by OpenCode 100").expect("breaks");
    // (None while it is being written.)
    let left = || std::fs::read_to_string(&breaks).ok().and_then(|t| t.rsplit(' ').next()?.parse::<u32>().ok());
    let app = App::open();
    let end = Instant::now() + Duration::from_secs(15);
    while left().is_none_or(|n| n > 92) {
        assert!(Instant::now() < end, "not all eight were tried: {:?}", left());
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(left(), Some(92), "asked about again");
    drop(app);
    // The next start tries once more.
    std::fs::write(&breaks, "").expect("breaks");
    let _app = App::open();
    let end = Instant::now() + Duration::from_secs(15);
    while it.asked().len() < 8 {
        assert!(Instant::now() < end, "only {} read", it.asked().len());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A made-up mail server (tests/mailserver/chaos.py), told what to do line by line.
struct MailServer {
    child: std::process::Child,
    from: std::io::BufReader<std::process::ChildStdout>,
    ports: serde_json::Value,
}
impl MailServer {
    /// None: no Python here.
    fn start() -> Option<Self> {
        use std::io::BufRead;
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mailserver/chaos.py");
        let path = std::env::var_os("OPENCODE_TEST_PATH").unwrap_or_default();
        let name = if cfg!(windows) { "python.exe" } else { "python3" };
        let recent = |p: &PathBuf| std::process::Command::new(p).args(["-c", "import sys; sys.exit(sys.version_info < (3, 10))"]).env("PATH", &path).status().is_ok_and(|s| s.success());
        let Some(python) = std::env::split_paths(&path).map(|d| d.join(name)).filter(|p| p.is_file()).find(recent) else {
            eprintln!("SKIPPED: the mail server needs Python 3.10 or later");
            return None;
        };
        let mut child = std::process::Command::new(python).arg("-B").arg(script).args(["--seed", "1", "--state"]).arg(home().join("server")).env("PATH", &path).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().expect("chaos.py");
        let mut from = std::io::BufReader::new(child.stdout.take().expect("stdout"));
        let mut line = String::new();
        from.read_line(&mut line).expect("the server's ports");
        Some(Self { child, from, ports: serde_json::from_str(&line).expect("ports") })
    }
    fn deliver(&mut self) {
        use std::io::BufRead;
        writeln!(self.child.stdin.as_mut().expect("stdin"), r#"{{"do":"deliver","user":"bea@mail.test"}}"#).expect("told");
        let mut line = String::new();
        self.from.read_line(&mut line).expect("done");
        assert!(line.contains("true"), "{line}");
    }
}
impl Drop for MailServer {
    fn drop(&mut self) {
        let _killed = self.child.kill();
        let _ended = self.child.wait();
    }
}

/// New mail waits a moment for OpenCode's word before it is first shown, on the engine's own
/// thread. When none comes, the mail after it doesn't wait again.
#[test]
fn only_the_first_arrival_waits_for_a_port_that_never_answers() {
    if !alone("only_the_first_arrival_waits_for_a_port_that_never_answers") {
        return;
    }
    let Some(mut server) = MailServer::start() else { return };
    let it = StandIn::default().start();
    register(&registration(), it.port, me());
    let mut app = App::open_with(true);
    let port = u16::try_from(server.ports["imap_tls"].as_u64().expect("port")).expect("port");
    app.ask(Command::Add(inbox_api::AccountInput::Imap(inbox_api::ImapInput {
        name: "bea".into(),
        host: "127.0.0.1".into(),
        user: "bea@mail.test".into(),
        port,
        tls: inbox_api::Tls::Implicit,
        password: "app-pass-1234".to_owned().into(),
        test_ca: Some(server.ports["cert"].as_str().expect("cert").into()),
        fixture_secret_file: true,
        smtp: None,
        receive_only: true,
    })));
    app.sorting("mine/plain-1");
    // The engine's answers meanwhile: each time it stood still for a while, and how long.
    let watch = |app: &mut App, for_ms: u64| {
        let (end, mut stood) = (Instant::now() + Duration::from_millis(for_ms), vec![]);
        while Instant::now() < end {
            let began = Instant::now();
            app.ask(Command::AiConfigGet);
            let took = began.elapsed();
            if took > Duration::from_millis(300) {
                stood.push(took);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        stood
    };
    watch(&mut app, 3000);
    // OpenCode itself is asked about new mail.
    let end = Instant::now() + Duration::from_secs(40);
    while it.asked().is_empty() {
        assert!(Instant::now() < end, "new mail was never read");
        server.deliver();
        watch(&mut app, 1500);
    }
    *it.who.lock().expect("who") = Who::Hangs;
    let mut stood = vec![];
    for _ in 0..6 {
        server.deliver();
        stood.extend(watch(&mut app, 1200));
    }
    println!("six arrivals, the engine stood still: {stood:?}; {} calls to the port", it.calls.load(Ordering::SeqCst));
    assert!(stood.len() <= 2 && stood.iter().sum::<Duration>() < Duration::from_millis(1300), "{stood:?}");
}
