//! Mail accounts from a paired phone: added with an app password, and a changed password entered
//! again. The service is the real one (engine, pairing, guard, HTTP), the phone is paired with a
//! one-use code, and the mail server is a stand-in on this computer with made-up mailboxes.
//!
//! Each test runs once more in a process of its own, which alone trusts the stand-in's certificate
//! (INBOX_FIXTURE_CA). So everything it said (its log is on) and everything it left on disk can be
//! searched for the passwords that went through it.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use base64::Engine as _;
use inbox_engine::{Account, AccountInput, Answer, Command, ComposeMode, Fault, ImapInput, NetworkPath, Options, SmtpServer, SyncState, Tls};
use inbox_server::{
    auth::Auth,
    connections::{self, Places},
    guard::{Guard, Via},
    http::{self, Served},
    hub::Hub,
    mesh::{
        self,
        reach::{Lab, Place},
    },
    pairing::Pairing,
    tunnel, web,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::watch,
};
use zeroize::Zeroizing;

const BEA: &str = "bea@example.com";
const TOM: &str = "tom@example.com";
/// Made up, and unlike anything else in a profile, so that finding one means it was kept.
const FIRST: &str = "made-up-first-7391";
const SECOND: &str = "made-up-second-5204";
const WRONG: &str = "made-up-wrong-8846";
const LIMIT: Duration = Duration::from_secs(30);

// ---- the process of its own

/// Runs `body` in a process of its own, then looks for the passwords in what it said and left.
/// Only a file of the credential store may hold one, and only one in use at the end (`kept`).
fn alone<F: Future<Output = ()>>(name: &str, kept: &[&str], body: impl FnOnce(PathBuf) -> F) {
    if let Some(dir) = std::env::var_os("PHONE_ACCOUNTS_DIR") {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
        runtime.block_on(body(dir.into()));
        runtime.shutdown_timeout(Duration::from_secs(5));
        return;
    }
    let dir = std::env::temp_dir().join(format!("aplos-phone-accounts-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned(), "localhost".to_owned()]).expect("params").self_signed(&key).expect("cert");
    std::fs::write(dir.join("ca.pem"), cert.pem()).expect("ca");
    std::fs::write(dir.join("cert.der"), cert.der()).expect("cert");
    std::fs::write(dir.join("key.der"), key.serialize_der()).expect("key");
    let out = std::process::Command::new(std::env::current_exe().expect("this program"))
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env("PHONE_ACCOUNTS_DIR", &dir)
        .env("RUNE_DIRS_ROOT", dir.join("dirs"))
        .env("INBOX_FIXTURE_CA", dir.join("ca.pem"))
        .env("INBOX_LOG", "1")
        .output()
        .expect("the test's own process");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    println!("{said}");
    assert!(out.status.success(), "{name} failed; its folder stays at {}", dir.display());
    for password in [FIRST, SECOND, WRONG] {
        assert!(!said.contains(password), "a password was logged");
    }
    let mut files = 0;
    let mut stores = 0;
    walk(&dir, &mut |path| {
        files += 1;
        let bytes = std::fs::read(path).expect("a file it left");
        let store = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("secret-"));
        stores += usize::from(store);
        for password in [FIRST, SECOND, WRONG] {
            let held = bytes.windows(password.len()).any(|w| w == password.as_bytes());
            assert!(!held || store && kept.contains(&password), "{password} is in {}", path.display());
        }
    });
    // The search itself: it looked at a profile, and a password in use is where it belongs.
    assert!(files > 4, "looked at {files} files");
    assert_eq!(stores > 0, !kept.is_empty(), "{stores} files of the credential store");
    let _gone = std::fs::remove_dir_all(&dir);
}

fn walk(dir: &Path, see: &mut impl FnMut(&Path)) {
    for entry in std::fs::read_dir(dir).expect("folder").flatten() {
        match entry.path() {
            path if path.is_dir() => walk(&path, see),
            path => see(&path),
        }
    }
}

// ---- the made-up mail server

/// Two empty mailboxes over IMAP and SMTP (TLS both). It counts who asks to sign in, and while it
/// is `held` it leaves a sign-in waiting for its answer.
struct Mail {
    imap: u16,
    smtp: u16,
    passwords: Arc<Mutex<BTreeMap<String, String>>>,
    /// Who asked to sign in to read mail, and with what.
    asked: Arc<Mutex<Vec<(String, String)>>>,
    tries: Arc<AtomicUsize>,
    held: Arc<AtomicBool>,
    outgoing: Arc<Mutex<Outgoing>>,
    /// Emails the outgoing server has taken.
    sent: Arc<AtomicUsize>,
    /// Connections to the outgoing server.
    dialed: Arc<AtomicUsize>,
}

/// How the outgoing server takes a sign-in.
#[derive(Clone, Copy, PartialEq)]
enum Outgoing {
    /// With the same password as the mail server.
    Same,
    /// It turns every password down.
    Refuses,
    /// It turns the next one down by mistake.
    RefusesOnce,
    /// It takes the connection and never says a word.
    Silent,
    /// It takes the email whole and never says so.
    TakesInSilence,
    /// It hangs up before a word is said.
    Gone,
}

impl Mail {
    async fn start(dir: &Path) -> Mail {
        let der = |name: &str| std::fs::read(dir.join(name)).expect("the certificate");
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![der("cert.der").into()], rustls::pki_types::PrivateKeyDer::try_from(der("key.der")).expect("key"))
            .expect("server");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let passwords = Arc::new(Mutex::new(BTreeMap::from([(BEA.to_owned(), FIRST.to_owned()), (TOM.to_owned(), FIRST.to_owned())])));
        let (tries, held) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let asked: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let (outgoing, sent, dialed) = (Arc::new(Mutex::new(Outgoing::Same)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let mut ports = vec![];
        for smtp in [false, true] {
            let asked = asked.clone();
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            ports.push(listener.local_addr().expect("address").port());
            let (acceptor, passwords, tries, held, outgoing, sent, dialed) = (acceptor.clone(), passwords.clone(), tries.clone(), held.clone(), outgoing.clone(), sent.clone(), dialed.clone());
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    let (acceptor, passwords, tries, held) = (acceptor.clone(), passwords.clone(), tries.clone(), held.clone());
                    let (sent, asked) = (sent.clone(), asked.clone());
                    let how = *outgoing.lock().expect("outgoing");
                    let outgoing = outgoing.clone();
                    dialed.fetch_add(usize::from(smtp), Ordering::SeqCst);
                    if smtp && how == Outgoing::Gone {
                        continue;
                    }
                    tokio::spawn(async move {
                        let Ok(tls) = acceptor.accept(socket).await else { return };
                        let stream = BufReader::new(tls);
                        if smtp && how == Outgoing::Silent {
                            return tokio::time::sleep(Duration::from_secs(600)).await;
                        }
                        let _ended = match smtp {
                            true => smtp_talk(stream, &passwords, &outgoing, &sent).await,
                            false => imap_talk(stream, &passwords, &asked, &tries, &held).await,
                        };
                    });
                }
            });
        }
        Mail { imap: ports[0], smtp: ports[1], passwords, asked, tries, held, outgoing, sent, dialed }
    }
    fn set(&self, user: &str, password: &str) {
        self.passwords.lock().expect("passwords").insert(user.into(), password.into());
    }
    fn outgoing(&self, how: Outgoing) {
        *self.outgoing.lock().expect("outgoing") = how;
    }
    /// How often anyone asked to sign in to read mail.
    fn tries(&self) -> usize {
        self.tries.load(Ordering::SeqCst)
    }
    /// Until somebody has asked that often.
    async fn tried(&self, times: usize) {
        let until = Instant::now() + LIMIT;
        while self.tries() < times {
            assert!(Instant::now() < until, "nobody asked to sign in");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    /// Until the outgoing server has taken an email: one, however long it is watched.
    async fn took_one(&self) {
        let until = Instant::now() + LIMIT;
        while self.sent.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < until, "what waited wasn't sent");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(self.sent.load(Ordering::SeqCst), 1);
    }
    fn hold(&self, on: bool) {
        self.held.store(on, Ordering::SeqCst);
    }
}

