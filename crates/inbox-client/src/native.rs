//! The transport: a thread with a current_thread runtime, and tungstenite over plain ws to this
//! computer's loopback or wss to another server, with the next-best server kept connected beside
//! it. Commands are serialised on that thread, so the interface thread only hands them over.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use futures_util::stream::{FuturesUnordered, SplitSink};
use futures_util::{SinkExt, StreamExt};
use inbox_api::mesh::MeshView;
use inbox_api::wire::{ClientMessage, ServerMessage, FRAME_LIMIT, PROTOCOL};
use inbox_api::{Command, Event, Fault};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{self, HeaderValue};
use tokio_tungstenite::tungstenite::http::{Request, Uri};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::{AI_ASK, Link, MESH_ASK, Out, Outcome, Service, Shared, Step, Target, Targets, new_key, pin};

/// The socket a connection gives: plain ws over TCP on this computer, TLS to another server.
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
/// The first wait before another attempt, doubled each failure.
const WAIT: Duration = Duration::from_millis(100);
/// How long one address has to answer, its hello included.
const CONNECT: Duration = Duration::from_secs(3);
/// How long the next address waits before it is started beside the one tried first.
const RACE: Duration = Duration::from_millis(150);
/// How many of a server's addresses may be tried at once.
const RACED: usize = 4;
/// A service not heard from for this long is hung (it pings every 20 s): the link is lost.
const SILENT: Duration = Duration::from_secs(60);
/// How soon it's heard from after this computer wakes, having been asked.
const AFTER_WAKE: Duration = Duration::from_secs(10);
/// How often those are looked at.
const LOOK: Duration = Duration::from_secs(5);
/// The longest wait between attempts.
const MAX_WAIT: Duration = Duration::from_secs(5);
/// The first wait before another try at the next-best server, doubled each failure.
const WARM_WAIT: Duration = Duration::from_secs(1);
/// The longest wait between those.
const WARM_MAX: Duration = Duration::from_secs(60);

/// The link's thread and how commands reach it.
pub(crate) struct Transport {
    out: mpsc::UnboundedSender<Out>,
    /// Signalled when the thread is done, so stop_within waits without polling.
    finished: std::sync::mpsc::Receiver<()>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Transport {
    /// Connects to `target` now, and again whenever the link is lost.
    pub(crate) fn connect(target: Target, shared: Arc<Shared>) -> Transport {
        spawn(Desk::new(Source::Target(target)), shared)
    }

    /// Asks for the target of the first connection and of each reconnect: it may start the service.
    pub(crate) fn find(find: Finder, shared: Arc<Shared>) -> Transport {
        spawn(Desk::new(Source::Find(Some(find))), shared)
    }

    /// Hands a command or the stop to the thread; false when it has already gone.
    pub(crate) fn send(&self, out: Out) -> bool {
        self.out.send(out).is_ok()
    }

    /// Waits up to `limit` for the thread to close the link and finish. True when it did.
    pub(crate) fn stop_within(&mut self, limit: Duration) -> bool {
        let finished = match self.finished.recv_timeout(limit) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => true,
            // The signal can be in flight while the thread has already finished.
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => self.join.as_ref().is_none_or(|join| join.is_finished()),
        };
        if !finished {
            return false;
        }
        self.join();
        true
    }

    /// Waits for the thread to finish, without a limit.
    pub(crate) fn join(&mut self) {
        if let Some(join) = self.join.take() {
            let _finished = join.join();
        }
    }
}

/// Starts the transport thread; it lives until the link is closed for good.
fn spawn(desk: Desk, shared: Arc<Shared>) -> Transport {
    let (out, commands) = mpsc::unbounded_channel();
    let (signal, finished) = std::sync::mpsc::channel();
    let thread = {
        let shared = shared.clone();
        std::thread::Builder::new().name("inbox-link".into()).spawn(move || {
            match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => {
                    runtime.block_on(run(desk, shared, commands));
                    // A search for the service still under way is left to end by itself.
                    runtime.shutdown_background();
                }
                Err(_) => {
                    shared.post(Event::StartupFailed(Fault::Closed));
                    shared.finish();
                }
            }
            let _done = signal.send(());
        })
    };
    match thread {
        Ok(join) => Transport { out, finished, join: Some(join) },
        Err(_) => {
            shared.post(Event::StartupFailed(Fault::Closed));
            shared.finish();
            Transport { out, finished, join: None }
        }
    }
}

