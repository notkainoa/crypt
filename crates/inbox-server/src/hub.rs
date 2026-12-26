//! The engine and its clients: one engine, any number of connections.
//!
//! One OS thread ("inbox-hub") owns the engine: `Engine::try_event` takes `&mut self`, and every
//! client's commands pass through this one place, which maps the engine's request ids to each
//! connection's own. Broadcasts are serialised once for every client; replies, progress and
//! authorisations go to the connection that asked.

use inbox_api::mesh::MeshView;
use inbox_api::wire::{ClientMessage, ServerMessage, PROTOCOL, misaddressed};
use inbox_api::{
    Answer, CheckProgress, Command, DraftChange, Fault, MAX_REQUESTS, OutgoingChange, RepairProgress, SignInProgress, TransferProgress,
};
use inbox_engine::mesh::MeshHandle;
use inbox_engine::{Asker, Engine, Event, RequestKey};
use ring::rand::{SecureRandom as _, SystemRandom};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::broadcast;
use tokio::sync::mpsc as tm;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{oneshot, watch};

use crate::guard::Principal;

/// Frames a client's queue holds. Past it its broadcasts are dropped, and counted.
const QUEUE: usize = 4096;
/// How long a reply may wait for room in the client's queue before the connection is closed.
const REPLY_WAIT: Duration = Duration::from_secs(60);
/// How long one held file may be downloaded for, from when it was offered.
const FILE_LIVE: Duration = Duration::from_secs(300);
/// The largest file offered for a download.
const FILE_LIMIT: u64 = 64 * 1024 * 1024;
/// All the files offered, together.
const FILES_LIMIT: u64 = 256 * 1024 * 1024;
/// Engine slots one connection may hold while another connection has commands waiting.
const CONNECTION_SLOTS: usize = 8;
/// Engine slots all the clients on other devices may hold together: the rest are kept for this
/// computer's, whatever the others ask.
const REMOTE_SLOTS: usize = MAX_REQUESTS - 4;
/// One-shot commands waiting for a slot, this computer's and the other devices' apart: one more is
/// refused (Full), as a connection's are, so what waits stays bounded.
const DIRECT_WAITING: usize = MAX_REQUESTS;
/// What the other devices' waiting commands may weigh, as they were sent: all together, and each
/// device's. One more is refused (Full).
const WAITING_BYTES: usize = 64 * 1024 * 1024;
const DEVICE_BYTES: usize = 32 * 1024 * 1024;

/// Who a client's commands are from.
#[derive(Clone)]
pub struct Asking {
    pub who: Principal,
    /// Whether it may still ask: called as each command begins, which may be long after it came.
    pub may: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Asking {
    fn local(&self) -> bool {
        self.who.is_local()
    }
}

/// What became of a command given to a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submitted {
    Queued,
    /// Refused: too much of its device's waits already.
    Full,
    /// The connection is gone.
    Gone,
}

/// The bytes of the other devices' commands that wait, by whose they are.
#[derive(Default)]
struct Room(Mutex<HashMap<Principal, usize>>);

impl Room {
    /// Room for this many bytes; None when there is not enough. This computer's own take none.
    fn take(self: &Arc<Room>, who: &Principal, bytes: usize) -> Option<Weight> {
        let bytes = if who.is_local() { 0 } else { bytes };
        if bytes > 0 {
            let mut waiting = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let all: usize = waiting.values().sum();
            let own = waiting.get(who).copied().unwrap_or(0);
            if all + bytes > WAITING_BYTES || own + bytes > DEVICE_BYTES {
                return None;
            }
            waiting.insert(who.clone(), own + bytes);
        }
        Some(Weight { room: self.clone(), who: who.clone(), bytes })
    }
}

/// One waiting command's bytes, given back when it begins or is dropped.
struct Weight {
    room: Arc<Room>,
    who: Principal,
    bytes: usize,
}

impl Drop for Weight {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let mut waiting = self.room.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(own) = waiting.get_mut(&self.who) {
            *own = own.saturating_sub(self.bytes);
            if *own == 0 {
                waiting.remove(&self.who);
            }
        }
    }
}

/// The service's engine and every client attached to it. Cheap to clone: one engine and one hub
/// thread stand behind every copy.
#[derive(Clone)]
pub struct Hub {
    control: mpsc::Sender<Control>,
    handle: Handle,
    files: Arc<Files>,
    accounts: Arc<AtomicUsize>,
    stopped: watch::Receiver<bool>,
    version: Arc<Mutex<Option<String>>>,
    connections: Arc<AtomicU64>,
    failed: Arc<Mutex<Option<Fault>>>,
    room: Arc<Room>,
    servers: Arc<Mutex<Servers>>,
    mesh: MeshHandle,
    tap: Arc<Tap>,
}

/// Where the hub says what a finished command did to mail (inbox_engine::hooks), for the hook
/// worker. Off until a hook wants it, so a profile with no such hook pays nothing; never waited
/// on: a full queue drops the signal, and the app and the engine go on.
#[derive(Default)]
pub struct Tap {
    wanted: AtomicBool,
    to: Mutex<Option<tm::Sender<inbox_engine::hooks::Signal>>>,
}

impl Tap {
    /// Signals queued for the worker at once; past it they are dropped.
    const QUEUE: usize = 512;

    fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }

    fn send(&self, signal: inbox_engine::hooks::Signal) {
        if let Some(to) = self.to.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref() {
            // Dropped when the worker is behind: a hook never holds the hub.
            let _dropped = to.try_send(signal);
        }
    }
}

/// Which server this is, and what it knows of the others; nothing on one that has no id.
#[derive(Default)]
struct Servers {
    id: Option<String>,
    view: Option<MeshView>,
}

impl Servers {
    /// As this client may see it.
    fn seen_by(&self, local: bool) -> Option<MeshView> {
        self.view.clone().map(|view| if local { view } else { view.without_loopback() })
    }
}

impl Hub {
    /// Starts the engine on its own thread.
    pub fn start(options: inbox_engine::Options, handle: Handle) -> Result<Hub, inbox_engine::Fault> {
        let (control, controls) = mpsc::channel();
        let waking = control.clone();
        let engine = Engine::start(options, move || {
            let _ignored = waking.send(Control::Wake);
        })?;
        forward(&handle, engine.subscribe_outgoing(), control.clone(), Control::Outgoing);
        forward(&handle, engine.subscribe_send_checks(), control.clone(), Control::Check);
        forward(&handle, engine.subscribe_transfers(), control.clone(), Control::Transfer);
        forward(&handle, engine.subscribe_sign_in(), control.clone(), Control::SignIn);
        forward(&handle, engine.subscribe_drafts(), control.clone(), Control::Draft);
        forward(&handle, engine.subscribe_repair(), control.clone(), Control::Repair);
        let mesh = engine.mesh();
        let servers = Arc::new(Mutex::new(Servers::default()));
        let files = Arc::new(Files::new());
        let accounts = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(Mutex::new(None));
        let (halting, stopped) = watch::channel(false);
        let hub = Hub {
            control,
            handle,
            files: files.clone(),
            accounts: accounts.clone(),
            stopped,
            version: Arc::new(Mutex::new(None)),
            connections: Arc::new(AtomicU64::new(0)),
            failed: failed.clone(),
            room: Arc::default(),
            servers: servers.clone(),
            mesh,
            tap: Arc::default(),
        };
        let tap = hub.tap.clone();
        let spawned = std::thread::Builder::new()
            .name("inbox-hub".into())
            .spawn(move || run(engine, controls, files, accounts, failed, halting, servers, tap));
        match spawned {
            Ok(_join) => Ok(hub),
            Err(_) => Err(Fault::Closed),
        }
    }