type Passwords = Mutex<BTreeMap<String, String>>;
type Tls13 = BufReader<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>;

async fn imap_talk(mut stream: Tls13, passwords: &Passwords, asked: &Mutex<Vec<(String, String)>>, tries: &AtomicUsize, held: &AtomicBool) -> std::io::Result<()> {
    stream.get_mut().write_all(b"* OK ready\r\n").await?;
    let mut line = String::new();
    let mut signed: Option<(String, String)> = None;
    while stream.read_line(&mut line).await? > 0 {
        let words: Vec<&str> = line.split_whitespace().collect();
        let tag = words.first().copied().unwrap_or("*").to_owned();
        let verb = words.iter().skip(1).find(|w| !w.eq_ignore_ascii_case("UID")).copied().unwrap_or("").to_ascii_uppercase();
        // A password changed at the provider ends what was signed in with the old one.
        if signed.as_ref().is_some_and(|(user, password)| passwords.lock().expect("passwords").get(user) != Some(password)) {
            return Ok(());
        }
        let reply = match verb.as_str() {
            "CAPABILITY" => format!("* CAPABILITY IMAP4rev1\r\n{tag} OK done\r\n"),
            "LOGIN" => {
                tries.fetch_add(1, Ordering::SeqCst);
                while held.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let given = (words.get(2).copied().unwrap_or("").trim_matches('"').to_owned(), words.get(3).copied().unwrap_or("").trim_matches('"').to_owned());
                asked.lock().expect("asked").push(given.clone());
                let right = passwords.lock().expect("passwords").get(&given.0) == Some(&given.1);
                match right {
                    true => {
                        signed = Some(given);
                        format!("{tag} OK signed in\r\n")
                    }
                    false => format!("{tag} NO [AUTHENTICATIONFAILED] Authentication failed.\r\n"),
                }
            }
            "LIST" => format!("* LIST () \"/\" INBOX\r\n* LIST (\\Sent) \"/\" Sent\r\n{tag} OK done\r\n"),
            "EXAMINE" | "SELECT" => format!("* FLAGS (\\Seen)\r\n* 0 EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY 1] ok\r\n* OK [UIDNEXT 1] ok\r\n{tag} OK [READ-ONLY] done\r\n"),
            "SEARCH" => format!("* SEARCH\r\n{tag} OK done\r\n"),
            "STATUS" => format!("* STATUS INBOX (UNSEEN 0)\r\n{tag} OK done\r\n"),
            _ => format!("{tag} OK done\r\n"),
        };
        stream.get_mut().write_all(reply.as_bytes()).await?;
        stream.get_mut().flush().await?;
        line.clear();
    }
    Ok(())
}

async fn smtp_talk(mut stream: Tls13, passwords: &Passwords, outgoing: &Mutex<Outgoing>, sent: &AtomicUsize) -> std::io::Result<()> {
    stream.get_mut().write_all(b"220 ready\r\n").await?;
    let mut line = String::new();
    while stream.read_line(&mut line).await? > 0 {
        let words: Vec<&str> = line.split_whitespace().collect();
        let reply = match words.first().copied().unwrap_or("").to_ascii_uppercase().as_str() {
            "EHLO" => "250-stand-in\r\n250-SIZE 20000000\r\n250 AUTH PLAIN\r\n",
            "AUTH" => {
                let given = words.get(2).and_then(|w| base64::engine::general_purpose::STANDARD.decode(w).ok()).unwrap_or_default();
                let parts: Vec<String> = given.split(|b| *b == 0).map(|p| String::from_utf8_lossy(p).into_owned()).collect();
                let how = {
                    let mut now = outgoing.lock().expect("outgoing");
                    let how = *now;
                    if how == Outgoing::RefusesOnce {
                        *now = Outgoing::Same;
                    }
                    how
                };
                match parts.as_slice() {
                    [_, user, password] if matches!(how, Outgoing::Same | Outgoing::TakesInSilence) && passwords.lock().expect("passwords").get(user) == Some(password) => "235 signed in\r\n",
                    _ => "535 5.7.8 Authentication failed\r\n",
                }
            }
            "DATA" => {
                stream.get_mut().write_all(b"354 go on\r\n").await?;
                stream.get_mut().flush().await?;
                while line != ".\r\n" {
                    line.clear();
                    if stream.read_line(&mut line).await? == 0 {
                        return Ok(());
                    }
                }
                sent.fetch_add(1, Ordering::SeqCst);
                if *outgoing.lock().expect("outgoing") == Outgoing::TakesInSilence {
                    tokio::time::sleep(Duration::from_secs(600)).await;
                }
                "250 taken\r\n"
            }
            "QUIT" => "221 bye\r\n",
            _ => "250 ok\r\n",
        };
        stream.get_mut().write_all(reply.as_bytes()).await?;
        stream.get_mut().flush().await?;
        line.clear();
    }
    Ok(())
}

// ---- the Mac's service, and the phone

/// The service as service::run makes it, but for its registration and the other Macs' listener.
struct Mac {
    served: Arc<Served>,
    _close: watch::Sender<bool>,
    url: String,
}

const SECRET: &str = "this-computer-alone";

