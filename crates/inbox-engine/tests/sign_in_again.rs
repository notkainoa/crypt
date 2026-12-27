//! When a mail server turns a kept password down: a passing refusal is waited out, a lasting one
//! is the person's to fix, and then the server is left alone until they ask. The server here is a stand-in that knows one empty inbox.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use inbox_api::{AccountInput, Answer, Command, Event, Fault, ImapInput, NetworkPath, SyncState, Tls, Trouble};
use inbox_engine::{Engine, Options};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use zeroize::Zeroizing;

const PASSWORD: &str = "made-up-password";

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        // Counted: a Mac's clock can give two threads the same number.
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("aplos-signin-{name}-{}-{stamp}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        Self(dir)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}

/// The stand-in: `refuse` is the text it answers LOGIN with while it is set ("CUT": it goes without a
/// word there; "BYE LIST": it takes the sign-in, and says that it is busy when it is asked for that;
/// "DROP LIST": it goes without a word then); while it is `gone` it answers nothing at all. `refused`
/// counts all of these. While it breaks off its inbox has a mail, so that a round has something to ask for.
struct Server {
    port: u16,
    ca: PathBuf,
    refuse: Arc<Mutex<Option<String>>>,
    refused: Arc<AtomicUsize>,
    gone: Arc<AtomicBool>,
    _runtime: tokio::runtime::Runtime,
}
impl Server {
    fn start(folder: &Folder) -> Self {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
        let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned()]).expect("params").self_signed(&key).expect("cert");
        let ca = folder.0.join("ca.pem");
        std::fs::write(&ca, cert.pem()).expect("ca");
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).expect("key"))
            .expect("server");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("runtime");
        // (A mailbox made by another build knows its server by the port: see `carried_over`.)
        let fixed = std::env::var("CARRY_PORT").unwrap_or_else(|_| "0".into());
        let listener = runtime.block_on(tokio::net::TcpListener::bind(format!("127.0.0.1:{fixed}"))).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let (refuse, refused) = (Arc::new(Mutex::new(None::<String>)), Arc::new(AtomicUsize::new(0)));
        let gone = Arc::new(AtomicBool::new(false));
        let (says, counts, away) = (refuse.clone(), refused.clone(), gone.clone());
        runtime.spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                if away.load(Ordering::SeqCst) {
                    continue;
                }
                let (acceptor, says, counts, away) = (acceptor.clone(), says.clone(), counts.clone(), away.clone());
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(socket).await else { return };
                    let mut stream = BufReader::new(tls);
                    let _hello = stream.get_mut().write_all(b"* OK ready\r\n").await;
                    let mut line = String::new();
                    let mut signed = false;
                    while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
                        let tag = line.split_whitespace().next().unwrap_or("*").to_owned();
                        let verb = line.split_whitespace().skip(1).find(|w| !w.eq_ignore_ascii_case("UID")).unwrap_or("").to_ascii_uppercase();
                        if away.load(Ordering::SeqCst) {
                            return;
                        }
                        let busy_at = says.lock().expect("says").as_deref().and_then(|t| t.split_once(' ').filter(|(how, _)| matches!(*how, "BYE" | "DROP"))).map(|(how, at)| (how == "BYE", at.to_owned()));
                        if signed && let Some((word, _)) = busy_at.as_ref().filter(|(_, at)| *at == verb) {
                            if *word {
                                let _said = stream.get_mut().write_all(b"* BYE [UNAVAILABLE] Server busy, try again later\r\n").await;
                                let _said = stream.get_mut().flush().await;
                            }
                            return;
                        }
                        // Nor does it know, breaking off, who was signed in before: they stay open.
                        if busy_at.is_some() && !signed && !matches!(verb.as_str(), "CAPABILITY" | "LOGIN") {
                            return;
                        }
                        // A password no longer taken ends what was signed in with it.
                        if busy_at.is_none() && !matches!(verb.as_str(), "CAPABILITY" | "LOGIN") && says.lock().expect("says").is_some() {
                            return;
                        }
                        let reply = match verb.as_str() {
                            "CAPABILITY" => format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n"),
                            "LOGIN" if busy_at.is_some() => {
                                counts.fetch_add(1, Ordering::SeqCst);
                                signed = true;
                                format!("{tag} OK signed in\r\n")
                            }
                            "LOGIN" => match says.lock().expect("says").clone() {
                                Some(text) if text == "CUT" => {
                                    counts.fetch_add(1, Ordering::SeqCst);
                                    return;
                                }
                                Some(text) => {
                                    counts.fetch_add(1, Ordering::SeqCst);
                                    format!("{tag} NO {text}\r\n")
                                }
                                None => format!("{tag} OK signed in\r\n"),
                            },
                            "LIST" => format!("* LIST () \"/\" INBOX\r\n{tag} OK done\r\n"),
                            "EXAMINE" | "SELECT" => {
                                let n = u8::from(busy_at.is_some());
                                format!("* FLAGS (\\Seen)\r\n* {n} EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT {}] ok\r\n{tag} OK [READ-ONLY] done\r\n", n + 1)
                            }
                            "SEARCH" => format!("* SEARCH{}\r\n{tag} OK done\r\n", if busy_at.is_some() { " 1" } else { "" }),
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
        Self { port, ca, refuse, refused, gone, _runtime: runtime }
    }
    fn refuse(&self, text: &str) {
        *self.refuse.lock().expect("refuse") = Some(text.to_owned());
    }
    fn accept(&self) {
        *self.refuse.lock().expect("refuse") = None;
    }
    fn gone(&self, gone: bool) {
        self.gone.store(gone, Ordering::SeqCst);
    }
    fn refused(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }
}