/// Where the next connection's target comes from.
enum Source {
    /// One target, reused for every attempt.
    Target(Target),
    /// Asked again on every attempt; it may start the service. None while it is being asked.
    Find(Option<Finder>),
}

/// The targets, taken to a blocking thread and back.
type Finder = Box<dyn Targets>;

/// The targets that choose the next link, and a look at the next-best server that is still out on
/// the blocking pool. Neither may hold up the link in use: a look's answer is taken between
/// frames, and the one place the link waits for the targets is when there is no link to hold up.
struct Desk {
    source: Source,
    /// The targets out on a look: it brings them back, and says which target it would keep beside.
    pending: Option<oneshot::Receiver<(Finder, Option<Target>)>>,
    /// The target the running look is beside, so its answer is not used after a move.
    looked: Option<Target>,
}

impl Desk {
    fn new(source: Source) -> Desk {
        Desk { source, pending: None, looked: None }
    }

    /// Whether the targets choose among servers, rather than this one alone.
    fn chooses(&self) -> bool {
        matches!(self.source, Source::Find(_))
    }

    /// Starts a look at the next-best target, unless one is still out, and hands it to the blocking
    /// pool. True when the targets were dealt with (asked, or nothing to ask): the link does not ask
    /// again for the same state.
    fn look(&mut self, mesh: Option<MeshView>, current: &Target) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let Source::Find(slot) = &mut self.source else { return true };
        let Some(mut find) = slot.take() else { return true };
        let beside = current.clone();
        let current = current.clone();
        let (reply, answer) = oneshot::channel();
        let _running = tokio::task::spawn_blocking(move || {
            if let Some(mesh) = &mesh {
                find.told(mesh);
            }
            let next = find.standby(&current);
            let _answered = reply.send((find, next));
        });
        self.looked = Some(beside);
        self.pending = Some(answer);
        true
    }

    /// The look's answer, when it comes: the targets back, the next-best one they chose, and the
    /// target it was beside. Never ready when no look is out.
    async fn answer(&mut self) -> Option<(Finder, Option<Target>, Target)> {
        let done = match self.pending.as_mut() {
            Some(answer) => Some(answer.await.ok()),
            None => return std::future::pending().await,
        };
        self.pending = None;
        let looked = self.looked.take();
        let (find, next) = done.flatten()?;
        Some((find, next, looked?))
    }

    fn restore(&mut self, find: Finder) {
        if let Source::Find(slot) = &mut self.source {
            *slot = Some(find);
        }
    }

    /// Waits for a look still out, when there is one: the targets have to be back before they are
    /// asked anything else.
    async fn settle(&mut self) {
        if self.pending.is_some() {
            let _answered = self.answer().await;
        }
    }

    /// The next target, while commands given meanwhile are queued. None: the client was shut down.
    /// The only wait for the targets, and only when there is no link to hold up: a look still out
    /// has to bring them back first.
    async fn next(&mut self, last: Option<Outcome>, out: &mut mpsc::UnboundedReceiver<Out>, queue: &mut VecDeque<ClientMessage>) -> Option<Result<Target, Fault>> {
        self.settle().await;
        let find = match &mut self.source {
            Source::Target(target) => return Some(Ok(target.clone())),
            Source::Find(slot) => slot.take(),
        };
        let mut find: Finder = find?;
        let mut search = tokio::task::spawn_blocking(move || {
            let found = find.next(last.as_ref());
            (find, found)
        });
        loop {
            tokio::select! {
                done = &mut search => {
                    let Ok((find, found)) = done else { return Some(Err(Fault::Closed)) };
                    self.restore(find);
                    return Some(found);
                }
                next = out.recv() => match next {
                    Some(Out::Command(message)) => queue.push_back(message),
                    Some(Out::Stop) | None => return None,
                },
            }
        }
    }
}