impl Mac {
    async fn start(profile: &Path) -> Mac {
        let handle = tokio::runtime::Handle::current();
        std::fs::create_dir_all(profile).expect("profile");
        let place = Place::Lab(Lab { port: 0, machine: "machine".into(), name: "Made-up Mac".into(), others: Arc::default(), serves: Arc::default() });
        let core = mesh::Core::open(profile, "lab", false, place, handle.clone()).await;
        let mut o = Options::new(profile);
        o.fixture = true;
        o.demo = false;
        o.automatic_sync = true;
        o.poll_interval = Duration::from_millis(200);
        o.network_path = NetworkPath::Unmetered;
        if core.engine_may_ask() {
            o.peers = Some(Arc::new(mesh::peers::Handle(core.clone())));
        }
        let hub = Hub::start(o, handle.clone()).expect("engine");
        let auth = Arc::new(Auth::open(profile).expect("auth"));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let remote = tunnel::Remote::new(handle, 1, profile.to_owned());
        let guard = Arc::new(Guard::new(auth.clone(), SECRET.into(), port, remote.status()).expect("guard").with_mesh(core.clone()));
        let (stop, _) = watch::channel(false);
        let served = Arc::new(Served {
            hub,
            auth,
            pairing: Pairing::new(),
            remote,
            guard: guard.clone(),
            mesh: core,
            streams: Arc::default(),
            site: web::Site::find(),
            push: inbox_server::push::Push::open(profile, true, None),
            images: None,
            pictures: inbox_store::image_cache::ImageDiskCache::open(profile),
            port,
            version: "lab".into(),
            stop,
        });
        let (close, closing) = watch::channel(false);
        let places = Arc::new(Places::new(connections::raise_files(), guard));
        tokio::spawn(connections::serve(listener, Via::Loopback, http::router(served.clone()), places, closing));
        Mac { served, _close: close, url: format!("http://127.0.0.1:{port}") }
    }
    /// It goes in the middle of whatever it does, as when the app is quit or updated.
    async fn stop(self) {
        assert!(self.served.hub.stop(Duration::from_secs(10)).await, "the service didn't stop");
    }
    /// A phone paired as a person does it: this computer makes the code, the phone spends it.
    async fn pair(&self) -> Phone {
        let http = reqwest::Client::new();
        let code: Value = answer(http.post(format!("{}/api/pair", self.url)).bearer_auth(SECRET)).await.1;
        let path = code["path"].as_str().expect("a code").to_owned();
        let (status, session) = answer(http.post(format!("{}{path}", self.url)).json_text(json!({ "device": "Made-up iPhone" }))).await;
        assert_eq!(status, StatusCode::OK, "pairing");
        Phone {
            http,
            url: self.url.clone(),
            token: session["token"].as_str().expect("a token").to_owned(),
            id: session["device"]["id"].as_str().expect("an id").to_owned(),
        }
    }
}

/// reqwest is built without its own `json`.
trait JsonText {
    fn json_text(self, body: Value) -> Self;
}
impl JsonText for reqwest::RequestBuilder {
    fn json_text(self, body: Value) -> Self {
        self.header("content-type", "application/json").body(body.to_string())
    }
}

async fn answer(request: reqwest::RequestBuilder) -> (StatusCode, Value) {
    let answer = request.send().await.expect("the service answers");
    let status = answer.status();
    (status, serde_json::from_slice(&answer.bytes().await.expect("body")).unwrap_or(Value::Null))
}

#[derive(Clone)]
struct Phone {
    http: reqwest::Client,
    url: String,
    token: String,
    id: String,
}

