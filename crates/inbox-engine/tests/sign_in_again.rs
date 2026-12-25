//! When a mail server turns a kept password down, the person is asked for it, and the server is left
//! alone. The server here is a stand-in that knows one empty inbox.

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
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).expect("bind");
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

/// A kept password the server turns down is asked for at once, whatever the server says of it, and is
/// never tried again: not by the clock, nor as the person comes to the window, checks for new mail,
/// presses Try again or changes something, nor at a start. Only signing in anew helps.
#[test]
fn a_refused_password_is_asked_for_at_once_and_never_tried_again() {
    let app_password = "[ALERT] Application-specific password required: https://support.google.com/accounts/answer/185833 (Failure)";
    let web = "[ALERT] Please log in via your web browser: https://support.google.com/mail/accounts/answer/78754 (Failure)";
    for (n, text) in [WRONG, app_password, web, "Account is temporarily locked.", "Too many login attempts."].into_iter().enumerate() {
        let folder = Folder::new(&format!("asked-{n}"));
        let server = Server::start(&folder);
        let poll = Duration::from_millis(20);
        let mut app = App::added(&folder, &server, poll);
        server.refuse(text);
        app.until(Duration::from_secs(20), "sign-in needed", |s, _| *s == SyncState::SignInNeeded);
        // (Connections that were being opened in that moment are refused with it.)
        std::thread::sleep(poll * 20);
        let tries = server.refused();
        assert!(tries <= 4, "{text}: {tries} tries");
        let account = app.account.clone();
        for start in 1..=2 {
            for _ in 0..5 {
                ask(&mut app.engine, Command::SetForeground(false));
                ask(&mut app.engine, Command::SetForeground(true));
                let _pressed = try_ask(&mut app.engine, Command::CheckNow(None));
                let _pressed = try_ask(&mut app.engine, Command::Sync(account.clone()));
                std::thread::sleep(poll * 20);
            }
            assert_eq!(server.refused(), tries, "{text}: tried again, start {start}");
            assert_eq!(app.state().0, SyncState::SignInNeeded);
            app.engine.shutdown();
            app.engine.join();
            app = App { engine: App::start(&folder, poll), account: account.clone() };
        }
        server.accept();
        std::thread::sleep(poll * 50);
        assert_eq!(app.state().0, SyncState::SignInNeeded, "{text}: it came back by itself");
    }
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
