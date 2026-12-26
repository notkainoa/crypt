//! The engine's interface over the service's WebSocket: the same methods the app calls on the
//! embedded engine (submit, try_event, subscribe_*, shutdown, stop_within), so the app can hold
//! either. Nothing here waits: a thread carries the socket on native, the browser's WebSocket on
//! the web, and what arrives is read with try_event between frames.

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod pin;
mod targets;
#[cfg(target_arch = "wasm32")]
mod web;
pub use targets::{Outcome, Target, Targets};

#[cfg(not(target_arch = "wasm32"))]
use native::Transport;
#[cfg(target_arch = "wasm32")]
use web::Transport;

#[cfg(not(target_arch = "wasm32"))]
use std::collections::BTreeMap;
use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use inbox_api::mesh::MeshView;
use inbox_api::state;
use inbox_api::wire::{ClientMessage, ServerMessage, FRAME_LIMIT, PROTOCOL};
use inbox_api::{Answer, CheckProgress, Command, DraftChange, Event, Fault, OutgoingChange, RepairProgress, SignInProgress, TransferProgress, MAX_REQUESTS};
use tokio::sync::broadcast;

pub type OutgoingSubscription = broadcast::Receiver<OutgoingChange>;
pub type SendCheckSubscription = broadcast::Receiver<CheckProgress>;
pub type TransferSubscription = broadcast::Receiver<TransferProgress>;
pub type SignInSubscription = broadcast::Receiver<SignInProgress>;
pub type DraftSubscription = broadcast::Receiver<DraftChange>;
pub type RepairSubscription = broadcast::Receiver<RepairProgress>;
pub use tokio::sync::broadcast::error::TryRecvError as SubscriptionError;
/// Progress broadcasts keep as many messages as the engine's: a subscriber that falls further
/// behind hears Lagged and lists again.
const NOTICE_CAPACITY: usize = 32;
/// The id the transport asks Command::Mesh with. The client's own requests count up from 1, and
/// this answer is only stored (the view arrives through the same door as each change), so it is
/// no one's pending request and the app never hears it.
pub(crate) const MESH_ASK: u64 = 0;
/// The id the transport asks Command::AiSubscribe with, once on each connection, so the app hears
/// Aplos pushes (Notice::Triage, triage progress) wherever it reconnects. Its answer is swallowed
/// (an older service answers Invalid: it has none to send).
pub(crate) const AI_ASK: u64 = u64::MAX;

/// One intent's id, made here: 48 bits of the millisecond and 80 of randomness, as a ULID's 26
/// characters. The same key asked again is the same request.
pub(crate) fn new_key() -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let millis = now_ms();
    let mut random = [0u8; 10];
    entropy(&mut random);
    let mut key = String::with_capacity(26);
    let mut time = millis & 0xFF_FFFF_FFFF_FFFF;
    let mut digits = [0u8; 10];
    for digit in digits.iter_mut().rev() {
        *digit = (time & 31) as u8;
        time >>= 5;
    }
    for digit in digits {
        key.push(ALPHABET[digit as usize] as char);
    }
    let mut bits = 0u128;
    for byte in random {
        bits = (bits << 8) | u128::from(byte);
    }
    let mut digits = [0u8; 16];
    for digit in digits.iter_mut().rev() {
        *digit = (bits & 31) as u8;
        bits >>= 5;
    }
    for digit in digits {
        key.push(ALPHABET[digit as usize] as char);
    }
    key
}

/// Milliseconds since the epoch, from the platform's own clock: the system's on a Mac, the page's
/// in a browser, where std's clock is not implemented and panics.
#[cfg(not(target_arch = "wasm32"))]
fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis())
}
#[cfg(target_arch = "wasm32")]
fn now_ms() -> u128 {
    js_sys::Date::now() as u128
}

/// Random bytes for a key: a key is no secret, but two requests must never share one.
#[cfg(not(target_arch = "wasm32"))]
fn entropy(bytes: &mut [u8]) {
    use ring::rand::{SecureRandom as _, SystemRandom};
    use std::sync::atomic::{AtomicU64, Ordering};
    // The counter is mixed in first, so even an operating system whose randomness has run out
    // cannot give two requests one key.
    static MADE: AtomicU64 = AtomicU64::new(0);
    let made = MADE.fetch_add(1, Ordering::Relaxed).to_le_bytes();
    let _filled = SystemRandom::new().fill(bytes);
    for (byte, count) in bytes.iter_mut().zip(made) {
        *byte ^= count;
    }
}
#[cfg(target_arch = "wasm32")]
fn entropy(bytes: &mut [u8]) {
    for byte in bytes {
        *byte = (js_sys::Math::random() * 256.0) as u8;
    }
}