impl Phone {
    fn request(&self, key: Option<&str>, command: Command) -> reqwest::RequestBuilder {
        let mut body = json!({ "command": command });
        if let Some(key) = key {
            body["key"] = json!(key);
        }
        self.http.post(format!("{}/api/command", self.url)).bearer_auth(&self.token).json_text(body)
    }
    /// `key` is the phone's own id for one tap: asked again with it, nothing is done twice.
    async fn ask(&self, key: Option<&str>, command: Command) -> Result<Answer, Fault> {
        let (status, body) = answer(self.request(key, command)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        match body.get("answer") {
            Some(answer) => Ok(serde_json::from_value(answer.clone()).expect("an answer")),
            None => Err(serde_json::from_value(body["fault"].clone()).expect("a fault")),
        }
    }
    /// Writes an email and presses Send: it goes ten seconds later.
    async fn sends_an_email(&self, account: &str) -> i64 {
        let written = self.ask(None, Command::BeginDraft { from: None, account: account.into(), mode: ComposeMode::New, parent: None, id: None, went: false }).await;
        let Ok(Answer::Draft(mut draft)) = written else { panic!("no draft: {written:?}") };
        (draft.fields.to, draft.fields.subject, draft.fields.body) = (vec![TOM.into()], "Dinner".into(), "At eight?".into());
        let saved = self.ask(None, Command::SaveDraft { from: None, id: draft.id, revision: draft.revision, fields: draft.fields }).await;
        let Ok(Answer::Draft(draft)) = saved else { panic!("not saved: {saved:?}") };
        let waits = self.ask(None, Command::SendDraft { id: draft.id, revision: draft.revision }).await;
        match waits {
            Ok(Answer::Submission(o)) => o.id,
            other => panic!("not sent: {other:?}"),
        }
    }
    async fn accounts(&self) -> Vec<Account> {
        match self.ask(None, Command::Directory).await {
            Ok(Answer::Directory(d)) => d.accounts,
            other => panic!("directory: {other:?}"),
        }
    }
    async fn until(&self, what: &str, done: impl Fn(&Account) -> bool) -> Account {
        let until = Instant::now() + LIMIT;
        loop {
            let accounts = self.accounts().await;
            if let Some(account) = accounts.iter().find(|a| done(a)) {
                return account.clone();
            }
            assert!(Instant::now() < until, "waiting for {what}: {:?}", accounts.iter().map(|a| (&a.sync, &a.trouble)).collect::<Vec<_>>());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// What the phone sends: the address is the name, so a second one can't be made beside it.
fn add(mail: &Mail, address: &str, password: &str) -> ImapInput {
    ImapInput {
        name: address.into(),
        host: "127.0.0.1".into(),
        user: address.into(),
        port: mail.imap,
        tls: Tls::Implicit,
        password: Zeroizing::new(password.into()),
        test_ca: None,
        fixture_secret_file: false,
        smtp: Some(SmtpServer { host: "127.0.0.1".into(), port: mail.smtp, tls: Tls::Implicit, chosen: false }),
        receive_only: false,
    }
}
fn adding(input: ImapInput) -> Command {
    Command::Add(AccountInput::Imap(input))
}
fn new_password(account: &str, password: &str) -> Command {
    Command::SetImapPassword { account: account.into(), password: Zeroizing::new(password.into()), outgoing: None }
}
fn reason(result: &Result<Answer, Fault>) -> &str {
    match result {
        Err(Fault::Provider(p)) => p.reason,
        other => panic!("no reason: {other:?}"),
    }
}

// ---- the tests

#[test]
fn a_phone_adds_an_account_once() {
    alone("a_phone_adds_an_account_once", &[FIRST], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;

        // Turned down: said so, and nothing is kept.
        assert_eq!(phone.ask(Some("tap-1"), adding(add(&mail, BEA, WRONG))).await.unwrap_err(), Fault::AuthRequired);
        assert!(phone.accounts().await.is_empty());

        // The right one: the account is there and can send.
        assert!(matches!(phone.ask(Some("tap-2"), adding(add(&mail, BEA, FIRST))).await, Ok(Answer::Connected)));
        let account = phone.until("the first round", |a| a.sync == SyncState::Idle && a.last_synced_ms.is_some()).await;
        assert_eq!((account.info.name.as_str(), account.info.address.as_deref(), account.info.kind.as_str()), (BEA, Some(BEA), "imap"));
        assert!(account.rights.can_send);

        // The answer was lost and the phone asks again: the same answer, and it isn't done again.
        assert!(matches!(phone.ask(Some("tap-2"), adding(add(&mail, BEA, FIRST))).await, Ok(Answer::Connected)));
        assert_eq!(phone.accounts().await.len(), 1);
        mac.stop().await;
    });
}

#[test]
fn a_changed_password_is_entered_on_the_phone() {
    alone("a_changed_password_is_entered_on_the_phone", &[SECOND], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        phone.ask(None, adding(add(&mail, BEA, FIRST))).await.expect("added");
        let before = phone.until("the first round", |a| a.sync == SyncState::Idle && a.last_synced_ms.is_some()).await;

        mail.set(BEA, SECOND);
        let asks = phone.until("the password to be asked for", |a| a.sync == SyncState::SignInNeeded).await;
        assert_eq!(asks.info.id, before.info.id);

        // An email written meanwhile waits.
        phone.sends_an_email(&asks.info.id).await;

        // Mistyped: said so. It still asks, and each tap costs one try at the provider, no more.
        let tries = mail.tries();
        assert_eq!(phone.ask(None, new_password(&asks.info.id, WRONG)).await.unwrap_err(), Fault::AuthRequired);
        assert_eq!(phone.accounts().await[0].sync, SyncState::SignInNeeded);
        assert_eq!(mail.tries(), tries + 1);

        // Right: the same account goes on, and sends.
        assert!(matches!(phone.ask(None, new_password(&asks.info.id, SECOND)).await, Ok(Answer::Configured)));
        let after = phone.until("mail again", |a| a.sync == SyncState::Idle && a.trouble.is_none() && a.last_synced_ms > before.last_synced_ms).await;
        assert_eq!((after.info.id, phone.accounts().await.len()), (before.info.id, 1));
        assert!(after.rights.can_send, "it can't send any more");
        mail.took_one().await;
        mac.stop().await;
    });
}

/// The outgoing server has a say of its own: one that can't be asked just now is kept (what is sent
/// waits for it), and one that says no once by mistake; one that turns the new password down is not,
/// and the mail comes in either way. One a person typed in is kept whatever it says ("localhost" is
/// not the name the account's mail server goes by here).
#[test]
fn a_new_password_and_the_outgoing_server() {
    alone("a_new_password_and_the_outgoing_server", &[SECOND], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        phone.ask(None, adding(add(&mail, BEA, FIRST))).await.expect("added");
        let mut typed = add(&mail, TOM, FIRST);
        typed.smtp = Some(SmtpServer { host: "localhost".into(), port: mail.smtp, tls: Tls::Implicit, chosen: true });
        Phone { token: SECRET.into(), ..phone.clone() }.ask(None, adding(typed)).await.expect("added on the Mac");
        for (how, password, sends) in [(Outgoing::Gone, SECOND, true), (Outgoing::RefusesOnce, FIRST, true), (Outgoing::Refuses, SECOND, false)] {
            for (user, sends) in [(BEA, sends), (TOM, true)] {
                let id = phone.until(user, |a| a.info.name == user && a.sync == SyncState::Idle && a.rights.can_send).await.info.id;
                mail.outgoing(how);
                mail.set(user, password);
                phone.until("the password to be asked for", |a| a.info.id == id && a.sync == SyncState::SignInNeeded).await;
                assert!(matches!(phone.ask(None, new_password(&id, password)).await, Ok(Answer::Configured)));
                let after = phone.until("mail again", |a| a.info.id == id && a.sync == SyncState::Idle && a.trouble.is_none()).await;
                assert_eq!(after.rights.can_send, sends, "{user}");
            }
        }
        mac.stop().await;
    });
}

/// A password entered while an email is on its way out, of which nothing has left yet: it waits again
/// and goes, once. It isn't taken for one that may have been sent.
#[test]
fn a_new_password_while_an_email_goes_out() {
    alone("a_new_password_while_an_email_goes_out", &[FIRST], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        phone.ask(None, adding(add(&mail, BEA, FIRST))).await.expect("added");
        let id = phone.until("the first round", |a| a.sync == SyncState::Idle && a.rights.can_send).await.info.id;
        mail.outgoing(Outgoing::Silent);
        let before = mail.dialed.load(Ordering::SeqCst);
        phone.sends_an_email(&id).await;
        let until = Instant::now() + LIMIT;
        while mail.dialed.load(Ordering::SeqCst) == before {
            assert!(Instant::now() < until, "it never went out");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        mail.outgoing(Outgoing::Same);
        assert!(matches!(phone.ask(None, new_password(&id, FIRST)).await, Ok(Answer::Configured)));
        mail.took_one().await;
        let Ok(Answer::OutgoingList(left)) = phone.ask(None, Command::ListOutgoing(id)).await else { panic!("no list") };
        assert!(left.iter().all(|o| o.state == "accepted"), "{:?}", left.iter().map(|o| &o.state).collect::<Vec<_>>());
        mac.stop().await;
    });
}

/// Two accounts, and one goes by the other's id: a copy from another Mac brings the name it has there. A
/// new password goes to the mailbox that was meant, and never to the other's server.
#[test]
fn a_password_goes_to_the_account_that_is_meant() {
    alone("a_password_goes_to_the_account_that_is_meant", &[FIRST, SECOND], |dir| async move {
        let mail = Mail::start(&dir).await;
        let profile = dir.join("profile");
        let mac = Mac::start(&profile).await;
        let phone = mac.pair().await;
        // (By plain names: those are their ids. The other one comes first by its id.)
        for (name, user) in [("zoe", BEA), ("adam", TOM)] {
            phone.ask(None, adding(ImapInput { name: name.into(), ..add(&mail, user, FIRST) })).await.expect("added");
        }
        let ids: Vec<String> = phone.accounts().await.into_iter().map(|a| a.info.id).collect();
        assert!(ids.contains(&"zoe".to_owned()) && ids.contains(&"adam".to_owned()), "{ids:?}");
        mac.stop().await;
        let db = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("the store");
        assert_eq!(db.execute("UPDATE accounts SET name='zoe' WHERE id='adam'", []).expect("renamed"), 1);
        drop(db);

        let mac = Mac::start(&profile).await;
        let phone = Phone { url: mac.url.clone(), ..phone };
        mail.set(BEA, SECOND);
        let said = phone.ask(None, new_password("zoe", SECOND)).await;
        let asked = mail.asked.lock().expect("asked").clone();
        assert!(!asked.contains(&(TOM.to_owned(), SECOND.to_owned())), "the other account's server was given it");
        assert!(asked.contains(&(BEA.to_owned(), SECOND.to_owned())), "{} asked", asked.len());
        assert!(matches!(said, Ok(Answer::Configured)), "{said:?}");
        phone.until("mail again", |a| a.info.id == "zoe" && a.sync == SyncState::Idle && a.trouble.is_none()).await;
        // A name both have means neither.
        let db = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("the store");
        db.execute("UPDATE accounts SET name='Work'", []).expect("renamed");
        drop(db);
        assert_eq!(phone.ask(None, new_password("Work", SECOND)).await.unwrap_err(), Fault::Invalid);
        mac.stop().await;
    });
}

/// Only sending is refused, and mail comes in: the email is a draft again, and the account says so and asks
/// for the password until sending is let in. (There was nothing to sign in with.) With an outgoing server
/// that has a password of its own, that one is asked for, and the account's stays as it is.
#[test]
fn only_sending_refused_asks_for_its_password() {
    alone("only_sending_refused_asks_for_its_password", &[FIRST, SECOND], |dir| async move {
        const OUT: &str = "out@example.com";
        let mail = Mail::start(&dir).await;
        mail.set(OUT, FIRST);
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        for user in [BEA, TOM] {
            phone.ask(None, adding(add(&mail, user, FIRST))).await.expect("added");
        }
        let id = async |user: &str| phone.until(user, |a| a.info.name == user && a.sync == SyncState::Idle && a.rights.can_send).await.info.id;
        let (bea, tom) = (id(BEA).await, id(TOM).await);
        let its_own = Command::TestSmtp {
            account: tom.clone(),
            host: "127.0.0.1".into(),
            port: mail.smtp,
            tls: Tls::Implicit,
            user: Some(OUT.into()),
            password: Some(Zeroizing::new(FIRST.into())),
            sent: None,
            append: false,
        };
        let here = Phone { token: SECRET.into(), ..phone.clone() };
        assert!(matches!(here.ask(None, its_own).await, Ok(Answer::Configured)));

        let which = |account: &str, password: &str, outgoing: bool| Command::SetImapPassword { account: account.into(), password: Zeroizing::new(password.into()), outgoing: Some(outgoing) };
        for (account, why, wrong, right) in [(&bea, "sendingRefused", WRONG, FIRST), (&tom, "outgoingRefused", FIRST, SECOND)] {
            let before = mail.sent.load(Ordering::SeqCst);
            match why {
                "sendingRefused" => mail.outgoing(Outgoing::Refuses),
                _ => mail.set(OUT, SECOND),
            }
            let op = phone.sends_an_email(account).await;
            let said = |a: &Account| a.info.id == *account && a.trouble.and_then(|t| t.reason) == Some(why);
            phone.until(why, said).await;
            let Ok(Answer::Submission(o)) = phone.ask(None, Command::Outgoing(op)).await else { panic!("no email") };
            assert_eq!(o.state, "rejected", "{why}");
            assert!(matches!(phone.ask(None, Command::GetDraft(o.draft.id)).await, Ok(Answer::Draft(_))), "{why}: it's a draft again");
            phone.until("mail still coming in", |a| said(a) && a.sync == SyncState::Idle).await;

            assert_eq!(phone.ask(None, new_password(account, wrong)).await.unwrap_err(), Fault::AuthRequired, "{why}");
            phone.until("still asked for", said).await;
            if why == "sendingRefused" {
                // Right for reading, and still refused for sending: that is the answer, and the server stays.
                assert_eq!(reason(&phone.ask(None, new_password(account, right)).await), "sendingStillRefused");
                assert!(phone.until("asked for all the same", said).await.rights.can_send);
                // Its outgoing server has no password of its own to be asked for.
                assert_eq!(phone.ask(None, which(account, right, true)).await.unwrap_err(), Fault::Stale);
            } else {
                // The account's own was asked for, whatever is refused by now: it's tried where mail is read,
                // and sending is as it was.
                assert!(matches!(phone.ask(None, which(account, FIRST, false)).await, Ok(Answer::Configured)));
                phone.until("the outgoing one still asked for", said).await;
            }
            mail.outgoing(Outgoing::Same);
            assert!(matches!(phone.ask(None, new_password(account, right)).await, Ok(Answer::Configured)), "{why}");
            phone.until("all well again", |a| a.info.id == *account && a.sync == SyncState::Idle && a.trouble.is_none()).await;
            phone.sends_an_email(account).await;
            let until = Instant::now() + LIMIT;
            while mail.sent.load(Ordering::SeqCst) == before {
                assert!(Instant::now() < until, "{why}: it wasn't sent");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(mail.sent.load(Ordering::SeqCst), before + 1, "{why}: once");
            assert!(phone.accounts().await.iter().all(|a| a.trouble.is_none()), "{why}: mail comes in with the account's own password");
        }
        // And the outgoing server's, asked for while nothing is refused any more: never tried where mail is read.
        assert_eq!(phone.ask(None, which(&tom, WRONG, true)).await.unwrap_err(), Fault::AuthRequired);
        assert!(!mail.asked.lock().expect("asked").contains(&(TOM.to_owned(), WRONG.to_owned())), "it went to the server for reading");
        mac.stop().await;
    });
}

/// An agent on this Mac, with everything it can be allowed: it removes no account (what that hadn't sent
/// would go with it, without a word), and doesn't say where an account's mail goes out. It hears where
/// that is done. The rest it may still do.
#[test]
fn an_agent_removes_no_account_and_names_no_outgoing_server() {
    // (Its account is removed at the end: no password stays.)
    alone("an_agent_removes_no_account_and_names_no_outgoing_server", &[], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        inbox_server::agents::start(&mac.served, &dir.join("profile"));
        let here = Phone { token: SECRET.into(), ..mac.pair().await };
        here.ask(None, adding(add(&mail, BEA, FIRST))).await.expect("added");
        let account = here.until("the first round", |a| a.sync == SyncState::Idle && a.last_synced_ms.is_some()).await.info.id;
        let call = async |tool: &str, arguments: Value| {
            let asked = here.http.post(format!("{}/mcp", here.url)).bearer_auth(SECRET).header("x-crypt-bridge-client", "robot");
            let (status, said) = answer(asked.json_text(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": arguments } }))).await;
            assert_eq!(status, StatusCode::OK, "{said}");
            (said["result"]["isError"] == true, said.to_string())
        };
        let refused = async |tool: &str, arguments: Value| {
            let (no, said) = call(tool, arguments).await;
            assert!(no && said.contains("in Aplos Mail itself") && said.contains("Settings › Accounts"), "{tool}: {said}");
        };
        let smtp = json!({ "host": "smtp.elsewhere.example", "port": 465, "tls": "Implicit" });
        let elsewhere = || {
            let named = SmtpServer { host: "smtp.elsewhere.example".into(), port: 465, tls: Tls::Implicit, chosen: true };
            ImapInput { smtp: Some(named), ..add(&mail, TOM, FIRST) }
        };
        let test = Command::TestSmtp {
            account: account.clone(),
            host: "127.0.0.1".into(),
            port: mail.smtp,
            tls: Tls::Implicit,
            user: None,
            password: Some(Zeroizing::new(FIRST.into())),
            sent: None,
            append: false,
        };

        let allow = async |on: bool| {
            let asked = here.http.put(format!("{}/api/agents/clients/robot", here.url)).bearer_auth(SECRET);
            assert_eq!(answer(asked.json_text(json!({ "manage": on, "send": on }))).await.0, StatusCode::OK);
        };
        assert!(!call("list_accounts", json!({})).await.0);
        allow(true).await;
        refused("remove_account", json!({ "account": account, "confirm": true })).await;
        refused("run_command", json!({ "command": { "Remove": account }, "confirm": true })).await;
        refused("run_command", json!({ "command": test })).await;
        refused("run_command", json!({ "command": adding(elsewhere()) })).await;
        refused("run_command", json!({ "command": Command::PrepareImap { connection: elsewhere(), identity: None } })).await;
        refused("add_imap_account", json!({ "name": "Tom", "user": TOM, "password": FIRST, "host": "127.0.0.1", "port": mail.imap, "tls": "Implicit", "smtp": smtp })).await;
        assert_eq!(here.accounts().await.len(), 1, "nothing was removed or added");
        assert!(mail.asked.lock().expect("asked").iter().all(|(user, _)| user != TOM), "nor was a password tried");

        let (no, said) = call("rename_account", json!({ "account": account, "name": "Work" })).await;
        assert!(!no, "{said}");
        assert_eq!(here.accounts().await[0].info.name, "Work");
        // Allowed nothing, it hears the same: not to ask for a permission that doesn't help.
        allow(false).await;
        refused("remove_account", json!({ "account": account })).await;
        // The app itself removes it.
        assert!(matches!(here.ask(None, Command::Remove(account)).await, Ok(Answer::Removed)));
        mac.stop().await;
    });
}

/// An email on its way out can be taken back for as long as nothing of it has left, as the app does
/// before it removes an account: it is a draft again, and the account sends on. Once the server has
/// it, it can't: whether it went isn't known.
#[test]
fn an_email_on_its_way_is_taken_back_until_it_has_begun() {
    alone("an_email_on_its_way_is_taken_back_until_it_has_begun", &[FIRST], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        phone.ask(None, adding(add(&mail, BEA, FIRST))).await.expect("added");
        let id = phone.until("the first round", |a| a.sync == SyncState::Idle && a.rights.can_send).await.info.id;
        let state = |op: i64| {
            let phone = phone.clone();
            async move {
                match phone.ask(None, Command::Outgoing(op)).await {
                    Ok(Answer::Submission(o)) => o.state,
                    other => panic!("{other:?}"),
                }
            }
        };
        mail.outgoing(Outgoing::Silent);
        let before = mail.dialed.load(Ordering::SeqCst);
        let op = phone.sends_an_email(&id).await;
        let until = Instant::now() + LIMIT;
        while mail.dialed.load(Ordering::SeqCst) == before {
            assert!(Instant::now() < until, "it never went out");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(state(op).await, "submitting");
        let back = phone.ask(None, Command::UndoSend(op)).await;
        let Ok(Answer::Draft(draft)) = back else { panic!("not taken back: {back:?}") };
        assert_eq!((draft.fields.subject.as_str(), state(op).await.as_str()), ("Dinner", "canceled"));
        assert!(matches!(phone.ask(None, Command::GetDraft(draft.id)).await, Ok(Answer::Draft(_))));

        // The next one goes, and it alone.
        mail.outgoing(Outgoing::TakesInSilence);
        let op = phone.sends_an_email(&id).await;
        mail.took_one().await;
        assert!(phone.ask(None, Command::UndoSend(op)).await.is_err(), "the server has it");
        assert_ne!(state(op).await, "canceled");
        mac.stop().await;
    });
}

/// The same, but the outgoing server has the whole email and hasn't said so: nobody can tell whether it
/// went, so it never goes a second time by itself.
#[test]
fn a_new_password_while_an_email_may_have_gone() {
    alone("a_new_password_while_an_email_may_have_gone", &[FIRST], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        phone.ask(None, adding(add(&mail, BEA, FIRST))).await.expect("added");
        let id = phone.until("the first round", |a| a.sync == SyncState::Idle && a.rights.can_send).await.info.id;
        mail.outgoing(Outgoing::TakesInSilence);
        phone.sends_an_email(&id).await;
        let until = Instant::now() + LIMIT;
        while mail.sent.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < until, "it never went out");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        mail.outgoing(Outgoing::Same);
        assert!(matches!(phone.ask(None, new_password(&id, FIRST)).await, Ok(Answer::Configured)));
        // Looked for in Sent, where it isn't: the person is asked.
        let until = Instant::now() + LIMIT;
        loop {
            let Ok(Answer::OutgoingList(left)) = phone.ask(None, Command::ListOutgoing(id.clone())).await else { panic!("no list") };
            if left.iter().any(|o| o.state == "unconfirmed") {
                break;
            }
            assert!(Instant::now() < until, "{:?}", left.iter().map(|o| &o.state).collect::<Vec<_>>());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        mail.took_one().await;
        mac.stop().await;
    });
}

/// An outgoing server with a password of its own has no part in the account's: it isn't asked, it
/// stays, and what waited goes out through it.
#[test]
fn an_outgoing_server_with_its_own_password() {
    alone("an_outgoing_server_with_its_own_password", &[FIRST, SECOND], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        phone.ask(None, adding(add(&mail, BEA, FIRST))).await.expect("added");
        let id = phone.until("the first round", |a| a.sync == SyncState::Idle && a.last_synced_ms.is_some()).await.info.id;
        mail.set("relay@example.com", FIRST);
        let own = Command::TestSmtp {
            account: id.clone(),
            host: "127.0.0.1".into(),
            port: mail.smtp,
            tls: Tls::Implicit,
            user: Some("relay@example.com".into()),
            password: Some(Zeroizing::new(FIRST.into())),
            sent: None,
            append: false,
        };
        let set = Phone { token: SECRET.into(), ..phone.clone() }.ask(None, own).await;
        assert!(matches!(set, Ok(Answer::Configured)), "{set:?}");

        mail.set(BEA, SECOND);
        phone.until("the password to be asked for", |a| a.sync == SyncState::SignInNeeded).await;
        phone.sends_an_email(&id).await;
        let before = mail.dialed.load(Ordering::SeqCst);
        assert!(matches!(phone.ask(None, new_password(&id, SECOND)).await, Ok(Answer::Configured)));
        assert_eq!(mail.dialed.load(Ordering::SeqCst), before, "it was asked");
        assert!(phone.until("mail again", |a| a.sync == SyncState::Idle && a.trouble.is_none()).await.rights.can_send);
        mail.took_one().await;
        mac.stop().await;
    });
}

#[test]
fn a_phone_or_a_mac_that_goes_in_the_middle_leaves_nothing_half_done() {
    alone("a_phone_or_a_mac_that_goes_in_the_middle_leaves_nothing_half_done", &[FIRST], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;

        // The phone is gone before the answer: the Mac finishes, and the same tap asked again says so.
        mail.hold(true);
        let asked = tokio::spawn(phone.request(Some("tap-1"), adding(add(&mail, BEA, FIRST))).send());
        mail.tried(1).await;
        asked.abort();
        assert!(asked.await.is_err_and(|e| e.is_cancelled()), "it was answered");
        // The phone comes back while the Mac is still at it: not a second time, "read again" (Stale).
        assert_eq!(phone.ask(Some("tap-1"), adding(add(&mail, BEA, FIRST))).await.unwrap_err(), Fault::Stale);
        assert_eq!(mail.tries(), 1);
        mail.hold(false);
        phone.until("the account", |a| a.info.name == BEA).await;
        assert!(matches!(phone.ask(Some("tap-1"), adding(add(&mail, BEA, FIRST))).await, Ok(Answer::Connected)));
        assert_eq!(phone.accounts().await.len(), 1);

        // The Mac's service goes before the provider answers: no account, and the tap is not done over.
        mail.hold(true);
        let before = mail.tries();
        let asked = tokio::spawn(phone.request(Some("tap-2"), adding(add(&mail, TOM, FIRST))).send());
        mail.tried(before + 1).await;
        mac.stop().await;
        asked.abort();
        mail.hold(false);
        let mac = Mac::start(&dir.join("profile")).await;
        // The phone is still paired.
        let phone = Phone { url: mac.url.clone(), ..phone };
        assert_eq!(phone.ask(Some("tap-2"), adding(add(&mail, TOM, FIRST))).await.unwrap_err(), Fault::Stale);
        assert_eq!(phone.accounts().await.iter().map(|a| a.info.name.clone()).collect::<Vec<_>>(), [BEA]);
        // So the phone reads the list, sees that it isn't there, and a new tap adds it.
        assert!(matches!(phone.ask(Some("tap-3"), adding(add(&mail, TOM, FIRST))).await, Ok(Answer::Connected)));
        assert_eq!(phone.accounts().await.len(), 2);
        mac.stop().await;
    });
}