    /// The build's version, as hello says it. The service passes its own; until then this
    /// crate's stands in.
    pub fn set_version(&self, version: String) {
        *self.version.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(version);
    }

    /// What finished commands did to mail, from now on: the hook worker's end of the tap. A second
    /// call replaces the first's.
    pub fn signals(&self) -> tm::Receiver<inbox_engine::hooks::Signal> {
        let (to, from) = tm::channel(Tap::QUEUE);
        *self.tap.to.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(to);
        from
    }

    /// Whether any hook waits for what commands do; while none does, the hub looks at none.
    pub fn want_signals(&self, wanted: bool) {
        self.tap.wanted.store(wanted, Ordering::Relaxed);
    }

    /// The engine's side of the other servers.
    pub fn engine_mesh(&self) -> MeshHandle {
        self.mesh.clone()
    }

    /// This server's id, as hello says it and `at` is held to.
    pub fn set_server(&self, id: Option<String>) {
        self.servers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).id = id;
    }

    /// What the servers are now: Command::Mesh's answer, and a frame to each connection that asked
    /// it. At most once a second: the caller holds to that.
    pub fn publish_mesh(&self, view: MeshView) {
        self.servers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).view = Some(view);
        let _stopped = self.control.send(Control::Mesh);
    }

    /// Why a command isn't this server's as it was addressed, for one the hub itself never sees.
    pub(crate) fn not_for_here(&self, message: &ClientMessage) -> Option<Fault> {
        if message.at.is_none() && message.key.is_none() {
            return None;
        }
        let servers = self.servers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        misaddressed(message.at.as_deref(), message.key.as_deref(), servers.id.as_deref(), &message.command)
    }

    /// A choice the person's devices share changed: every client is told, as of a change to the
    /// accounts, for they read it again with those.
    pub(crate) fn choices_changed(&self) {
        let _stopped = self.control.send(Control::Choices);
    }

    /// The servers as a client here, or on another device, sees them; None before the first
    /// publish_mesh.
    pub fn mesh(&self, local: bool) -> Option<MeshView> {
        self.servers.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).seen_by(local)
    }

    /// A new client: messages for it arrive on the receiver (already serialised JSON text),
    /// beginning with hello then ready (once the engine is).
    pub fn attach(&self, asking: Asking) -> Connection {
        let id = self.connections.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = tm::channel(QUEUE);
        let (sending, receiving) = tm::unbounded_channel();
        let out = Arc::new(Outbox::new(sending));
        let version = self
            .version
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
        let (server, mesh_revision) = {
            let servers = self.servers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            (servers.id.clone(), servers.view.as_ref().map(|view| view.revision))
        };
        let hello = ServerMessage::Hello { protocol: PROTOCOL, version, local: asking.local(), account_count: self.accounts.load(Ordering::Relaxed), server, mesh_revision };
        // Hello goes before the attach is passed on, so the hub's ready cannot overtake it.
        if let Some(text) = json(&hello) {
            out.reply(text);
        }
        let who = asking.who.clone();
        if self.control.send(Control::Attach { id, asking, out: out.clone() }).is_ok() {
            self.handle.spawn(write(receiving, tx, out.state()));
        }
        Connection { id, rx, who, room: self.room.clone(), control: self.control.clone(), closed: AtomicBool::new(false) }
    }

    /// The accounts the last directory answer listed; 0 before one.
    pub fn account_count(&self) -> usize {
        self.accounts.load(Ordering::Relaxed)
    }

    /// One command, one answer (scripts, phones); its message's id says nothing. `bytes`: what it
    /// weighed as it was sent.
    pub async fn command(&self, asking: Asking, message: ClientMessage, bytes: usize) -> Result<inbox_api::Answer, inbox_api::Fault> {
        let weight = self.room.take(&asking.who, bytes).ok_or(Fault::Full)?;
        let (answer, reply) = oneshot::channel();
        if self.control.send(Control::One { asking, message, weight, answer }).is_err() {
            return Err(Fault::Closed);
        }
        reply.await.unwrap_or(Err(Fault::Closed))
    }

    /// Stops the engine (network work ends, the profile lock is released), up to the limit.
    pub async fn stop(&self, limit: Duration) -> bool {
        let (answer, reply) = oneshot::channel();
        if self.control.send(Control::Stop { limit, answer }).is_err() {
            return *self.stopped.borrow();
        }
        reply.await.unwrap_or(false)
    }

    /// Completes when the engine stopped by itself (or couldn't start).
    pub async fn stopped(&self) {
        let mut stopped = self.stopped.clone();
        let _ignored = stopped.wait_for(|halted| *halted).await;
    }

    /// Why the engine couldn't start, when it couldn't.
    pub fn failed(&self) -> Option<Fault> {
        *self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether any client has ever connected.
    pub fn attached(&self) -> bool {
        self.connections.load(Ordering::Relaxed) > 0
    }

    /// Bytes waiting for a one-time download, by unguessable id.
    pub fn files(&self) -> &Files {
        &self.files
    }
}

/// One client of the hub: frames meant for it arrive on `rx`. Dropping detaches it; commands
/// already sent to the engine still finish, and their answers are dropped.
pub struct Connection {
    pub id: u64,
    pub rx: tm::Receiver<Arc<str>>,
    who: Principal,
    room: Arc<Room>,
    control: mpsc::Sender<Control>,
    closed: AtomicBool,
}

impl Connection {
    /// Queues one command, which weighed this many bytes as it was sent.
    pub fn submit(&self, message: ClientMessage, bytes: usize) -> Submitted {
        if self.closed.load(Ordering::Acquire) {
            return Submitted::Gone;
        }
        let Some(weight) = self.room.take(&self.who, bytes) else { return Submitted::Full };
        match self.control.send(Control::Submit { id: self.id, message, weight }) {
            Ok(()) => Submitted::Queued,
            Err(_) => Submitted::Gone,
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        let _ignored = self.control.send(Control::Detach { id: self.id });
    }
}

/// Bytes waiting for a one-time download, by unguessable id (32 hex), for five minutes: 64 MiB
/// each, 256 MiB in all. A file that was offered from a path on this computer is read when the
/// download starts, not before.
pub struct Files {
    state: Mutex<State>,
}

impl Files {
    fn new() -> Files {
        Files { state: Mutex::new(State::default()) }
    }

    /// Offers bytes (or a path to read them from) for one download. None: too large, no room,
    /// or the path cannot be read.
    pub fn put(&self, name: String, mime: String, path_or_bytes: Held) -> Option<String> {
        let size = match &path_or_bytes {
            Held::Bytes(bytes) => bytes.len() as u64,
            Held::Path(path) => std::fs::metadata(path).ok()?.len(),
        };
        if size > FILE_LIMIT {
            return None;
        }
        let id = random_id()?;
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let files = std::mem::take(&mut state.files);
        let mut kept = Vec::with_capacity(files.len());
        let mut total = 0;
        for entry in files {
            if entry.expires > now {
                total += entry.size;
                kept.push(entry);
            }
        }
        state.files = kept;
        state.total = total;
        if state.total.saturating_add(size) > FILES_LIMIT {
            return None;
        }
        state.total += size;
        state.files.push(Entry {
            id: id.clone(),
            name: clean_name(&name),
            mime: clean_mime(&mime),
            held: path_or_bytes,
            size,
            expires: now + FILE_LIVE,
        });
        Some(id)
    }