/// What a service says it is when a link opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub protocol: u32,
    pub version: String,
    /// Which server it is; None from one that has no id.
    pub server: Option<String>,
    /// This client is on the service's own computer, as its owner's program.
    pub local: bool,
}

/// The link to the service, for the app to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Nothing has answered yet.
    Connecting,
    /// The service said hello: commands go out and answers come back.
    Open,
    /// The connection failed or was lost; another attempt is coming.
    Lost,
    /// The service refused this client's credential. It stopped and does not try again.
    Unauthorized,
}

impl Link {
    fn as_u8(self) -> u8 {
        match self {
            Link::Connecting => 0,
            Link::Open => 1,
            Link::Lost => 2,
            Link::Unauthorized => 3,
        }
    }
    fn from_u8(value: u8) -> Link {
        match value {
            1 => Link::Open,
            2 => Link::Lost,
            3 => Link::Unauthorized,
            _ => Link::Connecting,
        }
    }
}

/// The engine, over the service's socket. Commands given while the link is down wait and go in
/// order once it is open; every answer and notice arrives through try_event.
pub struct Client {
    shared: Arc<Shared>,
    transport: Transport,
    /// Requests given and not answered yet: the bound is MAX_REQUESTS.
    pending: BTreeSet<u64>,
    serial: u64,
    ending: bool,
    stopped: bool,
}

impl Client {
    /// Connects in the background to `target`. Nothing is waited for and no failure is
    /// returned: what happens arrives as events and as state().
    pub fn connect(target: Target, wake: impl Fn() + Send + Sync + 'static) -> Client {
        let shared = Arc::new(Shared::new(wake));
        let transport = Transport::connect(target, shared.clone());
        Self::new(shared, transport)
    }