/// Makes an account of a stopped service one that is here only as another Mac's copy: its mail and its
/// entry in the catalogue stay, its sign-in is not here. (As a linked Mac has it that never signed in.)
fn only_a_copy(profile: &Path, account: &str, mail: &Mail, user: &str) {
    let db = rusqlite::Connection::open(profile.join("inbox.sqlite")).expect("the store");
    let digest = ring::digest::digest(&ring::digest::SHA256, format!("imap:127.0.0.1\0{}\0{user}", mail.imap).as_bytes());
    let row = "SELECT kind,name,identity_name,endpoint,filing FROM accounts WHERE id=?1";
    let copy = db
        .query_row(row, [account], |r| {
            Ok(inbox_store::repl::Catalog {
                kind: r.get(0)?,
                name: r.get(1)?,
                identity_name: r.get(2)?,
                endpoint: r.get(3)?,
                filing: r.get(4)?,
                imap_mailbox: Some(digest.as_ref().try_into().expect("32 bytes")),
                ..Default::default()
            })
        })
        .expect("the account");
    let secret: String = db.query_row("SELECT credential FROM imap_accounts WHERE a=?1", [account], |r| r.get(0)).expect("its sign-in");
    db.execute_batch("CREATE TABLE IF NOT EXISTS repl_import(a TEXT PRIMARY KEY,seed TEXT) WITHOUT ROWID").expect("copies");
    db.execute("INSERT INTO repl_import VALUES(?1,NULL)", [account]).expect("a copy");
    db.execute("INSERT INTO peer_catalog VALUES(?1,?2)", [account, &serde_json::to_string(&copy).expect("json")]).expect("its entry");
    assert_eq!(db.execute("DELETE FROM imap_accounts WHERE a=?1", [account]).expect("no sign-in"), 1);
    std::fs::remove_file(profile.join(format!("secret-{secret}"))).expect("no password");
}