    /// The file an id names, once: its offer ends with the download. None when it is unknown,
    /// expired, or a path that was offered can no longer be read.
    pub fn take(&self, id: &str) -> Option<File> {
        let now = Instant::now();
        let entry = {
            let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let files = std::mem::take(&mut state.files);
            let mut kept = Vec::with_capacity(files.len());
            let mut total = 0;
            let mut found = None;
            for entry in files {
                if entry.expires <= now {
                    continue;
                }
                if found.is_none() && entry.id == id {
                    found = Some(entry);
                    continue;
                }
                total += entry.size;
                kept.push(entry);
            }
            state.files = kept;
            state.total = total;
            found
        }?;
        let bytes = match entry.held {
            Held::Bytes(bytes) => bytes,
            Held::Path(path) => {
                let bytes = std::fs::read(path).ok()?;
                if bytes.len() as u64 > FILE_LIMIT {
                    return None;
                }
                bytes
            }
        };
        Some(File { name: entry.name, mime: entry.mime, bytes })
    }
}

/// Where a file's bytes will come from: here, or a path read when the download starts.
pub enum Held {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

/// A file handed to one download.
pub struct File {
    /// A name safe for a header: no control characters, no path separators.
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
struct State {
    total: u64,
    files: Vec<Entry>,
}

struct Entry {
    id: String,
    name: String,
    mime: String,
    held: Held,
    size: u64,
    expires: Instant,
}

/// A 32-character id from the system's random source: the download's only key.
fn random_id() -> Option<String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new().fill(&mut bytes).ok()?;
    let mut id = String::with_capacity(32);
    for byte in bytes {
        let _ignored = write!(id, "{byte:02x}");
    }
    Some(id)
}

/// A file's name with control characters and path separators gone; "file" when nothing is left.
fn clean_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() { "file".to_owned() } else { cleaned.to_owned() }
}

/// A media type fit for a header: control characters gone; the generic type when nothing is left.
fn clean_mime(mime: &str) -> String {
    let cleaned: String = mime.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() { "application/octet-stream".to_owned() } else { cleaned.to_owned() }
}

/// What the hub's thread is told, and what the engine's subscriptions forward to it.
#[allow(clippy::large_enum_variant, reason = "moved, not stored")]
enum Control {
    /// The engine has events to drain.
    Wake,
    Attach { id: u64, asking: Asking, out: Arc<Outbox> },
    Detach { id: u64 },
    Submit { id: u64, message: ClientMessage, weight: Weight },
    One { asking: Asking, message: ClientMessage, weight: Weight, answer: oneshot::Sender<Result<Answer, Fault>> },
    Stop { limit: Duration, answer: oneshot::Sender<bool> },
    /// A broadcast receiver of the engine's fell behind: every client should read again.
    Missed(u64),
    Outgoing(OutgoingChange),
    Check(CheckProgress),
    Transfer(TransferProgress),
    SignIn(SignInProgress),
    Draft(DraftChange),
    Repair(RepairProgress),
    /// The servers changed (publish_mesh).
    Mesh,
    /// A choice the person's devices share changed (choices_changed).
    Choices,
}

/// Forwards one of the engine's broadcast subscriptions into the hub's channel. A receiver that
/// fell behind tells every client to read again.
fn forward<T: Clone + Send + 'static>(handle: &Handle, mut events: broadcast::Receiver<T>, control: mpsc::Sender<Control>, wrap: fn(T) -> Control) {
    handle.spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if control.send(wrap(event)).is_err() {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    if control.send(Control::Missed(missed)).is_err() {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
}

/// The hub thread: the engine, every client, and the ids in flight.
struct HubThread {
    engine: Engine,
    clients: BTreeMap<u64, Client>,
    /// Whose turn it is to be offered an engine slot; Direct stands for one-shot commands.
    order: VecDeque<Source>,
    /// The engine's request id, and who asked.
    owners: BTreeMap<u64, Owner>,
    /// One-shots from this computer, and from other devices.
    direct: VecDeque<Waiting>,
    direct_remote: VecDeque<Waiting>,
    files: Arc<Files>,
    accounts: Arc<AtomicUsize>,
    halted: watch::Sender<bool>,
    ready: bool,
    failed: Arc<Mutex<Option<Fault>>>,
    servers: Arc<Mutex<Servers>>,
    repairing: Option<RepairProgress>,
    /// The mail's, as last said.
    revision: u64,
    stopped: bool,
    /// What the engine was last told about foreground windows, and what it should be told.
    engine_foreground: bool,
    foreground_after: Option<bool>,
    /// What each command in flight will have done to mail, by the engine's id, for hooks.
    signals: BTreeMap<u64, inbox_engine::hooks::Signal>,
    tap: Arc<Tap>,
    /// Aplos: each running chat turn's run id, and the connection that sent it: its events go
    /// there alone (ServerMessage::AiChat), until the last.
    chat_runs: BTreeMap<String, u64>,
    /// Aplos: bounded buffer for `Event::AiChat` frames that arrive before the corresponding
    /// `Answer::AiChatStarted` reply registers `chat_runs`, flushed in order upon registration.
    pending_chat_events: BTreeMap<String, (Instant, Vec<inbox_api::AiChatEvent>)>,
    /// Accounts currently in a remote-visible trouble state (`Retry` or `SignInNeeded`), so the
    /// next `Idle` notice is forwarded to remote clients to clear their trouble banner while
    /// routine zero-delta sync chatter (`Syncing { .. }` / `Idle`) is suppressed.
    remote_troubled: BTreeSet<String>,
}

struct Client {
    asking: Asking,
    out: Arc<Outbox>,
    waiting: VecDeque<Waiting>,
    /// The client's request id and the engine's, kept so a later command can name an earlier
    /// one (CloseReaderFor, CancelAttachment, CancelGoogle, KeepSignIn, GoogleRedirect).
    requests: BTreeMap<u64, u64>,
    inflight: usize,
    foreground: bool,
    /// It asked for the servers (Command::Mesh): it hears when they change.
    mesh: bool,
    /// Aplos: it asked for AI pushes (Command::AiSubscribe): it hears Notice::Triage and
    /// ServerMessage::TriageProgress. Never sent to a connection that didn't ask, so an older
    /// client never meets a frame it can't read.
    ai_events: bool,
}

struct Waiting {
    target: Target,
    command: Command,
    key: Option<String>,
    /// Given back as it begins.
    weight: Weight,
}

enum Target {
    Conn { id: u64, client: u64 },
    One { answer: oneshot::Sender<Result<Answer, Fault>>, asking: Asking },
}

enum Owner {
    Conn { conn: u64, client: u64, local: bool },
    One { answer: oneshot::Sender<Result<Answer, Fault>>, local: bool },
    /// The hub's own command (a window's foreground); its answer goes nowhere.
    Internal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Conn(u64),
    Direct,
    DirectRemote,
}

#[allow(clippy::too_many_arguments, reason = "the hub thread's own state, handed over once")]
fn run(engine: Engine, controls: mpsc::Receiver<Control>, files: Arc<Files>, accounts: Arc<AtomicUsize>, failed: Arc<Mutex<Option<Fault>>>, halted: watch::Sender<bool>, servers: Arc<Mutex<Servers>>, tap: Arc<Tap>) {
    let mut hub = HubThread {
        engine,
        clients: BTreeMap::new(),
        order: VecDeque::from([Source::Direct, Source::DirectRemote]),
        owners: BTreeMap::new(),
        direct: VecDeque::new(),
        direct_remote: VecDeque::new(),
        files,
        accounts,
        halted,
        ready: false,
        failed,
        servers,
        repairing: None,
        revision: 0,
        stopped: false,
        engine_foreground: false,
        foreground_after: None,
        signals: BTreeMap::new(),
        tap,
        chat_runs: BTreeMap::new(),
        pending_chat_events: BTreeMap::new(),
        remote_troubled: BTreeSet::new(),
    };
    while let Ok(control) = controls.recv() {
        match control {
            Control::Wake => hub.drain(),
            Control::Attach { id, asking, out } => hub.attach(id, asking, out),
            Control::Detach { id } => hub.detach(id),
            Control::Submit { id, message, weight } => hub.submit(id, message, weight),
            Control::One { asking, message, weight, answer } => hub.one(asking, message, weight, answer),
            Control::Stop { limit, answer } => {
                let stopped = hub.stop(limit);
                let _ignored = answer.send(stopped);
            }
            Control::Missed(missed) => hub.broadcast(ServerMessage::RefreshRequired { missed }),
            Control::Outgoing(change) => hub.broadcast(ServerMessage::Outgoing { change }),
            Control::Check(progress) => {
                let request = progress.request;
                hub.progress(request, |client| ServerMessage::Check { progress: CheckProgress { request: client, ..progress } });
            }
            Control::Transfer(progress) => {
                let request = progress.request;
                hub.progress(request, |client| ServerMessage::Transfer { progress: TransferProgress { request: client, ..progress } });
            }
            Control::SignIn(progress) => {
                let request = progress.request;
                hub.progress(request, |client| ServerMessage::SignIn { progress: SignInProgress { request: client, ..progress } });
            }
            Control::Draft(change) => hub.broadcast(ServerMessage::Draft { change }),
            Control::Repair(progress) => {
                hub.repairing = matches!(progress, RepairProgress::Repairing).then(|| progress.clone());
                hub.broadcast(ServerMessage::Repair { progress });
            }
            Control::Mesh => hub.mesh_changed(),
            Control::Choices => {
                let notice = inbox_api::Notice::Changed { revision: hub.revision, accounts: vec![], threads: vec![], directory: true, list: false, reader: false, whole_account: false };
                hub.broadcast(ServerMessage::Notice { notice });
            }
        }
    }
}

impl HubThread {
    /// Takes everything the engine has, then fills the slots replies have freed.
    fn drain(&mut self) {
        let mut pending_changed: Option<inbox_api::Notice> = None;
        while let Some(event) = self.engine.try_event() {
            match event {
                Event::Reply { id, result } => self.reply(id, result),
                Event::Notice(inbox_api::Notice::Changed {
                    revision,
                    accounts,
                    threads,
                    directory,
                    list,
                    reader,
                    whole_account,
                }) => match &mut pending_changed {
                    Some(inbox_api::Notice::Changed {
                        revision: rev,
                        accounts: accs,
                        threads: keys,
                        directory: dir,
                        list: lst,
                        reader: rdr,
                        whole_account: whole,
                    }) => {
                        *rev = (*rev).max(revision);
                        for a in accounts {
                            if !accs.contains(&a) {
                                accs.push(a);
                            }
                        }
                        *dir |= directory;
                        *lst |= list;
                        *rdr |= reader;
                        *whole |= whole_account;
                        if *whole {
                            keys.clear();
                        } else {
                            for k in threads {
                                if !keys.contains(&k) {
                                    keys.push(k);
                                }
                            }
                            if keys.len() > 512 {
                                keys.clear();
                                *whole = true;
                            }
                        }
                    }
                    _ => {
                        pending_changed = Some(inbox_api::Notice::Changed {
                            revision,
                            accounts,
                            threads,
                            directory,
                            list,
                            reader,
                            whole_account,
                        });
                    }
                },
                // Aplos: only to the connections that asked.
                Event::Notice(notice @ inbox_api::Notice::Triage { .. }) => self.broadcast_ai(ServerMessage::Notice { notice }),
                Event::TriageProgress(progress) => self.broadcast_ai(ServerMessage::TriageProgress { progress }),
                Event::AiChat { run_id, event } => self.chat_event(run_id, event),
                Event::Notice(inbox_api::Notice::Account { account, state, delta }) => {
                    let skip_remote = suppress_remote_account_notice(&mut self.remote_troubled, &account, &state, &delta);
                    let notice = inbox_api::Notice::Account { account, state, delta };
                    if skip_remote {
                        self.broadcast_local(ServerMessage::Notice { notice });
                    } else {
                        self.broadcast(ServerMessage::Notice { notice });
                    }
                }
                Event::RefreshRequired { missed } => self.broadcast(ServerMessage::RefreshRequired { missed }),
                Event::Authorization(mut authorization) => {
                    let engine = authorization.request;
                    if let Some(Owner::Conn { conn, client, .. }) = self.owners.get(&engine) {
                        let (conn, client) = (*conn, *client);
                        authorization.request = client;
                        if let Some(state) = self.clients.get(&conn) {
                            send_frame(&state.out, ServerMessage::Authorization { authorization });
                        }
                    }
                }
                Event::Ready => {
                    self.ready = true;
                    self.broadcast(ServerMessage::Ready);
                }
                // It had started: an error has ended it since, and it can start again.
                Event::StartupFailed(fault) if self.ready => crate::say!("inbox: the engine ended: {fault}"),
                Event::StartupFailed(fault) => {
                    *self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(fault);
                    self.broadcast(ServerMessage::StartupFailed { fault });
                }
                Event::Stopped => {
                    // One of its threads may have ended by a fault: the others wind up too.
                    self.engine.shutdown();
                    self.finish_stopped();
                }
                // A client's own event.
                Event::Moved { .. } => {}
            }
        }
        if let Some(notice) = pending_changed {
            if let inbox_api::Notice::Changed { revision, .. } = &notice {
                self.revision = *revision;
            }
            self.broadcast(ServerMessage::Notice { notice });
        }
        self.pump();
    }

    fn attach(&mut self, id: u64, asking: Asking, out: Arc<Outbox>) {
        self.clients.insert(
            id,
            Client { asking, out: out.clone(), waiting: VecDeque::new(), requests: BTreeMap::new(), inflight: 0, foreground: false, mesh: false, ai_events: false },
        );
        self.order.push_back(Source::Conn(id));
        let failed = *self.failed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(fault) = failed {
            send_frame(&out, ServerMessage::StartupFailed { fault });
        } else if self.ready && !self.stopped {
            send_frame(&out, ServerMessage::Ready);
            // A client that comes back reads again what it shows by itself (inbox_client): a
            // first connection has nothing to read again.
        }
        // A repair under way is said to whoever comes after it began.
        if let Some(progress) = &self.repairing {
            send_frame(&out, ServerMessage::Repair { progress: progress.clone() });
        }
        if self.stopped {
            send_frame(&out, ServerMessage::Stopped);
        }
    }

    fn detach(&mut self, id: u64) {
        let Some(state) = self.clients.remove(&id) else { return };
        self.order.retain(|source| *source != Source::Conn(id));
        // Its chat turns run on (the engine keeps them); their events go nowhere now.
        self.chat_runs.retain(|_, conn| *conn != id);
        // The engine's foreground counts windows, and a connection that went away is no window.
        if state.foreground && !self.clients.values().any(|other| other.foreground) && self.engine_foreground {
            self.engine_foreground = false;
            self.foreground_after = Some(false);
            self.pump();
        }
    }

    fn submit(&mut self, id: u64, message: ClientMessage, weight: Weight) {
        let ClientMessage { id: client, at, key, command } = message;
        let Some(state) = self.clients.get(&id) else { return };
        let local = state.asking.local();
        let out = state.out.clone();
        if self.stopped {
            send_reply(&out, client, Err(Fault::Closed));
            return;
        }
        if !local && command.local_only() {
            send_reply(&out, client, Err(Fault::Invalid));
            return;
        }
        if let Some(fault) = self.misaddressed(at.as_deref(), key.as_deref(), &command) {
            send_reply(&out, client, Err(fault));
            return;
        }
        match command {
            Command::SetForeground(on) => self.foreground(id, on, client),
            Command::Mesh => {
                if let Some(state) = self.clients.get_mut(&id) {
                    state.mesh = true;
                }
                send_reply(&out, client, self.mesh(local));
            }
            Command::AiSubscribe => {
                if let Some(state) = self.clients.get_mut(&id) {
                    state.ai_events = true;
                }
                send_reply(&out, client, Ok(Answer::Configured));
            }
            command => {
                let Some(state) = self.clients.get_mut(&id) else { return };
                if state.inflight + state.waiting.len() >= MAX_REQUESTS {
                    send_reply(&out, client, Err(Fault::Full));
                    return;
                }
                state.waiting.push_back(Waiting { target: Target::Conn { id, client }, command, key, weight });
                self.pump();
            }
        }
    }

    /// Why a command isn't this server's as it was addressed.
    fn misaddressed(&self, at: Option<&str>, key: Option<&str>, command: &Command) -> Option<Fault> {
        if at.is_none() && key.is_none() {
            return None;
        }
        let servers = self.servers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        misaddressed(at, key, servers.id.as_deref(), command)
    }

    /// Command::Mesh's answer: Invalid from a server that has no others to name and no id of its own.
    fn mesh(&self, local: bool) -> Result<Answer, Fault> {
        let servers = self.servers.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        servers.seen_by(local).map(Answer::Mesh).ok_or(Fault::Invalid)
    }

    /// The servers changed: said to the connections that asked.
    fn mesh_changed(&self) {
        let frame = |local| self.mesh(local).ok().and_then(|answer| match answer {
            Answer::Mesh(mesh) => json(&ServerMessage::Mesh { mesh }),
            _ => None,
        });
        for local in [true, false] {
            let mut asked = self.clients.values().filter(|state| state.mesh && state.asking.local() == local).peekable();
            if asked.peek().is_none() {
                continue;
            }
            let Some(text) = frame(local) else { continue };
            for state in asked {
                state.out.broadcast(&text);
            }
        }
    }

    fn one(&mut self, asking: Asking, message: ClientMessage, weight: Weight, answer: oneshot::Sender<Result<Answer, Fault>>) {
        let ClientMessage { id: _, at, key, command } = message;
        let local = asking.local();
        if self.stopped {
            let _ignored = answer.send(Err(Fault::Closed));
            return;
        }
        if !local && command.local_only() {
            let _ignored = answer.send(Err(Fault::Invalid));
            return;
        }
        if let Some(fault) = self.misaddressed(at.as_deref(), key.as_deref(), &command) {
            let _ignored = answer.send(Err(fault));
            return;
        }
        if matches!(command, Command::Mesh) {
            let _ignored = answer.send(self.mesh(local));
            return;
        }
        let queue = if local { &mut self.direct } else { &mut self.direct_remote };
        if queue.len() >= DIRECT_WAITING {
            let _ignored = answer.send(Err(Fault::Full));
            return;
        }
        queue.push_back(Waiting { target: Target::One { answer, asking }, command, key, weight });
        self.pump();
    }

    /// A window says whether it is active: the engine's foreground is on while any connection's
    /// is. The window is answered here; the engine hears only the changes.
    fn foreground(&mut self, id: u64, on: bool, client: u64) {
        let Some(state) = self.clients.get_mut(&id) else { return };
        state.foreground = on;
        let out = state.out.clone();
        send_reply(&out, client, Ok(Answer::Configured));
        let wanted = self.clients.values().any(|other| other.foreground);
        if wanted != self.engine_foreground {
            self.engine_foreground = wanted;
            self.foreground_after = Some(wanted);
            self.pump();
        }
    }

    fn stop(&mut self, limit: Duration) -> bool {
        // (One that a fault has stopped may still be winding up: a mail being sent.)
        let stopped = self.engine.stop_within(limit);
        if stopped {
            self.finish_stopped();
        }
        stopped
    }

    /// Fills the engine's free slots: round-robin between connections, the oldest read first
    /// within one (a sign-in waits minutes; a view need not wait behind it).
    fn pump(&mut self) {
        if self.stopped {
            return;
        }
        while self.owners.len() < MAX_REQUESTS {
            if let Some(on) = self.foreground_after {
                match self.engine.submit(Command::SetForeground(on)) {
                    Ok(id) => {
                        self.owners.insert(id, Owner::Internal);
                        self.foreground_after = None;
                        continue;
                    }
                    Err(Fault::Full) => break,
                    Err(_) => {
                        self.foreground_after = None;
                        continue;
                    }
                }
            }
            let Some(source) = self.next_source() else { break };
            let Some(Waiting { target, command, key, weight }) = self.take(source) else { continue };
            drop(weight);
            // Signed out while it waited: it doesn't begin.
            if !self.may(&target) {
                self.answer_target(target, Err(Fault::Closed));
                continue;
            }
            let command = match self.translate(source, command) {
                Ok(command) => command,
                Err(fault) => {
                    self.answer_target(target, Err(fault));
                    continue;
                }
            };
            let asker = if self.is_local(source) { Asker::ThisComputer } else { Asker::AnotherDevice };
            let key = key.and_then(|key| self.asked_by(&target).map(|who| RequestKey { who, key }));
            // What it will have done to mail, read before the engine takes it; only while a hook asks.
            let signal = if self.tap.wanted() { inbox_engine::hooks::intent(&command) } else { None };
            match self.engine.submit_keyed(command, asker, key) {
                Ok(id) => {
                    if let Some(signal) = signal {
                        self.signals.insert(id, signal);
                    }
                    match target {
                    Target::Conn { id: conn, client } => {
                        let mut local = false;
                        if let Some(state) = self.clients.get_mut(&conn) {
                            local = state.asking.local();
                            state.inflight += 1;
                            state.requests.insert(client, id);
                            // Only recent requests are ever named again.
                            if state.requests.len() > QUEUE {
                                state.requests.pop_first();
                            }
                        }
                        self.owners.insert(id, Owner::Conn { conn, client, local });
                    }
                    Target::One { answer, asking } => {
                        self.owners.insert(id, Owner::One { answer, local: asking.local() });
                    }
                    }
                }
                // The engine's own pending count is MAX_REQUESTS, which this loop keeps under:
                // a Full here is an engine counting differently, and the asker may retry.
                Err(Fault::Full) => {
                    self.answer_target(target, Err(Fault::Full));
                    break;
                }
                Err(_) => self.answer_target(target, Err(Fault::Closed)),
            }
        }
    }

    /// The next connection or one-shot to offer a slot, rotated to the queue's end. A connection
    /// holding CONNECTION_SLOTS slots steps aside while anyone else has commands waiting, and the
    /// other devices' together leave some slots to this computer's.
    fn next_source(&mut self) -> Option<Source> {
        let remote_full = self.owners.values().filter(|owner| matches!(owner, Owner::Conn { local: false, .. } | Owner::One { local: false, .. })).count() >= REMOTE_SLOTS;
        for at in 0..self.order.len() {
            let source = self.order[at];
            if !self.has_waiting(source) {
                continue;
            }
            if remote_full && !self.is_local(source) {
                continue;
            }
            if self.at_slots(source) && self.others_waiting(source) {
                continue;
            }
            self.order.rotate_left(at + 1);
            return Some(source);
        }
        None
    }

    /// Whether whoever asked still may.
    fn may(&self, target: &Target) -> bool {
        match target {
            Target::Conn { id, .. } => self.clients.get(id).is_some_and(|state| (state.asking.may)()),
            Target::One { asking, .. } => (asking.may)(),
        }
    }

    /// Whose request keys a target's are: each device's are its own.
    fn asked_by(&self, target: &Target) -> Option<String> {
        let who = match target {
            Target::Conn { id, .. } => &self.clients.get(id)?.asking.who,
            Target::One { asking, .. } => &asking.who,
        };
        Some(match who {
            Principal::Local => "local".to_owned(),
            Principal::Password => "password".to_owned(),
            Principal::Device(id) => format!("device:{id}"),
            // Another server asks no commands: its routes never reach here.
            Principal::Peer(id) => format!("peer:{id}"),
        })
    }

    fn has_waiting(&self, source: Source) -> bool {
        match source {
            Source::Conn(id) => self.clients.get(&id).is_some_and(|state| !state.waiting.is_empty()),
            Source::Direct => !self.direct.is_empty(),
            Source::DirectRemote => !self.direct_remote.is_empty(),
        }
    }

    fn is_local(&self, source: Source) -> bool {
        match source {
            Source::Conn(id) => self.clients.get(&id).is_some_and(|state| state.asking.local()),
            Source::Direct => true,
            Source::DirectRemote => false,
        }
    }

    fn at_slots(&self, source: Source) -> bool {
        match source {
            Source::Conn(id) => self.clients.get(&id).is_some_and(|state| state.inflight >= CONNECTION_SLOTS),
            Source::Direct | Source::DirectRemote => {
                let here = source == Source::Direct;
                self.owners.values().filter(|owner| matches!(owner, Owner::One { local, .. } if *local == here)).count() >= CONNECTION_SLOTS
            }
        }
    }

    fn others_waiting(&self, source: Source) -> bool {
        self.order.iter().any(|other| *other != source && self.has_waiting(*other))
    }

    fn take(&mut self, source: Source) -> Option<Waiting> {
        match source {
            Source::Conn(id) => {
                let state = self.clients.get_mut(&id)?;
                let at = state
                    .waiting
                    .iter()
                    .position(|waiting| waiting.command.is_ui_read())
                    .or_else(|| state.waiting.iter().position(|waiting| waiting.command.is_read()))
                    .unwrap_or(0);
                state.waiting.remove(at)
            }
            Source::Direct => self.direct.pop_front(),
            Source::DirectRemote => self.direct_remote.pop_front(),
        }
    }

    /// Puts the engine's id in a command that names an earlier request. A request this
    /// connection did not make (or a one-shot's, which has no earlier ones) is invalid.
    fn translate(&self, source: Source, command: Command) -> Result<Command, Fault> {
        let engine = |request: u64| -> Result<u64, Fault> {
            match source {
                Source::Conn(id) => self.clients.get(&id).and_then(|state| state.requests.get(&request)).copied().ok_or(Fault::Invalid),
                Source::Direct | Source::DirectRemote => Err(Fault::Invalid),
            }
        };
        match command {
            Command::CancelAttachment { request } => Ok(Command::CancelAttachment { request: engine(request)? }),
            Command::CancelGoogle { request } => Ok(Command::CancelGoogle { request: engine(request)? }),
            Command::GoogleRedirect { request, url } => Ok(Command::GoogleRedirect { request: engine(request)?, url }),
            Command::KeepSignIn { request } => Ok(Command::KeepSignIn { request: engine(request)? }),
            Command::CloseReaderFor { open } => Ok(Command::CloseReaderFor { open: engine(open)? }),
            command => Ok(command),
        }
    }

    fn reply(&mut self, engine: u64, mut result: Result<Answer, Fault>) {
        // A command that changed mail is said to the hook worker, whoever asked it.
        if let Some(signal) = self.signals.remove(&engine)
            && let Ok(answer) = &result
            && let Some(done) = inbox_engine::hooks::outcome(signal, answer)
        {
            self.tap.send(done);
        }
        // A sign-in's held request travels in the answer: give the client its own id back, so
        // KeepSignIn and CancelGoogle can name it.
        if let Some(Owner::Conn { conn, client, .. }) = self.owners.get(&engine) {
            let (conn, client) = (*conn, *client);
            if let Ok(Answer::SignedInAs { request, .. }) = &mut result {
                let own = if *request == engine { Some(client) } else { self.client_request(*request, conn) };
                if let Some(client) = own {
                    *request = client;
                }
            }
        }
        let Some(owner) = self.owners.remove(&engine) else { return };
        match owner {
            Owner::Internal => {}
            Owner::Conn { conn, client, .. } => {
                // A chat turn began: register its run and prepare any early buffered events to
                // flush immediately AFTER sending `AiChatStarted` so frame order stays causal.
                let started_run_id = match &result {
                    Ok(Answer::AiChatStarted(started)) => Some(started.run_id.clone()),
                    _ => None,
                };
                let buffered_chat = started_run_id
                    .as_deref()
                    .and_then(|run_id| self.pending_chat_events.remove(run_id))
                    .map(|(_, events)| events)
                    .unwrap_or_default();
                let buffered_ended = buffered_chat.iter().any(inbox_api::AiChatEvent::is_terminal);
                if let Some(run_id) = &started_run_id
                    && !buffered_ended
                {
                    self.chat_runs.insert(run_id.clone(), conn);
                }
                let local = match self.clients.get_mut(&conn) {
                    Some(state) => {
                        state.inflight = state.inflight.saturating_sub(1);
                        Some(state.asking.local())
                    }
                    None => None,
                };
                // A connection that went away drops its answers; the engine's work goes on.
                if let (Some(local), Some(state)) = (local, self.clients.get(&conn)) {
                    let result = self.answer(local, result);
                    send_reply(&state.out, client, result);
                    if let Some(run_id) = started_run_id {
                        for event in buffered_chat {
                            send_frame(&state.out, ServerMessage::AiChat { run_id: run_id.clone(), event });
                        }
                    }
                }
            }
            Owner::One { answer, local } => {
                let _ignored = answer.send(self.answer(local, result));
            }
        }
    }

    fn answer(&self, local: bool, result: Result<Answer, Fault>) -> Result<Answer, Fault> {
        let answer = result?;
        // A directory answer is the only place the account count comes from.
        if let Answer::Directory(page) = &answer {
            self.accounts.store(page.accounts.len(), Ordering::Relaxed);
        }
        if local { Ok(answer) } else { without_paths(answer, &self.files) }
    }

    fn client_request(&self, engine: u64, conn: u64) -> Option<u64> {
        match self.owners.get(&engine) {
            Some(Owner::Conn { conn: owner, client, .. }) if *owner == conn => Some(*client),
            _ => None,
        }
    }

    /// Sends one progress message to the connection whose request it is, with its own id back.
    fn progress(&self, engine: u64, message: impl FnOnce(u64) -> ServerMessage) {
        let Some(Owner::Conn { conn, client, .. }) = self.owners.get(&engine) else { return };
        let (conn, client) = (*conn, *client);
        if let Some(state) = self.clients.get(&conn) {
            send_frame(&state.out, message(client));
        }
    }

    fn answer_target(&self, target: Target, result: Result<Answer, Fault>) {
        match target {
            Target::Conn { id, client } => {
                if let Some(state) = self.clients.get(&id) {
                    send_reply(&state.out, client, self.answer(state.asking.local(), result));
                }
            }
            Target::One { answer, asking } => {
                let _ignored = answer.send(self.answer(asking.local(), result));
            }
        }
    }

    fn broadcast(&self, message: ServerMessage) {
        let Some(text) = json(&message) else { return };
        for state in self.clients.values() {
            state.out.broadcast(&text);
        }
    }

    /// Routine zero-delta sync chatter goes to local windows only; remote clients (phones) would
    /// otherwise re-fetch Today and every open list on every periodic check with nothing new.
    fn broadcast_local(&self, message: ServerMessage) {
        if !self.clients.values().any(|state| state.asking.local()) {
            return;
        }
        let Some(text) = json(&message) else { return };
        for state in self.clients.values().filter(|state| state.asking.local()) {
            state.out.broadcast(&text);
        }
    }

    /// Aplos: to the connections that asked (Command::AiSubscribe) alone.
    fn broadcast_ai(&self, message: ServerMessage) {
        if !self.clients.values().any(|state| state.ai_events) {
            return;
        }
        let Some(text) = json(&message) else { return };
        for state in self.clients.values().filter(|state| state.ai_events) {
            state.out.broadcast(&text);
        }
    }

    /// Aplos: one event of a chat turn, to the connection that sent it alone (never dropped:
    /// a reply-class frame); the run is forgotten at its last event. If an event arrives before
    /// `Answer::AiChatStarted` registers `chat_runs`, buffer it briefly for ordered flush.
    fn chat_event(&mut self, run_id: String, event: inbox_api::AiChatEvent) {
        let last = event.is_terminal();
        let conn = if last { self.chat_runs.remove(&run_id) } else { self.chat_runs.get(&run_id).copied() };
        if let Some(conn) = conn {
            if let Some(state) = self.clients.get(&conn) {
                send_frame(&state.out, ServerMessage::AiChat { run_id, event });
            }
            return;
        }
        // Buffer early events arriving before `AiChatStarted` reply, with strict age & size caps.
        let now = Instant::now();
        self.pending_chat_events
            .retain(|_, (at, _)| now.saturating_duration_since(*at) < Duration::from_secs(30));
        if self.pending_chat_events.len() < 32 || self.pending_chat_events.contains_key(&run_id) {
            let entry = self
                .pending_chat_events
                .entry(run_id)
                .or_insert_with(|| (now, Vec::new()));
            if entry.1.len() < 256 {
                entry.1.push(event);
            }
        }
    }

    /// The engine stopped, by itself or by a stop: nothing more can be asked. Everyone hears
    /// stopped, and every request still waiting is answered Closed.
    fn finish_stopped(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.ready = false;
        for (_, owner) in std::mem::take(&mut self.owners) {
            match owner {
                Owner::Conn { conn, client, .. } => {
                    let out = self.clients.get_mut(&conn).map(|state| {
                        state.inflight = 0;
                        state.out.clone()
                    });
                    if let Some(out) = out {
                        send_reply(&out, client, Err(Fault::Closed));
                    }
                }
                Owner::One { answer, .. } => {
                    let _ignored = answer.send(Err(Fault::Closed));
                }
                Owner::Internal => {}
            }
        }
        for state in self.clients.values_mut() {
            let out = state.out.clone();
            state.inflight = 0;
            for waiting in std::mem::take(&mut state.waiting) {
                if let Target::Conn { client, .. } = waiting.target {
                    send_reply(&out, client, Err(Fault::Closed));
                }
            }
        }
        for waiting in std::mem::take(&mut self.direct).into_iter().chain(std::mem::take(&mut self.direct_remote)) {
            if let Target::One { answer, .. } = waiting.target {
                let _ignored = answer.send(Err(Fault::Closed));
            }
        }
        self.foreground_after = None;
        self.signals.clear();
        self.pending_chat_events.clear();
        self.broadcast(ServerMessage::Stopped);
        let _ignored = self.halted.send_replace(true);
    }
}

/// Answers to a connection that is not on this computer may carry no path of this computer's: the
/// file is offered for a one-time download and the answer carries its address instead.
fn without_paths(answer: Answer, files: &Files) -> Result<Answer, Fault> {
    match answer {
        Answer::Attachment(mut attachment) => {
            let saved = attachment.saved_to.take();
            let path = std::mem::take(&mut attachment.path);
            attachment.path = offer(files, attachment.name.clone(), attachment.mime.clone(), Held::Path(path))?;
            if let Some(path) = saved {
                attachment.saved_to = Some(offer(files, attachment.name.clone(), attachment.mime.clone(), Held::Path(path))?);
            }
            Ok(Answer::Attachment(attachment))
        }
        Answer::Files(paths) => {
            let mut offered = Vec::with_capacity(paths.len());
            for path in paths {
                let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("file").to_owned();
                // ExportMessages writes .eml files.
                offered.push(offer(files, name, "message/rfc822".to_owned(), Held::Path(path))?);
            }
            Ok(Answer::Files(offered))
        }
        answer => Ok(answer),
    }
}

/// Offers one path for a download and returns the address that replaces it in an answer.
fn offer(files: &Files, name: String, mime: String, path: Held) -> Result<PathBuf, Fault> {
    files.put(name, mime, path).map(|id| PathBuf::from(format!("/api/files/{id}"))).ok_or(Fault::Invalid)
}

/// A frame's JSON text, serialised once for every client that gets it.
fn json(message: &ServerMessage) -> Option<Arc<str>> {
    serde_json::to_string(message).ok().map(Arc::from)
}

/// A message for one client alone: it is never dropped, only delayed.
fn send_frame(out: &Outbox, message: ServerMessage) {
    if let Some(text) = json(&message) {
        out.reply(text);
    }
}

fn send_reply(out: &Outbox, id: u64, result: Result<Answer, Fault>) {
    match json(&ServerMessage::Reply { id, result }) {
        // Longer than any client reads: the link would drop, open and ask for the same again,
        // without end. This one question is refused instead.
        Some(text) if text.len() > inbox_api::wire::FRAME_LIMIT => {
            let fault = Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::Limit, "responseLimit"));
            if let Some(text) = json(&ServerMessage::Reply { id, result: Err(fault) }) {
                out.reply(text);
            }
        }
        Some(text) => out.reply(text),
        // A local path that is not UTF-8 cannot travel as JSON: say the request failed.
        None => {
            if let Some(text) = json(&ServerMessage::Reply { id, result: Err(Fault::Invalid) }) {
                out.reply(text);
            }
        }
    }
}