/// Connects, waits out failures and reconnects until the client is shut down or stopped.
async fn run(mut desk: Desk, shared: Arc<Shared>, mut out: mpsc::UnboundedReceiver<Out>) {
    let mut queue: VecDeque<ClientMessage> = VecDeque::new();
    let mut wait = WAIT;
    // A connection was open once: from then on, nothing but a refusal ends the client.
    let mut opened = false;
    // The credential last refused: refused again, it is not a registration that had changed.
    let mut refused: Option<Target> = None;
    // How the last attempt ended, for what chooses the next.
    let mut last: Option<Outcome> = None;
    let mut warm = Warm::default();
    loop {
        if shared.closing() {
            warm.stop();
            shared.finish();
            return;
        }
        let ending = link(&mut desk, &shared, &mut warm, &mut out, &mut queue, &mut opened, &mut last, &mut refused).await;
        if matches!(ending, Ending::Done) {
            warm.stop();
            shared.finish();
            return;
        }
        if shared.is_open() {
            // The last connection worked: start short again.
            wait = WAIT;
            opened = true;
            refused = None;
        }
        shared.set_link(if opened { Link::Lost } else { Link::Connecting });
        // The app shows the link: it looks when it's woken.
        (shared.wake)();
        if rest(&mut out, &mut queue, wait).await {
            warm.stop();
            shared.finish();
            return;
        }
        wait = (wait * 2).min(MAX_WAIT);
    }
}

/// One link: a standby moved to, or a target connected; until it ends without one to move to.
#[allow(clippy::too_many_arguments, reason = "the transport's own state, as the loop keeps it")]
async fn link(
    desk: &mut Desk,
    shared: &Arc<Shared>,
    warm: &mut Warm,
    out: &mut mpsc::UnboundedReceiver<Out>,
    queue: &mut VecDeque<ClientMessage>,
    opened: &mut bool,
    last: &mut Option<Outcome>,
    refused: &mut Option<Target>,
) -> Ending {
    loop {
        let (socket, target, hello) = if warm.ready() {
            // The next-best server was kept ready: this is a move, not a reconnection.
            let Some((socket, target, service)) = warm.take().await else { return Ending::Lost };
            shared.adopt(service);
            (socket, target, None)
        } else {
            // A credential another service may now take (it was restarted, or registered again)
            // is looked for once more.
            'found: loop {
                let target = match desk.next(last.clone(), out, queue).await {
                    None => return Ending::Done,
                    // The profile can't be opened, or is another program's: said once. Anything else
                    // (the service starting slowly, this computer waking) is tried again.
                    Some(Err(fault)) if !*opened && matches!(fault, Fault::Busy | Fault::Invalid | Fault::Storage) => {
                        shared.post(Event::StartupFailed(fault));
                        return Ending::Done;
                    }
                    Some(Err(_)) => return Ending::Lost,
                    Some(Ok(target)) => target,
                };
                let Some(attempt) = attempt(&target) else {
                    // A target that is not this computer's service over plain ws, or another server
                    // over wss, is refused before anything is sent: no frame of mail leaves this
                    // computer for a host it can't prove.
                    shared.post(Event::StartupFailed(Fault::Invalid));
                    return Ending::Done;
                };
                match connect(attempt, &target, desk, last.clone(), out, queue).await {
                    Connected::Socket(socket, hello) => break 'found (socket, target, Some(hello)),
                    Connected::Refused if refused.as_ref() == Some(&target) || !desk.chooses() => {
                        // Not a credential this service takes: trying it again can't help.
                        shared.set_link(Link::Unauthorized);
                        return Ending::Done;
                    }
                    Connected::Refused => {
                        // Another service may have registered since: look once more.
                        *refused = Some(target);
                        *last = Some(Outcome::Refused);
                        continue 'found;
                    }
                    Connected::WrongKey => {
                        *last = Some(Outcome::WrongKey);
                        return Ending::Lost;
                    }
                    Connected::Failed => {
                        *last = Some(Outcome::Unreachable);
                        return Ending::Lost;
                    }
                    Connected::Stopped => return Ending::Done,
                }
            }
        };
        if let Some(hello) = hello {
            // The hello that won: this connection is open from here.
            match shared.receive(hello.as_str()) {
                Step::Next => {}
                Step::End => return Ending::Done,
                Step::Lost => return Ending::Lost,
            }
        }
        let ending = session(*socket, &target, shared, desk, warm, out, queue).await;
        if shared.is_open() {
            *opened = true;
        }
        *last = Some(if shared.is_open() { Outcome::Lost { server: shared.server() } } else { Outcome::Unreachable });
        if matches!(ending, Ending::Done) {
            return ending;
        }
        resend(shared, queue);
        // With no server kept ready, the caller waits out the failure as it always has.
        if !warm.ready() {
            return Ending::Lost;
        }
    }
}

