//! The world the mesh suite runs in, made of the real parts: the Gmail stand-in
//! (scripts/gmail-fixture.ts, under bun) with a counting proxy in front of it for each server that
//! signs in, and services built in this process as service::run builds them, with Place::Lab
//! (loopback in the tailnet's place). Profiles are temporary folders and their sign-ins are files
//! in them: no keychain, no real profile, nothing past loopback.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use inbox_engine::mesh::{Claim, MeshHandle, Role};
use inbox_engine::*;
use inbox_mesh::{Identity, PublicKey};
use inbox_server::auth::Auth;
use inbox_server::connections::{self, Places};
use inbox_server::guard::{Guard, Via};
use inbox_server::http::{self, Served};
use inbox_server::hub::Hub;
use inbox_server::mesh::reach::{Lab, Place};
use inbox_server::mesh::{self, Mesh, tls};
use inbox_server::pairing::Pairing;
use inbox_server::{tunnel, web};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::watch;

pub const ACCOUNT: &str = "work";
/// The stand-in's first mailbox: every server signs in to it.
pub const ME: &str = "alpha@inbox-fixture.invalid";
/// How often a server that fetches asks Gmail (the engine takes down to 100 ms).
const POLL: Duration = Duration::from_millis(500);
/// Each startup check has its own deadline, including on a loaded host.
const START: Duration = Duration::from_secs(60);
/// The service's own limits for stopping.
const STOP: Duration = Duration::from_secs(10);
const LET_GO: Duration = Duration::from_secs(2);
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Asks every 20 ms, for up to the limit: how long it took to be true, or None.
pub async fn until(limit: Duration, mut f: impl FnMut() -> bool) -> Option<Duration> {
    let began = Instant::now();
    loop {
        if f() {
            return Some(began.elapsed());
        }
        if began.elapsed() > limit {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// True all through the span, asked every 50 ms.
pub async fn always(span: Duration, mut f: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while began.elapsed() < span {
        if !f() {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

/// A test's folder, its Gmail and its servers. The folder goes when the test passes and stays for a
/// look when it fails.
pub struct World {
    pub root: PathBuf,
    pub gmail: Gmail,
}

impl World {
    pub async fn new(name: &str) -> World {
        World::with(name, false).await
    }

    /// With keep_message_id the stand-in sends with the sender's Message-ID instead of one of its
    /// own (it rewrites them by default, as Gmail does on some accounts).
    pub async fn with(name: &str, keep_message_id: bool) -> World {
        let _ = connections::raise_files();
        let root = std::env::temp_dir().join(format!("inbox-mesh-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let gmail = Gmail::start(&root, keep_message_id).await;
        World { root, gmail }
    }

    /// A server; signed in, its profile reaches the stand-in through a proxy of its own.
    pub async fn server(&self, name: &str, signed_in: bool) -> Server {
        let dir = self.root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let provider = signed_in.then(|| Proxy::start(&self.gmail.origin));
        if let Some(proxy) = &provider {
            let (dir, env, origin) = (
                dir.clone(),
                self.gmail.dir.join("alpha.env"),
                proxy.origin.clone(),
            );
            tokio::task::spawn_blocking(move || sign_in(&dir, &env, &origin))
                .await
                .unwrap();
        }
        Spec {
            name: name.to_owned(),
            dir,
            machine: format!("machine-{name}"),
            lab_port: lab_port(),
            serves: Arc::default(),
            provider,
        }
        .start()
        .await
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

/// scripts/gmail-fixture.ts, and a client of its own for putting mail in and looking at it.
pub struct Gmail {
    child: Child,
    pub origin: String,
    pub dir: PathBuf,
    http: reqwest::Client,
    refresh: String,
    access: Mutex<Option<(String, Instant)>>,
    sent: Mutex<u32>,
}

/// A message put in the mailbox.
#[derive(Clone, Debug)]
pub struct Delivered {
    pub id: String,
    pub thread: String,
    /// Its Message-ID, without the brackets.
    pub mid: String,
}

impl Gmail {
    async fn start(root: &Path, keep_message_id: bool) -> Gmail {
        let dir = root.join("gmail");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/gmail-fixture.ts");
        let bun = std::env::var_os("BUN").unwrap_or_else(|| "bun".into());
        let mut command = std::process::Command::new(&bun);
        command
            .arg(&script)
            .arg(&dir)
            .args(std::env::var_os("INBOX_GMAIL_ADAPTER"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if keep_message_id {
            command.env("GMAIL_FIXTURE_KEEP_MID", "1");
        } else {
            command.env_remove("GMAIL_FIXTURE_KEEP_MID");
        }
        let mut child = command.spawn().unwrap_or_else(|e| {
            panic!("the Gmail stand-in runs under bun ({bun:?}; BUN= names another): {e}")
        });
        let out = child.stdout.take().unwrap();
        let line = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            let _ = BufReader::new(out).read_line(&mut line);
            line
        })
        .await
        .unwrap();
        let said: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        let Some(origin) = said["origin"].as_str().map(str::to_owned) else {
            let _ = child.kill();
            panic!("the Gmail stand-in didn't start (it imports tools/gmail-adapter): {line:?}");
        };
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let mut gmail = Gmail {
            child,
            origin,
            dir,
            http,
            refresh: String::new(),
            access: Mutex::new(None),
            sent: Mutex::new(0),
        };
        gmail.refresh = gmail.authorize().await;
        gmail
    }

    fn env(&self) -> BTreeMap<String, String> {
        let text = std::fs::read_to_string(self.dir.join("alpha.env")).unwrap();
        text.lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }

    /// The stand-in's OAuth, as a person's browser and the app go through it: a refresh token.
    async fn authorize(&self) -> String {
        let env = self.env();
        let (id, secret, redirect) = (
            &env["GOOGLE_CLIENT_ID"],
            &env["GOOGLE_CLIENT_SECRET"],
            &env["GOOGLE_REDIRECT_URI"],
        );
        let verifier = "the-mesh-suite-code-verifier-of-forty-three-or-more";
        let challenge = B64.encode(ring::digest::digest(
            &ring::digest::SHA256,
            verifier.as_bytes(),
        ));
        let scope = "https://www.googleapis.com/auth/gmail.modify";
        let url = format!(
            "{}/oauth/authorize?client_id={}&scope={}&redirect_uri={}&response_type=code&state=suite&code_challenge={challenge}&code_challenge_method=S256",
            self.origin,
            enc(id),
            enc(scope),
            enc(redirect)
        );
        let answer = self.http.get(url).send().await.unwrap();
        let location = answer
            .headers()
            .get("location")
            .and_then(|l| l.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let code = location
            .split(['?', '&'])
            .find_map(|p| p.strip_prefix("code="))
            .unwrap_or_else(|| panic!("no code: {location}"));
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", verifier),
            ("client_id", id),
            ("client_secret", secret),
            ("redirect_uri", redirect),
        ];
        let v = self.token(&form).await;
        v["refresh_token"].as_str().unwrap().to_owned()
    }

    async fn token(&self, form: &[(&str, &str)]) -> Value {
        let body: Vec<String> = form
            .iter()
            .map(|(k, v)| format!("{k}={}", enc(v)))
            .collect();
        let answer = self
            .http
            .post(format!("{}/oauth/token", self.origin))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body.join("&"))
            .send()
            .await
            .unwrap();
        serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap()
    }

    async fn bearer(&self) -> String {
        let fresh = self.access.lock().unwrap().clone();
        if let Some((token, at)) = fresh
            && at.elapsed() < Duration::from_secs(60)
        {
            return format!("Bearer {token}");
        }
        let env = self.env();
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", self.refresh.as_str()),
            ("client_id", env["GOOGLE_CLIENT_ID"].as_str()),
            ("client_secret", env["GOOGLE_CLIENT_SECRET"].as_str()),
        ];
        let v = self.token(&form).await;
        let token = v["access_token"].as_str().unwrap().to_owned();
        *self.access.lock().unwrap() = Some((token.clone(), Instant::now()));
        format!("Bearer {token}")
    }

    pub async fn api(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let bearer = self.bearer().await;
        let mut r = self
            .http
            .request(method, format!("{}/gmail/v1/users/me/{path}", self.origin))
            .header("authorization", bearer);
        if let Some(body) = body {
            r = r
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let answer = r.send().await.unwrap();
        let status = answer.status();
        let bytes = answer.bytes().await.unwrap();
        assert!(
            status.is_success(),
            "Gmail {path}: {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    /// New mail in the Inbox, as if it had come in. Each one differs from the last in a way a copy
    /// has to keep: another sender, a Cc, an attachment, read or starred, a reply in a thread.
    pub async fn deliver(&self, subject: &str, reply_to: Option<&Delivered>) -> Delivered {
        let n = {
            let mut sent = self.sent.lock().unwrap();
            *sent += 1;
            *sent
        };
        let mut head = format!(
            "From: Sender {} <sender{}@example.org>\r\nTo: Alpha <{ME}>\r\nSubject: {subject}\r\nMessage-ID: <suite-{n}@example.org>\r\nDate: Sun, 29 Nov 2026 {:02}:{:02}:00 +0000\r\nMIME-Version: 1.0\r\n",
            n % 4,
            n % 4,
            8 + n / 60 % 12,
            n % 60
        );
        if n % 3 == 1 {
            head.push_str("Cc: Someone <someone@example.org>, other@example.net\r\n");
        }
        if let Some(parent) = reply_to {
            head.push_str(&format!(
                "In-Reply-To: <{}>\r\nReferences: <{}>\r\n",
                parent.mid, parent.mid
            ));
        }
        let text = format!("Hello number {n}.\r\n\r\nThis is {subject}, a line or two of it.\r\n");
        let raw = if n % 4 == 2 {
            format!(
                "{head}Content-Type: multipart/mixed; boundary=\"b{n}\"\r\n\r\n--b{n}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n--b{n}\r\nContent-Type: application/pdf; name=\"file{n}.pdf\"\r\nContent-Disposition: attachment; filename=\"file{n}.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQKJcOkw7zDtsOfCjIgMCBvYmoKPDwvTGVuZ3RoIDMgMCBSPj4Kc3RyZWFtCg==\r\n--b{n}--\r\n"
            )
        } else {
            format!("{head}Content-Type: text/plain; charset=utf-8\r\n\r\n{text}")
        };
        let mut labels = vec!["INBOX"];
        if n % 5 != 0 {
            labels.push("UNREAD");
        }
        if n % 7 == 3 {
            labels.push("STARRED");
        }
        let mut body = json!({ "raw": B64.encode(raw.as_bytes()), "labelIds": labels });
        if let Some(parent) = reply_to {
            body["threadId"] = json!(parent.thread);
        }
        let v = self.api(Method::POST, "messages", Some(body)).await;
        let (id, thread) = (
            v["id"].as_str().unwrap().to_owned(),
            v["threadId"].as_str().unwrap().to_owned(),
        );
        Delivered {
            id,
            thread,
            mid: format!("suite-{n}@example.org"),
        }
    }

    /// Messages named "prefix 0", "prefix 1"..., every third a reply in the thread of the one before.
    pub async fn seed(&self, prefix: &str, count: usize) -> Vec<Delivered> {
        let mut all: Vec<Delivered> = vec![];
        for n in 0..count {
            let parent = (n % 3 == 2).then(|| all[n - 1].clone());
            all.push(
                self.deliver(&format!("{prefix} {n}"), parent.as_ref())
                    .await,
            );
        }
        all
    }

    /// The labels Gmail has on a message.
    pub async fn labels(&self, id: &str) -> BTreeSet<String> {
        let v = self
            .api(Method::GET, &format!("messages/{id}?format=minimal"), None)
            .await;
        v["labelIds"]
            .as_array()
            .map(|l| {
                l.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for Gmail {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// A run of 21 ports free now, for Place::Lab's listener: it takes the first free one of them, and
/// the same one again when its reach is switched off and on.
fn lab_port() -> u16 {
    loop {
        let base = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        if base > u16::MAX - 21 || (49_700..49_800).contains(&base) {
            continue;
        }
        if (1..=20).all(|n| TcpListener::bind(("127.0.0.1", base + n)).is_ok()) {
            return base;
        }
    }
}

/// The profile signed in as ACCOUNT by the engine alone, before its service starts, as a person
/// does it: the authorization page's redirect is followed and pasted back.
fn sign_in(dir: &Path, env: &Path, origin: &str) {
    let mut e = Engine::start(options(dir), || {}).expect("engine");
    let end = Instant::now() + Duration::from_secs(30);
    let next = |e: &mut Engine| {
        assert!(Instant::now() < end, "sign in took too long");
        e.try_event().or_else(|| {
            std::thread::sleep(Duration::from_millis(5));
            None
        })
    };
    loop {
        match next(&mut e) {
            Some(Event::Ready) => break,
            Some(Event::StartupFailed(f)) => panic!("start {f:?}"),
            _ => {}
        }
    }
    let input = GoogleInput {
        name: ACCOUNT.into(),
        oauth_config: env.into(),
        api_base: Some(origin.into()),
        paste: true,
    };
    let id = e.submit(Command::Add(AccountInput::Google(input))).unwrap();
    loop {
        match next(&mut e) {
            Some(Event::Authorization(a)) => {
                let url = location(&a.url);
                e.submit(Command::GoogleRedirect {
                    request: a.request,
                    url: url.into(),
                })
                .unwrap();
            }
            Some(Event::Reply { id: i, result }) if i == id => {
                assert!(
                    matches!(result, Ok(Answer::Connected)),
                    "sign in: {result:?}"
                );
                break;
            }
            _ => {}
        }
    }
    assert!(e.stop_within(STOP), "the sign-in engine stopped");
}

fn options(dir: &Path) -> Options {
    let mut o = Options::new(dir);
    o.fixture = true;
    o.demo = false;
    o.automatic_sync = true;
    o.poll_interval = POLL;
    o.network_path = NetworkPath::Unmetered;
    o
}

/// GET, answering the Location of its redirect.
fn location(url: &str) -> String {
    let rest = url.trim_start_matches("http://");
    let (host, path) = rest.split_once('/').unwrap();
    let mut c = TcpStream::connect(host).unwrap();
    c.write_all(
        format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .unwrap();
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    out.lines()
        .find_map(|l| {
            l.strip_prefix("Location: ")
                .or(l.strip_prefix("location: "))
        })
        .expect("redirect")
        .to_owned()
}

/// What a server is made of, kept to start it again.
pub struct Spec {
    pub name: String,
    pub dir: PathBuf,
    machine: String,
    lab_port: u16,
    /// What Tailscale would serve on its computer: a name, its port, the port it leads to.
    pub serves: Arc<Mutex<Vec<(String, u16, u16)>>>,
    provider: Option<Proxy>,
}

impl Spec {
    /// A child spawned during sign-in can keep the writer's flock until exec.
    async fn wait_for_writer(&self) {
        let free = until(START, || match inbox_store::hold_owner(&self.dir) {
            Ok(lock) => {
                // A child could also inherit the probe's file, so release its flock explicitly.
                lock.unlock().expect("unlock fixture writer probe");
                true
            }
            Err(inbox_store::Error::Busy) => false,
            Err(error) => panic!("probing {}'s writer: {error}", self.name),
        })
        .await;
        assert!(
            free.is_some(),
            "{}'s profile still has a writer at service start",
            self.name
        );
    }

    /// As service::run starts: the mesh's core, the engine with it as its peers, the guard, the
    /// loopback listener, then the mesh.
    pub async fn start(self) -> Server {
        self.wait_for_writer().await;
        let handle = tokio::runtime::Handle::current();
        let place = Place::Lab(Lab {
            port: self.lab_port,
            machine: self.machine.clone(),
            name: self.name.clone(),
            others: Arc::default(),
            serves: self.serves.clone(),
        });
        let core = mesh::Core::open(&self.dir, "lab", false, place, handle.clone()).await;
        let mut o = options(&self.dir);
        if core.engine_may_ask() {
            o.peers = Some(Arc::new(mesh::peers::Handle(core.clone())));
        }
        let hub = Hub::start(o, handle.clone()).expect("engine");
        let auth = Arc::new(Auth::open(&self.dir).unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(port != 49731 && port != 49732);
        let remote = tunnel::Remote::new(handle, 1, self.dir.clone());
        let secret = format!("secret-{}", self.name);
        let guard = Arc::new(
            Guard::new(auth.clone(), secret.clone(), port, remote.status())
                .unwrap()
                .with_mesh(core.clone()),
        );
        let (stop, _stopping) = watch::channel(false);
        let served = Arc::new(Served {
            hub,
            auth,
            pairing: Pairing::new(),
            remote,
            guard: guard.clone(),
            mesh: core,
            streams: Arc::default(),
            site: web::Site::find(),
            push: inbox_server::push::Push::open(&self.dir, true, None),
            pictures: inbox_store::image_cache::ImageDiskCache::open(&self.dir),
            images: None,
            port,
            version: "lab".into(),
            stop,
        });
        let (close, closing) = watch::channel(false);
        let places = Arc::new(Places::new(connections::raise_files(), guard));
        tokio::spawn(connections::serve(
            listener,
            Via::Loopback,
            http::router(served.clone()),
            places.clone(),
            closing,
        ));
        let mesh = Mesh::start(&served, &places);
        let server = Server {
            spec: self,
            served,
            mesh: Some(mesh),
            close,
            port,
            secret,
            http: reqwest::Client::new(),
        };
        let reply = tokio::time::timeout(START, server.command(Command::Directory))
            .await
            .unwrap_or_else(|_| panic!("{}: startup Directory timed out", server.name()));
        assert!(
            matches!(reply, Ok(Answer::Directory(_))),
            "{} startup Directory: {reply:?}",
            server.name()
        );
        server
    }
}

/// One server: a service in this process with its engine, its store and its mesh.
pub struct Server {
    spec: Spec,
    served: Arc<Served>,
    mesh: Option<Mesh>,
    close: watch::Sender<bool>,
    port: u16,
    secret: String,
    http: reqwest::Client,
}

impl Server {
    pub fn name(&self) -> &str {
        &self.spec.name
    }

    pub fn dir(&self) -> &Path {
        &self.spec.dir
    }

    /// The counting proxy its sign-in goes through: every call it makes to Gmail.
    pub fn provider(&self) -> &Proxy {
        self.spec.provider.as_ref().expect("signed in")
    }

    pub fn id(&self) -> String {
        self.served.mesh.id().unwrap()
    }

    pub fn engine(&self) -> MeshHandle {
        self.served.hub.engine_mesh()
    }

    /// What its engine says of itself for ACCOUNT.
    pub fn claim(&self) -> Option<Claim> {
        self.engine()
            .claims()
            .into_iter()
            .find(|c| c.account == ACCOUNT)
    }

    pub fn leads(&self) -> bool {
        self.claim()
            .is_some_and(|c| c.role == Role::Lead && !c.release)
    }

    pub fn follows(&self) -> bool {
        self.claim().is_some_and(|c| c.role == Role::Follow)
    }

    pub fn served(&self) -> &Arc<Served> {
        &self.served
    }

    pub fn core(&self) -> &Arc<mesh::Core> {
        &self.served.mesh
    }

    /// Its listener for the other servers, when there is one.
    pub fn at(&self) -> Option<SocketAddr> {
        self.core().listening().iter().find_map(|a| a.parse().ok())
    }

    pub fn key(&self) -> PublicKey {
        let v = self.core().view().unwrap();
        PublicKey::parse(&v.servers.iter().find(|s| s.id == v.this).unwrap().key).unwrap()
    }

    /// Its own key, as its profile keeps it.
    pub fn identity(&self) -> Identity {
        inbox_mesh::open_key(
            &std::fs::read(self.dir().join("mesh-key")).unwrap(),
            &self.spec.machine,
        )
        .unwrap()
    }

    /// The state another server is in, as this one shows it ("Connected", "Removed"...).
    pub fn sees(&self, id: &str) -> Option<String> {
        self.core()
            .view()?
            .servers
            .iter()
            .find(|s| s.id == id)
            .map(|s| format!("{:?}", s.state))
    }

    /// A request to its loopback API, as the app makes it.
    pub async fn local(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let bearer = format!("Bearer {}", self.secret);
        self.call(method, path, &bearer, body).await
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        bearer: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut r = self
            .http
            .request(method, format!("{}{path}", self.url()))
            .header("authorization", bearer);
        if let Some(b) = body {
            r = r
                .header("content-type", "application/json")
                .body(b.to_string());
        }
        let a = r.send().await.unwrap();
        let s = a.status();
        (
            s,
            serde_json::from_slice(&a.bytes().await.unwrap()).unwrap_or(Value::Null),
        )
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// What Tailscale would serve here, to look at and to change.
    pub fn serves(&self) -> std::sync::MutexGuard<'_, Vec<(String, u16, u16)>> {
        self.spec.serves.lock().unwrap()
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// A command, through POST /api/command.
    pub async fn command(&self, command: Command) -> Result<Answer, Fault> {
        let (s, v) = self
            .local(
                Method::POST,
                "/api/command",
                Some(json!({ "command": command })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        match v.get("answer") {
            Some(a) => Ok(serde_json::from_value(a.clone()).unwrap()),
            None => Err(serde_json::from_value(v["fault"].clone()).unwrap()),
        }
    }

    /// Settings > Servers' reach: off, nothing listens for the others; on, as before.
    pub async fn reach(&self, on: bool) {
        let (s, v) = self
            .local(
                Method::PUT,
                "/api/mesh/reach",
                Some(json!({"tailnet": on, "lan": false})),
            )
            .await;
        assert!(s.is_success(), "reach {on}: {s} {v}");
    }

    /// A message to ME, from a draft, as the app sends one: its op.
    pub async fn send(&self, subject: &str) -> i64 {
        let begin = Command::BeginDraft {
            from: None,
            account: ACCOUNT.into(),
            mode: ComposeMode::New,
            parent: None,
            id: None,
            went: false,
        };
        let Ok(Answer::Draft(d)) = self.command(begin).await else {
            panic!("draft")
        };
        let fields = DraftFields {
            to: vec![ME.into()],
            cc: vec![],
            bcc: vec![],
            subject: subject.into(),
            body: "hello".into(),
        };
        let Ok(Answer::Draft(d)) = self
            .command(Command::SaveDraft {
                from: None,
                id: d.id,
                revision: d.revision,
                fields,
            })
            .await
        else {
            panic!("save")
        };
        match self
            .command(Command::SendDraft {
                id: d.id,
                revision: d.revision,
            })
            .await
        {
            Ok(Answer::Submission(o)) => o.id,
            r => panic!("send {r:?}"),
        }
    }

    /// Where a message sent stands ("held", "accepted", "unconfirmed", "relayed"...).
    pub async fn outgoing(&self, op: i64) -> String {
        match self.command(Command::Outgoing(op)).await {
            // Held back: a message like it is in Sent already, and the person decides.
            Ok(Answer::Submission(o)) if o.state == "rejected" && matches!(o.failure, Some(inbox_api::SendFailure::MaybeSentElsewhere { .. })) => "maybe sent".into(),
            Ok(Answer::Submission(o)) => o.state,
            r => format!("{r:?}"),
        }
    }

    /// Asks until the message is in that state, or the limit is over.
    pub async fn outgoing_until(&self, op: i64, state: &str, limit: Duration) -> Option<Duration> {
        let began = Instant::now();
        while began.elapsed() < limit {
            if self.outgoing(op).await == state {
                return Some(began.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        None
    }

    /// An action on a conversation in the Inbox: its op.
    pub async fn act(&self, conversation: &str, action: MailAction) -> i64 {
        for _ in 0..50 {
            let Ok(Answer::Directory(d)) = self.command(Command::Directory).await else {
                panic!("directory")
            };
            let key = Key {
                account: ACCOUNT.into(),
                id: conversation.into(),
            };
            match self
                .command(Command::SubmitMail {
                    key,
                    scope: "@inboxes".into(),
                    revision: d.revision,
                    action: action.clone(),
                    seen: vec![],
                })
                .await
            {
                Ok(Answer::Action(op)) => return op,
                Err(Fault::Stale) => tokio::time::sleep(Duration::from_millis(30)).await,
                r => panic!("{r:?}"),
            }
        }
        panic!("stale all along")
    }

    pub async fn undo(&self, op: i64) -> i64 {
        match self.command(Command::UndoMail(op)).await {
            Ok(Answer::Action(o)) => o,
            r => panic!("undo {r:?}"),
        }
    }

    /// The states of an action's jobs.
    pub async fn receipt(&self, op: i64) -> Vec<String> {
        match self.command(Command::MailReceipt(op)).await {
            Ok(Answer::MailReceipt(j)) => j.into_iter().map(|j| j.state).collect(),
            r => vec![format!("{r:?}")],
        }
    }

    /// Asks until every job of the action is done, or the limit is over.
    pub async fn settled(&self, op: i64, limit: Duration) -> Option<Duration> {
        let began = Instant::now();
        while began.elapsed() < limit {
            let states = self.receipt(op).await;
            if !states.is_empty() && states.iter().all(|s| s == "applied" || s == "satisfied") {
                return Some(began.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        None
    }

    /// As the service stops: the others told first (a lead lets go, with its last), the loopback
    /// closed, the engine stopped, then the mesh.
    pub async fn stop(mut self) -> Spec {
        if let Some(mesh) = &self.mesh {
            mesh.leave().await;
        }
        self.end().await;
        self.spec
    }

    /// Gone without a word: no leave. The test cut it off first, so what its stop says reaches
    /// nobody.
    pub async fn die(mut self) -> Spec {
        self.end().await;
        self.spec
    }

    async fn end(&mut self) {
        self.close.send_replace(true);
        let stopped = self.served.hub.stop(STOP).await;
        if let Some(mesh) = self.mesh.take() {
            mesh.stop(LET_GO, stopped).await;
        }
    }
}

/// The joiner enters the inviter's list by an invitation, as Settings does it.
pub async fn join(inviter: &Server, joiner: &Server) {
    let (s, v) = inviter.local(Method::POST, "/api/mesh/invite", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = joiner
        .local(
            Method::POST,
            "/api/mesh/join",
            Some(json!({ "invite": v["invite"] })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

/// The Gmail stand-in's door for one server, with a count of what passes by method and path (ids
/// taken out), and answers that can be lost on their way back.
#[derive(Clone)]
pub struct Proxy {
    pub origin: String,
    state: Arc<Mutex<Passed>>,
}

#[derive(Default)]
struct Passed {
    counts: BTreeMap<String, u64>,
    /// Each request as it was asked, since the last clear.
    asked: Vec<String>,
    lost: BTreeSet<String>,
    held: BTreeSet<String>,
}

impl Proxy {
    pub fn start(upstream: &str) -> Proxy {
        let up = upstream.trim_start_matches("http://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let state: Arc<Mutex<Passed>> = Arc::default();
        let s = state.clone();
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let (up, s) = (up.clone(), s.clone());
                std::thread::spawn(move || {
                    let _ = pass(c, &up, &s);
                });
            }
        });
        Proxy { origin, state }
    }

    /// A call ("POST messages/send") is passed on, and its answer never comes back.
    pub fn lose_answers(&self, call: &str, on: bool) {
        let mut s = self.state.lock().unwrap();
        if on {
            s.lost.insert(call.to_owned());
        } else {
            s.lost.remove(call);
        }
    }

    /// A call ("POST /oauth/token") isn't passed on, for as long as it is held.
    pub fn hold(&self, call: &str, on: bool) {
        let mut s = self.state.lock().unwrap();
        if on {
            s.held.insert(call.to_owned());
        } else {
            s.held.remove(call);
        }
    }

    pub fn count(&self, call: &str) -> u64 {
        self.state
            .lock()
            .unwrap()
            .counts
            .get(call)
            .copied()
            .unwrap_or(0)
    }

    pub fn total(&self) -> u64 {
        self.state.lock().unwrap().counts.values().sum()
    }

    pub fn calls(&self) -> BTreeMap<String, u64> {
        self.state.lock().unwrap().counts.clone()
    }

    /// The requests themselves, for a failure's message.
    pub fn asked(&self) -> Vec<String> {
        self.state.lock().unwrap().asked.clone()
    }

    pub fn clear(&self) {
        let mut s = self.state.lock().unwrap();
        s.counts.clear();
        s.asked.clear();
    }
}

/// "GET messages/ID", "POST messages/send", "GET history"...
fn call_of(method: &str, path: &str) -> String {
    let p = path.split('?').next().unwrap_or("");
    let p = p.strip_prefix("/gmail/v1/users/me/").unwrap_or(p);
    let mut it = p.split('/');
    let t = match (it.next(), it.next(), it.next()) {
        (Some("messages"), Some(x), None) if x != "send" && x != "batchModify" => {
            "messages/ID".into()
        }
        (Some(a), Some(_), Some(b)) if a == "messages" || a == "threads" || a == "drafts" => {
            format!("{a}/ID/{b}")
        }
        (Some("threads"), Some(_), None) => "threads/ID".into(),
        _ => p.to_owned(),
    };
    format!("{method} {t}")
}

fn pass(mut c: TcpStream, up: &str, s: &Mutex<Passed>) -> std::io::Result<()> {
    let mut buf = vec![];
    let mut tmp = [0u8; 65536];
    let (end, len) = loop {
        let n = c.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_ascii_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (i + 4, len);
        }
    };
    while buf.len() < end + len {
        let n = c.read(&mut tmp)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let line = head.lines().next().unwrap_or("").to_owned();
    let mut first = line.split(' ');
    let call = call_of(first.next().unwrap_or(""), first.next().unwrap_or(""));
    let lost = {
        let mut st = s.lock().unwrap();
        *st.counts.entry(call.clone()).or_insert(0) += 1;
        st.asked.push(line);
        st.lost.contains(&call)
    };
    while s.lock().unwrap().held.contains(&call) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut u = TcpStream::connect(up)?;
    let keep = |l: &&str| {
        let l = l.to_ascii_lowercase();
        !l.is_empty() && !l.starts_with("connection:") && !l.starts_with("host:")
    };
    let mut lines: Vec<&str> = head.split("\r\n").filter(keep).collect();
    let host = format!("Host: {up}");
    lines.insert(1, &host);
    lines.push("Connection: close");
    u.write_all((lines.join("\r\n") + "\r\n\r\n").as_bytes())?;
    u.write_all(&buf[end..end + len])?;
    let mut out = vec![];
    u.read_to_end(&mut out)?;
    if lost {
        return Ok(());
    }
    let i = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(0);
    let h = String::from_utf8_lossy(&out[..i]).into_owned();
    let h: Vec<&str> = h
        .split("\r\n")
        .filter(|l| !l.to_ascii_lowercase().starts_with("connection:"))
        .collect();
    c.write_all((h.join("\r\n") + "\r\nConnection: close").as_bytes())?;
    c.write_all(&out[i..])?;
    Ok(())
}

/// What a profile's store says, by sqlite3, read only.
pub fn sql(dir: &Path, q: &str) -> String {
    let o = std::process::Command::new("sqlite3")
        .arg("-readonly")
        .arg(dir.join("inbox.sqlite"))
        .arg(q)
        .output()
        .expect("sqlite3");
    let mut said = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    said.push_str(String::from_utf8_lossy(&o.stderr).trim());
    said
}

fn tables(dir: &Path) -> BTreeSet<String> {
    sql(dir, "SELECT name FROM sqlite_master WHERE type='table'")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The mail a store has of ACCOUNT, as a copy must have it too (contract A5): conversations, their
/// entries with their flags and order, mailboxes, recipients, invitations, parts' facts, compose
/// headers, signals, authentication, problems and Gmail's generations; never what is the store's
/// own (row ids, the outbox's entries, retries, bodies).
pub fn mail(dir: &Path) -> String {
    let have = tables(dir);
    let order = if have.contains("peer_entry_order") {
        "coalesce((SELECT ordinal FROM peer_entry_order p WHERE p.a=e.a AND p.entry=e.id),e.row_id)"
    } else {
        "e.row_id"
    };
    let a = format!("a='{ACCOUNT}' AND entry NOT LIKE '%:out:%'");
    let mut q = vec![
        format!(
            "SELECT 'conversation',id,title,last_ms,category,team FROM conversations WHERE a='{ACCOUNT}' ORDER BY id"
        ),
        format!(
            "SELECT 'entry',conversation,id,n,author,endpoint,date_ms,preview,unread,starred,quote_by,quote_text,size_estimate FROM (SELECT e.*,row_number() OVER (PARTITION BY e.conversation ORDER BY {order}) AS n FROM entries e WHERE a='{ACCOUNT}' AND id NOT LIKE '%:out:%') ORDER BY conversation,id"
        ),
        format!("SELECT 'box',entry,box FROM memberships WHERE {a} ORDER BY entry,box"),
        format!(
            "SELECT 'to',entry,role,ordinal,name,endpoint FROM recipients WHERE {a} ORDER BY entry,role,ordinal"
        ),
        format!(
            "SELECT 'part',entry,id,mime,filename,size,downloadable FROM parts WHERE {a} ORDER BY entry,id"
        ),
        format!(
            "SELECT 'invite',entry,title,start_ms,end_ms,location FROM invites WHERE {a} ORDER BY entry"
        ),
        format!("SELECT 'label',id,name,role FROM collections WHERE a='{ACCOUNT}' ORDER BY id"),
    ];
    let optional = [
        ("part_cut", "entry,part"),
        ("part_size_estimate", "entry,part"),
        ("mime_descriptor", "entry,part,charset,cid"),
        (
            "compose_headers",
            "entry,mid,refs,reply_to,subject,delivery_addresses,unsub,unsub_post,bcc",
        ),
        ("mail_signals", "entry,bits"),
        ("mail_auth", "entry,domain"),
        ("entry_problem", "entry,reason"),
        ("server_attachment", "entry"),
        ("google_seen", "entry,generation"),
    ];
    for (table, columns) in optional {
        if have.contains(table) {
            q.push(format!(
                "SELECT '{table}',{columns} FROM {table} WHERE {a} ORDER BY {columns}"
            ));
        }
    }
    if have.contains("thread_alias") {
        q.push(format!(
            "SELECT 'alias',alias,cid FROM thread_alias WHERE a='{ACCOUNT}' ORDER BY alias"
        ));
    }
    sql(dir, &q.join(";\n"))
}

/// Both stores have the same mail, and some.
pub fn same(a: &Server, b: &Server) -> bool {
    let x = mail(a.dir());
    x.contains("entry|") && x == mail(b.dir())
}

/// Where two stores' mail differs, for a failure's message.
pub fn difference(a: &Server, b: &Server) -> String {
    let (x, y) = (mail(a.dir()), mail(b.dir()));
    let (xs, ys): (BTreeSet<&str>, BTreeSet<&str>) = (x.lines().collect(), y.lines().collect());
    let only_a: Vec<&&str> = xs.difference(&ys).take(6).collect();
    let only_b: Vec<&&str> = ys.difference(&xs).take(6).collect();
    format!(
        "{} lines on {}, {} on {}; only on {}: {only_a:?}; only on {}: {only_b:?}",
        xs.len(),
        a.name(),
        ys.len(),
        b.name(),
        a.name(),
        b.name()
    )
}

/// The conversation of a message with this subject, and one of its entries (one in the Inbox first).
pub fn conversation(dir: &Path, title: &str) -> Option<(String, String)> {
    let r = sql(
        dir,
        &format!(
            "SELECT c.id||'|'||e.id FROM conversations c JOIN entries e ON e.a=c.a AND e.conversation=c.id LEFT JOIN memberships m ON m.a=e.a AND m.entry=e.id AND m.box LIKE '%:INBOX' WHERE c.a='{ACCOUNT}' AND c.title='{title}' AND e.id NOT LIKE '%:out:%' ORDER BY m.box IS NULL LIMIT 1"
        ),
    );
    let (c, e) = r.split_once('|')?;
    (!e.is_empty()).then(|| (c.to_owned(), e.to_owned()))
}

pub fn has(dir: &Path, title: &str) -> bool {
    conversation(dir, title).is_some()
}

/// How many messages of ACCOUNT it has (the outbox's own left out).
pub fn entries(dir: &Path) -> usize {
    sql(
        dir,
        &format!("SELECT count(*) FROM entries WHERE a='{ACCOUNT}' AND id NOT LIKE '%:out:%'"),
    )
    .parse()
    .unwrap_or(0)
}

/// It has applied a page of another server's feed.
pub fn applied(dir: &Path) -> bool {
    sql(
        dir,
        &format!("SELECT count(*) FROM repl_state WHERE a='{ACCOUNT}'"),
    ) == "1"
}

/// Stops them all at the end of a test, without the two seconds a lead waits for the others.
pub async fn finish(servers: Vec<Server>) {
    for s in servers {
        let _ = s.die().await;
    }
}

/// Whether an entry is in the Inbox there.
pub fn in_inbox(dir: &Path, entry: &str) -> bool {
    sql(
        dir,
        &format!(
            "SELECT count(*) FROM memberships WHERE a='{ACCOUNT}' AND entry='{entry}' AND box LIKE '%:INBOX'"
        ),
    ) != "0"
}

/// Whether it is starred there.
pub fn starred(dir: &Path, entry: &str) -> bool {
    sql(
        dir,
        &format!("SELECT starred FROM entries WHERE a='{ACCOUNT}' AND id='{entry}'"),
    ) == "1"
}

/// The parts whose bytes it keeps.
pub fn bodies(dir: &Path) -> BTreeSet<String> {
    sql(
        dir,
        &format!("SELECT entry||'/'||id FROM parts WHERE a='{ACCOUNT}' AND original IS NOT NULL"),
    )
    .lines()
    .map(str::to_owned)
    .collect()
}

/// A client for another server's mesh listener, holding it to its key, showing this key (or none).
pub fn caller(server: PublicKey, own: Option<&Identity>) -> reqwest::Client {
    let own = own.map(|i| tls::Own::new(i).unwrap());
    mesh::peers::builder(tls::caller(own.as_ref(), tls::Expect::Key(server)).unwrap())
        .build()
        .unwrap()
}