/// A connection's queue as the hub sees it: the frames waiting to be written, and whether the
/// client is keeping up with the broadcasts.
struct Outbox {
    tx: tm::UnboundedSender<Out>,
    state: Arc<Mutex<OutboxState>>,
}

impl Outbox {
    fn new(tx: tm::UnboundedSender<Out>) -> Outbox {
        Outbox { tx, state: Arc::new(Mutex::new(OutboxState::default())) }
    }

    fn state(&self) -> Arc<Mutex<OutboxState>> {
        self.state.clone()
    }

    /// A message every client gets. While this client's queue has no room it is dropped and
    /// counted, and the client is told to read again once it has room.
    fn broadcast(&self, text: &Arc<str>) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.busy {
            state.missed = state.missed.saturating_add(1);
            return;
        }
        let _ignored = self.tx.send(Out::Broadcast(text.clone()));
    }

    /// A message this client alone asked for: it is never dropped; the writer waits for room.
    fn reply(&self, text: Arc<str>) {
        let _ignored = self.tx.send(Out::Reply(text));
    }
}

#[derive(Default)]
struct OutboxState {
    /// The client's queue had no room: broadcasts are dropped and counted, not queued.
    busy: bool,
    /// Broadcasts dropped since the client was last told.
    missed: u64,
}