/// What was written and not answered goes back, in the order it was asked, to be asked again on
/// the next link: the same key makes the repeat harmless on a server that already did it.
fn resend(shared: &Shared, queue: &mut VecDeque<ClientMessage>) {
    for message in shared.unsent().into_iter().rev() {
        queue.push_front(message);
    }
}

/// How one connection ended.
enum Ending {
    /// The connection failed or was closed without the client asking: reconnect.
    Lost,
    /// The client is finished: there is nothing to reconnect to.
    Done,
}

/// How an attempt to connect ended.
enum Connected {
    /// It said hello: the socket, and the hello frame.
    Socket(Box<Socket>, String),
    /// The service took the connection and not the credential.
    Refused,
    /// Its certificate's key was not the one expected.
    WrongKey,
    Failed,
    /// The client was shut down.
    Stopped,
}

/// A connection to make: the upgrade request, and the TLS it goes over when its key must be met.
struct Attempt {
    request: Request<()>,
    /// None: plain ws on this computer, or wss through the ordinary roots (the tunnel).
    tls: Option<pin::Pinned>,
}

/// The upgrade request for `target`, when it is one this client may connect to: plain ws only on
/// this computer, wss to another server. Any other scheme or host is refused.
fn attempt(target: &Target) -> Option<Attempt> {
    let uri: Uri = target.url.parse().ok()?;
    let host = uri.host();
    let tls = match (uri.scheme_str(), target.pin.as_deref()) {
        (Some("ws"), None) if host == Some("127.0.0.1") => None,
        // Another server over TLS, held to its key or reached through an ordinary certificate.
        (Some("wss"), Some(pin)) => Some(pin::pinned(pin)),
        (Some("wss"), None) => None,
        _ => return None,
    };
    let mut request = target.url.as_str().into_client_request().ok()?;
    if let Some(token) = target.token.as_deref() {
        let mut value = HeaderValue::from_bytes(format!("Bearer {token}").as_bytes()).ok()?;
        // Kept out of any Debug of the request.
        value.set_sensitive(true);
        request.headers_mut().insert(header::AUTHORIZATION, value);
    }
    Some(Attempt { request, tls })
}

/// Why an attempt didn't open a link.
enum OpenError {
    Refused,
    WrongKey,
    Failed,
}

/// A socket that opened and said hello.
type Opened = (Box<Socket>, String);

/// Connects within `deadline` and waits for the hello, which says which server answered.
async fn open(attempt: Attempt, deadline: tokio::time::Instant) -> Result<Opened, OpenError> {
    let wrong = attempt.tls.as_ref().map(|pinned| pinned.wrong.clone());
    let connector = attempt.tls.map(|pinned| pinned.connector);
    let connected = tokio::time::timeout_at(deadline, tokio_tungstenite::connect_async_tls_with_config(attempt.request, Some(config()), true, connector)).await;
    let (mut socket, _response) = match connected {
        Ok(Ok(opened)) => opened,
        Ok(Err(Error::Http(response))) if matches!(response.status().as_u16(), 401 | 403) => return Err(OpenError::Refused),
        _ => {
            return Err(if wrong.is_some_and(|wrong| wrong.load(Ordering::Acquire)) { OpenError::WrongKey } else { OpenError::Failed });
        }
    };
    let frame = loop {
        match tokio::time::timeout_at(deadline, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => break text,
            // Pings and pongs before the hello are the websocket's, not the protocol's.
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)))) => {}
            _ => return Err(OpenError::Failed),
        }
    };
    if matches!(serde_json::from_str::<ServerMessage>(frame.as_str()), Ok(ServerMessage::Hello { .. })) {
        Ok((Box::new(socket), frame.to_string()))
    } else {
        Err(OpenError::Failed)
    }
}