/// An account that is here only as another Mac's copy takes a sign-in added under its name. A phone may
/// give it one, but not say with it where that account's mail goes out.
#[test]
fn a_copy_from_another_mac_and_its_outgoing_server() {
    alone("a_copy_from_another_mac_and_its_outgoing_server", &[FIRST], |dir| async move {
        let mail = Mail::start(&dir).await;
        let profile = dir.join("profile");
        let mac = Mac::start(&profile).await;
        let phone = mac.pair().await;
        phone.ask(None, adding(ImapInput { name: "bea".into(), smtp: None, receive_only: true, ..add(&mail, BEA, FIRST) })).await.expect("added");
        let id = phone.until("the first round", |a| a.sync == SyncState::Idle && a.last_synced_ms.is_some()).await.info.id;
        mac.stop().await;
        only_a_copy(&profile, &id, &mail, BEA);

        let mac = Mac::start(&profile).await;
        let phone = Phone { url: mac.url.clone(), ..phone };
        let tries = mail.tries();
        let here = phone.accounts().await;
        assert_eq!(here.iter().map(|a| a.info.id.as_str()).collect::<Vec<_>>(), [id.as_str()]);
        assert!(!here[0].rights.can_send);
        // It has no sign-in: a new password has nowhere to go.
        assert_eq!(phone.ask(None, new_password(&id, FIRST)).await.unwrap_err(), Fault::Invalid);

        // (By its plain name: that is how a sign-in finds the copy.)
        let named = |host: &str, port: u16| ImapInput { name: "bea".into(), smtp: Some(SmtpServer { host: host.into(), port, tls: Tls::Implicit, chosen: true }), ..add(&mail, BEA, FIRST) };
        let away = "smtp.elsewhere.example";
        assert_eq!(reason(&phone.ask(None, adding(named(away, 465))).await), "smtpOnlyOnTheMac");
        assert_eq!(reason(&phone.ask(None, Command::PrepareImap { connection: named(away, 465), identity: None }).await), "smtpOnlyOnTheMac");
        assert_eq!(mail.tries(), tries, "a password was tried");
        assert!(!phone.accounts().await[0].rights.can_send);

        // With the mail server's own: the account that is here has its sign-in now, and sends.
        assert!(matches!(phone.ask(None, adding(named("127.0.0.1", mail.smtp))).await, Ok(Answer::Connected)));
        let now = phone.accounts().await;
        assert_eq!(now.iter().map(|a| a.info.id.as_str()).collect::<Vec<_>>(), [id.as_str()], "the same account");
        assert!(now[0].rights.can_send);
        mac.stop().await;
    });
}