enum Out {
    Broadcast(Arc<str>),
    Reply(Arc<str>),
}

/// The connection's one writer: it keeps the frames in order, drops broadcasts while the queue is
/// full, and closes the connection when a reply has waited REPLY_WAIT for room.
async fn write(mut out: tm::UnboundedReceiver<Out>, tx: tm::Sender<Arc<str>>, state: Arc<Mutex<OutboxState>>) {
    let mut waiting: VecDeque<(Arc<str>, Instant)> = VecDeque::new();
    loop {
        let Some(item) = out.recv().await else { return };
        let full = match item {
            Out::Broadcast(text) => match tx.try_send(text) {
                Ok(()) => false,
                Err(TrySendError::Full(_)) => {
                    // This broadcast is lost too; the client is told to read again.
                    drop_broadcast(&state);
                    true
                }
                Err(TrySendError::Closed(_)) => return,
            },
            Out::Reply(text) => match tx.try_send(text) {
                Ok(()) => false,
                Err(TrySendError::Full(text)) => {
                    hold(&state);
                    waiting.push_back((text, Instant::now()));
                    true
                }
                Err(TrySendError::Closed(_)) => return,
            },
        };
        if full && !flush(&mut out, &tx, &state, &mut waiting).await {
            return;
        }
    }
}