/// Connects to the first address that opens and says hello, while commands given meanwhile are
/// queued: `first` at once, then each address the targets offer next 150 ms after the one before,
/// the first hello winning.
async fn connect(first: Attempt, target: &Target, desk: &mut Desk, last: Option<Outcome>, out: &mut mpsc::UnboundedReceiver<Out>, queue: &mut VecDeque<ClientMessage>) -> Connected {
    let deadline = tokio::time::Instant::now() + CONNECT;
    let mut ways: FuturesUnordered<tokio::task::JoinHandle<Result<Opened, OpenError>>> = FuturesUnordered::new();
    let mut tried = vec![target.clone()];
    let mut asked = false;
    // The first address that failed, for what the targets are told when none opens; and the last,
    // which the next address is chosen by.
    let mut failure: Option<OpenError> = None;
    let mut last = last;
    ways.push(tokio::spawn(open(first, deadline)));
    let mut due = tokio::time::Instant::now() + RACE;
    loop {
        let mut opened = None;
        let mut stopped = false;
        tokio::select! {
            done = ways.next(), if !ways.is_empty() => match done {
                Some(Ok(Ok(way))) => opened = Some(way),
                Some(Ok(Err(error))) => {
                    last = Some(match error {
                        OpenError::Refused => Outcome::Refused,
                        OpenError::WrongKey => Outcome::WrongKey,
                        OpenError::Failed => Outcome::Unreachable,
                    });
                    failure.get_or_insert(error);
                    // Another address may answer at once.
                    due = tokio::time::Instant::now();
                }
                Some(Err(_)) => {
                    last = Some(Outcome::Unreachable);
                    failure.get_or_insert(OpenError::Failed);
                    due = tokio::time::Instant::now();
                }
                None => {}
            },
            () = tokio::time::sleep_until(due), if !asked => {
                if ways.len() >= RACED {
                    due = tokio::time::Instant::now() + RACE;
                } else {
                    match desk.next(last.clone(), out, queue).await {
                        None => stopped = true,
                        // The target it has just given again, or an error: there is no other address.
                        Some(Err(_)) => asked = true,
                        Some(Ok(next)) if tried.contains(&next) => asked = true,
                        Some(Ok(next)) => match attempt(&next) {
                            Some(planned) => {
                                tried.push(next);
                                ways.push(tokio::spawn(open(planned, deadline)));
                                due = tokio::time::Instant::now() + RACE;
                            }
                            None => asked = true,
                        },
                    }
                }
            }
            next = out.recv() => match next {
                Some(Out::Command(message)) => queue.push_back(message),
                Some(Out::Stop) | None => stopped = true,
            },
            () = tokio::time::sleep_until(deadline) => break,
        }
        if let Some((socket, hello)) = opened {
            for way in ways {
                way.abort();
            }
            return Connected::Socket(socket, hello);
        }
        if stopped {
            for way in ways {
                way.abort();
            }
            return Connected::Stopped;
        }
        if ways.is_empty() && asked {
            break;
        }
    }
    for way in ways {
        way.abort();
    }
    match failure {
        Some(OpenError::Refused) => Connected::Refused,
        Some(OpenError::WrongKey) => Connected::WrongKey,
        _ => Connected::Failed,
    }
}

