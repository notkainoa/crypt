//! Taking connections: HTTP/1 only, with a bound on every wait and on how many are open.
//!
//! Anyone who can reach a listener can open connections to it, so one that has not signed in is
//! worth little: it must sign in within a while, and gives way to a newer one when there are many.
//! One that has signed in keeps its place for as long as it is signed in, but no device keeps more
//! than a few, and all the devices together leave places for this computer's own programs. The
//! listeners have places of their own, so the tunnel's visitors can't take this computer's, nor the
//! other servers' network theirs; there, one address has few of those that aren't signed in.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tower_service::Service as _;

use crate::guard::{Guard, Principal, Standing, Via};

/// How long a request's head may take to arrive, and how long an idle connection is kept once it has
/// signed in: longer than a proxy keeps its own.
const HEAD: Duration = Duration::from_secs(120);
/// How long a connection may stay without being signed in. Then it answers what it is answering and
/// closes, within LAST.
const ANONYMOUS: Duration = Duration::from_secs(30);
const LAST: Duration = Duration::from_secs(15);
/// The most a request's head may be, in bytes: the longest headers the guard reads, several times.
const HEAD_MAX: usize = 64 * 1024;
/// How long to wait after a connection could not be taken (no more files may be open).
const PAUSE: Duration = Duration::from_millis(100);
/// The open files asked for: macOS allows a process no more than this (OPEN_MAX), and starts an
/// app's with 256.
const FILES: u64 = 10_240;
/// With fewer than this, the places are few.
const ROOMY: u64 = 1_024;

/// How many connections one listener keeps, how many of them may not be signed in, and how many the
/// devices signed in may keep together: the rest stay for this computer's own programs, and for
/// whoever signs in next. A visitor through the tunnel costs this process two open files: its own
/// end of the forwarding and this.
#[derive(Clone, Copy)]
struct Caps {
    all: usize,
    anonymous: usize,
    devices: usize,
}

/// The connections one device keeps at each listener. More are answered, as one that isn't signed
/// in: they close after a while, and give way.
const DEVICE: usize = 24;
/// The connections that aren't signed in one address keeps at the mesh's listener: one more ends its
/// own oldest, and nobody else's.
const ADDRESS: usize = 16;

/// The places of the listeners: 256 connections, and the mesh's 96.
pub struct Places {
    loopback: Arc<Pool>,
    tunnel: Arc<Pool>,
    mesh: Arc<Pool>,
}

impl Places {
    /// Places for as many open files as this process may have.
    pub fn new(files: u64, guard: Arc<Guard>) -> Places {
        let (loopback, tunnel, mesh) = if files >= ROOMY {
            (Caps { all: 160, anonymous: 128, devices: 112 }, Caps { all: 96, anonymous: 64, devices: 80 }, Caps { all: 96, anonymous: 48, devices: 48 })
        } else {
            (Caps { all: 48, anonymous: 32, devices: 28 }, Caps { all: 24, anonymous: 12, devices: 16 }, Caps { all: 24, anonymous: 12, devices: 8 })
        };
        let pool = |caps| Arc::new(Pool::new(caps, guard.clone()));
        Places { loopback: pool(loopback), tunnel: pool(tunnel), mesh: pool(mesh) }
    }

    /// A place for a connection from an address, at the mesh's listener.
    pub(crate) fn admit_from(&self, via: Via, from: IpAddr) -> Option<Arc<Place>> {
        self.pool(via).admit(via, Some(from))
    }

    /// Ends one that isn't signed in, to have its files back.
    pub(crate) fn give_up_one(&self, via: Via) {
        self.pool(via).give_up_one();
    }

    /// Ends every connection whose last request wouldn't be let in any more, whatever it is sending.
    pub(crate) fn end_fallen(&self, via: Via) {
        self.pool(via).end_fallen();
    }

    fn pool(&self, via: Via) -> &Arc<Pool> {
        match via {
            Via::Loopback => &self.loopback,
            Via::Tunnel => &self.tunnel,
            Via::Mesh => &self.mesh,
        }
    }
}

struct Pool {
    caps: Caps,
    guard: Arc<Guard>,
    open: Mutex<Open>,
}