/// Waits for room and sends what is waiting: missed broadcasts are reported, then replies in
/// order. False: the connection is closed (its queue or the writer is gone, or a reply waited
/// too long).
async fn flush(
    out: &mut tm::UnboundedReceiver<Out>,
    tx: &tm::Sender<Arc<str>>,
    state: &Mutex<OutboxState>,
    waiting: &mut VecDeque<(Arc<str>, Instant)>,
) -> bool {
    loop {
        let left = waiting.front().map(|(_, at)| REPLY_WAIT.saturating_sub(at.elapsed()));
        if left.is_some_and(|left| left.is_zero()) {
            return false;
        }
        if let Some(missed) = take_missed(state) {
            match pass(out, tx, left).await {
                Pass::Permit(permit) => match refresh(missed) {
                    Some(text) => permit.send(text),
                    None => return false,
                },
                Pass::Item(item) => absorb(item, state, waiting),
                Pass::Gone => return false,
            }
            continue;
        }
        if waiting.is_empty() {
            if leave(state) {
                return true;
            }
            continue;
        }
        match pass(out, tx, left).await {
            Pass::Permit(permit) => {
                if let Some((text, _)) = waiting.pop_front() {
                    permit.send(text);
                }
            }
            Pass::Item(item) => absorb(item, state, waiting),
            Pass::Gone => return false,
        }
    }
}