/// One connection: reads frames, writes queued commands once the service has said hello, and
/// keeps the socket's halves apart so a write never stops the reading.
async fn session(
    socket: Socket,
    target: &Target,
    shared: &Arc<Shared>,
    desk: &mut Desk,
    warm: &mut Warm,
    out: &mut mpsc::UnboundedReceiver<Out>,
    queue: &mut VecDeque<ClientMessage>,
) -> Ending {
    let (sink, mut stream) = socket.split();
    let (frames, waiting) = mpsc::unbounded_channel();
    let writer = tokio::spawn(write(sink, waiting));
    let mut heard = tokio::time::Instant::now();
    let mut patience = SILENT;
    let mut look = tokio::time::interval(LOOK);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut looked = (heard, SystemTime::now());
    // The servers as this connection has heard them, and what the targets were last told.
    let mut known = None;
    let mut told = shared.mesh_serial();
    let mut asked_mesh = false;
    let mut asked_ai = false;
    // The next-best target a look chose, when it came back while this loop was reading.
    let mut chosen = None;
    let ending = loop {
        tokio::select! {
            answer = desk.answer() => chosen = answer,
            next = out.recv() => match next {
                Some(Out::Command(message)) => queue.push_back(message),
                Some(Out::Stop) | None => break Ending::Done,
            },
            _ = look.tick() => {
                let now = (tokio::time::Instant::now(), SystemTime::now());
                // The wall clock went on without this one: this computer slept. What it left
                // connected is asked for a word rather than taken as it was.
                let wall = now.1.duration_since(looked.1).unwrap_or_default();
                let slept = wall > now.0 - looked.0 + LOOK * 2;
                looked = now;
                if slept {
                    heard = now.0;
                    patience = AFTER_WAKE;
                    let _queued = frames.send(Frame::Ping);
                } else if heard.elapsed() >= patience {
                    break Ending::Lost;
                }
                continue;
            },
            frame = stream.next() => {
                heard = tokio::time::Instant::now();
                patience = SILENT;
                match frame {
                    Some(Ok(Message::Text(text))) => match shared.receive(text.as_str()) {
                        Step::Next => {}
                        Step::Lost => break Ending::Lost,
                        Step::End => break Ending::Done,
                    },
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break Ending::Lost,
                    // Pings and pongs are answered by tungstenite itself; nothing else is ours.
                    Some(Ok(_)) => {}
                }
            },
        }
        // A look that came back while this loop was reading: its targets are here again, and the
        // server it would keep beside this one is kept (unless the link moved meanwhile).
        if let Some((find, next, beside)) = chosen.take() {
            desk.restore(find);
            if &beside == target {
                warm.keep(next.filter(|next| next != target));
            }
        }
        if shared.is_open() {
            // Aplos pushes, once on each connection (an older service answers Invalid, unheard).
            if !asked_ai {
                asked_ai = true;
                let message = ClientMessage { id: AI_ASK, at: None, key: None, command: Command::AiSubscribe };
                if let Ok(text) = serde_json::to_string(&message) {
                    let _asked = frames.send(Frame::Text(text));
                }
            }
            // A service with an id is asked which servers there are, once on each connection: it
            // answers with the view, and from then on this connection hears each change to it.
            if !asked_mesh && shared.server().is_some() {
                asked_mesh = true;
                let message = ClientMessage { id: MESH_ASK, at: None, key: Some(new_key()), command: Command::Mesh };
                if let Ok(text) = serde_json::to_string(&message) {
                    let _asked = frames.send(Frame::Text(text));
                }
            }
            // What chooses the next link hears what this one says the servers are, after each hello
            // and each change, and looks for the one to keep ready beside this. The look runs off
            // this thread: a slow answer must not hold up a request.
            let service = shared.service();
            let serial = shared.mesh_serial();
            if (service != known || serial != told) && desk.look(shared.mesh(), target) {
                known = service;
                told = serial;
            }
            let here = shared.server();
            while let Some(message) = queue.pop_front() {
                let id = message.id;
                // Written and unanswered, or never written: it goes to this server only when it may.
                // Another server's numbers are not this one's to act on, and a command that is
                // another's alone is not repeated here.
                if !message.command.portable() && message.at.is_some() && message.at != here {
                    shared.reply(id, Err(Fault::Closed));
                    continue;
                }
                let mut message = message;
                // A command given before this link opened names the server it is written to.
                if message.at.is_none() && !message.command.portable() && let Some(server) = here.as_deref() {
                    message.at = Some(server.to_owned());
                }
                match serde_json::to_string(&message) {
                    Ok(text) if text.len() <= FRAME_LIMIT => {
                        // Written before it leaves: a failed link answers it, or asks it again.
                        shared.sent(message);
                        let _queued = frames.send(Frame::Text(text));
                    }
                    // A command that cannot be a frame is refused now rather than lost.
                    _ => shared.reply(id, Err(Fault::Invalid)),
                }
            }
        }
    };
    match ending {
        Ending::Done => {
            let _closing = frames.send(Frame::Close);
            let _finished = writer.await;
        }
        Ending::Lost => writer.abort(),
    }
    ending
}

