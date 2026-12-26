//! Settings › AI: sorting new mail with a model on an OpenCode server (P7). Off until the
//! person presses Connect; what is read is only new mail (never the backlog, Spam, Trash, Sent
//! or drafts), and what comes back can only move a message between Important and Other
//! (inbox_store::verdict). Server away, no answer or an answer of an unknown shape: today's rules
//! stand, quietly.
use super::*;
use inbox_api::{OpenCode, OpenCodeHere, OpenCodeModel, OpenCodeProblem};
use inbox_store::verdict::{Letter, Link, Verdict};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::Zeroizing;

/// A call's deadline: the server is this Mac's or the tailnet's, and a decision takes 130-170 ms.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The largest answer read (a model list is a few KiB; a decision, less).
const LIMIT: usize = 1024 * 1024;
/// Calls in flight at once, at most.
const AT_ONCE: usize = 4;
/// Messages asked per turn.
const BATCH: usize = 8;
/// How long new mail may hold its first list for an answer.
pub(super) const ON_ARRIVAL: Duration = Duration::from_millis(400);
/// How often to look for new mail to read, while connected.
const POLL: Duration = Duration::from_secs(15);
/// A server that can't be reached or answers with a fault: try again after this, doubling to the
/// cap. The free tier's own wait is the server's (Retry-After), not this.
const BACKOFF_FROM: Duration = Duration::from_secs(4);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// The model the person gets first: Jev 1.13 Free ("default Jev 1.13 Free").
const DEFAULT_MODEL: &str = "jev-1.13-free";
/// The OpenCode server's own provider id for its models.
const PROVIDER: &str = "opencode";
/// The credential handle a typed server's password is kept under (one per profile; the local
/// server's password is OpenCode's registration's and is never kept).
const KEY: &str = "0f5a1c9e-3c47-4a8e-9d2b-6e1f7a4c5b90";

/// The two questions, as the server's decisions API takes them.
#[derive(serde::Serialize)]
pub(super) struct ModelRef<'a> {
    pub(super) id: &'a str,
    #[serde(rename = "providerID")]
    pub(super) provider: &'a str,
}
#[derive(serde::Serialize)]
struct Input<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
}
#[derive(serde::Serialize)]
struct Predicate {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'static str,
    instructions: &'static str,
}
#[derive(serde::Serialize)]
struct Choice {
    value: &'static str,
    description: &'static str,
}
#[derive(serde::Serialize)]
struct KindQuestion {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'static str,
    instructions: &'static str,
    choices: &'static [Choice],
}
#[derive(serde::Serialize)]
struct Ask<'a> {
    model: ModelRef<'a>,
    input: [Input<'a>; 1],
    questions: (Predicate, KindQuestion),
}
const IMPORTANT: Predicate = Predicate {
    kind: "predicate",
    name: "important",
    instructions: "This message needs the person's own attention today.",
};
const CHOICES: [Choice; 5] = [
    Choice {
        value: "person",
        description: "Someone wrote to the person themselves.",
    },
    Choice {
        value: "action",
        description: "Someone expects the person to do or answer something.",
    },
    Choice {
        value: "update",
        description: "A notice, receipt or status from a service the person uses.",
    },
    Choice {
        value: "marketing",
        description: "A promotion, newsletter or offer sent to many people.",
    },
    Choice {
        value: "pitch",
        description: "Someone selling something the person did not ask about.",
    },
];
const KIND: KindQuestion = KindQuestion {
    kind: "choice",
    name: "kind",
    instructions: "What kind of message this is, from the person's point of view.",
    choices: &CHOICES,
};
#[derive(serde::Deserialize)]
struct Reply {
    data: Data,
}
#[derive(serde::Deserialize)]
struct Data {
    #[serde(default)]
    answers: Vec<AnswerRow>,
}
#[derive(serde::Deserialize)]
struct AnswerRow {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    probability: Option<f64>,
    #[serde(default)]
    choice: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
}
#[derive(serde::Deserialize)]
struct Models {
    #[serde(default)]
    data: Vec<RawModel>,
}
#[derive(serde::Deserialize)]
struct RawModel {
    id: String,
    #[serde(
        rename = "providerID",
        alias = "providerId",
        alias = "provider",
        default = "provider"
    )]
    provider: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    cost: Vec<crate::ai::provider::OpenCodeCost>,
}
fn provider() -> String {
    PROVIDER.to_owned()
}

/// One connection, as long as the server answers with it.
#[derive(Clone)]
pub(super) struct Client {
    pub(super) http: reqwest::Client,
    pub(super) base: String,
    pub(super) password: Zeroizing<String>,
    /// This computer's own server: the process that must answer. None for a typed address.
    pub(super) own: Option<u64>,
}
impl Client {
    /// Whether it is there and is itself (`is_itself`). Asked in the job that sends, right before
    /// it sends, and never on the engine's own thread: what has the port may take its time.
    pub(super) async fn answers(&self) -> bool {
        match self.own {
            Some(pid) => is_itself(&self.http, &self.base, &self.password, pid).await,
            None => true,
        }
    }
}
/// Why a call gave no answer.
pub(super) enum Refused {
    /// This server isn't there (or isn't speaking HTTP to us): back off, rules stand.
    Away,
    /// It refused the password this connection was made with.
    Password,
    /// It answered, and the answer isn't one to read: no answer for this message.
    NoAnswer,
    /// The free tier is spent until this UTC ms.
    Until(i64),
}
/// A connection attempt's outcome.
pub(super) enum Failed {
    /// This Mac's OpenCode isn't running: its registration can't be read, or nothing answers.
    Absent,
    Password,
    Address,
    /// It answers, and offers no model.
    NoModels,
    /// The OpenCode installed here is from before `NEEDS`.
    Old,
    /// It was told to start and didn't.
    Start,
}

pub(super) struct Open {
    /// As kept: on or not, the address, the model and those offered, the free tier's end, and
    /// when it began.
    pub(super) link: Link,
    pub(super) client: Option<Client>,
    /// This computer's own OpenCode, as last looked at.
    pub(super) here: OpenCodeHere,
    /// Why the last connect was refused.
    problem: Option<OpenCodeProblem>,
    pub(super) retry_at: Instant,
    backoff: Duration,
    /// Messages asked in this run that got no answer: never asked twice.
    asked: BTreeSet<(String, String)>,
    /// Bumped on every connect and disconnect: an answer that comes after one is dropped.
    pub(super) generation: Arc<AtomicU64>,
    /// Read now rather than at the next poll (just connected, or a batch filled).
    immediate: bool,
    /// New mail is being read, in a job.
    reading: bool,
    /// Nothing came back in time when it was last asked: until something does, the list isn't held
    /// for its answer as new mail arrives.
    silent: bool,
    /// Bumped when mail still in line isn't to go any more: OpenCode let go or connected again, or
    /// the settings changed (what is still to be read then is looked up anew).
    line: Arc<AtomicU64>,
}
impl Open {
    /// Mail that arrived before this UTC ms is never read.
    pub(super) fn since(&self) -> Option<i64> {
        self.link.on.then_some(self.link.at_ms).flatten()
    }
}
impl Open {
    pub(super) fn load(store: &Store) -> Self {
        let link = store.opencode().unwrap_or_default();
        Self {
            // Connected last run: new mail waits for nothing at this start.
            immediate: link.on,
            reading: false,
            silent: false,
            line: Arc::default(),
            link,
            client: None,
            here: OpenCodeHere::Unknown,
            problem: None,
            retry_at: Instant::now(),
            backoff: BACKOFF_FROM,
            asked: BTreeSet::new(),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }
    pub(super) fn models(&self) -> Vec<OpenCodeModel> {
        self.link.models.lines().filter_map(parse_model).collect()
    }
    pub(super) fn model(&self) -> Option<OpenCodeModel> {
        self.link.model.as_deref().and_then(parse_model)
    }
    fn back_off(&mut self) {
        self.retry_at = Instant::now() + self.backoff;
        self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
    }
    fn answered(&mut self) {
        self.backoff = BACKOFF_FROM;
    }
    /// Whether a turn could read anything now: connected, with automatic sync on and a network.
    fn can_run(&self, auto: bool, path: NetworkPath) -> bool {
        self.link.on && auto && path != NetworkPath::Offline
    }
    /// When the next turn is due: at the free tier's end, now when one is wished for, after a
    /// backoff, or at the next poll. None while a turn couldn't run: it would return at once with
    /// the wish still there, and the engine's loop would never rest. The wish is kept, and the
    /// loop asks again after every event, so it is due the moment the network is back.
    fn due(&self, auto: bool, path: NetworkPath, now: Instant, now_ms: i64) -> Option<Instant> {
        // (While mail is being read, its end is what comes next.)
        if self.reading || !self.can_run(auto, path) {
            return None;
        }
        if let Some(until) = self.link.until_ms.filter(|t| *t > now_ms) {
            return Some(now + Duration::from_millis((until - now_ms) as u64));
        }
        if self.immediate {
            return Some(now);
        }
        Some(self.retry_at.max(now + POLL))
    }
}

/// "provider<TAB>id<TAB>name" as the store keeps a model.
fn model_line(m: &OpenCodeModel) -> String {
    format!("{}\t{}\t{}", m.provider, m.id, m.name)
}
fn parse_model(line: &str) -> Option<OpenCodeModel> {
    let mut f = line.split('\t');
    let provider = f.next().filter(|v| !v.is_empty())?.to_owned();
    let id = f.next().filter(|v| !v.is_empty())?.to_owned();
    let name = f.next().unwrap_or(&id).to_owned();
    Some(OpenCodeModel { provider, id, name })
}

/// Only https, or http to this Mac or the tailnet: the password goes with every call.
fn allowed(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if !u.username().is_empty() || u.password().is_some() || u.host().is_none() {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    match u.scheme() {
        "https" => true,
        "http" => match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(v4)) => {
                let [a, b, ..] = v4.octets();
                v4.is_loopback() || (a == 100 && (64..128).contains(&b))
            }
            Ok(std::net::IpAddr::V6(v6)) => v6.is_loopback(),
            Err(_) => {
                let h = host.to_ascii_lowercase();
                h == "localhost" || h.ends_with(".ts.net")
            }
        },
        _ => false,
    }
}