/// One step of waiting for room: a permit, another message to sort, or the connection is gone.
enum Pass<'a> {
    Permit(tm::Permit<'a, Arc<str>>),
    Item(Out),
    Gone,
}

async fn pass<'a>(out: &mut tm::UnboundedReceiver<Out>, tx: &'a tm::Sender<Arc<str>>, limit: Option<Duration>) -> Pass<'a> {
    let room = tx.reserve();
    tokio::pin!(room);
    match limit {
        None => tokio::select! {
            room = &mut room => room.map_or(Pass::Gone, Pass::Permit),
            item = out.recv() => item.map_or(Pass::Gone, Pass::Item),
        },
        Some(limit) => tokio::select! {
            room = &mut room => room.map_or(Pass::Gone, Pass::Permit),
            item = out.recv() => item.map_or(Pass::Gone, Pass::Item),
            () = tokio::time::sleep(limit) => Pass::Gone,
        },
    }
}

/// A broadcast arrived while the client's queue was full: dropped, and counted.
fn absorb(item: Out, state: &Mutex<OutboxState>, waiting: &mut VecDeque<(Arc<str>, Instant)>) {
    match item {
        Out::Broadcast(_) => drop_broadcast(state),
        Out::Reply(text) => waiting.push_back((text, Instant::now())),
    }
}