    /// Native only: asks for the target of the first connection—finding it may start the service,
    /// which takes seconds—and again on every reconnect, off the interface thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn connect_with(targets: impl Targets + 'static, wake: impl Fn() + Send + Sync + 'static) -> Client {
        let shared = Arc::new(Shared::new(wake));
        let transport = Transport::find(Box::new(targets), shared.clone());
        Self::new(shared, transport)
    }

    fn new(shared: Arc<Shared>, transport: Transport) -> Client {
        Client { shared, transport, pending: BTreeSet::new(), serial: 0, ending: false, stopped: false }
    }

    /// What the service said it is, the last time a link opened.
    pub fn service(&self) -> Option<Service> {
        self.shared.service.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// What the server last said the servers are (Command::Mesh, and each change since). None until
    /// it has.
    pub fn mesh(&self) -> Option<MeshView> {
        self.shared.mesh.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The link as the app shows it.
    pub fn state(&self) -> Link {
        self.shared.link()
    }

    /// Subscribe before ListOutgoing. On lag re-list; no polling or extra writer.
    pub fn subscribe_outgoing(&self) -> OutgoingSubscription {
        self.shared.outgoing.subscribe()
    }

    /// Subscribe before RunSendCheck and match progress by request ID.
    pub fn subscribe_send_checks(&self) -> SendCheckSubscription {
        self.shared.checks.subscribe()
    }

    /// Subscribe before Attachment / SaveAttachment and match progress by request ID.
    pub fn subscribe_transfers(&self) -> TransferSubscription {
        self.shared.transfers.subscribe()
    }

    /// Subscribe before Add / AuthorizeGoogleModify (Google) and match by request ID: Finishing
    /// once the browser has come back and the code is being exchanged.
    pub fn subscribe_sign_in(&self) -> SignInSubscription {
        self.shared.sign_in.subscribe()
    }

    /// Drafts saved to the account: each change of a draft's DraftServer, by draft ID.
    pub fn subscribe_drafts(&self) -> DraftSubscription {
        self.shared.drafts.subscribe()
    }

    /// Repairs of the mail store, as the engine gives them: a repair that began before this
    /// subscription is said again, so a late subscriber still hears Repairing.
    pub fn subscribe_repair(&self) -> RepairSubscription {
        let rx = self.shared.repairs.subscribe();
        let now = self.shared.repair_now.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(progress) = now {
            let _resent = self.shared.repairs.send(progress);
        }
        rx
    }

    /// Asks for one command; its answer comes as Event::Reply with this id. Full when
    /// MAX_REQUESTS are already waiting; Closed once shut down or after a fatal stop.
    pub fn submit(&mut self, command: Command) -> Result<u64, Fault> {
        self.submit_keyed(command, None)
    }

    /// submit, with a key of the client's own for this one intent (made here when `key` is None):
    /// asked again with the same key on the same server, it is answered and not done again. A
    /// command for the server this client is on alone says so (`at`).
    pub fn submit_keyed(&mut self, command: Command, key: Option<String>) -> Result<u64, Fault> {
        if self.ending || self.shared.closing() {
            return Err(Fault::Closed);
        }
        if self.pending.len() >= MAX_REQUESTS {
            return Err(Fault::Full);
        }
        self.serial += 1;
        let id = self.serial;
        let pinned = command.server_scoped() || !command.portable();
        let at = pinned.then(|| self.service().and_then(|service| service.server)).flatten();
        let key = Some(key.unwrap_or_else(new_key));
        if !self.transport.send(Out::Command(ClientMessage { id, at, key, command })) {
            return Err(Fault::Closed);
        }
        self.pending.insert(id);
        Ok(id)
    }

    /// Nonblocking. Answers come before notices, and nothing that arrived is lost to an earlier
    /// frame's wake.
    pub fn try_event(&mut self) -> Option<Event> {
        // Rearm before inspecting the queue: a racing post is either drained or wakes us.
        self.shared.armed.store(false, Ordering::Release);
        if !self.ending {
            match self.shared.take() {
                Some(Event::Stopped) => self.ending = true,
                Some(event) => {
                    if let Event::Reply { id, .. } = &event {
                        self.pending.remove(id);
                    }
                    return Some(event);
                }
                None if self.shared.ended() => self.ending = true,
                None => {}
            }
        }
        if self.ending {
            if let Some(id) = self.pending.pop_first() {
                return Some(Event::Reply { id, result: Err(Fault::Closed) });
            }
            if !self.stopped {
                self.stopped = true;
                return Some(Event::Stopped);
            }
        }
        None
    }

    /// Signal only; the service keeps running for other clients. Stopped follows in events once
    /// the link is closed.
    pub fn shutdown(&self) {
        if !self.shared.closing.swap(true, Ordering::AcqRel) {
            let _sent = self.transport.send(Out::Stop);
        }
    }

    /// For a host's quit path: signal shutdown and wait up to `limit` for the link to close.
    /// Blocks the calling thread, so call it only when the process is about to exit.
    pub fn stop_within(&mut self, limit: Duration) -> bool {
        self.shutdown();
        let stopped = self.transport.stop_within(limit);
        if stopped {
            // As the engine: what is still queued is dropped at exit.
            self.ending = true;
        }
        stopped
    }

    /// Blocking join for a host that is about to exit, never for a frame.
    pub fn join(mut self) {
        self.shutdown();
        self.transport.join();
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// What the interface thread gives the transport.
#[allow(clippy::large_enum_variant, reason = "moved, not stored")]
pub(crate) enum Out {
    /// One command in its envelope: the transport serialises it and writes the frame.
    Command(ClientMessage),
    /// Close the link.
    Stop,
}

/// What a transport does after a frame from the service.
pub(crate) enum Step {
    /// The link stays up.
    Next,
    /// The connection failed: answer what was written Closed and reconnect.
    Lost,
    /// There is nothing to reconnect to: the client is finished.
    End,
}

/// The reason given for an answer with words this build doesn't know: the service is newer.
pub const UNREADABLE: &str = "unreadableAnswer";

/// What can be told of a frame this build can't read as a whole.
#[derive(serde::Deserialize)]
struct Unread {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: Option<u64>,
}

/// State both the interface thread and the transport reach: the link, the event queue, the
/// requests written and awaiting answers, and the progress broadcasts.
struct Shared {
    wake: Box<dyn Fn() + Send + Sync>,
    /// Whether the app has been woken since the last try_event (the engine's edge).
    armed: AtomicBool,
    /// Shutdown was asked: a Stopped event at the end is ours to give.
    closing: AtomicBool,
    /// The transport has ended and no more events will come.
    ended: AtomicBool,
    link: AtomicU8,
    service: Mutex<Option<Service>>,
    mesh: Mutex<Option<MeshView>>,
    /// How many times the servers have been said: the transport tells the targets after a change.
    mesh_serial: AtomicU64,
    /// A hello was accepted and a Ready event given: a later Ready is a reconnect.
    ready: AtomicBool,
    events: Mutex<VecDeque<Event>>,
    /// Frames that went to the socket: each is owed an answer until its id is answered. The
    /// native link keeps the frame as well, and asks it again on the next one; a page has the one
    /// address and answers what was written Closed, as it always has.
    #[cfg(not(target_arch = "wasm32"))]
    written: Mutex<BTreeMap<u64, ClientMessage>>,
    #[cfg(target_arch = "wasm32")]
    written: Mutex<BTreeSet<u64>>,
    outgoing: broadcast::Sender<OutgoingChange>,
    checks: broadcast::Sender<CheckProgress>,
    transfers: broadcast::Sender<TransferProgress>,
    sign_in: broadcast::Sender<SignInProgress>,
    drafts: broadcast::Sender<DraftChange>,
    repairs: broadcast::Sender<RepairProgress>,
    /// The repair under way, as the engine keeps it: a subscriber that comes after it began
    /// still hears it.
    repair_now: Mutex<Option<RepairProgress>>,
}

impl Shared {
    fn new(wake: impl Fn() + Send + Sync + 'static) -> Shared {
        let (outgoing, _) = broadcast::channel(NOTICE_CAPACITY);
        let (checks, _) = broadcast::channel(NOTICE_CAPACITY);
        let (transfers, _) = broadcast::channel(NOTICE_CAPACITY * 4);
        let (sign_in, _) = broadcast::channel(NOTICE_CAPACITY);
        let (drafts, _) = broadcast::channel(NOTICE_CAPACITY * 4);
        let (repairs, _) = broadcast::channel(16);
        Shared {
            wake: Box::new(wake),
            armed: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            link: AtomicU8::new(Link::Connecting.as_u8()),
            service: Mutex::new(None),
            mesh: Mutex::new(None),
            mesh_serial: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            events: Mutex::new(VecDeque::new()),
            #[cfg(not(target_arch = "wasm32"))]
            written: Mutex::new(BTreeMap::new()),
            #[cfg(target_arch = "wasm32")]
            written: Mutex::new(BTreeSet::new()),
            outgoing,
            checks,
            transfers,
            sign_in,
            drafts,
            repairs,
            repair_now: Mutex::new(None),
        }
    }

    /// What to say for an answer that can't be read. Whether a mail went, or was held back, isn't known
    /// then: Closed, as when the service went away with it, and the app looks where it is.
    fn unread(&self, id: u64) -> Fault {
        #[cfg(not(target_arch = "wasm32"))]
        if self.written.lock().unwrap_or_else(|p| p.into_inner()).get(&id).is_some_and(|m| matches!(m.command, Command::SendDraft { .. } | Command::SendLater { .. } | Command::UndoSend(_))) {
            return Fault::Closed;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = id;
        Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::InvalidResponse, UNREADABLE))
    }

    /// One frame from the service. Progress goes to its broadcast (the app subscribed before it
    /// asked); everything else is an event, and the reply kinds say what the link does next.
    fn receive(&self, text: &str) -> Step {
        if text.len() > FRAME_LIMIT {
            return Step::Lost;
        }
        let message = match serde_json::from_str::<ServerMessage>(text) {
            Ok(message) => message,
            // Words a later service has: one answer or one notice this build can't read, never a
            // reason to connect again, which would bring the same words back for ever.
            Err(_) => match serde_json::from_str::<Unread>(text) {
                Ok(Unread { kind, id: Some(id) }) if kind == "reply" => ServerMessage::Reply { id, result: Err(self.unread(id)) },
                // What it told of may be on the screen.
                Ok(Unread { kind, .. }) if kind == "notice" => ServerMessage::RefreshRequired { missed: 1 },
                Ok(Unread { kind, .. }) if !matches!(kind.as_str(), "hello" | "ready" | "startup_failed" | "reply") => return Step::Next,
                // Not a frame of this protocol; a reconnect is the only way past it.
                _ => return Step::Lost,
            },
        };
        match message {
            ServerMessage::Hello { protocol, version, server, local, .. } => {
                self.hello(Service { protocol, version, server, local });
                if protocol != PROTOCOL {
                    // Another protocol would be misread frame by frame: say so once and stop.
                    self.post(Event::StartupFailed(Fault::Invalid));
                    return Step::End;
                }
                self.set_link(Link::Open);
                // The app shows the link: it looks when it's woken.
                (self.wake)();
                Step::Next
            }
            ServerMessage::Ready => {
                if self.ready.swap(true, Ordering::AcqRel) {
                    // A reconnect: what the app shows may have missed notices.
                    self.post(Event::RefreshRequired { missed: 0 });
                } else {
                    self.post(Event::Ready);
                }
                Step::Next
            }
            ServerMessage::StartupFailed { fault } => {
                self.post(Event::StartupFailed(fault));
                Step::End
            }
            ServerMessage::Mesh { mesh } => {
                self.told(mesh);
                Step::Next
            }
            ServerMessage::Reply { id, result } => {
                self.written.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                match &result {
                    // This process has no store of its own: say what the service's is doing.
                    Ok(Answer::Directory(page)) => state::DISK_FULL.store(page.disk_full, Ordering::Relaxed),
                    Ok(Answer::Mesh(mesh)) => self.told(mesh.clone()),
                    _ => {}
                }
                if id == MESH_ASK || id == AI_ASK {
                    return Step::Next;
                }
                self.post(Event::Reply { id, result });
                Step::Next
            }
            ServerMessage::Notice { notice } => {
                self.post(Event::Notice(notice));
                Step::Next
            }
            ServerMessage::RefreshRequired { missed } => {
                self.post(Event::RefreshRequired { missed });
                Step::Next
            }
            ServerMessage::Authorization { authorization } => {
                self.post(Event::Authorization(authorization));
                Step::Next
            }
            ServerMessage::Outgoing { change } => {
                let _heard = self.outgoing.send(change);
                Step::Next
            }
            ServerMessage::Check { progress } => {
                let _heard = self.checks.send(progress);
                Step::Next
            }
            ServerMessage::Transfer { progress } => {
                let _heard = self.transfers.send(progress);
                Step::Next
            }
            ServerMessage::SignIn { progress } => {
                let _heard = self.sign_in.send(progress);
                Step::Next
            }
            ServerMessage::Draft { change } => {
                let _heard = self.drafts.send(change);
                Step::Next
            }
            ServerMessage::Repair { progress } => {
                {
                    let mut now = self.repair_now.lock().unwrap_or_else(|p| p.into_inner());
                    *now = matches!(&progress, RepairProgress::Repairing).then(|| progress.clone());
                }
                let _heard = self.repairs.send(progress);
                Step::Next
            }
            ServerMessage::Stopped => {
                // Only a stop we asked for is ours; otherwise the service went away.
                if self.closing() { Step::End } else { Step::Lost }
            }
            // Aplos: events like the engine's own (posting wakes the app).
            ServerMessage::TriageProgress { progress } => {
                self.post(Event::TriageProgress(progress));
                Step::Next
            }
            ServerMessage::AiChat { run_id, event } => {
                self.post(Event::AiChat { run_id, event });
                Step::Next
            }
            // A newer service's frame: skipped, the link stays.
            ServerMessage::Unknown => Step::Next,
        }
    }

    /// The servers, as the one connected to says they are.
    fn told(&self, mesh: MeshView) {
        *self.mesh.lock().unwrap_or_else(|p| p.into_inner()) = Some(mesh);
        self.mesh_serial.fetch_add(1, Ordering::AcqRel);
        // The app shows them: it looks when it's woken.
        (self.wake)();
    }

    /// The servers as last said, for telling the targets: the serial says whether it is new.
    #[cfg(not(target_arch = "wasm32"))]
    fn mesh_serial(&self) -> u64 {
        self.mesh_serial.load(Ordering::Acquire)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn mesh(&self) -> Option<MeshView> {
        self.mesh.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn service(&self) -> Option<Service> {
        self.service.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// A hello accepted: which server the link is on, and whether it is another one than the
    /// last. A service with no id of its own (an older build) moves nowhere, as before.
    fn hello(&self, service: Service) {
        let previous = self.service.lock().unwrap_or_else(|p| p.into_inner()).replace(service.clone());
        let Some(previous) = previous else { return };
        let from = previous.server;
        let Some(to) = service.server else { return };
        if from.as_deref() != Some(to.as_str()) {
            self.post(Event::Moved { from, to });
        }
    }

    /// The link is on a server that is already open and ready, kept beside the last one: say where
    /// it is now, then what a reconnection says, so the app drops the last server's cursors.
    #[cfg(not(target_arch = "wasm32"))]
    fn adopt(&self, service: Service) {
        self.hello(service);
        self.set_link(Link::Open);
        self.post(Event::RefreshRequired { missed: 0 });
    }

    /// Queues an event and wakes the app once: try_event re-arms the edge before it drains.
    fn post(&self, event: Event) {
        self.events.lock().unwrap_or_else(|p| p.into_inner()).push_back(event);
        if !self.armed.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }

    /// Answers a request that never reached the service.
    fn reply(&self, id: u64, result: Result<Answer, Fault>) {
        self.post(Event::Reply { id, result });
    }

    /// A frame went to the socket: its answer is owed until it comes or the link fails, and the
    /// frame itself waits for the link after that.
    #[cfg(not(target_arch = "wasm32"))]
    fn sent(&self, message: ClientMessage) {
        self.written.lock().unwrap_or_else(|p| p.into_inner()).insert(message.id, message);
    }

    #[cfg(target_arch = "wasm32")]
    fn sent(&self, id: u64) {
        self.written.lock().unwrap_or_else(|p| p.into_inner()).insert(id);
    }

    /// Frames already written whose answer hasn't come, in the order they were asked: the next
    /// link asks them again, and the same key makes that harmless on a server that did it.
    #[cfg(not(target_arch = "wasm32"))]
    fn unsent(&self) -> Vec<ClientMessage> {
        let mut written = self.written.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut *written).into_values().collect()
    }

    /// The link failed for a client with one address and no other: requests already written get
    /// their answer now, Closed; the ones still queued wait for the next connection.
    #[cfg(target_arch = "wasm32")]
    fn lost(&self) {
        let ids: Vec<u64> = {
            let mut written = self.written.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *written).into_iter().collect()
        };
        for id in ids {
            self.reply(id, Err(Fault::Closed));
        }
    }

    /// The transport has ended and no more events will come. Idempotent: a socket closed after
    /// the client finished does not say it twice.
    fn finish(&self) {
        if self.ended.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.link() != Link::Unauthorized {
            self.set_link(Link::Lost);
        }
        self.post(Event::Stopped);
    }

    fn take(&self) -> Option<Event> {
        self.events.lock().unwrap_or_else(|p| p.into_inner()).pop_front()
    }

    /// Which server the link last opened to.
    #[cfg(not(target_arch = "wasm32"))]
    fn server(&self) -> Option<String> {
        self.service.lock().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|service| service.server.clone())
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    fn closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    fn link(&self) -> Link {
        Link::from_u8(self.link.load(Ordering::Acquire))
    }

    fn set_link(&self, link: Link) {
        self.link.store(link.as_u8(), Ordering::Release);
    }

    fn is_open(&self) -> bool {
        self.link() == Link::Open
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A later service has words this build doesn't: what carried them is passed over, and the link
    /// stays up. (It used to connect again, get the same answer and go on so for ever.)
    #[test]
    fn what_a_later_service_says_is_passed_over() {
        let shared = Shared::new(|| {});
        shared.written.lock().unwrap().insert(7, ClientMessage::new(7, Command::Directory));
        assert!(matches!(shared.receive(r#"{"type":"reply","id":7,"result":{"ok":{"AnswerOfALaterBuild":{"x":1}}}}"#), Step::Next));
        assert!(matches!(shared.take(), Some(Event::Reply { id: 7, result: Err(Fault::Provider(p)) }) if p.reason == UNREADABLE));
        // Whether a mail went isn't known then: never that it didn't.
        shared.written.lock().unwrap().insert(8, ClientMessage::new(8, Command::UndoSend(3)));
        assert!(matches!(shared.receive(r#"{"type":"reply","id":8,"result":{"ok":{"AnswerOfALaterBuild":1}}}"#), Step::Next));
        assert!(matches!(shared.take(), Some(Event::Reply { id: 8, result: Err(Fault::Closed) })));
        assert!(shared.written.lock().unwrap().is_empty(), "asked again on the next link");
        assert!(matches!(shared.receive(r#"{"type":"notice","notice":{"NewKind":3}}"#), Step::Next));
        assert!(matches!(shared.take(), Some(Event::RefreshRequired { missed: 1 })));
        assert!(matches!(shared.receive(r#"{"type":"frame_of_a_later_build","much":[1,2]}"#), Step::Next));
        assert!(shared.take().is_none());
        // What isn't a frame at all, or a greeting that can't be read, still ends the link.
        for broken in ["", "{", "[]", r#"{"id":7}"#, r#"{"type":"hello"}"#, r#"{"type":"reply"}"#] {
            assert!(matches!(shared.receive(broken), Step::Lost), "{broken}");
        }
    }
}