/// What the writer sends: one command's frame, a ping, or the close that ends the link.
enum Frame {
    Text(String),
    Ping,
    Close,
}

/// Writes frames in the order they were queued, apart from the reader.
async fn write(mut sink: SplitSink<Socket, Message>, mut frames: mpsc::UnboundedReceiver<Frame>) {
    while let Some(frame) = frames.recv().await {
        match frame {
            Frame::Text(text) => {
                if sink.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            Frame::Ping => {
                if sink.send(Message::Ping(Default::default())).await.is_err() {
                    return;
                }
            }
            Frame::Close => {
                let _closed = sink.send(Message::Close(None)).await;
                return;
            }
        }
    }
}

/// Waits out a failed connection, queueing the commands that arrive meanwhile (after the ones
/// already queued). True when the client was shut down.
async fn rest(out: &mut mpsc::UnboundedReceiver<Out>, queue: &mut VecDeque<ClientMessage>, wait: Duration) -> bool {
    let sleep = tokio::time::sleep(wait);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep => return false,
            next = out.recv() => match next {
                Some(Out::Command(message)) => queue.push_back(message),
                Some(Out::Stop) | None => return true,
            },
        }
    }
}

/// The next-best server, kept connected beside this one: authenticated, hello and ready heard,
/// pings answered, nothing read through it, so a lost link moves to it in one step.
#[derive(Default)]
struct Warm {
    /// The target the task was given; compared so a change of list does not restart it.
    target: Option<Target>,
    /// Whether it has said hello and ready, and can be moved to now.
    ready: Arc<AtomicBool>,
    calls: Option<mpsc::UnboundedSender<WarmCall>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

enum WarmCall {
    /// Stop holding the socket and give it to the link that moves to it.
    Take(oneshot::Sender<Option<(Box<Socket>, Service)>>),
    Stop,
}

impl Warm {
    fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Keeps `target` connected beside this one; None leaves nothing beside it.
    fn keep(&mut self, target: Option<Target>) {
        if target == self.target && (target.is_none() || self.task.is_some()) {
            return;
        }
        self.stop();
        let Some(target) = target else { return };
        let ready = Arc::new(AtomicBool::new(false));
        let (calls, inbox) = mpsc::unbounded_channel();
        self.target = Some(target.clone());
        self.ready = ready.clone();
        self.calls = Some(calls);
        self.task = Some(tokio::spawn(keep_warm(target, ready, inbox)));
    }

