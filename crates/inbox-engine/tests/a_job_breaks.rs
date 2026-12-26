//! A job that a fault ends takes nothing else with it: the engine goes on, the account it was for says so and
//! is tried again, and the other accounts notice nothing. The server here is a stand-in with empty inboxes.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use inbox_api::{AccountInput, Answer, Command, Event, Fault, ImapInput, NetworkPath, SyncState, Tls};
use inbox_engine::{Engine, Options};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use zeroize::Zeroizing;

/// Names the file that says which jobs break (worker/broke.rs).
const BREAKS: &str = "INBOX_TEST_JOBS_BREAK";

struct Server {
    port: u16,
    ca: PathBuf,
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
        runtime.spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(socket).await else { return };
                    let mut stream = BufReader::new(tls);
                    let _hello = stream.get_mut().write_all(b"* OK ready\r\n").await;
                    let mut line = String::new();
                    while matches!(stream.read_line(&mut line).await, Ok(n) if n > 0) {
                        let tag = line.split_whitespace().next().unwrap_or("*").to_owned();
                        let verb = line.split_whitespace().skip(1).find(|w| !w.eq_ignore_ascii_case("UID")).unwrap_or("").to_ascii_uppercase();
                        let said = match verb.as_str() {
                            "CAPABILITY" => "* CAPABILITY IMAP4rev1\r\n",
                            "LIST" => "* LIST () \"/\" INBOX\r\n",
                            "EXAMINE" | "SELECT" => "* FLAGS (\\Seen)\r\n* 0 EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 1] ok\r\n",
                            "SEARCH" => "* SEARCH\r\n",
                            "STATUS" => "* STATUS INBOX (UNSEEN 0)\r\n",
                            _ => "",
                        };
                        let done = if verb == "EXAMINE" { "OK [READ-ONLY] done" } else { "OK done" };
                        if stream.get_mut().write_all(format!("{said}{tag} {done}\r\n").as_bytes()).await.is_err() || stream.get_mut().flush().await.is_err() {
                            return;
                        }
                        line.clear();
                    }
                });
            }
        });
        Self { port, ca, _runtime: runtime }
    }
}

fn start(folder: &Path) -> Engine {
    let mut options = Options::new(folder.join("profile"));
    options.fixture = true;
    options.demo = false;
    options.poll_interval = Duration::from_millis(300);
    options.network_path = NetworkPath::Unmetered;
    let mut engine = Engine::start(options, || {}).expect("start");
    let until = Instant::now() + Duration::from_secs(30);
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
fn ask(engine: &mut Engine, command: Command) -> Result<Answer, Fault> {
    let id = engine.submit(command)?;
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < until, "no answer");
        match engine.try_event() {
            Some(Event::Reply { id: got, result }) if got == id => return result,
            Some(Event::Stopped) => panic!("the engine has ended"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}
/// Each account's state and when a round of it last ended well.
fn accounts(engine: &mut Engine) -> Vec<(SyncState, Option<i64>)> {
    let Ok(Answer::Directory(d)) = ask(engine, Command::Directory) else { panic!("no directory") };
    d.accounts.iter().map(|a| (a.sync.clone(), a.last_synced_ms)).collect()
}
fn until(engine: &mut Engine, what: &str, done: impl Fn(&[(SyncState, Option<i64>)]) -> bool) -> Vec<(SyncState, Option<i64>)> {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        let now = accounts(engine);
        if done(&now) {
            return now;
        }
        assert!(Instant::now() < end, "waiting for {what}: {now:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

#[test]
fn a_job_that_breaks_takes_nothing_else_with_it() {
    // Run once more as a program of its own, whose jobs break as the file says.
    let Some(breaks) = std::env::var_os(BREAKS).map(PathBuf::from) else {
        let folder = std::env::temp_dir().join(format!("aplos-job-breaks-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&folder).expect("folder");
        let run = std::process::Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", "a_job_that_breaks_takes_nothing_else_with_it", "--nocapture"])
            .env(BREAKS, folder.join("breaks"))
            .output()
            .expect("started");
        let _gone = std::fs::remove_dir_all(&folder);
        assert!(run.status.success(), "{}\n{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        return;
    };
    let folder = breaks.parent().expect("a folder").to_path_buf();
    let left = || std::fs::read_to_string(&breaks).unwrap_or_default();
    let server = Server::start(&folder);
    let mut engine = start(&folder);
    for name in ["ana", "bea"] {
        let input = ImapInput {
            name: name.into(),
            host: "127.0.0.1".into(),
            user: format!("{name}@mail.test"),
            port: server.port,
            tls: Tls::Implicit,
            password: Zeroizing::new("made-up-password".into()),
            test_ca: Some(server.ca.clone()),
            fixture_secret_file: true,
            smtp: None,
            receive_only: true,
        };
        ask(&mut engine, Command::Add(AccountInput::Imap(input))).expect("added");
    }
    until(&mut engine, "both in step", |all| all.len() == 2 && all.iter().all(|(_, at)| at.is_some()));

    // Rounds break, whosever they are (more than one each: a wait after the first is short, and a busy computer
    // may not look in time). Whoever's it was says so and waits; then both go well again.
    std::fs::write(&breaks, "round 6").expect("breaks");
    let saw = until(&mut engine, "an account that says so", |all| all.iter().any(|(s, _)| matches!(s, SyncState::Retry { cause: Fault::Provider(p), .. } if p.reason == "jobBroke")));
    assert!(!saw.iter().any(|(s, _)| *s == SyncState::SignInNeeded), "nobody is asked to sign in: {saw:?}");
    until(&mut engine, "all six broken", |_| left() == "round 0");
    let since = now_ms();
    until(&mut engine, "both in step again", |all| all.iter().all(|(_, at)| at.is_some_and(|at| at > since)));

    // One whose answer somebody waits for: they hear of it.
    std::fs::write(&breaks, "discover 1").expect("breaks");
    let heard = ask(&mut engine, Command::Discover { address: "somebody@mail.test".into() });
    assert!(matches!(&heard, Err(Fault::Provider(p)) if p.reason == "jobBroke"), "{heard:?}");

    // A round that breaks at every start keeps nobody from starting.
    engine.join();
    std::fs::write(&breaks, "round 3").expect("breaks");
    let mut engine = start(&folder);
    until(&mut engine, "the rounds broken after a start", |_| left() == "round 0");
    let since = now_ms();
    until(&mut engine, "both in step after a start", |all| all.len() == 2 && all.iter().all(|(_, at)| at.is_some_and(|at| at > since)));
    engine.join();
}