/// Drops one broadcast while the client's queue is full, and counts it for the notice to come.
fn drop_broadcast(state: &Mutex<OutboxState>) {
    let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    state.busy = true;
    state.missed = state.missed.saturating_add(1);
}

/// A reply could not be queued: from here broadcasts are dropped and counted.
fn hold(state: &Mutex<OutboxState>) {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).busy = true;
}

/// The broadcasts dropped since the client was last told, if there are any.
fn take_missed(state: &Mutex<OutboxState>) -> Option<u64> {
    let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let missed = std::mem::take(&mut state.missed);
    (missed > 0).then_some(missed)
}

/// Back to sending broadcasts, unless more were dropped while the last notice was sent: false
/// then.
fn leave(state: &Mutex<OutboxState>) -> bool {
    let mut state = state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.missed > 0 {
        return false;
    }
    state.busy = false;
    true
}

/// The frame that tells a client to read again what is shown.
fn refresh(missed: u64) -> Option<Arc<str>> {
    json(&ServerMessage::RefreshRequired { missed })
}

/// True when an `Account` notice is routine zero-delta sync chatter (`Syncing { .. }` or `Idle`
/// without recovering from trouble), so remote clients (phones) don't re-fetch Today and every
/// open list on every periodic check when nothing changed. Always forwards trouble (`Retry`,
/// `SignInNeeded`), `Removed`, non-zero mail/flag/label deltas, and the recovery `Idle`.
fn suppress_remote_account_notice(
    troubled: &mut BTreeSet<String>,
    account: &str,
    state: &inbox_api::SyncState,
    delta: &inbox_api::Delta,
) -> bool {
    let has_changes = delta.added != 0 || delta.removed != 0 || delta.flags != 0 || delta.labels != 0;
    match state {
        inbox_api::SyncState::Retry { .. } | inbox_api::SyncState::SignInNeeded => {
            troubled.insert(account.to_owned());
            false
        }
        inbox_api::SyncState::Removed => {
            troubled.remove(account);
            false
        }
        inbox_api::SyncState::Syncing { .. } => !has_changes,
        inbox_api::SyncState::Idle => {
            let recovered = troubled.remove(account);
            !has_changes && !recovered
        }
    }
}

#[cfg(test)]
mod account_notice_tests {
    use super::suppress_remote_account_notice;
    use inbox_api::{Delta, Fault, SyncState};
    use std::collections::BTreeSet;
    use std::time::Duration;

    #[test]
    fn suppresses_only_routine_zero_delta_quiet_rounds() {
        let zero = Delta::default();
        let mut troubled = BTreeSet::new();

        // Multi-folder quiet round (Syncing pages 0..6, then Idle): all suppressed on remote.
        for pages in 0..=6 {
            assert!(suppress_remote_account_notice(&mut troubled, "a", &SyncState::Syncing { pages }, &zero));
        }
        assert!(suppress_remote_account_notice(&mut troubled, "a", &SyncState::Idle, &zero));

        // Non-empty mail/flag/label deltas always forward.
        let added = Delta { added: 1, ..Delta::default() };
        assert!(!suppress_remote_account_notice(&mut troubled, "a", &SyncState::Syncing { pages: 1 }, &added));
        assert!(!suppress_remote_account_notice(&mut troubled, "a", &SyncState::Idle, &added));

        // Trouble, removal, and recovery back to Idle always forward.
        let retry = SyncState::Retry { cause: Fault::Offline, delay: Duration::from_secs(30) };
        assert!(!suppress_remote_account_notice(&mut troubled, "a", &retry, &zero));
        // Mid-recovery quiet Syncing still suppressed; Idle clears troubled and forwards once.
        assert!(suppress_remote_account_notice(&mut troubled, "a", &SyncState::Syncing { pages: 1 }, &zero));
        assert!(!suppress_remote_account_notice(&mut troubled, "a", &SyncState::Idle, &zero));
        // Subsequent quiet Idle is suppressed again.
        assert!(suppress_remote_account_notice(&mut troubled, "a", &SyncState::Idle, &zero));

        assert!(!suppress_remote_account_notice(&mut troubled, "a", &SyncState::SignInNeeded, &zero));
        assert!(!suppress_remote_account_notice(&mut troubled, "a", &SyncState::Idle, &zero));
        assert!(!suppress_remote_account_notice(&mut troubled, "a", &SyncState::Removed, &zero));
    }
}