    fn stop(&mut self) {
        if let Some(calls) = self.calls.take() {
            let _stopped = calls.send(WarmCall::Stop);
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.ready.store(false, Ordering::Release);
        self.target = None;
    }

    /// Moves to the server kept ready: its socket, the target it was reached at, and what it said
    /// it is.
    async fn take(&mut self) -> Option<(Box<Socket>, Target, Service)> {
        if !self.ready() {
            return None;
        }
        let target = self.target.clone()?;
        let (answer, taken) = oneshot::channel();
        self.calls.as_ref()?.send(WarmCall::Take(answer)).ok()?;
        let given = taken.await.ok().flatten();
        self.stop();
        given.map(|(socket, service)| (socket, target, service))
    }
}

/// Connects and waits for hello and ready, then holds the socket quiet; another try after a
/// failure, 1 s apart and then further, to 60 s.
async fn keep_warm(target: Target, ready: Arc<AtomicBool>, mut calls: mpsc::UnboundedReceiver<WarmCall>) {
    let mut wait = WARM_WAIT;
    loop {
        let Some(planned) = attempt(&target) else { return };
        let opening = open_warm(planned, tokio::time::Instant::now() + CONNECT);
        tokio::pin!(opening);
        let opened = tokio::select! {
            done = &mut opening => done,
            call = calls.recv() => match call {
                Some(WarmCall::Take(answer)) => {
                    let _gave = answer.send(None);
                    return;
                }
                Some(WarmCall::Stop) | None => return,
            },
        };
        let Some((socket, service)) = opened else {
            if rest_warm(&mut calls, wait).await {
                return;
            }
            wait = (wait * 2).min(WARM_MAX);
            continue;
        };
        wait = WARM_WAIT;
        ready.store(true, Ordering::Release);
        let held = hold(socket, service, &mut calls).await;
        ready.store(false, Ordering::Release);
        match held {
            Held::Taken | Held::Done => return,
            Held::Lost => {}
        }
        // It was up and went: another try soon, then the wait grows as a failed one does.
        if rest_warm(&mut calls, WARM_WAIT).await {
            return;
        }
    }
}

/// A standby that said hello and ready but stopped before the link moved to it.
enum Held {
    Lost,
    Taken,
    Done,
}

/// Reads the standby's frames (its pings are answered) and gives its socket up when the link
/// moves to it.
async fn hold(mut socket: Box<Socket>, service: Service, calls: &mut mpsc::UnboundedReceiver<WarmCall>) -> Held {
    enum Heard {
        Frame(Option<Result<Message, Error>>),
        Call(Option<WarmCall>),
    }
    loop {
        let heard = tokio::select! {
            frame = socket.next() => Heard::Frame(frame),
            call = calls.recv() => Heard::Call(call),
        };
        match heard {
            Heard::Frame(Some(Ok(Message::Text(text)))) => {
                // Nothing is asked of a standby, so only the service going away is news.
                if matches!(serde_json::from_str::<ServerMessage>(text.as_str()), Ok(ServerMessage::Stopped | ServerMessage::StartupFailed { .. })) {
                    return Held::Lost;
                }
            }
            Heard::Frame(Some(Ok(_))) => {}
            Heard::Frame(_) => return Held::Lost,
            Heard::Call(Some(WarmCall::Take(answer))) => {
                let _given = answer.send(Some((socket, service)));
                return Held::Taken;
            }
            Heard::Call(Some(WarmCall::Stop) | None) => return Held::Done,
        }
    }
}

/// Waits out a failed attempt at the next-best server: a Take is answered with nothing (there was
/// no socket to give), a Stop ends the task. True when the task should end.
async fn rest_warm(calls: &mut mpsc::UnboundedReceiver<WarmCall>, wait: Duration) -> bool {
    let sleep = tokio::time::sleep(wait);
    tokio::pin!(sleep);
    tokio::select! {
        () = &mut sleep => false,
        call = calls.recv() => match call {
            Some(WarmCall::Take(answer)) => {
                let _gave = answer.send(None);
                true
            }
            Some(WarmCall::Stop) | None => true,
        },
    }
}

/// Connects within `deadline` and waits for hello and ready: from then on the socket is only kept
/// alive and quiet.
async fn open_warm(attempt: Attempt, deadline: tokio::time::Instant) -> Option<(Box<Socket>, Service)> {
    let connector = attempt.tls.map(|pinned| pinned.connector);
    let connected = tokio::time::timeout_at(deadline, tokio_tungstenite::connect_async_tls_with_config(attempt.request, Some(config()), true, connector)).await;
    let Ok(Ok((mut socket, _response))) = connected else { return None };
    let mut service = None;
    loop {
        let frame = match tokio::time::timeout_at(deadline, socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => text,
            // Pings and pongs before hello and ready are the websocket's, not the protocol's.
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)))) => continue,
            _ => return None,
        };
        match serde_json::from_str::<ServerMessage>(frame.as_str()) {
            Ok(ServerMessage::Hello { protocol, version, server, local, .. }) => {
                if protocol != PROTOCOL {
                    return None;
                }
                service = Some(Service { protocol, version, server, local });
            }
            Ok(ServerMessage::Ready) => return service.map(|service| (Box::new(socket), service)),
            Ok(ServerMessage::StartupFailed { .. } | ServerMessage::Stopped) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

/// Reads frames up to FRAME_LIMIT, so a big answer from the service is not cut short; what the
/// client writes is checked against the same limit before it goes.
fn config() -> WebSocketConfig {
    WebSocketConfig::default().max_message_size(Some(FRAME_LIMIT)).max_frame_size(Some(FRAME_LIMIT))
}