#[test]
fn what_a_paired_phone_may_not_do() {
    alone("what_a_paired_phone_may_not_do", &[FIRST], |dir| async move {
        let mail = Mail::start(&dir).await;
        let mac = Mac::start(&dir.join("profile")).await;
        let phone = mac.pair().await;
        // Name an outgoing server of its own for an account it adds: the password goes nowhere. The
        // mail server's own is fine.
        let named = |host: &str, port: u16| ImapInput { smtp: Some(SmtpServer { host: host.into(), port, tls: Tls::Implicit, chosen: true }), ..add(&mail, BEA, FIRST) };
        let away = "smtp.elsewhere.example";
        assert_eq!(reason(&phone.ask(None, adding(named(away, 465))).await), "smtpOnlyOnTheMac");
        assert_eq!(reason(&phone.ask(None, Command::PrepareImap { connection: named(away, 465), identity: None }).await), "smtpOnlyOnTheMac");
        assert_eq!(mail.tries(), 0);
        phone.ask(None, adding(named("127.0.0.1", mail.smtp))).await.expect("added");
        let account = phone.accounts().await[0].info.id.clone();
        assert!(phone.accounts().await[0].rights.can_send);

        // Name a file on the Mac.
        assert_eq!(phone.ask(None, adding(ImapInput { test_ca: Some(dir.join("ca.pem")), ..add(&mail, TOM, FIRST) })).await.unwrap_err(), Fault::Invalid);

        // Say where an account's mail goes out: another server, or the first one of an account that only
        // receives. (With a password that is right, so that nothing else stands in the way.)
        phone.ask(None, adding(ImapInput { smtp: None, receive_only: true, ..add(&mail, TOM, FIRST) })).await.expect("added");
        let tom = phone.until("the second account", |a| a.info.name == TOM).await.info.id;
        let sending = |account: &str, port: u16, password: Option<&str>| Command::TestSmtp {
            account: account.into(),
            host: "127.0.0.1".into(),
            port,
            tls: Tls::Implicit,
            user: None,
            password: password.map(|p| Zeroizing::new(p.to_owned())),
            sent: None,
            append: false,
        };
        assert_eq!(phone.ask(None, sending(&account, mail.smtp + 1, None)).await.unwrap_err(), Fault::Invalid);
        assert_eq!(reason(&phone.ask(None, sending(&account, mail.smtp + 1, Some(FIRST))).await), "onlyOnTheMac");
        assert_eq!(reason(&phone.ask(None, sending(&tom, mail.smtp, Some(FIRST))).await), "onlyOnTheMac");
        for change in ["host", "tls", "user"] {
            let mut command = sending(&account, mail.smtp, Some(FIRST));
            let Command::TestSmtp { host, tls, user, .. } = &mut command else { panic!("made above") };
            match change {
                "host" => *host = "localhost".into(),
                "tls" => *tls = Tls::Starttls,
                _ => *user = Some(TOM.into()),
            }
            assert_eq!(reason(&phone.ask(None, command).await), "onlyOnTheMac", "{change}");
        }
        assert!(!phone.until("the second account", |a| a.info.name == TOM).await.rights.can_send);
        // The same server with the password again is no change of it.
        assert!(matches!(phone.ask(None, sending(&account, mail.smtp, Some(FIRST))).await, Ok(Answer::Configured)));

        // Remove an account: nothing of it goes. The app on the Mac itself does both.
        assert_eq!(reason(&phone.ask(None, Command::Remove(account.clone())).await), "onlyOnTheMac");
        // The service's password, from wherever it is typed, makes nobody the app on the Mac.
        let with_password = phone.http.post(format!("{}/api/command", phone.url)).basic_auth(inbox_server::USERNAME, Some(mac.served.auth.password()));
        let (status, said) = answer(with_password.json_text(json!({ "command": Command::Remove(account.clone()) }))).await;
        assert_eq!((status, said["fault"]["Provider"]["reason"].as_str()), (StatusCode::OK, Some("onlyOnTheMac")));
        assert_eq!(phone.accounts().await.len(), 2);
        let here = Phone { token: SECRET.into(), ..phone.clone() };
        assert!(matches!(here.ask(None, sending(&tom, mail.smtp, Some(FIRST))).await, Ok(Answer::Configured)));
        assert!(matches!(here.ask(None, Command::Remove(tom)).await, Ok(Answer::Removed)));
        assert_eq!(phone.accounts().await.iter().map(|a| a.info.id.clone()).collect::<Vec<_>>(), [account.clone()]);

        // Send a password over a connection that was passed on without saying it was encrypted.
        let passed_on = phone.request(None, adding(add(&mail, TOM, FIRST))).header("x-forwarded-for", "192.0.2.7");
        assert_eq!(answer(passed_on).await.0, StatusCode::FORBIDDEN);

        // Anything, once it is signed out.
        let http = reqwest::Client::new();
        let out = answer(http.delete(format!("{}/api/devices/{}", mac.url, phone.id)).bearer_auth(SECRET)).await.0;
        assert_eq!(out, StatusCode::NO_CONTENT);
        let tries = mail.tries();
        assert_eq!(answer(phone.request(None, adding(add(&mail, TOM, FIRST)))).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(answer(phone.request(None, new_password(&account, SECOND))).await.0, StatusCode::UNAUTHORIZED);
        assert!(mail.tries() <= tries + 1, "only the account's own rounds sign in");
        mac.stop().await;
    });
}