#[derive(Default)]
struct Open {
    next: u64,
    /// Oldest first.
    places: BTreeMap<u64, Entry>,
}

struct Entry {
    /// What its last signed-in request was let in by; it keeps its place while that stands.
    signed_in: Option<Standing>,
    /// Where it came from, at the mesh's listener.
    from: Option<IpAddr>,
    ended: Arc<Notify>,
}

impl Pool {
    fn new(caps: Caps, guard: Arc<Guard>) -> Pool {
        Pool { caps, guard, open: Mutex::new(Open::default()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Open> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forgets what no longer stands: a device signed out since, an old password.
    fn forget(&self, open: &mut Open) {
        for entry in open.places.values_mut() {
            if entry.signed_in.as_ref().is_some_and(|standing| !self.guard.stands(standing)) {
                entry.signed_in = None;
            }
        }
    }

    /// A place for a new connection. When there are too many, the oldest that is not signed in
    /// gives way; None when every place is a signed-in connection's.
    fn admit(self: &Arc<Pool>, via: Via, from: Option<IpAddr>) -> Option<Arc<Place>> {
        let mut open = self.lock();
        let anonymous = |open: &Open| open.places.values().filter(|entry| entry.signed_in.is_none()).count();
        if from.is_some() {
            let theirs = |entry: &Entry| entry.signed_in.is_none() && entry.from == from;
            if open.places.values().filter(|entry| theirs(entry)).count() >= ADDRESS {
                self.forget(&mut open);
                end(&mut open, theirs);
            }
        }
        if anonymous(&open) >= self.caps.anonymous || open.places.len() >= self.caps.all {
            self.forget(&mut open);
            if !evict(&mut open) {
                return None;
            }
        }
        let id = open.next;
        open.next += 1;
        let ended = Arc::new(Notify::new());
        open.places.insert(id, Entry { signed_in: None, from, ended: ended.clone() });
        Some(Arc::new(Place { id, via, pool: self.clone(), ended }))
    }

    /// Ends the oldest connection that is not signed in, to have its files back.
    fn give_up_one(&self) {
        let mut open = self.lock();
        self.forget(&mut open);
        let _evicted = evict(&mut open);
    }

    /// Ends those that were signed in and wouldn't be now.
    fn end_fallen(&self) {
        let mut open = self.lock();
        while end(&mut open, |entry| entry.signed_in.as_ref().is_some_and(|standing| !self.guard.stands(standing))) {}
    }
}

/// Ends the oldest connection that is not signed in; false when there is none.
fn evict(open: &mut Open) -> bool {
    end(open, |entry| entry.signed_in.is_none())
}

/// Ends the oldest connection of some; false when there is none.
fn end(open: &mut Open, which: impl Fn(&Entry) -> bool) -> bool {
    let Some(id) = open.places.iter().find(|(_, entry)| which(entry)).map(|(id, _)| *id) else { return false };
    if let Some(entry) = open.places.remove(&id) {
        entry.ended.notify_one();
    }
    true
}

/// One connection's place, given back when the connection and what it became (a socket) are gone.
pub struct Place {
    id: u64,
    pub via: Via,
    pool: Arc<Pool>,
    ended: Arc<Notify>,
}

impl Place {
    /// A request on this connection was let in by this: it keeps its place from here, while that
    /// stands and its device keeps no more than its share.
    pub fn signed_in(&self, standing: &Standing) {
        let mut open = self.pool.lock();
        let theirs = |entry: &Entry| entry.signed_in.as_ref().is_some_and(|other| other.principal() == standing.principal());
        let Some(entry) = open.places.get(&self.id) else { return };
        if !theirs(entry) && !standing.principal().is_local() {
            self.pool.forget(&mut open);
            let others = || open.places.iter().filter(|(id, _)| **id != self.id).map(|(_, entry)| entry);
            // The other servers have each their own share, and none of the devices'.
            let device = |principal: &Principal| !matches!(principal, Principal::Local | Principal::Peer(_));
            let devices = others().filter(|entry| entry.signed_in.as_ref().is_some_and(|other| device(other.principal()))).count();
            if device(standing.principal()) && devices >= self.pool.caps.devices || others().filter(|entry| theirs(entry)).count() >= DEVICE {
                return;
            }
        }
        if let Some(entry) = open.places.get_mut(&self.id) {
            entry.signed_in = Some(standing.clone());
        }
    }

    /// Whether another connection was given this one's place: what it became must end too.
    pub fn lost(&self) -> bool {
        !self.pool.lock().places.contains_key(&self.id)
    }

    /// Waits until another connection is given this one's place.
    pub(crate) async fn ended(&self) {
        self.ended.notified().await;
    }

    fn known(&self) -> bool {
        let mut open = self.pool.lock();
        self.pool.forget(&mut open);
        open.places.get(&self.id).is_some_and(|entry| entry.signed_in.is_some())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _entry = self.pool.lock().places.remove(&self.id);
    }
}

/// Raises the open files this process may have, and returns how many that is.
pub fn raise_files() -> u64 {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let now = getrlimit(Resource::Nofile);
        let wanted = now.maximum.map_or(FILES, |most| most.min(FILES));
        if now.current.is_some_and(|current| current < wanted)
            && let Err(error) = setrlimit(Resource::Nofile, Rlimit { current: Some(wanted), maximum: now.maximum })
        {
            crate::say!("inbox: the open files limit could not be raised: {error}");
        }
        getrlimit(Resource::Nofile).current.unwrap_or(u64::MAX)
    }
    #[cfg(not(unix))]
    FILES
}

/// Waits until the service closes.
async fn closed(closing: &mut watch::Receiver<bool>) {
    // Nobody left to say so is a closing too.
    let _said = closing.wait_for(|closing| *closing).await;
}

/// Serves one listener until `closing` is set, then lets the open connections finish what they are
/// answering. Dropped, it ends them.
pub async fn serve(listener: TcpListener, via: Via, app: Router, places: Arc<Places>, mut closing: watch::Receiver<bool>) {
    let pool = places.pool(via);
    let drains = closing.clone();
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            () = closed(&mut closing) => break,
            taken = listener.accept() => match taken {
                Ok((stream, _)) => {
                    if let Some(place) = pool.admit(via, None) {
                        // Small answers leave at once; without it they are only slower.
                        let _slower = stream.set_nodelay(true);
                        open.spawn(connection::<TcpStream>(stream, place, app.clone(), drains.clone(), |_request| {}));
                    }
                }
                Err(_) => {
                    // Most likely no more files may be open: a connection that isn't signed in
                    // gives its own up.
                    pool.give_up_one();
                    tokio::time::sleep(PAUSE).await;
                }
            },
            Some(_ended) = open.join_next(), if !open.is_empty() => {}
        }
    }
    drop(listener);
    while open.join_next().await.is_some() {}
}