struct App {
    engine: Engine,
    account: String,
}
impl App {
    fn start(folder: &Folder, poll: Duration) -> Engine {
        let mut options = Options::new(folder.0.join("profile"));
        options.fixture = true;
        options.demo = false;
        options.poll_interval = poll;
        options.network_path = NetworkPath::Unmetered;
        let mut engine = Engine::start(options, || {}).expect("start");
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < until, "the engine didn't start");
            match engine.try_event() {
                Some(Event::Ready) => return engine,
                Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
    /// An account added while the server takes its password, and in step with it.
    fn added(folder: &Folder, server: &Server, poll: Duration) -> Self {
        let mut engine = Self::start(folder, poll);
        ask(&mut engine, add(server, "bea@mail.test"));
        let account = match ask(&mut engine, Command::Directory) {
            Answer::Directory(d) => d.accounts.first().expect("the account").info.id.clone(),
            other => panic!("directory: {other:?}"),
        };
        let mut app = Self { engine, account };
        app.synced(0);
        app
    }
    /// Until a round has ended well after `since` (UTC ms).
    fn synced(&mut self, since: i64) -> i64 {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let Answer::Directory(d) = ask(&mut self.engine, Command::Directory) else { panic!("no directory") };
            let a = d.accounts.iter().find(|a| a.info.id == self.account).expect("the account");
            if let Some(at) = a.last_synced_ms.filter(|at| *at > since) {
                return at;
            }
            assert!(Instant::now() < until, "no round ended well: {:?} {:?}", a.sync, a.trouble);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn state(&mut self) -> (SyncState, Option<Trouble>) {
        match ask(&mut self.engine, Command::Directory) {
            Answer::Directory(d) => {
                let a = d.accounts.iter().find(|a| a.info.id == self.account).expect("the account");
                (a.sync.clone(), a.trouble)
            }
            other => panic!("directory: {other:?}"),
        }
    }
    fn until(&mut self, limit: Duration, what: &str, done: impl Fn(&SyncState, &Option<Trouble>) -> bool) {
        let until = Instant::now() + limit;
        loop {
            let (state, trouble) = self.state();
            if done(&state, &trouble) {
                return;
            }
            assert!(Instant::now() < until, "waiting for {what}: {state:?} {trouble:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
/// An account as the form adds it: named by what is before the @.
fn add(server: &Server, address: &str) -> Command {
    Command::Add(AccountInput::Imap(ImapInput {
        name: address.split('@').next().unwrap_or(address).into(),
        host: "127.0.0.1".into(),
        user: address.into(),
        port: server.port,
        tls: Tls::Implicit,
        password: Zeroizing::new(PASSWORD.into()),
        test_ca: Some(server.ca.clone()),
        fixture_secret_file: true,
        smtp: None,
        receive_only: true,
    }))
}
fn ask(engine: &mut Engine, command: Command) -> Answer {
    try_ask(engine, command).expect("answer")
}
fn try_ask(engine: &mut Engine, command: Command) -> Result<Answer, Fault> {
    let id = engine.submit(command)?;
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < until, "no answer");
        match engine.try_event() {
            Some(Event::Reply { id: got, result }) if got == id => return result,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

const WRONG: &str = "[AUTHENTICATIONFAILED] Authentication failed.";

/// A server that turns a good password down once (a hiccup in its own user database) must not
/// sign the person out.
#[test]
fn a_passing_refusal_never_asks_for_the_password() {
    let folder = Folder::new("passing");
    let server = Server::start(&folder);
    let mut app = App::added(&folder, &server, Duration::from_millis(200));
    server.refuse(WRONG);
    let until = Instant::now() + Duration::from_secs(10);
    while server.refused() == 0 {
        assert!(Instant::now() < until, "the server was never asked again");
        std::thread::sleep(Duration::from_millis(5));
    }
    server.accept();
    let refused = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    // The refusal reached the engine and is waited out; or it has recovered already.
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let (state, trouble) = app.state();
        assert_ne!(state, SyncState::SignInNeeded, "asked for a password that is right");
        if state == SyncState::Idle && trouble.is_none() && app.synced(0) > refused {
            return;
        }
        assert!(Instant::now() < until, "never recovered: {state:?} {trouble:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A password that stays refused is the person's to fix, after a few tries only, and then the server
/// is left alone (some lock an account that is tried over and over): not by the clock, nor as the
/// person comes and goes, nor at a start. Nor does the account come back by itself.
#[test]
fn a_lasting_refusal_asks_and_then_leaves_the_server_alone() {
    let folder = Folder::new("lasting");
    let server = Server::start(&folder);
    let poll = Duration::from_millis(20);
    let mut app = App::added(&folder, &server, poll);
    server.refuse(WRONG);
    app.until(Duration::from_secs(20), "sign-in needed", |s, _| *s == SyncState::SignInNeeded);
    let tries = server.refused();
    assert!((2..=5).contains(&tries), "{tries} tries before asking");
    // Three starts, each with 400 polls (more than six hours at the app's minute) and the window
    // come to twenty times.
    for start in 1..=3 {
        for _ in 0..20 {
            ask(&mut app.engine, Command::SetForeground(false));
            ask(&mut app.engine, Command::SetForeground(true));
            std::thread::sleep(poll * 20);
        }
        assert_eq!(server.refused(), tries, "it went on trying a refused password, start {start}");
        let account = app.account.clone();
        app.engine.shutdown();
        app.engine.join();
        app = App { engine: App::start(&folder, poll), account };
        assert_eq!(app.state().0, SyncState::SignInNeeded, "and it still says so");
    }
    server.accept();
    std::thread::sleep(poll * 100);
    assert_eq!(app.state().0, SyncState::SignInNeeded);
}

/// The person asks: "Check for New Mail" and Try again each try the kept password, once.
#[test]
fn the_kept_password_is_tried_once_for_each_press() {
    let folder = Folder::new("again");
    let server = Server::start(&folder);
    let mut app = App::added(&folder, &server, Duration::from_millis(100));
    let account = app.account.clone();
    server.refuse(WRONG);
    app.until(Duration::from_secs(20), "sign-in needed", |s, _| *s == SyncState::SignInNeeded);
    let mut tries = server.refused();
    for press in [Command::CheckNow(None), Command::Sync(account.clone()), Command::CheckNow(Some(account.clone()))] {
        let _refused = try_ask(&mut app.engine, press);
        let until = Instant::now() + Duration::from_secs(5);
        while server.refused() == tries {
            assert!(Instant::now() < until, "a press didn't try it");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_secs(1));
        tries += 1;
        assert_eq!(server.refused(), tries, "once for a press");
        assert_eq!(app.state().0, SyncState::SignInNeeded, "it still needs the person");
    }
    server.accept();
    ask(&mut app.engine, Command::CheckNow(None));
    app.until(Duration::from_secs(5), "the press to sign in", |s, t| *s == SyncState::Idle && t.is_none());

    // The same at the next start: nothing by itself, and a press brings it back.
    server.refuse(WRONG);
    app.until(Duration::from_secs(20), "sign-in needed again", |s, _| *s == SyncState::SignInNeeded);
    app.engine.shutdown();
    app.engine.join();
    server.accept();
    let mut app = App { engine: App::start(&folder, Duration::from_millis(100)), account: account.clone() };
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(app.state().0, SyncState::SignInNeeded, "it tried by itself");
    ask(&mut app.engine, Command::Sync(account));
    app.until(Duration::from_secs(5), "Try again to sign in", |s, t| *s == SyncState::Idle && t.is_none());
}

/// What the server says is wrong is still known after a start, though it isn't asked again: a block
/// lifted on the provider's site needs a Try again, not the password.
#[test]
fn why_a_sign_in_is_refused_is_kept_over_a_start() {
    let folder = Folder::new("why");
    let server = Server::start(&folder);
    let mut app = App::added(&folder, &server, Duration::from_millis(100));
    server.refuse("[ALERT] Please log in via your web browser: https://support.google.com/mail/accounts/answer/78754 (Failure)");
    app.until(Duration::from_secs(20), "sign-in needed", |s, _| *s == SyncState::SignInNeeded);
    let why = app.state().1.and_then(|t| t.reason);
    assert_eq!(why, Some("webSignInRequired"));
    let (tries, account) = (server.refused(), app.account.clone());
    app.engine.shutdown();
    app.engine.join();
    let mut app = App { engine: App::start(&folder, Duration::from_millis(100)), account };
    app.until(Duration::from_secs(5), "the account's state", |s, t| *s == SyncState::SignInNeeded && t.is_some());
    assert_eq!(app.state().1.and_then(|t| t.reason), why);
    assert_eq!(server.refused(), tries, "and nobody asked the server");
}

/// A Try again pressed while the server is gone never puts the next try off, however often it is
/// pressed: the mail comes when it would have come.
#[test]
fn trying_again_in_vain_costs_nothing() {
    let folder = Folder::new("vain");
    let server = Server::start(&folder);
    let mut app = App::added(&folder, &server, Duration::from_secs(2));
    server.gone(true);
    app.until(Duration::from_secs(20), "the server to be missed", |_, t| t.is_some_and(|t| t.next_attempt_ms.is_some()));
    let next = |app: &mut App| app.state().1.and_then(|t| t.next_attempt_ms).expect("when it tries next");
    let planned = next(&mut app);
    let account = app.account.clone();
    for press in 1..=4 {
        assert!(try_ask(&mut app.engine, Command::Sync(account.clone())).is_err(), "nobody answers");
        let now = next(&mut app);
        assert!(now <= planned + 100, "press {press} put the next try off by {} ms", now - planned);
    }
    server.gone(false);
    app.until(Duration::from_secs(6), "the try that was planned", |s, t| *s == SyncState::Idle && t.is_none());
}

/// A server that answers, but asks for less or turns the password down, isn't asked more often for
/// a Try again than the presses themselves: a server may lock an account that is tried too often.
#[test]
fn trying_again_shortens_no_wait_a_server_asked_for() {
    // How often it is asked to sign in, in the ten seconds after its first refusal.
    fn asked(name: &str, text: &str, presses: usize) -> usize {
        let folder = Folder::new(name);
        let server = Server::start(&folder);
        let mut app = App::added(&folder, &server, Duration::from_secs(1));
        server.refuse(text);
        let until = Instant::now() + Duration::from_secs(20);
        while server.refused() == 0 {
            assert!(Instant::now() < until, "{name}: never asked again");
            std::thread::sleep(Duration::from_millis(5));
        }
        let first = Instant::now();
        for press in 0..presses {
            std::thread::sleep((first + Duration::from_millis(500 + 1000 * press as u64)).saturating_duration_since(Instant::now()));
            let _asked = app.engine.submit(Command::Sync(app.account.clone()));
        }
        std::thread::sleep((first + Duration::from_secs(10)).saturating_duration_since(Instant::now()));
        server.refused()
    }
    let runs: Vec<_> = [("busy", "[UNAVAILABLE] Try again later"), ("slow", "[LIMIT] Too many connections"), ("wrong", WRONG)]
        .into_iter()
        .map(|(name, text)| (name, std::thread::spawn(move || asked(name, text, 0)), std::thread::spawn(move || asked(name, text, 3))))
        .collect();
    for (name, left_alone, pressed) in runs {
        let (left_alone, pressed) = (left_alone.join().expect("left alone"), pressed.join().expect("pressed"));
        eprintln!("{name}: asked {left_alone} times left alone, {pressed} times with three presses");
        assert!(pressed <= left_alone + 3, "{name}: asked {pressed} times with three presses, {left_alone} without");
    }
}

/// A server that goes without a word as the password comes (some answer a wrong one like that) has
/// answered, and one that lets us in and breaks off each time has had enough, wherever in the round and
/// whatever it says as it goes. The first is left alone as after a refusal, the second after one quick try:
/// the window that comes forward again and again hurries nothing, and a Try again costs its own try at most.
#[test]
fn a_server_that_answered_is_not_taken_for_one_that_is_away() {
    /// When it is signed in to in the 18 s after the first round that failed.
    fn asked(name: &str, text: &str, presses: usize) -> Vec<f32> {
        let folder = Folder::new(name);
        let server = Server::start(&folder);
        // The waits after a refusal are 20 and 40 s then; those where nobody answers 3, 6 and 12.
        let mut app = App::added(&folder, &server, Duration::from_secs(10));
        server.refuse(text);
        app.until(Duration::from_secs(45), "a round that fails", |s, _| matches!(s, SyncState::Retry { .. }));
        let (first, mut seen, mut when) = (Instant::now(), server.refused(), vec![]);
        for n in 0..12u64 {
            ask(&mut app.engine, Command::SetForeground(n % 2 == 0));
            if n % 5 == 4 && (n / 5) < presses as u64 {
                let _asked = app.engine.submit(Command::Sync(app.account.clone()));
            }
            while first.elapsed() < Duration::from_millis(1500 * (n + 1)) {
                std::thread::sleep(Duration::from_millis(20));
                let now = server.refused();
                when.extend((seen..now).map(|_| (first.elapsed().as_secs_f32() * 10.0).round() / 10.0));
                seen = now;
            }
        }
        when
    }
    let runs: Vec<_> = [
        ("cut", "CUT", 0),
        ("cut-pressed", "CUT", 2),
        ("busy-first", "BYE CAPABILITY", 0),
        ("busy-folders", "BYE LIST", 0),
        ("busy-pressed", "BYE LIST", 2),
        ("busy-search", "BYE SEARCH", 0),
        ("busy-fetch", "BYE FETCH", 0),
        ("busy-fetch-pressed", "BYE FETCH", 2),
        ("drop-search", "DROP SEARCH", 0),
        ("drop-fetch", "DROP FETCH", 0),
    ]
    .into_iter()
    .map(|(name, text, presses)| (name, presses, std::thread::spawn(move || asked(name, text, presses))))
    .collect();
    let mut wrong = vec![];
    for (name, presses, run) in runs {
        let when = run.join().expect("a run");
        eprintln!("{name}: signed in to after {when:?} s, {presses} presses");
        // The quick one, and one that was on its way.
        if when.len() > 2 + presses {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "hurried: {wrong:?}");
}

/// "Too many login attempts" (Proton Mail Bridge, after a few wrong passwords) is waited out like any
/// refusal, and then the person is asked. It was taken for "slow down", and the same wrong password was
/// tried every five minutes for ever.
#[test]
fn too_many_login_attempts_waits_first_and_then_asks() {
    let folder = Folder::new("too-many");
    let server = Server::start(&folder);
    let mut app = App::added(&folder, &server, Duration::from_millis(500));
    server.refuse("Too many login attempts, please try again later");
    // The moments it is tried at. (Two connections that were on their way when the first was refused are
    // one moment. What was on its way when the server began to refuse is none: it only counts as a sign-in.)
    const ON_ITS_WAY: Duration = Duration::from_millis(500);
    let (began, mut seen, mut tried, mut waited) = (Instant::now(), 0, Vec::<Duration>::new(), false);
    loop {
        let (state, trouble) = app.state();
        let now = server.refused();
        if now > seen && began.elapsed() > tried.last().map_or(ON_ITS_WAY, |t| *t + ON_ITS_WAY) {
            tried.push(began.elapsed());
        }
        seen = now;
        waited |= matches!(state, SyncState::Retry { .. }) && trouble.is_some_and(|t| t.reason == Some("signInUnsure"));
        if state == SyncState::SignInNeeded {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(30), "never asked: {state:?}, tried at {tried:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    let asked = server.refused();
    eprintln!("{asked} sign-ins, tried at {tried:?}");
    assert!(waited, "a wait first");
    assert!(tried.len() <= 3 && asked <= 4, "{asked} sign-ins, tried at {tried:?}");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(server.refused(), asked, "and then it is left alone");
}

/// The service ends and starts again while a refusal is waited out, over and over: the password isn't
/// tried more often for that, and the person is asked.
#[test]
fn starting_again_does_not_begin_the_quiet_tries_anew() {
    let folder = Folder::new("restarts");
    let server = Server::start(&folder);
    let mut app = App::added(&folder, &server, Duration::from_secs(60));
    server.refuse(WRONG);
    ask(&mut app.engine, Command::CheckNow(None));
    app.until(Duration::from_secs(10), "the refusal", |_, t| t.as_ref().is_some_and(|t| t.reason == Some("signInUnsure")));
    for _ in 0..4 {
        let before = server.refused();
        app.engine.join();
        app.engine = App::start(&folder, Duration::from_secs(60));
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && server.refused() == before {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(server.refused() <= 3, "tried {} times", server.refused());
    assert_eq!(app.state().0, SyncState::SignInNeeded);
    server.accept();
    ask(&mut app.engine, Command::CheckNow(None));
    app.until(Duration::from_secs(10), "signed in again", |s, _| *s == SyncState::Idle);
}

/// Two sign-ins under way at the same moment: the same name at two providers is two accounts all the
/// same, and one mailbox asked for twice, under two names, is there once.
#[test]
fn accounts_added_at_the_same_moment_are_told_apart() {
    fn both(engine: &mut Engine, commands: [Command; 2]) -> Vec<Result<Answer, Fault>> {
        let ids = commands.map(|c| engine.submit(c).expect("submitted"));
        let (mut answers, until) = (std::collections::BTreeMap::new(), Instant::now() + Duration::from_secs(20));
        while answers.len() < 2 {
            assert!(Instant::now() < until, "no answer");
            match engine.try_event() {
                Some(Event::Reply { id, result }) if ids.contains(&id) => drop(answers.insert(id, result)),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
        answers.into_values().collect()
    }
    let folder = Folder::new("at-once");
    let server = Server::start(&folder);
    let mut engine = App::start(&folder, Duration::from_secs(3_600));
    let two = both(&mut engine, [add(&server, "bea@mail.test"), add(&server, "bea@other.test")]);
    assert!(two.iter().all(Result::is_ok), "{two:?}");
    let named = |name: &str| match add(&server, "cid@mail.test") {
        Command::Add(AccountInput::Imap(mut i)) => {
            i.name = name.into();
            Command::Add(AccountInput::Imap(i))
        }
        _ => unreachable!(),
    };
    let twice = both(&mut engine, [named("cid"), named("Work")]);
    assert_eq!(twice.iter().filter(|r| r.is_ok()).count(), 1, "{twice:?}");
    assert!(twice.iter().any(|r| matches!(r, Err(Fault::Provider(p)) if p.reason == "accountAlreadyHere")), "{twice:?}");
    let Answer::Directory(d) = ask(&mut engine, Command::Directory) else { panic!("no directory") };
    let names: Vec<&str> = d.accounts.iter().map(|a| a.info.name.as_str()).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.contains(&"bea") && names.contains(&"bea@other.test"), "{names:?}");
    // Removed, and added again without a wait: not here any more.
    let bea = d.accounts.iter().find(|a| a.info.name == "bea").expect("bea").info.id.clone();
    let back = both(&mut engine, [Command::Remove(bea), add(&server, "bea@mail.test")]);
    assert!(back.iter().all(Result::is_ok), "{back:?}");
}

/// The same name before the @ at two providers is two accounts, told apart by their addresses;
/// the same mailbox twice is one, and said so.
#[test]
fn the_same_name_at_two_providers_is_two_accounts() {
    let folder = Folder::new("names");
    let server = Server::start(&folder);
    let mut app = App::added(&folder, &server, Duration::from_millis(500));
    ask(&mut app.engine, add(&server, "bea@other.test"));
    let Answer::Directory(d) = ask(&mut app.engine, Command::Directory) else { panic!("no directory") };
    let names: Vec<&str> = d.accounts.iter().map(|a| a.info.name.as_str()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.contains(&"bea") && names.contains(&"bea@other.test"), "{names:?}");
    match try_ask(&mut app.engine, add(&server, "Bea@Other.test")) {
        Err(Fault::Provider(p)) if p.reason == "accountAlreadyHere" => {}
        other => panic!("the same mailbox twice: {other:?}"),
    }
}

/// Accounts carried over from another build, step by step, each with the build it is about:
/// `make` (the old one: an account named "bea"), `take` (the new one: the same name at another
/// provider beside it), `look` (the old one again: both are there and in step).
/// `CARRY=FOLDER CARRY_PORT=N CARRY_STEP=make cargo test --test sign_in_again carried_over -- --ignored`
#[test]
#[ignore = "by hand, with programs of two builds"]
fn carried_over() {
    let Ok(at) = std::env::var("CARRY") else { return };
    std::fs::create_dir_all(&at).expect("folder");
    let folder = std::mem::ManuallyDrop::new(Folder(at.into()));
    let server = Server::start(&folder);
    let mut engine = App::start(&folder, Duration::from_millis(500));
    let accounts = |engine: &mut Engine| {
        let Answer::Directory(d) = ask(engine, Command::Directory) else { panic!("no directory") };
        d.accounts.iter().map(|a| (a.info.name.clone(), a.info.id.clone(), a.last_synced_ms.unwrap_or(0), a.sync.clone())).collect::<Vec<_>>()
    };
    let in_step = |engine: &mut Engine, n: usize| {
        let (began, until) = (jiff::Timestamp::now().as_millisecond(), Instant::now() + Duration::from_secs(20));
        loop {
            let now = accounts(engine);
            if now.len() == n && now.iter().all(|a| a.2 > began) {
                return now;
            }
            assert!(Instant::now() < until, "not in step: {now:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let step = std::env::var("CARRY_STEP").unwrap_or_default();
    let here = match step.as_str() {
        "make" => {
            ask(&mut engine, add(&server, "bea@mail.test"));
            in_step(&mut engine, 1)
        }
        "take" => {
            let before = in_step(&mut engine, 1);
            ask(&mut engine, add(&server, "bea@other.test"));
            let now = in_step(&mut engine, 2);
            assert!(now.iter().any(|a| (&a.0, &a.1) == (&before[0].0, &before[0].1)), "the first account is as it was: {before:?} {now:?}");
            match try_ask(&mut engine, add(&server, "bea@mail.test")) {
                Err(Fault::Provider(p)) if p.reason == "accountAlreadyHere" => {}
                other => panic!("the same mailbox twice: {other:?}"),
            }
            now
        }
        "look" => in_step(&mut engine, 2),
        other => panic!("no such step: {other}"),
    };
    eprintln!("{step}: {:?}", here.iter().map(|a| (&a.0, &a.1)).collect::<Vec<_>>());
    engine.join();
}