/// OpenCode's own registration of its background server on this computer.
struct Registration {
    url: String,
    password: Zeroizing<String>,
    /// The server's process, which it also answers with: another program may have its port by now.
    pid: Option<u64>,
    version: Option<String>,
}
impl Registration {
    fn runs(&self) -> bool {
        self.pid.is_some_and(runs)
    }
    /// Known to be from before `NEEDS`. (One that doesn't say is asked who it is all the same.)
    fn too_old(&self) -> bool {
        self.version.as_deref().and_then(version).is_some_and(|v| v < NEEDS)
    }
}
/// The first OpenCode that works here: 2.0 can't say who it is, and 2.0 and 2.1 have no way to ask
/// a model without a session (each tried, Dec 25, 2026).
const NEEDS: (u32, u32) = (2, 2);

/// Where OpenCode keeps its registrations: $XDG_STATE_HOME/opencode (~/.local/state/opencode by
/// default), and on Windows %LOCALAPPDATA% too.
fn registration_dirs() -> Vec<PathBuf> {
    // A folder from an environment variable: unset or empty is none.
    fn folder(name: &str) -> Option<PathBuf> {
        std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
    }
    let mut dirs = Vec::new();
    if let Some(state) = folder("XDG_STATE_HOME") {
        dirs.push(state.join("opencode"));
        if !cfg!(target_os = "windows") {
            return dirs;
        }
    }
    if let Some(home) = home() {
        dirs.push(home.join(".local").join("state").join("opencode"));
    }
    if cfg!(target_os = "windows")
        && let Some(local) = folder("LOCALAPPDATA")
    {
        dirs.push(local.join("opencode").join("state"));
        dirs.push(local.join("opencode"));
    }
    dirs
}
fn home() -> Option<PathBuf> {
    let name = if cfg!(target_os = "windows") { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).or_else(|| std::env::var_os("HOME")).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// OpenCode's service registrations on this computer: where each listens and the password it made.
/// It writes {"id","version","url","pid","password"} to service.json, and a named runtime's to
/// service-<name>.json beside it. A server that ended without tidying up leaves its file behind,
/// so one of these isn't a server that runs (`live`). Read again every time, never kept.
fn registrations() -> Vec<Registration> {
    #[derive(serde::Deserialize)]
    struct Kept {
        url: String,
        password: String,
        #[serde(default)]
        pid: Option<u64>,
        #[serde(default)]
        version: Option<String>,
    }
    let mut out = Vec::new();
    for dir in registration_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("service") && n.ends_with(".json"))
            })
            .collect();
        // service.json is the default runtime's; a named runtime's comes after it.
        names.sort_by_key(|p| (p.file_name().is_none_or(|n| n != "service.json"), p.clone()));
        for p in names {
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let Ok(r) = serde_json::from_str::<Kept>(&text) else {
                continue;
            };
            if allowed(&r.url) {
                out.push(Registration {
                    url: r.url.trim_end_matches('/').to_owned(),
                    password: Zeroizing::new(r.password),
                    pid: r.pid,
                    version: r.version,
                });
            }
        }
    }
    out
}

/// How long this computer's own server may take for each of its answers here.
const LOOK: Duration = Duration::from_secs(1);

/// Whether what listens at `url` refuses a stranger in OpenCode's own words. OpenCode always has a
/// password, so what lets a stranger in isn't it. Nothing is told to it for this.
async fn refuses_a_stranger(http: &reqwest::Client, url: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Refusal {
        #[serde(rename = "_tag")]
        tag: String,
    }
    let Ok(answer) = http.get(format!("{url}/api/info")).timeout(LOOK).send().await else {
        return false;
    };
    answer.status() == reqwest::StatusCode::UNAUTHORIZED && body(answer).await.and_then(|b| serde_json::from_slice::<Refusal>(&b).ok()).is_some_and(|r| r.tag == "UnauthorizedError")
}

/// Whether what listens at `url` is the OpenCode whose process is `pid`. A server that ended leaves
/// its registration, and its port may be any program's by now. So: its process still runs; what
/// answers refuses a stranger as OpenCode does; and, given the password, it names that same
/// process. Only then is it told anything else. (A program that copies those words on purpose,
/// while the old process number is in use again, would still be given the password, and no mail.)
pub(crate) async fn is_itself(http: &reqwest::Client, url: &str, password: &str, pid: u64) -> bool {
    #[derive(serde::Deserialize)]
    struct Info {
        pid: u64,
    }
    if !runs(pid) || !refuses_a_stranger(http, url).await {
        return false;
    }
    let Ok(answer) = http.get(format!("{url}/api/info")).timeout(LOOK).basic_auth("opencode", Some(password)).send().await else {
        return false;
    };
    answer.status() == reqwest::StatusCode::OK && body(answer).await.and_then(|b| serde_json::from_slice::<Info>(&b).ok()).is_some_and(|i| i.pid == pid)
}
fn runs(pid: u64) -> bool {
    u32::try_from(pid).is_ok_and(inbox_platform::process_alive)
}

/// The registrations whose server could be there: its process runs, and it isn't too old.
fn candidates() -> impl Iterator<Item = (Registration, u64)> {
    registrations().into_iter().filter(|r| !r.too_old()).filter_map(|r| r.pid.filter(|p| runs(*p)).map(|pid| (r, pid)))
}

/// This computer's own OpenCode, when it runs and is itself.
async fn own(http: reqwest::Client) -> Option<Client> {
    for (r, pid) in candidates() {
        if is_itself(&http, &r.url, &r.password, pid).await {
            return Some(Client { http, base: r.url, password: r.password, own: Some(pid) });
        }
    }
    None
}
/// The same, for whoever sends to it from outside the engine: where it listens, and its password.
pub(crate) async fn live() -> Option<(String, Zeroizing<String>)> {
    own(http()?).await.map(|c| (c.base, c.password))
}

/// How this computer's own OpenCode stands, as the app asks when it opens: nothing is started, no
/// program is run, and it isn't given the password.
pub(super) async fn look() -> OpenCodeHere {
    if let Some(http) = http() {
        for (r, _) in candidates() {
            if refuses_a_stranger(&http, &r.url).await {
                return OpenCodeHere::Running;
            }
        }
    }
    not_running()
}
/// What to say of this computer's OpenCode when none that works here answers.
fn not_running() -> OpenCodeHere {
    if registrations().iter().any(|r| r.runs() && r.too_old()) {
        return OpenCodeHere::Old;
    }
    if programs().is_empty() { OpenCodeHere::Missing } else { OpenCodeHere::Stopped }
}