/// Serves one connection, whatever carries it. `beside` puts what it proved beside each request.
pub(crate) async fn connection<S>(stream: S, place: Arc<Place>, app: Router, mut closing: watch::Receiver<bool>, beside: impl Fn(&mut Request<Incoming>) + Send + Sync + 'static)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let arrived = place.clone();
    let service = service_fn(move |mut request: Request<Incoming>| {
        request.extensions_mut().insert(arrived.clone());
        beside(&mut request);
        let mut app = app.clone();
        async move { Ok::<Response<Body>, Infallible>(match app.call(request.map(Body::new)).await { Ok(response) => response, Err(never) => match never {} }) }
    });
    let mut serving = std::pin::pin!(
        http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEAD)
            .max_buf_size(HEAD_MAX)
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
    );
    let mut look = std::pin::pin!(tokio::time::sleep(ANONYMOUS));
    let (mut draining, mut last) = (false, false);
    loop {
        tokio::select! {
            _ended = serving.as_mut() => return,
            () = place.ended.notified() => return,
            () = look.as_mut() => {
                let mut after = ANONYMOUS;
                if place.known() {
                    last = false;
                } else if last {
                    return;
                } else {
                    last = true;
                    after = LAST;
                    if !draining {
                        draining = true;
                        serving.as_mut().graceful_shutdown();
                    }
                }
                look.as_mut().reset(tokio::time::Instant::now() + after);
            }
            () = closed(&mut closing), if !draining => {
                draining = true;
                serving.as_mut().graceful_shutdown();
            }
        }
    }
}