/// The OpenCode programs on this computer, the one a terminal would run first. An app started from
/// the Dock has a short PATH, so where its installers put it is looked in too.
fn programs() -> Vec<PathBuf> {
    let names: &[&str] = if cfg!(target_os = "windows") { &["opencode.exe", "opencode.cmd"] } else { &["opencode"] };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = home() {
        dirs.extend([".opencode/bin", ".bun/bin", ".local/bin", ".volta/bin"].map(|d| home.join(d)));
    }
    if !cfg!(target_os = "windows") {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    // A test names the one folder there is for it: it must never find, or start, a person's own.
    if let Some(only) = inbox_source::lab_var_os!("INBOX_TEST_OPENCODE_BIN") {
        dirs = vec![PathBuf::from(only)];
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in dirs.iter().filter(|d| d.is_absolute()) {
        for name in names {
            let p = dir.join(name);
            if p.is_file() && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Run a program to its end, or until `limit`: whether it ended well, and what it printed when
/// `read`. (Not read for the start: the server it leaves behind could hold the pipe open.)
fn run(mut c: std::process::Command, read: bool, limit: Duration) -> Option<(bool, String)> {
    use std::process::Stdio;
    c.stdin(Stdio::null()).stderr(Stdio::null());
    c.stdout(if read { Stdio::piped() } else { Stdio::null() });
    if let Some(home) = home() {
        c.current_dir(home);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = c.spawn().ok()?;
    let end = Instant::now() + limit;
    loop {
        match child.try_wait().ok()? {
            Some(status) => {
                let mut text = String::new();
                if let Some(mut out) = child.stdout.take() {
                    use std::io::Read;
                    let _read = out.by_ref().take(4096).read_to_string(&mut text);
                }
                return Some((status.success(), text));
            }
            None if Instant::now() >= end => {
                let _ended = child.kill();
                let _reaped = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// The version, as far as it matters here, in what `opencode --version` prints ("opencode v2.6.7",
/// or "1.19.6") and in a registration ("2.6.7").
fn version(printed: &str) -> Option<(u32, u32)> {
    let mut parts = printed.split_whitespace().last()?.trim_start_matches('v').split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// `opencode service start`, as a terminal would run it: OpenCode's own way to start its
/// background server, which does nothing when it runs already and replaces a registration left
/// behind. Only version 2 has it: before, the same words opened a folder named "service". It leaves
/// an older server that runs as it is.
fn start_program() -> std::result::Result<(), Failed> {
    let all = programs();
    if all.is_empty() {
        return Err(Failed::Absent);
    }
    let mut old = false;
    for p in all {
        let printed = run(as_in_a_terminal(&p, &["--version"]), true, Duration::from_secs(10));
        // One that doesn't run at all isn't an old one.
        let Some(has) = printed.filter(|(ok, _)| *ok).and_then(|(_, text)| version(&text)) else {
            continue;
        };
        if has < NEEDS {
            old = true;
            continue;
        }
        let ended = run(as_in_a_terminal(&p, &["service", "start"]), false, Duration::from_secs(30));
        crate::log::note("OpenCode: started", if ended.as_ref().is_some_and(|(ok, _)| *ok) { "it runs" } else { "it did not start" });
        return if ended.is_some_and(|(ok, _)| ok) { Ok(()) } else { Err(Failed::Start) };
    }
    Err(if old { Failed::Old } else { Failed::Start })
}
/// On a Mac or Linux through the person's login shell, with the PATH their terminal has: an app
/// started from the Dock has a short one, where a script that needs Node finds none. And the server
/// it starts is the one their own OpenCode windows use from then on.
fn as_in_a_terminal(program: &Path, args: &[&'static str]) -> std::process::Command {
    #[cfg(not(target_os = "windows"))]
    if let (Some(shell), Some(path)) = (std::env::var_os("SHELL").map(PathBuf::from), program.to_str())
        && shell.is_absolute()
        && shell.file_name().and_then(|n| n.to_str()).is_some_and(|n| matches!(n, "zsh" | "bash" | "fish"))
        && !path.contains(['\'', '\\'])
    {
        let mut c = std::process::Command::new(shell);
        c.args(["-l", "-c", &format!("exec '{path}' {}", args.join(" "))]);
        return c;
    }
    let mut c = std::process::Command::new(program);
    c.args(args);
    c
}

pub(super) fn http() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        // A redirect would carry the password somewhere else.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()
}

/// An answer's body, read up to the cap; a longer one is no answer.
pub(super) async fn body(mut r: reqwest::Response) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = r.chunk().await.ok()? {
        if out.len() + chunk.len() > LIMIT {
            return None;
        }
        out.extend_from_slice(&chunk);
    }
    Some(out)
}

/// A server's decision models: all it offers, and the one to start with, which costs nothing.
pub(super) struct Offered {
    models: Vec<OpenCodeModel>,
    first: Option<OpenCodeModel>,
}
/// The models the server offers for a decision, in its order.
async fn models(c: &Client) -> std::result::Result<Offered, Failed> {
    let r = c
        .http
        .get(format!("{}/api/model?types=decision", c.base))
        .basic_auth("opencode", Some(c.password.as_str()))
        .send()
        .await
        .map_err(|_| Failed::Absent)?;
    let status = r.status();
    let body = body(r).await;
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(Failed::Password);
    }
    let Some(body) = body.filter(|_| status.is_success()) else {
        return Err(Failed::Address);
    };
    let Ok(list) = serde_json::from_slice::<Models>(&body) else {
        return Err(Failed::Address);
    };
    let (mut models, mut first): (Vec<OpenCodeModel>, Option<OpenCodeModel>) = (vec![], None);
    for m in list.data.into_iter().filter(|m| !m.id.is_empty()) {
        let free = crate::ai::provider::OpenCodeCost::none(&m.cost);
        let model = OpenCodeModel {
            provider: m.provider,
            name: m.name.unwrap_or_else(|| m.id.clone()),
            id: m.id,
        };
        if free && (first.is_none() || model.id == DEFAULT_MODEL && model.provider == PROVIDER) {
            first = Some(model.clone());
        }
        models.push(model);
    }
    Ok(Offered { models, first })
}

/// How long a server that has just started may take to know its models: it answers at once, with
/// none.
const WARMING: Duration = Duration::from_secs(10);
/// The models the server offers for a decision, waited for while it starts. None is an answer too,
/// where it has models that write (they can sort as well).
async fn models_once_ready(c: &Client) -> std::result::Result<Offered, Failed> {
    let started = Instant::now();
    loop {
        let found = models(c).await?;
        if !found.models.is_empty() {
            return Ok(found);
        }
        let waited = started.elapsed();
        if waited >= Duration::from_secs(3)
            && crate::ai::provider::opencode_writers(&c.http, &c.base, &c.password).await.is_ok_and(|w| !w.is_empty())
        {
            return Ok(found);
        }
        if waited >= WARMING {
            return Err(Failed::NoModels);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Read one message, in one call.
async fn read(
    c: &Client,
    model: &OpenCodeModel,
    letter: &Letter,
) -> std::result::Result<Verdict, Refused> {
    let text = input(letter);
    let ask = Ask {
        model: ModelRef {
            id: &model.id,
            provider: &model.provider,
        },
        input: [Input {
            kind: "text",
            text: &text,
        }],
        questions: (IMPORTANT, KIND),
    };
    let bytes = serde_json::to_vec(&ask).map_err(|_| Refused::NoAnswer)?;
    let r = c
        .http
        .post(format!("{}/api/experimental/generate/decisions", c.base))
        .basic_auth("opencode", Some(c.password.as_str()))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(bytes)
        .send()
        .await
        .map_err(|_| Refused::Away)?;
    let status = r.status();
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(Refused::Until(submission::now() + retry_after(&r)));
    }
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(Refused::Password);
    }
    let Some(body) = body(r).await else {
        return Err(Refused::NoAnswer);
    };
    if !status.is_success() {
        return Err(Refused::Away);
    }
    let Some((important, kind, confidence)) = answers(&body) else {
        return Err(Refused::NoAnswer);
    };
    Ok(Verdict {
        important,
        kind,
        confidence,
        model: format!("{}/{}", model.provider, model.id),
        at_ms: submission::now(),
    })
}

/// One message read, or not: its account, its id, and what came back.
pub(super) type Read = (String, String, std::result::Result<Verdict, Refused>);
/// Whether mail that waits for its turn may still go.
#[derive(Clone)]
struct Line(Arc<AtomicU64>, u64);
impl Line {
    fn new(line: &Arc<AtomicU64>) -> Self {
        Self(line.clone(), line.load(Ordering::SeqCst))
    }
    fn holds(&self) -> bool {
        self.0.load(Ordering::SeqCst) == self.1
    }
}
/// Read these messages, four at a time at most, into `results` as each is answered: whoever stops
/// waiting has those that came. Each is sent only if it may still go when its turn comes, and
/// OpenCode is still what answers. A break ends only what it happened in: when it was looked for, it counts
/// as away (asked again later, each time after a longer wait); in one message, that one has no answer (it
/// isn't asked about again).
async fn read_all(client: &Client, model: &OpenCodeModel, letters: Vec<Letter>, line: Line, results: &mut Vec<Read>) {
    if !caught_or("OpenCode", client.answers(), || false).await {
        results.extend(letters.into_iter().map(|l| (l.account, l.entry, Err(Refused::Away))));
        return;
    }
    let gate = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    let mut set = JoinSet::new();
    for letter in letters {
        let (client, model, gate, line) = (client.clone(), model.clone(), gate.clone(), line.clone());
        set.spawn(async move {
            let _slot = gate.acquire().await;
            let one = async {
                let there = client.answers().await;
                // (Looked at last: nothing is waited for between this and the sending.)
                if !line.holds() {
                    return None;
                }
                Some(if there { read(&client, &model, &letter).await } else { Err(Refused::Away) })
            };
            let outcome = caught_or("read by OpenCode", one, || Some(Err(Refused::NoAnswer))).await?;
            Some((letter.account, letter.entry, outcome))
        });
    }
    while let Some(joined) = set.join_next().await {
        results.extend(joined.ok().flatten());
    }
}

/// The server's Retry-After (seconds, or an HTTP date), in milliseconds; an hour when it says
/// nothing this can read.
pub(super) fn retry_after(r: &reqwest::Response) -> i64 {
    let Some(v) = r
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
    else {
        return 60 * 60 * 1000;
    };
    if let Ok(s) = v.trim().parse::<i64>() {
        return s.max(0) * 1000;
    }
    match jiff::fmt::rfc2822::parse(v.trim()) {
        Ok(at) => (at.timestamp().as_millisecond() - submission::now()).max(1000),
        Err(_) => 60 * 60 * 1000,
    }
}

/// The two answers, or None for a shape this doesn't know (which means no answer, never an
/// error on screen).
fn answers(body: &[u8]) -> Option<(f64, String, f64)> {
    let reply: Reply = serde_json::from_slice(body).ok()?;
    let (mut important, mut kind) = (None, None);
    for a in reply.data.answers {
        match a.kind.as_str() {
            "predicate" => important = a.probability,
            "choice" => {
                if let (Some(choice), Some(confidence)) = (a.choice, a.confidence) {
                    kind = Some((choice, confidence));
                }
            }
            _ => {}
        }
    }
    let (important, (kind, confidence)) = (important?, kind?);
    // One of the five it was asked to choose from, or no answer: nothing else is kept or shown.
    if !(0.0..=1.0).contains(&important)
        || !(0.0..=1.0).contains(&confidence)
        || !CHOICES.iter().any(|c| c.value == kind)
    {
        return None;
    }
    Some((important, kind, confidence))
}

/// What one message sends: who it is from, whether it was addressed to the person, its subject,
/// whether it offers an unsubscribe, and the start of its text, with every link's query string
/// cut (no other recipient, attachment or tracking parameter goes).
fn input(l: &Letter) -> String {
    let mut s = String::new();
    let (name, address) = (l.from_name.trim(), l.from_address.trim());
    match (name.is_empty(), address.is_empty()) {
        (false, false) => s.push_str(&format!("From: {name} <{address}>\n")),
        (false, true) => s.push_str(&format!("From: {name}\n")),
        (true, false) => s.push_str(&format!("From: {address}\n")),
        (true, true) => {}
    }
    s.push_str(&format!("Subject: {}\n", l.subject.trim()));
    s.push_str(if l.direct {
        "Direct: yes\n"
    } else {
        "Direct: no\n"
    });
    s.push_str(if l.unsubscribe {
        "Unsubscribe: yes\n"
    } else {
        "Unsubscribe: no\n"
    });
    s.push('\n');
    s.push_str(&without_queries(&l.text));
    s
}

/// Every http(s) link with its query cut: the model reads where a link goes, never what the
/// tracking parameters say about the person.
fn without_queries(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = ["https://", "http://"]
        .iter()
        .filter_map(|s| rest.find(s))
        .min()
    {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | ')'))
            .unwrap_or(tail.len());
        let url = &tail[..end];
        out.push_str(url.split('?').next().unwrap_or(url));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// A password a typed server is kept under, in the credential store (a file beside a test
/// profile).
fn keep_password(dir: &Path, host: &str, password: &str, fixture: bool) {
    if let Err(e) = secrets::open(dir, KEY, host, fixture, false).and_then(|s| s.replace(password))
    {
        crate::log::note("OpenCode password not kept", secrets::reason(&*e));
    }
}
fn read_password(dir: &Path, host: &str, fixture: bool) -> Option<Zeroizing<String>> {
    secrets::open(dir, KEY, host, fixture, false)
        .and_then(|s| s.get())
        .ok()
}
fn forget_password(dir: &Path, host: &str, fixture: bool) {
    if let Err(e) = secrets::open(dir, KEY, host, fixture, false).and_then(|s| s.remove()) {
        crate::log::note("OpenCode password not forgotten", secrets::reason(&*e));
    }
}

/// Why a connection was refused, as Settings says it.
fn problem_of(why: &Failed) -> OpenCodeProblem {
    match why {
        Failed::Password => OpenCodeProblem::Password,
        Failed::Absent | Failed::Address => OpenCodeProblem::Address,
        Failed::NoModels => OpenCodeProblem::NoModels,
        Failed::Old => OpenCodeProblem::Old,
        Failed::Start => OpenCodeProblem::Start,
    }
}

/// The model picked for writing with OpenCode, whichever provider is chosen now.
pub(crate) fn writer(cfg: &inbox_store::triage::StoredAiConfig) -> Option<String> {
    let model = if cfg.provider == AiProviderId::OpenCode { &cfg.chat_model } else { &cfg.provider_models.get(AiProviderId::OpenCode.slug())?.chat_model };
    (!model.is_empty()).then(|| model.clone())
}

impl Worker {
    /// How OpenCode stands here, for Settings.
    pub(super) fn open_status(&self) -> OpenCode {
        OpenCode {
            on: self.open.link.on,
            model: self.open.model(),
            models: self.open.models(),
            address: self.open.link.address.clone(),
            absent: self.open.link.address.is_none() && matches!(self.open.here, OpenCodeHere::Stopped | OpenCodeHere::Missing | OpenCodeHere::Old),
            here: self.open.here,
            problem: self.open.problem,
            resumes_at_ms: self.open.link.until_ms.filter(|t| *t > submission::now()),
            sorting_off: false,
            writes: self.open.link.on && self.open_writes_with().is_some(),
        }
    }
    /// How OpenCode stands, looked at now: whether this computer's own server answers, not whether
    /// it once left its registration.
    pub(super) fn open_look(&mut self, id: u64) {
        // (Under "No AI" not even its own server is asked whether it is there.)
        if self.open.link.address.is_some() || self.no_ai() {
            let status = self.open_status();
            self.reply(id, Ok(Answer::OpenCode(status)));
            return;
        }
        self.jobs.spawn(async move { Done::OpenCodeLooked { id, here: caught_or("OpenCode", look(), || OpenCodeHere::Stopped).await } });
    }
    pub(super) fn open_looked(&mut self, id: u64, here: OpenCodeHere) {
        if here == OpenCodeHere::Running && matches!(self.open.problem, Some(OpenCodeProblem::Start | OpenCodeProblem::Old)) {
            self.open.problem = None;
        }
        self.open.here = here;
        let status = self.open_status();
        self.reply(id, Ok(Answer::OpenCode(status)));
    }
    /// Start this computer's own OpenCode, as the person asked, then connect to it.
    pub(super) fn open_start(&mut self, id: u64) {
        self.open_reach(id, None, None, true);
    }
    /// Connect, and answer with how it stands. This Mac's own server (no address) has its
    /// registration read again in the job; a typed one its address and password.
    pub(super) fn open_connect(
        &mut self,
        id: u64,
        address: Option<String>,
        password: Option<Zeroizing<String>>,
    ) {
        let address = address.map(|a| a.trim().to_owned());
        if let Some(a) = &address
            && !allowed(a)
        {
            self.open.problem = Some(OpenCodeProblem::Address);
            let status = self.open_status();
            self.reply(id, Ok(Answer::OpenCode(status)));
            return;
        }
        // (Before the kept password is read: under "No AI" nothing is.)
        if self.refuses_a_connection(id) {
            return;
        }
        // The server it was connected to before, with nothing typed: its password is still kept.
        let typed = password.filter(|p| !p.is_empty());
        let password = typed.or_else(|| {
            let a = address.as_deref().filter(|a| self.open.link.address.as_deref() == Some(a.trim_end_matches('/')))?;
            let host = reqwest::Url::parse(a).ok()?.host_str()?.to_owned();
            read_password(&self.dir, &host, self.fixture)
        });
        self.open_reach(id, address, password, false);
    }
    /// Under "No AI" nothing is connected, whoever asks: choosing one again is the person's.
    fn refuses_a_connection(&mut self, id: u64) -> bool {
        let none = self.no_ai();
        if none {
            self.reply(id, Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "noAi"))));
        }
        none
    }
    fn open_reach(&mut self, id: u64, address: Option<String>, password: Option<Zeroizing<String>>, start: bool) {
        if self.refuses_a_connection(id) {
            return;
        }
        let generation = self.open.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.open.line.fetch_add(1, Ordering::SeqCst);
        let optional = password.filter(|p| !p.is_empty());
        let typed = address.is_some();
        self.jobs.spawn(async move {
            let result = caught_or("OpenCode", async {
                if start {
                    tokio::task::spawn_blocking(start_program).await.map_err(|_| Failed::Start)??;
                }
                let http = http().ok_or(Failed::Absent)?;
                let client = match (&address, optional) {
                    (Some(a), Some(password)) => Client { http, base: a.trim_end_matches('/').to_owned(), password, own: None },
                    (Some(_), None) => return Err(Failed::Password),
                    (None, _) => own(http).await.ok_or_else(|| match not_running() {
                        // (Its state says so, with what to do.)
                        OpenCodeHere::Old => Failed::Absent,
                        _ if start => Failed::Start,
                        _ => Failed::Absent,
                    })?,
                };
                let models = models_once_ready(&client).await?;
                Ok((client, models))
            }, || Err(Failed::Absent))
            .await;
            let here = caught_or("OpenCode", async {
                match &result {
                    _ if typed => None,
                    Ok(_) => Some(OpenCodeHere::Running),
                    // (Not `look`: something may be there that isn't it.)
                    Err(Failed::Absent | Failed::Start | Failed::Old) => Some(not_running()),
                    Err(_) => Some(look().await),
                }
            }, || None)
            .await;
            Done::OpenCodeConnected {
                id,
                generation,
                typed,
                here,
                result,
            }
        });
    }
    pub(super) fn open_connected(
        &mut self,
        id: u64,
        generation: u64,
        typed: bool,
        here: Option<OpenCodeHere>,
        result: std::result::Result<(Client, Offered), Failed>,
    ) {
        if generation != self.open.generation.load(Ordering::SeqCst) || self.no_ai() {
            // Connected or disconnected since, or no AI chosen: nothing of this attempt but its
            // answer, which the button waits for.
            let status = self.open_status();
            self.reply(id, Ok(Answer::OpenCode(status)));
            return;
        }
        if let Some(here) = here {
            self.open.here = here;
        }
        self.triage.model_cache.remove(&AiProviderId::OpenCode);
        let mut sorting_off = false;
        match result {
            Ok((client, Offered { models, first })) => {
                sorting_off = !self.open.link.on && self.open_sends_nothing_yet();
                self.open.problem = None;
                let offered = models.iter().map(model_line).collect::<Vec<_>>().join("\n");
                // The model in use, when it is still offered; else one that costs nothing; else none,
                // until the person picks one.
                let kept = self
                    .open
                    .link
                    .model
                    .as_deref()
                    .and_then(parse_model)
                    .filter(|m| {
                        models
                            .iter()
                            .any(|o| o.provider == m.provider && o.id == m.id)
                    });
                let model = kept.or(first);
                // Another server than the one kept until now: that one's password goes.
                let host = |a: &str| reqwest::Url::parse(a).ok().and_then(|u| u.host_str().map(str::to_owned));
                if let Some(old) = self.open.link.address.as_deref().and_then(host).filter(|old| !typed || host(&client.base).as_ref() != Some(old)) {
                    forget_password(&self.dir, &old, self.fixture);
                }
                self.open.link = Link {
                    on: true,
                    address: if typed {
                        Some(client.base.clone())
                    } else {
                        None
                    },
                    model: model.as_ref().map(model_line),
                    models: offered,
                    until_ms: self.open.link.until_ms.filter(|t| *t > submission::now()),
                    at_ms: Some(submission::now()),
                };
                if let Err(e) = self.store.save_opencode(&self.open.link) {
                    crate::log::note("OpenCode's connection not kept", e);
                }
                if typed {
                    let host = reqwest::Url::parse(&client.base)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .unwrap_or_default();
                    keep_password(&self.dir, &host, &client.password, self.fixture);
                }
                self.open.retry_at = Instant::now();
                self.open.backoff = BACKOFF_FROM;
                self.open.silent = false;
                self.open.client = Some(client);
                self.open.immediate = true;
            }
            Err(Failed::Absent) if !typed => {
                // This Mac's OpenCode isn't running (`here` says so). One that was connected stays
                // so, for when it runs again.
                self.open.problem = None;
                self.open.client = None;
            }
            Err(why @ (Failed::Start | Failed::Old | Failed::NoModels)) if !typed && self.open.link.on => {
                self.open.problem = Some(problem_of(&why));
                self.open.client = None;
            }
            Err(why) => {
                self.open.problem = Some(problem_of(&why));
                self.open.link.on = false;
                self.open.client = None;
                let _kept = self.store.save_opencode(&self.open.link);
            }
        }
        let status = OpenCode { sorting_off, ..self.open_status() };
        self.reply(id, Ok(Answer::OpenCode(status)));
    }
    /// Choosing or connecting OpenCode sends it no mail by itself: sorting new mail with it waits
    /// for its own switch (Settings, "Let the AI sort new mail").
    /// "No AI" and a connection are both kept, as an earlier version leaves them when OpenCode is
    /// connected in it: it goes, before anything uses it.
    pub(super) fn open_keeps_to_no_ai(&mut self) {
        if self.open.link.on && self.store.ai_config().is_ok_and(|c| c.off) {
            crate::log::ok_or_note("OpenCode not disconnected", self.open_ends_with_no_ai());
        }
    }
    /// Whether it was on.
    fn open_sends_nothing_yet(&mut self) -> bool {
        let off = AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() };
        if self.store.ai_config().is_ok_and(|c| c.provider == AiProviderId::OpenCode && c.auto_triage)
            && crate::log::ok_or_note("sorting by itself not turned off", self.store.patch_ai_config(&off, submission::now())).is_some()
        {
            self.emit_triage_progress(true, None);
            return true;
        }
        false
    }
    /// Whether mail may go to OpenCode without being asked for one by one: it is the chosen
    /// provider, and the person turned sorting new mail on.
    pub(super) fn open_by_itself(&self) -> bool {
        self.open.link.on && self.store.ai_config().is_ok_and(|c| c.provider == AiProviderId::OpenCode && c.auto_triage)
    }
    /// The model the person picked for questions and drafts, for what is asked of OpenCode directly;
    /// beside another provider the one they picked while OpenCode was it. None until they did: its own
    /// default may cost, and is never used in its place.
    pub(super) fn open_writes_with(&self) -> Option<String> {
        writer(&self.store.ai_config().ok()?)
    }
    /// Connected, and this computer's own server running (a typed one is taken to be there). Read from
    /// this computer alone; nothing is called for it.
    fn open_is_here(&self) -> bool {
        self.open.link.on && (self.open.link.address.is_some() || candidates().next().is_some())
    }
    /// Whether it can be asked to write now: a model is picked for that.
    pub(super) fn open_writes(&self) -> bool {
        self.open_is_here() && self.open_writes_with().is_some()
    }
    /// Whether it can sort now, with whichever kind of model.
    pub(super) fn open_sorts(&self) -> bool {
        self.open_is_here() && self.store.ai_config().is_ok_and(|c| !c.triage_model.is_empty())
    }
    /// It sorts with a model that only answers set questions, about mail as it comes in.
    pub(super) fn open_reads_arrivals_only(&self, cfg: &inbox_store::triage::StoredAiConfig) -> bool {
        cfg.provider == AiProviderId::OpenCode && self.decides(&cfg.triage_model).is_some()
    }
    /// The provider to ask, whichever it is: as `provider::resolve_target`, and OpenCode through
    /// the connection made here. None for OpenCode while it isn't connected, no model is chosen, or
    /// the model only answers set questions (`open_turn` sorts with those).
    pub(super) fn ai_target(
        &mut self,
        cfg: &inbox_store::triage::StoredAiConfig,
        provider: Option<AiProviderId>,
        for_chat: bool,
        prompts: bool,
    ) -> std::result::Result<Option<crate::ai::provider::ProviderTarget>, crate::ai::provider::ProviderError> {
        if provider.unwrap_or(cfg.provider) != AiProviderId::OpenCode {
            return crate::ai::provider::resolve_target(&self.dir, self.fixture, cfg, provider, for_chat, prompts);
        }
        let kept = cfg.provider_models.get(AiProviderId::OpenCode.slug());
        let model = match (cfg.provider == AiProviderId::OpenCode, for_chat) {
            (true, true) => cfg.chat_model.clone(),
            (true, false) => cfg.triage_model.clone(),
            (false, true) => kept.map(|m| m.chat_model.clone()).unwrap_or_default(),
            (false, false) => kept.map(|m| m.triage_model.clone()).unwrap_or_default(),
        };
        if model.is_empty() || !self.open.link.on || self.decides(&model).is_some() || !self.ensure_client() {
            return Ok(None);
        }
        Ok(self.open.client.as_ref().map(|c| crate::ai::provider::ProviderTarget {
            provider: AiProviderId::OpenCode,
            model,
            base_url: c.base.clone(),
            api_key: Some(c.password.clone()),
            reasoning: Default::default(),
            own_process: c.own,
        }))
    }
    /// Why OpenCode can't sort mail again that is here already, when it is the provider: a model
    /// that only answers set questions reads new mail as it arrives, and nothing else. Then the
    /// mail stays as it is sorted, rather than being sorted by the rules on this computer without
    /// a word. The reason names the sentence the app says.
    pub(super) fn open_cannot_sort_again(&mut self, cfg: &inbox_store::triage::StoredAiConfig) -> Option<&'static str> {
        // (With no AI chosen the rules here sort, whoever was the provider.)
        if cfg.off || cfg.provider != AiProviderId::OpenCode {
            None
        } else if !self.open.link.on {
            Some("openCodeSortOff")
        } else if cfg.triage_model.is_empty() {
            Some("openCodeSortNone")
        } else if self.decides(&cfg.triage_model).is_some() {
            Some("openCodeSortsArrivals")
        } else if !self.ensure_client() {
            Some("openCodeSortAway")
        } else {
            None
        }
    }
    /// The decision model a chosen name ("provider/id") stands for, when it is one.
    fn decides(&self, chosen: &str) -> Option<OpenCodeModel> {
        self.open.models().into_iter().find(|m| chosen.split_once('/') == Some((m.provider.as_str(), m.id.as_str())))
    }
    /// Whether a model that only answers set questions takes the place of one that writes.
    pub(super) fn open_only_sorts_now(&self, before: &str, now: &str) -> bool {
        !before.is_empty() && self.decides(before).is_none() && self.decides(now).is_some()
    }
    /// Mail that came between connecting and this isn't new: only what arrives from here on is read.
    pub(super) fn open_from_now(&mut self) {
        if self.open.link.on {
            self.open.link.at_ms = Some(submission::now());
            crate::log::ok_or_note("OpenCode's start not kept", self.store.save_opencode(&self.open.link));
        }
    }
    /// The settings changed: a decision model chosen for sorting is the one mail is read with, and
    /// sorting turned on starts with the next look.
    pub(super) fn open_configured(&mut self, cfg: &inbox_store::triage::StoredAiConfig) {
        // Sorting turned off, an account's AI, another model or provider: what still waits doesn't go.
        self.open.line.fetch_add(1, Ordering::SeqCst);
        if cfg.provider != AiProviderId::OpenCode {
            return;
        }
        if let Some(model) = self.decides(&cfg.triage_model).map(|m| model_line(&m))
            && self.open.link.model.as_ref() != Some(&model)
        {
            self.open.link.model = Some(model);
            crate::log::ok_or_note("OpenCode's model not kept", self.store.save_opencode(&self.open.link));
        }
        self.open.immediate |= cfg.auto_triage && self.open.link.on;
    }
    /// The first models for OpenCode, where none was chosen yet: those its list recommends, which
    /// cost nothing. One that costs, or whose price isn't known, is the person's to pick.
    pub(super) fn open_first_models(&mut self, models: &[AiModelInfo]) {
        let Ok(cfg) = self.store.ai_config() else { return };
        if cfg.provider != AiProviderId::OpenCode {
            return;
        }
        let first = |chosen: &str, chat: bool| {
            let wanted = models.iter().find(|m| if chat { m.recommended_chat } else { m.recommended_triage });
            chosen.is_empty().then(|| wanted.map(|m| m.id.clone())).flatten()
        };
        let patch = AiConfigPatch {
            triage_model: first(&cfg.triage_model, false),
            chat_model: first(&cfg.chat_model, true),
            ..AiConfigPatch::default()
        };
        if patch.triage_model.is_some() || patch.chat_model.is_some() {
            crate::log::ok_or_note("OpenCode's first models not kept", self.store.patch_ai_config(&patch, submission::now()));
        }
    }

    /// Stop at once: no call is made from now on, and every verdict kept here goes, so today's
    /// rules are back the next time the list is read.
    /// "No AI": disconnected as by `open_disconnect`, but the address and password of a server on another
    /// computer stay, as the other providers' keys do, for when it is chosen again.
    pub(super) fn open_ends_with_no_ai(&mut self) -> Result<()> {
        self.open.line.fetch_add(1, Ordering::SeqCst);
        self.open.generation.fetch_add(1, Ordering::SeqCst);
        self.open.client = None;
        self.open.problem = None;
        self.open.link = Link { address: self.open.link.address.take(), ..Link::default() };
        self.triage.model_cache.remove(&AiProviderId::OpenCode);
        self.store.save_opencode(&self.open.link)?;
        self.store.forget_verdicts()?;
        self.changed(vec![], vec![], false, true, false, false)
    }
    pub(super) fn open_disconnect(&mut self) -> Result<Answer> {
        self.open.line.fetch_add(1, Ordering::SeqCst);
        self.open.generation.fetch_add(1, Ordering::SeqCst);
        self.stop_chats_at(|provider, _| provider == AiProviderId::OpenCode);
        self.open.client = None;
        if let Some(address) = self.open.link.address.clone() {
            let host = reqwest::Url::parse(&address)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            forget_password(&self.dir, &host, self.fixture);
        }
        self.open.link = Link::default();
        self.triage.model_cache.remove(&AiProviderId::OpenCode);
        self.open.problem = None;
        self.store.save_opencode(&self.open.link)?;
        self.store.forget_verdicts()?;
        self.changed(vec![], vec![], false, true, false, false)?;
        Ok(Answer::OpenCode(self.open_status()))
    }
    /// The model new mail is sorted with (one the server offered).
    pub(super) fn open_model(&mut self, provider: &str, id: &str) -> Result<Answer> {
        if !self.open.link.on {
            return Err(Fault::Stale);
        }
        let Some(model) = self
            .open
            .models()
            .into_iter()
            .find(|m| m.provider == provider && m.id == id)
        else {
            return Err(Fault::Invalid);
        };
        self.open.link.model = Some(model_line(&model));
        self.store.save_opencode(&self.open.link)?;
        let chosen = AiConfigPatch { triage_model: Some(format!("{provider}/{id}")), ..AiConfigPatch::default() };
        let before = self.store.ai_config()?;
        if before.provider == AiProviderId::OpenCode {
            let saved = self.store.patch_ai_config(&chosen, submission::now())?;
            if saved.auto_triage && self.open_only_sorts_now(&before.triage_model, &saved.triage_model) {
                self.open_from_now();
            }
        }
        Ok(Answer::OpenCode(self.open_status()))
    }
    /// When to look for new mail to read again (Open::due).
    pub(super) fn open_due(&self) -> Option<Instant> {
        self.open
            .due(self.auto, self.path, Instant::now(), submission::now())
    }
    /// Whether a message's text is being read ahead for this account now (the only fetch it
    /// could be classified from).
    pub(super) fn reading_ahead(&self, a: &str) -> bool {
        self.hydrating.keys().any(|(k, _)| k.account == a)
            || self.thread_bodies.keys().any(|k| k.account == a)
    }

    /// Read new mail still to read, newest first, four at a time at most. `arrival`: the page just
    /// brought it and its list waits up to `budget` for an answer, so what comes in time is filed
    /// before it first shows; anything read later is held and never moves a row on screen.
    pub(super) async fn open_turn(&mut self, budget: Option<Duration>, arrival: bool) {
        #[cfg(test)]
        tests::count_turn(&self.dir);
        if !self.open.can_run(self.auto, self.path) {
            return;
        }
        let now = submission::now();
        // Read after what is being read now.
        self.open.immediate = self.open.reading;
        if self.open.reading {
            return;
        }
        // Only what the person turned on: sorting new mail, with OpenCode, by a model of this kind.
        let Ok(cfg) = self.store.ai_config() else { return };
        let writes = !cfg.triage_model.is_empty() && self.decides(&cfg.triage_model).is_none();
        if !cfg.auto_triage || cfg.provider != AiProviderId::OpenCode || writes {
            return;
        }
        if self.open.link.until_ms.is_some_and(|t| t > now) || Instant::now() < self.open.retry_at {
            return;
        }
        let Some(model) = self.open.model() else { return };
        if arrival && self.open.silent {
            // Read by a job of its own, at once.
            self.open.immediate = true;
            return;
        }
        let since = self.open.link.at_ms.unwrap_or(now);
        // New mail's text may be on its way (the app's own read-ahead): the list waits for it,
        // and the answer, within the budget. Text never fetched for this: only what is cached.
        let deadline = budget.map(|b| Instant::now() + b);
        let answer_by = Instant::now() + budget.unwrap_or(ON_ARRIVAL);
        let mut letters;
        loop {
            // (Mail of an account the AI is off for is never read, and mustn't fill the turn.)
            let off = &cfg.disabled_accounts;
            let mut found = match self.store.to_verdict(since, if off.is_empty() { BATCH } else { BATCH * 25 }) {
                Ok(v) => v,
                Err(e) => {
                    crate::log::note("OpenCode: new mail not read", e);
                    return;
                }
            };
            // Only where this Mac fetches the account (its own server or alone): a follower
            // reads none of its new mail; the lead's verdicts arrive in the feed.
            found.retain(|l| {
                !self
                    .open
                    .asked
                    .contains(&(l.account.clone(), l.entry.clone()))
                    && self.fetches(&l.account)
                    && !off.contains(&l.account)
            });
            found.truncate(BATCH);
            letters = found;
            if !letters.is_empty() || !arrival || deadline.is_none_or(|d| Instant::now() >= d) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if letters.is_empty() {
            return;
        }
        if !self.ensure_client() {
            self.open.back_off();
            return;
        }
        let Some(client) = self.open.client.clone() else { return };
        let asked = letters.len();
        crate::log::note(
            "OpenCode: reading new mail",
            format!("{asked} message(s) with {}", model.id),
        );
        if arrival {
            // The page waits here, on the engine's own thread, for the text and the answer together
            // at most `ON_ARRIVAL`: what isn't answered by then a job reads next, and the next page
            // doesn't wait until it has.
            let mut results = vec![];
            let line = Line::new(&self.open.line);
            let _in_time = tokio::time::timeout_at(answer_by.into(), read_all(&client, &model, letters, line, &mut results)).await;
            self.open.silent = results.is_empty();
            self.open.immediate |= results.len() < asked;
            self.open_filed(results, asked, true);
            return;
        }
        self.open.reading = true;
        let generation = self.open.generation.load(Ordering::SeqCst);
        let line = Line::new(&self.open.line);
        self.jobs.spawn(async move {
            let mut results = vec![];
            read_all(&client, &model, letters, line, &mut results).await;
            Done::OpenCodeRead { generation, asked, results }
        });
    }
    /// What a job read (`open_turn`), unless OpenCode was connected again or let go meanwhile.
    pub(super) fn open_read(&mut self, generation: u64, asked: usize, results: Vec<Read>) {
        self.open.reading = false;
        if generation == self.open.generation.load(Ordering::SeqCst) {
            self.open_filed(results, asked, false);
        }
    }
    fn open_filed(&mut self, results: Vec<Read>, asked: usize, arrival: bool) {
        let now = submission::now();
        let mut failed = false;
        for (a, entry, outcome) in results {
            // It is there, or not; when nothing was asked, or nothing came in time, neither.
            match &outcome {
                Err(Refused::Away) => self.open.silent = true,
                Err(Refused::Password) => {}
                Ok(_) | Err(Refused::NoAnswer | Refused::Until(_)) => {
                    self.open.silent = false;
                    self.open.answered();
                }
            }
            match outcome {
                // Filed now when the page waited for it; held otherwise, so no row moves.
                Ok(v) => {
                    crate::log::ok_or_note(
                        "OpenCode's verdict not kept",
                        self.store.keep_verdict(&a, &entry, &v, arrival),
                    );
                }
                Err(Refused::NoAnswer) => {
                    self.open.asked.insert((a, entry));
                }
                Err(Refused::Until(until)) => {
                    let until = until.max(now + 1000);
                    self.open.link.until_ms = Some(until);
                    if let Err(e) = self.store.save_opencode(&self.open.link) {
                        crate::log::note("OpenCode's limit not kept", e);
                    }
                    self.open.retry_at =
                        Instant::now() + Duration::from_millis((until - now) as u64);
                }
                Err(Refused::Password) if self.open.link.address.is_some() => {
                    // A typed server refused its password: sorting stops, and Settings says why
                    // and offers Connect again (no new word).
                    self.open.link.on = false;
                    self.open.problem = Some(OpenCodeProblem::Password);
                    self.open.client = None;
                    if let Err(e) = self.store.save_opencode(&self.open.link) {
                        crate::log::note("OpenCode's refusal not kept", e);
                    }
                    failed = true;
                }
                Err(Refused::Password | Refused::Away) => {
                    // This Mac's own (or nowhere to be): its registration may be new, so it is
                    // read again at the next turn.
                    self.open.client = None;
                    failed = true;
                }
            }
        }
        // (Once for what was asked together, not for each mail of it.)
        if failed {
            self.open.back_off();
        }
        // More to read than one turn asked: the next comes now.
        self.open.immediate |= asked == BATCH;
        // New mail's own change follows and names its conversations; later, anything held and
        // now off screen is filed (and nothing the person is looking at moves).
        if !arrival {
            crate::log::ok_or_note("change not announced", self.open_apply());
        }
    }
    /// File the held verdicts whose conversations the person can't be looking at (outside every
    /// visible scope). Called after a turn read late mail, and whenever the visible scope changes.
    pub(super) fn open_apply(&mut self) -> Result<()> {
        let visible: Vec<(String, String)> = self
            .scopes
            .iter()
            .map(|(a, scope)| (a.clone(), scope.clone()))
            .collect();
        let applied = self.store.apply_held(&visible)?;
        if applied.is_empty() {
            return Ok(());
        }
        let accounts: Vec<String> = applied
            .into_iter()
            .map(|(a, _)| a)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.changed(accounts, vec![], false, true, false, false)
    }
    /// The client to call through: this Mac's own server, when its registered process runs, or a typed
    /// one with its password from the credential store. Read from this computer alone, so it waits
    /// for nothing; who answers there is asked where it is sent to (`Client::answers`). All that is
    /// sent to OpenCode comes through here, so this is also where "No AI" stops it.
    pub(super) fn ensure_client(&mut self) -> bool {
        if self.no_ai() {
            return false;
        }
        let (base, password, own) = match self.open.link.address.clone() {
            Some(_) if self.open.client.is_some() => return true,
            Some(address) => {
                let host = reqwest::Url::parse(&address)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned))
                    .unwrap_or_default();
                match read_password(&self.dir, &host, self.fixture) {
                    Some(password) => (address, password, None),
                    None => return false,
                }
            }
            None => {
                // Read again each time: it may have ended since, or started again with another
                // address and password.
                let Some((r, pid)) = candidates().next() else {
                    self.open.client = None;
                    self.open.here = not_running();
                    return false;
                };
                if self.open.client.as_ref().is_some_and(|c| c.own == Some(pid) && c.base == r.url && *c.password == *r.password) {
                    return true;
                }
                (r.url, r.password, Some(pid))
            }
        };
        let Some(http) = http() else { return false };
        self.open.client = Some(Client { http, base, password, own });
        true
    }
}

/// A question the person asked (know.rs), written by the server's model: the connection to write
/// with, while OpenCode is connected here.
impl Worker {
    pub(super) fn open_writer(&mut self) -> Option<Client> {
        if !self.open.link.on || self.path == NetworkPath::Offline {
            return None;
        }
        if self.open_writes_with().is_none() || !self.ensure_client() {
            return None;
        }
        self.open.client.clone()
    }
}
/// How long a written answer may take: the server's default model, not a decision's 150 ms.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
#[derive(serde::Serialize)]
struct Write<'a> {
    prompt: &'a str,
    model: ModelRef<'a>,
}
/// A chosen model ("provider/id") as the server takes it. Always named: without one the server
/// takes its own default.
pub(super) fn model_ref(chosen: &str) -> Option<ModelRef<'_>> {
    chosen.split_once('/').map(|(provider, id)| ModelRef { id, provider })
}
#[derive(serde::Deserialize)]
struct Written {
    data: WrittenText,
}
#[derive(serde::Deserialize)]
struct WrittenText {
    text: String,
}
/// One stateless generation (generate/text) with the chosen model. None for anything but an answer: the server away, a refusal, a fault, or an unknown shape.
pub(super) async fn write_text(c: &Client, prompt: &str, model: &str) -> Option<String> {
    if !c.answers().await {
        return None;
    }
    let bytes = serde_json::to_vec(&Write { prompt, model: model_ref(model)? }).ok()?;
    let r = c
        .http
        .post(format!("{}/api/experimental/generate/text", c.base))
        .basic_auth("opencode", Some(c.password.as_str()))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .timeout(WRITE_TIMEOUT)
        .body(bytes)
        .send()
        .await
        .ok()?;
    if !r.status().is_success() {
        return None;
    }
    let body = body(r).await?;
    serde_json::from_slice::<Written>(&body).ok().map(|w| w.data.text)
}
/// A rule reading uses the connected client's deadline and response cap, without changing
/// the mail classifier's backoff or quota state.
pub(super) async fn decision_rows(c: &Client, ask: &serde_json::Value) -> Option<Vec<serde_json::Value>> {
    if !c.answers().await {
        return None;
    }
    let response = c.http.post(format!("{}/api/experimental/generate/decisions", c.base))
        .basic_auth("opencode", Some(c.password.as_str()))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(ask).ok()?).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut reply: serde_json::Value = serde_json::from_slice(&body(response).await?).ok()?;
    match reply.pointer_mut("/data/answers")?.take() {
        serde_json::Value::Array(rows) => Some(rows),
        _ => None,
    }
}
impl Worker {
    /// The connected OpenCode server's address and password, for its agent (worker/unsub_agent.rs):
    /// None while OpenCode isn't connected, or this Mac's own server can't be found.
    pub(super) fn open_agent(&mut self) -> Option<Client> {
        if !self.open.link.on || !self.ensure_client() {
            return None;
        }
        self.open.client.clone()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::{Engine, Event, Options};
    use std::sync::Mutex;

    /// Turns each test engine's loop took, by profile folder.
    static TURNS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());
    pub(super) fn count_turn(dir: &Path) {
        let mut turns = TURNS.lock().unwrap_or_else(|p| p.into_inner());
        *turns.entry(dir.to_path_buf()).or_default() += 1;
    }
    fn turns(dir: &Path) -> usize {
        let turns = TURNS.lock().unwrap_or_else(|p| p.into_inner());
        turns.get(dir).copied().unwrap_or(0)
    }

    const NOW_MS: i64 = 1_800_000_000_000;
    /// A connection with nothing to wait for, and a turn wished for or not.
    fn connected(immediate: bool, now: Instant) -> Open {
        Open {
            link: Link {
                on: true,
                ..Link::default()
            },
            client: None,
            here: OpenCodeHere::Unknown,
            problem: None,
            retry_at: now,
            backoff: BACKOFF_FROM,
            asked: BTreeSet::new(),
            generation: Arc::new(AtomicU64::new(0)),
            immediate,
            reading: false,
            silent: false,
            line: Arc::default(),
        }
    }

    #[test]
    fn a_wish_made_offline_waits_for_the_network() {
        let now = Instant::now();
        let mut open = connected(true, now);
        // Before, this was "now" at every look, and the turn then did nothing.
        assert_eq!(open.due(true, NetworkPath::Offline, now, NOW_MS), None);
        assert!(open.immediate, "the wish is kept");
        for path in [
            NetworkPath::Unknown,
            NetworkPath::Metered,
            NetworkPath::Constrained,
            NetworkPath::Unmetered,
        ] {
            assert_eq!(open.due(true, path, now, NOW_MS), Some(now));
        }
        // The turn takes the wish, so "now" is said once: then the poll.
        open.immediate = false;
        let poll = Some(now + POLL);
        assert_eq!(open.due(true, NetworkPath::Unmetered, now, NOW_MS), poll);
        assert_eq!(open.due(true, NetworkPath::Offline, now, NOW_MS), None);
    }

    #[test]
    fn a_wish_without_automatic_sync_has_no_due_time() {
        let now = Instant::now();
        let mut open = connected(true, now);
        assert_eq!(open.due(false, NetworkPath::Unmetered, now, NOW_MS), None);
        assert_eq!(open.due(false, NetworkPath::Offline, now, NOW_MS), None);
        assert_eq!(
            open.due(true, NetworkPath::Unmetered, now, NOW_MS),
            Some(now)
        );
        open.link.on = false;
        assert_eq!(open.due(true, NetworkPath::Unmetered, now, NOW_MS), None);
    }

    #[test]
    fn the_pauses_are_as_they_were() {
        let now = Instant::now();
        let online = NetworkPath::Unmetered;
        for wish in [false, true] {
            // The free tier's end comes before everything else, a wish too.
            let mut open = connected(wish, now);
            open.link.until_ms = Some(NOW_MS + 30_000);
            let end = Some(now + Duration::from_secs(30));
            assert_eq!(open.due(true, online, now, NOW_MS), end);
            // Once it has passed: a wish now, the poll otherwise.
            let next = if wish { now } else { now + POLL };
            assert_eq!(open.due(true, online, now, NOW_MS + 30_000), Some(next));
        }
        // A backoff longer than the poll is kept; a shorter one waits for the poll.
        let mut open = connected(false, now);
        open.retry_at = now + BACKOFF_MAX;
        assert_eq!(open.due(true, online, now, NOW_MS), Some(now + BACKOFF_MAX));
        open.retry_at = now + BACKOFF_FROM;
        assert_eq!(open.due(true, online, now, NOW_MS), Some(now + POLL));
    }

    struct Profile(PathBuf);
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    /// OpenCode turns a real engine takes in its first second, on a made-up profile without
    /// accounts that was connected last run (so a turn is wished for at the start). Its server has
    /// no kept password, so nothing is ever called.
    fn turns_in_a_second(name: &str, auto: bool, path: NetworkPath) -> usize {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let profile = Profile(std::env::temp_dir().join(format!(
            "inbox-engine-opencode-{name}-{}-{stamp}",
            std::process::id()
        )));
        {
            let store = Store::create(&profile.0, None, true).expect("create");
            store.init_credentials().expect("credentials");
            store.init_google().expect("google");
            store.init_outbox().expect("outbox");
            store.init_submissions().expect("submissions");
            store.init_attachments().expect("attachments");
            store.init_search().expect("search");
            store
                .save_opencode(&Link {
                    on: true,
                    address: Some("http://127.0.0.1:9".into()),
                    at_ms: Some(submission::now()),
                    ..Link::default()
                })
                .expect("save the connection");
        }
        let mut options = Options::new(profile.0.clone());
        options.fixture = true;
        options.demo = false;
        options.prefetch = false;
        options.automatic_sync = auto;
        options.network_path = path;
        let mut engine = Engine::start(options, || {}).expect("start");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < deadline, "engine startup timed out");
            match engine.try_event() {
                Some(Event::Ready) => break,
                Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        std::thread::sleep(Duration::from_secs(1));
        let count = turns(&profile.0);
        println!("{name}: {count} OpenCode turns in a second");
        drop(engine);
        count
    }

    #[test]
    fn an_offline_engine_with_a_wish_rests() {
        assert_eq!(turns_in_a_second("offline", true, NetworkPath::Offline), 0);
    }

    #[test]
    fn an_engine_without_automatic_sync_rests() {
        assert_eq!(turns_in_a_second("no-auto", false, NetworkPath::Unknown), 0);
    }

    #[test]
    fn an_online_engine_takes_the_wished_turn_once() {
        assert_eq!(turns_in_a_second("online", true, NetworkPath::Unmetered), 1);
    }
}
