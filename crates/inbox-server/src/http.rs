//! The router: every request the service answers.
//!
//! One layer guards every route: the name it came for (421 for any other), the headers every
//! answer carries, the cap its body may reach, and a handler's panic answered as a 500. Who may
//! ask is decided per route: the health check, the sign-in page and a pairing link are open,
//! everything else needs a principal, and a few answers need one from this computer.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Extension, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post};
use futures_util::stream;
use futures_util::{FutureExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};

use crate::auth::{self, Auth, SessionKind};
use crate::connections::Place;
use crate::guard::{self, Guard, Host, Principal, Refused, Standing};
use crate::hub::{Asking, Connection, Held, Hub, Submitted};
use crate::image;
use crate::mesh;
use crate::pairing::Pairing;
use crate::tunnel;
use crate::web;

/// The largest body a request may send, but for the two routes that carry more.
const BODY_LIMIT: usize = 1024 * 1024;
/// The largest body anyone may send before signing in: a password or a device's name.
const SIGN_IN_LIMIT: usize = 8 * 1024;
/// How long a body may pause, and how long one sent before signing in may take altogether.
const BODY_PAUSE: Duration = Duration::from_secs(15);
const SIGN_IN_WAIT: Duration = Duration::from_secs(10);
/// How long any other body may take.
const BODY_WAIT: Duration = Duration::from_secs(600);
/// Bodies over BODY_LIMIT read at once, commands and files together.
const LARGE_BODIES: usize = 8;
/// The largest file /api/files takes.
const FILE_LIMIT: usize = 64 * 1024 * 1024;
/// Event streams and sockets open at once, the contract's limit for both together; how many of them
/// the other devices' may be together, so this computer's own programs always have some; and each
/// device's.
const STREAMS: usize = 64;
const DEVICES_STREAMS: usize = 48;
const DEVICE_STREAMS: usize = 8;
/// A socket is pinged this often, and closed when nothing came back for IDLE.
const PING_EVERY: Duration = Duration::from_secs(20);
const IDLE: Duration = Duration::from_secs(60);
/// How often an open stream or socket checks its principal again: a revoked device or a changed
/// password must close within the second.
const RECHECK: Duration = Duration::from_secs(1);
/// How long a client may take to read what it is sent, and how much longer for a large message, over
/// the slowest link it may be read through (bytes a second).
const SEND: Duration = Duration::from_secs(10);
const SLOWEST: u64 = 64 * 1024;
/// A comment on an idle event stream this often.
const SSE_PING: Duration = Duration::from_secs(15);

/// Everything a request needs: the engine, who may ask, and where the files are.
pub struct Served {
    pub hub: Hub,
    pub auth: Arc<Auth>,
    pub pairing: Pairing,
    pub remote: tunnel::Remote,
    pub guard: Arc<Guard>,
    /// This server among the person's others.
    pub mesh: Arc<mesh::Core>,
    pub streams: Arc<Streams>,
    pub site: web::Site,
    /// The phones to tell of new mail.
    pub push: crate::push::Push,
    /// The reader's public-only fetcher for /api/image; None when no client could be made.
    pub images: Option<reqwest::Client>,
    /// The reader's own store of pictures, asked before a sender's server is.
    pub pictures: inbox_store::image_cache::ImageDiskCache,
    pub port: u16,
    pub version: String,
    /// Set when the service should stop (POST /api/service/stop).
    pub stop: tokio::sync::watch::Sender<bool>,
}

/// Every route the service has.
pub fn router(served: Arc<Served>) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .route("/api/info", get(info))
        .route("/api/pair", post(pair))
        .route("/api/devices", get(devices))
        .route("/api/devices/{id}", delete(revoke))
        .route("/api/remote", get(remote_get).put(remote_put))
        .route("/api/password", get(password_get).post(password_set))
        .route("/api/hosts", get(hosts_get).put(hosts_put))
        .route("/api/service/stop", post(stop))
        .route("/api/connect", get(socket))
        .route("/api/command", post(command))
        .route("/api/events", get(events))
        .route("/api/image", get(image_get))
        .route("/api/files", post(files_post))
        .route("/api/files/{id}", get(files_get))
        .route("/login", get(login_form).post(login_post))
        .route("/auth/setup/{code}", get(setup).post(setup))
        .route("/auth/login", get(login_form).post(login_post))
        .route("/auth/logout", post(logout))
        .route("/auth/connect/{code}", get(connect_form).post(connect_post))
        .merge(crate::mesh::routes::api())
        .merge(crate::agents::routes())
        .merge(crate::push::routes())
        .fallback(site)
        .layer(middleware::from_fn_with_state(served.clone(), outer))
        .with_state(served)
}

/// The layer every request goes through: the name it came for, the body's declared size, the
/// headers every answer carries, and a handler's panic turned into a 500 rather than a dropped
/// connection.
async fn outer(State(served): State<Arc<Served>>, mut request: Request, next: Next) -> Response {
    // Every connection brings its place: without one there is no telling where it arrived.
    let Some(place) = request.extensions().get::<Arc<Place>>().cloned() else {
        return answered(empty(StatusCode::INTERNAL_SERVER_ERROR));
    };
    let Some(host) = served.guard.host(place.via, request.headers(), request.uri()) else {
        return answered(empty(StatusCode::MISDIRECTED_REQUEST));
    };
    // A proxy must identify its public name and attest TLS before authentication or any
    // command body (including WebSocket upgrade). Never use a client-supplied IP as proof.
    if !served.guard.credential_transport(&host, request.headers()) {
        return answered(error(StatusCode::FORBIDDEN, "Remote access requires HTTPS on an allowed host."));
    }
    // The password with every request is a device nobody was asked about and no list shows: from
    // elsewhere it signs a device out, and nothing more. (Signing in with it asks the person.)
    let signs_out = *request.method() == Method::DELETE && request.uri().path().starts_with("/api/devices/");
    if !matches!(host, Host::Loopback(_)) && !signs_out && basic(request.headers()) {
        return answered(error(StatusCode::UNAUTHORIZED, "unauthorized"));
    }
    if over_limit(request.method(), request.uri().path(), request.headers()) {
        return answered(empty(StatusCode::PAYLOAD_TOO_LARGE));
    }
    request.extensions_mut().insert(Arrival { host, place });
    let response = match std::panic::AssertUnwindSafe(next.run(request)).catch_unwind().await {
        Ok(response) => response,
        Err(_) => empty(StatusCode::INTERNAL_SERVER_ERROR),
    };
    answered(response)
}

/// Whether any Authorization header is the password's kind.
fn basic(headers: &HeaderMap) -> bool {
    headers.get_all(header::AUTHORIZATION).iter().any(|v| v.as_bytes().get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"basic")))
}

/// A new device is in: the page that shows the phones hears of one from elsewhere.
fn came(served: &Served, at: &Arrival, device: &str) {
    if !matches!(at.host, Host::Loopback(_)) {
        served.mesh.phones.came(device);
    }
}

/// The person's yes, on this Mac, for a device that signs in from elsewhere: every new one needs it,
/// however it came. This computer's own programs need none: they could say yes themselves.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
async fn person_says(served: &Served, at: &Arrival, name: &str, basis: &auth::Basis, password: bool) -> Result<(), Response> {
    use mesh::phones::Person;
    if matches!(at.host, Host::Loopback(_)) {
        return Ok(());
    }
    match served.mesh.phones.ask_person(name, basis, password).await {
        Person::Yes => Ok(()),
        Person::No => Err(error_words(StatusCode::FORBIDDEN, "refused", &inbox_api::connect::said(inbox_api::connect::REFUSED, name))),
        Person::Nothing => Err(error_words(StatusCode::FORBIDDEN, "unanswered", inbox_api::connect::RAN_OUT)),
        Person::Busy => Err(error_words(StatusCode::CONFLICT, "busy", inbox_api::connect::BUSY)),
        Person::Rests => Err(error_words(StatusCode::TOO_MANY_REQUESTS, "later", inbox_api::connect::LATER)),
    }
}

/// Where a request arrived: the name it came for, and its connection's place.
#[derive(Clone)]
pub(crate) struct Arrival {
    pub(crate) host: Host,
    pub(crate) place: Arc<Place>,
}

/// Whether a request declares a body past the cap for its route. A body without a length is
/// capped where it is read; this only saves the service from accepting one it already knows too
/// large.
fn over_limit(method: &Method, path: &str, headers: &HeaderMap) -> bool {
    let cap = match (method, path) {
        (&Method::POST, "/api/files") => FILE_LIMIT,
        (&Method::POST, "/api/command") => inbox_api::wire::FRAME_LIMIT,
        (_, "/login") => SIGN_IN_LIMIT,
        (_, path) if path.starts_with("/auth/") => SIGN_IN_LIMIT,
        _ => BODY_LIMIT,
    };
    declared(headers).is_some_and(|length| length > cap as u64)
}

/// The length a request declares for its body.
fn declared(headers: &HeaderMap) -> Option<u64> {
    headers.get(header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

/// The headers every answer carries: the pages' security headers, and no caching unless the
/// answer set its own (the site's files, remote images and downloads do).
pub(crate) fn answered(mut response: Response) -> Response {
    // A download and a remote picture need a CSP of their own: the one that makes them inert.
    let own_policy = response.headers().get(header::CONTENT_SECURITY_POLICY).cloned();
    web::security_headers(response.headers_mut());
    if let Some(policy) = own_policy {
        response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    response
        .headers_mut()
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    response
}

/// Who a handler may answer, or the answer to send instead. The refusal is a whole response,
/// which is large; it is built once, on a path no answer takes.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
pub(crate) async fn allow(served: &Served, method: &Method, headers: &HeaderMap, at: &Arrival) -> Result<Principal, Response> {
    let_in(served, method, headers, at, false).await.map(|standing| standing.principal().clone())
}

/// What a request is let in by, to be asked again while what it begins goes on; or the answer to
/// send instead.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
pub(crate) async fn let_in(served: &Served, method: &Method, headers: &HeaderMap, at: &Arrival, websocket: bool) -> Result<Standing, Response> {
    let generation = served.auth.generation();
    match served.guard.principal(method, headers, &at.host, websocket).await {
        Ok(principal) => {
            let standing = served.guard.standing(principal, generation, at.host.clone());
            at.place.signed_in(&standing);
            Ok(standing)
        }
        Err(refused) => Err(refusal(refused, method, headers)),
    }
}

/// Refuses a request whose device was signed out (or the password changed, or its host taken away)
/// while its body came.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
pub(crate) fn still_in(served: &Served, standing: &Standing) -> Result<(), Response> {
    if served.guard.stands(standing) { Ok(()) } else { Err(error(StatusCode::UNAUTHORIZED, "unauthorized")) }
}

/// The client behind a standing, as the hub asks about it before each of its commands begins.
fn asking(served: &Served, standing: &Standing) -> Asking {
    let (guard, standing) = (served.guard.clone(), standing.clone());
    Asking { who: standing.principal().clone(), may: Arc::new(move || guard.stands(&standing)) }
}

/// A handler's answer for a client that may only be a program on this computer.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
pub(crate) async fn allow_local(served: &Served, method: &Method, headers: &HeaderMap, at: &Arrival) -> Result<(), Response> {
    if allow(served, method, headers, at).await?.is_local() { Ok(()) } else { Err(empty(StatusCode::FORBIDDEN)) }
}

/// What a refused principal gets: a page's GET goes to the sign-in page, everything else the
/// smallest JSON error, and never a WWW-Authenticate that would make a browser ask by itself.
fn refusal(refused: Refused, method: &Method, headers: &HeaderMap) -> Response {
    match refused {
        Refused::Origin => error(StatusCode::FORBIDDEN, "origin"),
        Refused::Unauthorized if *method == Method::GET && guard::wants_html(headers) => redirect("/login"),
        Refused::Unauthorized => error(StatusCode::UNAUTHORIZED, "unauthorized"),
    }
}

/// A 303 to `to`, the answer after signing in or leaving.
fn redirect(to: &str) -> Response {
    Redirect::to(to).into_response()
}

/// A response with no body.
pub(crate) fn empty(status: StatusCode) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

/// A constant JSON error: `{"error":"unauthorized"}`. Never the request's own words.
pub(crate) fn error(status: StatusCode, word: &'static str) -> Response {
    #[derive(Serialize)]
    struct Error {
        error: &'static str,
    }
    json(status, &Error { error: word })
}

/// The same with a finished sentence for the person: a client shows it as it is.
pub(crate) fn error_words(status: StatusCode, word: &'static str, words: &str) -> Response {
    #[derive(Serialize)]
    struct Error<'a> {
        error: &'static str,
        words: &'a str,
    }
    json(status, &Error { error: word, words })
}

/// A JSON answer. Serialising this service's own types cannot fail in practice; a failure is a
/// 500 rather than a panic.
pub(crate) fn json<T: Serialize>(status: StatusCode, value: &T) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => {
            let mut response = Response::new(Body::from(body));
            *response.status_mut() = status;
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            response
        }
        Err(_) => empty(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// A request's body, at most `cap` bytes, read as it arrives: past the cap, past `wait`, or after a
/// pause, the answer to send instead.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
pub(crate) async fn read(body: Body, cap: usize, wait: Duration) -> Result<Bytes, Response> {
    let gather = async {
        let mut chunks = body.into_data_stream();
        let mut read = Vec::new();
        loop {
            let chunk = match tokio::time::timeout(BODY_PAUSE, chunks.next()).await {
                Ok(Some(Ok(chunk))) => chunk,
                Ok(None) => return Ok(Bytes::from(read)),
                // Broken off: whoever sent it is gone.
                Ok(Some(Err(_))) => return Err(empty(StatusCode::BAD_REQUEST)),
                Err(_) => return Err(empty(StatusCode::REQUEST_TIMEOUT)),
            };
            if read.len() + chunk.len() > cap {
                return Err(empty(StatusCode::PAYLOAD_TOO_LARGE));
            }
            read.extend_from_slice(&chunk);
        }
    };
    tokio::time::timeout(wait, gather).await.unwrap_or_else(|_| Err(empty(StatusCode::REQUEST_TIMEOUT)))
}

/// Places for the bodies that may be large, read by clients that are signed in.
static LARGE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(LARGE_BODIES);

/// A place for a body that may be over BODY_LIMIT; the answer to send when there is none.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
fn large(headers: &HeaderMap) -> Result<Option<tokio::sync::SemaphorePermit<'static>>, Response> {
    if declared(headers).is_some_and(|length| length <= BODY_LIMIT as u64) {
        return Ok(None);
    }
    LARGE.try_acquire().map(Some).map_err(|_| empty(StatusCode::SERVICE_UNAVAILABLE))
}

/// The event streams and sockets open now, and what each was let in by; and when each device's app
/// was last surely in use; and a word to their sockets to ask them all for a sign of life.
#[derive(Default)]
pub struct Streams(Mutex<(u64, BTreeMap<u64, Standing>)>, Mutex<BTreeMap<String, i64>>, tokio::sync::watch::Sender<()>);

/// An app keeps its connection for up to three seconds after it has left the screen (Unix ms, and a
/// second to be sure). An answer to a question asked this long after something says that it was on
/// screen after it.
pub(crate) const LEAVES: i64 = 4_000;
/// How soon a living app answers a ping. A later answer may be that of a phone that was asleep, and was
/// woken for a moment.
const ANSWERS_WITHIN: i64 = 3_000;

/// The pings on one socket that weren't answered yet: their numbers, and when each was sent (Unix ms).
/// Nothing else is a sign of life: a goodbye, a late answer, or a connection by itself may come from a
/// phone nobody is looking at.
#[derive(Default)]
struct Pings {
    last: u64,
    sent: Vec<(u64, i64)>,
}
impl Pings {
    fn ping(&mut self, now: i64) -> Message {
        self.last += 1;
        self.sent.retain(|(_, at)| (0..=ANSWERS_WITHIN).contains(&(now - at)));
        self.sent.push((self.last, now));
        Message::Ping(Bytes::copy_from_slice(&self.last.to_be_bytes()))
    }
    /// When the ping was sent that this answers in time.
    fn answered(&mut self, number: &[u8], now: i64) -> Option<i64> {
        let number = u64::from_be_bytes(number.try_into().ok()?);
        let at = self.sent.iter().position(|(n, _)| *n == number)?;
        let (_, sent) = self.sent.remove(at);
        (0..=ANSWERS_WITHIN).contains(&(now - sent)).then_some(sent)
    }
}

impl Streams {
    /// The devices with one open now.
    pub(crate) fn devices(&self) -> std::collections::BTreeSet<String> {
        let open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        open.1.values().filter_map(|s| if let Principal::Device(id) = s.principal() { Some(id.clone()) } else { None }).collect()
    }

    /// A place among them, or None when there is none for this client. One whose device was signed
    /// out since takes none: it is about to end.
    fn take(self: &Arc<Streams>, guard: &Guard, standing: &Standing) -> Option<Slot> {
        let mut open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        open.1.retain(|_, other| guard.stands(other));
        if open.1.len() >= STREAMS {
            return None;
        }
        if !standing.principal().is_local() {
            let devices = open.1.values().filter(|other| !other.principal().is_local()).count();
            let own = open.1.values().filter(|other| other.principal() == standing.principal()).count();
            if devices >= DEVICES_STREAMS || own >= DEVICE_STREAMS {
                return None;
            }
        }
        let id = open.0;
        open.0 += 1;
        open.1.insert(id, standing.clone());
        Some(Slot { id, streams: self.clone() })
    }

    /// Whether this client has a stream or socket open now.
    pub(crate) fn listening(&self, who: &Principal) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1.values().any(|standing| standing.principal() == who)
    }

    /// This client answered a ping that was sent then.
    fn answered(&self, who: &Principal, sent: i64) {
        if let Principal::Device(device) = who {
            let _before = self.1.lock().unwrap_or_else(|e| e.into_inner()).insert(device.clone(), sent);
        }
    }

    /// Pings every device's socket, in a while: a living app answers at once.
    pub(crate) fn ask_soon(self: &Arc<Streams>, wait: Duration) {
        let streams = self.clone();
        let _asked = tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            streams.2.send_replace(());
        });
    }

    /// When a device's app was last surely in use, since this service started: when the last ping was
    /// sent that it answered in time (Unix ms).
    pub(crate) fn heard(&self, device: &str) -> Option<i64> {
        self.1.lock().unwrap_or_else(|e| e.into_inner()).get(device).copied()
    }
}

/// A place among the open streams, given back when dropped, including by a task that ends without
/// closing.
struct Slot {
    id: u64,
    streams: Arc<Streams>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let _standing = self.streams.0.lock().unwrap_or_else(|e| e.into_inner()).1.remove(&self.id);
    }
}

/// What can't be written down is in force here all the same, until a restart: said, so nobody takes
/// it for done.
pub(crate) fn not_saved() -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, "Done, but not saved: Aplos Mail's folder can't be written to.")
}

#[derive(Serialize)]
struct Healthy {
    healthy: bool,
}

/// No auth and no engine state: whether anything is listening.
async fn health() -> Response {
    json(StatusCode::OK, &Healthy { healthy: true })
}

#[derive(Serialize)]
struct Info {
    version: String,
    protocol: u32,
    remote: InfoRemote,
    local: bool,
}

#[derive(Serialize)]
struct InfoRemote {
    enabled: bool,
    url: Option<String>,
}

/// What this build is, and whether remote access is on; `local` says whether this client may
/// name a path on this computer.
async fn info(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    let principal = match allow(&served, &method, &headers, &at).await {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let answer = Info {
        version: served.version.clone(),
        protocol: crate::PROTOCOL,
        remote: InfoRemote { enabled: served.auth.remote(), url: remote_url(&served) },
        local: principal.is_local(),
    };
    json(StatusCode::OK, &answer)
}

/// The tunnel's address while it is on.
fn remote_url(served: &Served) -> Option<String> {
    let watching = served.remote.status();
    let status: tunnel::Status = watching.borrow().clone();
    match status {
        tunnel::Status::On { host } => Some(format!("https://{host}")),
        _ => None,
    }
}

#[derive(Serialize)]
struct PairAnswer {
    code: String,
    path: String,
    urls: Vec<String>,
    expires_in: u64,
}

/// A one-use code another device signs in with, linked at this service's addresses: made by this
/// computer's own programs, never for a device that is signed in.
async fn pair(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, uri: Uri) -> Response {
    // Before the asker is checked: a code asked for as its device is signed out rests on it.
    let setup = uri.query() == Some("setup=1");
    let now = served.auth.basis();
    let basis = match allow(&served, &method, &headers, &at).await {
        Ok(Principal::Local) if setup => now,
        Ok(_) if setup => return empty(StatusCode::FORBIDDEN),
        // No device lets another in: a stolen phone would, and what it let in stayed.
        Ok(Principal::Device(_)) => return error(StatusCode::FORBIDDEN, "A device is added in Aplos Mail on the Mac."),
        Ok(Principal::Local | Principal::Password) => now,
        // No credential a request carries is one.
        Ok(Principal::Peer(_)) => return error(StatusCode::UNAUTHORIZED, "unauthorized"),
        Err(response) => return response,
    };
    let code = served.pairing.issue(Instant::now(), basis, setup);
    let watching = served.remote.status();
    let status: tunnel::Status = watching.borrow().clone();
    let tunnel = match status {
        tunnel::Status::On { host } => Some(host),
        _ => None,
    };
    let path = format!("/auth/connect/{}", code.code);
    // Asked only where a link would need it.
    let hosts = served.auth.allowed_hosts();
    let led = if hosts.iter().any(|h| h.ends_with(".ts.net")) { served.mesh.served_at(served.port).await } else { vec![] };
    let urls = crate::pairing::urls(served.port, tunnel.as_deref(), &crate::pairing::reachable(hosts, &led), &code.code);
    json(StatusCode::OK, &PairAnswer { code: code.code, path, urls, expires_in: code.expires_in })
}

#[derive(Serialize)]
struct DeviceRow<'a> {
    id: &'a str,
    name: &'a str,
    created_ms: u64,
    seen_ms: u64,
    expires_s: u64,
    kind: SessionKind,
    /// The device that paired it: signing that one out signs this one out too.
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<&'a str>,
    /// This is the device that asked.
    current: bool,
}

/// Every signed-in device, in the order they signed in.
async fn devices(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    let principal = match allow(&served, &method, &headers, &at).await {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let current = match &principal {
        Principal::Device(id) => Some(id.as_str()),
        _ => None,
    };
    let devices = served.auth.devices();
    let rows: Vec<DeviceRow<'_>> = devices
        .iter()
        .map(|device| DeviceRow {
            id: &device.id,
            name: &device.name,
            created_ms: device.created_ms,
            seen_ms: device.seen_ms,
            expires_s: device.expires_s,
            kind: device.kind,
            by: device.by.as_deref(),
            current: current == Some(device.id.as_str()),
        })
        .collect();
    json(StatusCode::OK, &rows)
}

/// Ends one device's sessions now, and those of the devices it paired. Their streams and sockets close
/// when they next check (within a second). A device signs out itself; others, only when it gave the
/// password: a stolen phone puts nobody out.
async fn revoke(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>) -> Response {
    let asker = match allow(&served, &method, &headers, &at).await {
        Ok(Principal::Local | Principal::Password) => None,
        Ok(Principal::Device(asker)) if served.auth.may_sign_out(&asker, &id) => Some(asker),
        // Whether there is such a device is not said either.
        Ok(Principal::Device(_)) => return error(StatusCode::FORBIDDEN, "Another device can be signed out in Aplos Mail on a Mac, or after signing in with the password."),
        Ok(Principal::Peer(_)) => return error(StatusCode::UNAUTHORIZED, "unauthorized"),
        Err(response) => return response,
    };
    let (gone, kept) = served.auth.revoke(&id);
    // One that ends itself knows.
    served.push.signed_out(&gone, asker.as_deref());
    served.pairing.forget(&gone);
    // Their keys go everywhere; one that has a key and never signed in here goes too.
    served.mesh.devices_gone(&gone);
    let listed = served.mesh.remove_device(&id);
    let there = !gone.is_empty() || listed.is_some();
    match kept.and(listed.unwrap_or(Ok(()))) {
        Ok(()) if !there => empty(StatusCode::NOT_FOUND),
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(_) => not_saved(),
    }
}

#[derive(Serialize)]
struct RemoteAnswer {
    enabled: bool,
    state: &'static str,
    url: Option<String>,
    reason: Option<String>,
}

/// What remote access is doing.
fn remote_answer(served: &Served) -> RemoteAnswer {
    let watching = served.remote.status();
    let status: tunnel::Status = watching.borrow().clone();
    let (state, url, reason) = match status {
        tunnel::Status::Off => ("off", None, None),
        tunnel::Status::SettingUp { trouble } => ("setting_up", None, trouble),
        tunnel::Status::Connecting { trouble } => ("connecting", None, trouble),
        tunnel::Status::On { host } => ("on", Some(format!("https://{host}")), None),
        tunnel::Status::Failed { reason } => ("failed", None, Some(reason)),
    };
    RemoteAnswer { enabled: served.auth.remote(), state, url, reason }
}

async fn remote_get(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = allow(&served, &method, &headers, &at).await {
        return response;
    }
    json(StatusCode::OK, &remote_answer(&served))
}

#[derive(Deserialize)]
struct RemoteRequest {
    enabled: bool,
}

/// Turns remote access on or off and answers what it is doing now. Only a program on this
/// computer may: a tunnel is this computer's to expose.
async fn remote_put(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let bytes = match read(body, BODY_LIMIT, BODY_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let Ok(request) = serde_json::from_slice::<RemoteRequest>(&bytes) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    // Off is off first, then written; on is written first.
    if !request.enabled {
        served.remote.disable();
    }
    if served.auth.set_remote(request.enabled).is_err() {
        return if request.enabled { empty(StatusCode::INTERNAL_SERVER_ERROR) } else { not_saved() };
    }
    if request.enabled {
        served.remote.enable();
    }
    json(StatusCode::OK, &remote_answer(&served))
}

#[derive(Serialize)]
struct PasswordSet {
    password: String,
}

#[derive(Serialize)]
struct PasswordShown {
    username: &'static str,
    password: String,
}

/// The password the desktop app shows, with the fixed user name. Only a program on this computer
/// may read it.
async fn password_get(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    json(StatusCode::OK, &PasswordShown { username: crate::USERNAME, password: served.auth.password() })
}

fn devices_in(served: &Served) -> Vec<String> {
    served.auth.devices().into_iter().map(|d| d.id).collect()
}
/// Those who were signed in before a new password and aren't any more get no notification.
fn push_ends(served: &Served, before: Vec<String>) {
    let still = devices_in(served);
    served.push.signed_out(&before.into_iter().filter(|d| !still.contains(d)).collect::<Vec<_>>(), None);
}

/// A new password, made here and answered once: what is sent says nothing (`{}` or nothing). Every
/// session ends, and every pairing code.
async fn password_set(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let bytes = match read(body, SIGN_IN_LIMIT, SIGN_IN_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    // A password of the caller's own is refused rather than passed over.
    if !bytes.is_empty() && !serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes).is_ok_and(|sent| sent.is_empty()) {
        return empty(StatusCode::BAD_REQUEST);
    }
    let before = devices_in(&served);
    let made = served.auth.new_password();
    push_ends(&served, before);
    served.pairing.clear();
    served.mesh.phones.new_password();
    served.mesh.own_devices_gone();
    match made {
        Ok(password) => json(StatusCode::OK, &PasswordSet { password }),
        Err(_) => not_saved(),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hosts {
    hosts: Vec<String>,
}

/// The hosts a proxy in front of the service serves it at.
async fn hosts_get(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    json(StatusCode::OK, &Hosts { hosts: served.auth.allowed_hosts() })
}

/// Replaces them: host names only. Only a program on this computer may.
async fn hosts_put(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let bytes = match read(body, BODY_LIMIT, BODY_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let Ok(sent) = serde_json::from_slice::<Hosts>(&bytes) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    match served.auth.set_allowed_hosts(&sent.hosts) {
        Ok(hosts) => json(StatusCode::OK, &Hosts { hosts }),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => error(StatusCode::BAD_REQUEST, "not a host name"),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => error(StatusCode::BAD_REQUEST, "too many host names: at most 32"),
        // One taken away is gone; one added isn't there.
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Not saved: Aplos Mail's folder can't be written to."),
    }
}

/// Answers, then asks the service to stop. Only a program on this computer may.
async fn stop(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    served.stop.send_replace(true);
    empty(StatusCode::OK)
}

/// One client's WebSocket: its hello and ready, its commands, a ping it must outlive, and a
/// principal checked again every second so a revoked device or a changed password loses it.
async fn socket(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, upgrade: WebSocketUpgrade) -> Response {
    let standing = match let_in(&served, &method, &headers, &at, true).await {
        Ok(standing) => standing,
        Err(response) => return response,
    };
    let Some(slot) = served.streams.take(&served.guard, &standing) else {
        return empty(StatusCode::SERVICE_UNAVAILABLE);
    };
    upgrade
        .max_frame_size(inbox_api::wire::FRAME_LIMIT)
        .max_message_size(inbox_api::wire::FRAME_LIMIT)
        .on_upgrade(move |socket| socket_open(socket, served, standing, method, headers, at, slot))
}

/// What a client sent, when its frame parsed far enough to answer it.
#[derive(Deserialize)]
struct FrameId {
    id: u64,
}

/// The socket's work, once upgraded. Whatever it waits for (a client that stopped reading, say), it
/// is dropped within a second of its device being signed out, its frames unread and nothing sent.
async fn socket_open(mut socket: WebSocket, served: Arc<Served>, standing: Standing, method: Method, headers: HeaderMap, at: Arrival, _slot: Slot) {
    let mut connection = served.hub.attach(asking(&served, &standing));
    let code = tokio::select! {
        () = no_longer_in(&served, &method, &headers, &at) => return,
        code = converse(&mut socket, &mut connection, &served, &standing) => code,
    };
    if let Some(code) = code {
        close(&mut socket, code).await;
    }
}

/// Waits until a socket's request would no longer be answered, or its place is another's.
async fn no_longer_in(served: &Served, method: &Method, headers: &HeaderMap, at: &Arrival) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + RECHECK, RECHECK);
    loop {
        let _at = tick.tick().await;
        if at.place.lost() || !served.guard.still(method, headers, &at.host, true) {
            return;
        }
    }
}

/// Both sides' frames, until one of them ends it: the code to close with, when there is one to say.
async fn converse(socket: &mut WebSocket, connection: &mut Connection, served: &Served, standing: &Standing) -> Option<u16> {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + RECHECK, RECHECK);
    let mut last_received = tokio::time::Instant::now();
    // The first one goes with the first tick: a short visit is one too.
    let (mut pings, mut last_ping) = (Pings::default(), None::<tokio::time::Instant>);
    let mut asked = served.streams.2.subscribe();
    loop {
        tokio::select! {
            message = socket.recv() => {
                last_received = tokio::time::Instant::now();
                match message?.ok()? {
                    Message::Text(text) => {
                        let (id, fault) = match serde_json::from_str::<inbox_api::wire::ClientMessage>(text.as_str()) {
                            Ok(message) => {
                                // A frame is only as good as its session is now.
                                if !served.guard.stands(standing) {
                                    return None;
                                }
                                let id = message.id;
                                if let Some(result) = crate::agents::shared::answer(served, &message).await {
                                    let json = serde_json::to_string(&inbox_api::wire::ServerMessage::Reply { id, result }).ok()?;
                                    send(socket, Message::Text(json.into())).await?;
                                    continue;
                                }
                                match connection.submit(message, text.len()) {
                                    Submitted::Queued => continue,
                                    Submitted::Full => (id, inbox_api::Fault::Full),
                                    Submitted::Gone => return Some(close_code::AWAY),
                                }
                            }
                            // A frame that does not parse is answered Fault::Invalid when its id
                            // can be read; with no id there is nothing to answer to.
                            Err(_) => match serde_json::from_str::<FrameId>(text.as_str()) {
                                Ok(frame) => (frame.id, inbox_api::Fault::Invalid),
                                Err(_) => return Some(close_code::UNSUPPORTED),
                            },
                        };
                        let reply = inbox_api::wire::ServerMessage::Reply { id, result: Err(fault) };
                        let json = serde_json::to_string(&reply).ok()?;
                        send(socket, Message::Text(json.into())).await?;
                    }
                    Message::Binary(_) => return Some(close_code::UNSUPPORTED),
                    Message::Close(_) => return None,
                    Message::Ping(_) => {}
                    Message::Pong(number) => {
                        if let Some(sent) = pings.answered(&number, inbox_core::time::now_ms()) {
                            served.streams.answered(standing.principal(), sent);
                        }
                    }
                }
            }
            // The sender lives as long as the service.
            Ok(()) = asked.changed(), if !standing.principal().is_local() => {
                send(socket, pings.ping(inbox_core::time::now_ms())).await?;
            }
            text = connection.rx.recv() => {
                let Some(text) = text else { return Some(close_code::AWAY) };
                send(socket, Message::Text(text.as_ref().to_owned().into())).await?;
            }
            _ = tick.tick() => {
                if last_received.elapsed() >= IDLE {
                    return Some(close_code::AWAY);
                }
                if last_ping.is_none_or(|at| at.elapsed() >= PING_EVERY) {
                    send(socket, pings.ping(inbox_core::time::now_ms())).await?;
                    last_ping = Some(tokio::time::Instant::now());
                }
            }
        }
    }
}

/// Sends one message; None when the client is gone, or doesn't read it in time.
async fn send(socket: &mut WebSocket, message: Message) -> Option<()> {
    let length = match &message {
        Message::Text(text) => text.len() as u64,
        _ => 0,
    };
    let wait = SEND + Duration::from_millis(length * 1000 / SLOWEST);
    tokio::time::timeout(wait, socket.send(message)).await.ok()?.ok()
}

/// Closes a socket with a status code and no words.
async fn close(socket: &mut WebSocket, code: u16) {
    let _gone = send(socket, Message::Close(Some(CloseFrame { code, reason: Utf8Bytes::from_static("") }))).await;
}

/// One client's event stream: the same frames as the socket, as data lines, checked again the
/// same way.
struct Live {
    served: Arc<Served>,
    standing: Standing,
    method: Method,
    headers: HeaderMap,
    at: Arrival,
    connection: Connection,
    _slot: Slot,
    tick: tokio::time::Interval,
}

async fn events(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    let standing = match let_in(&served, &method, &headers, &at, false).await {
        Ok(standing) => standing,
        Err(response) => return response,
    };
    let Some(slot) = served.streams.take(&served.guard, &standing) else {
        return empty(StatusCode::SERVICE_UNAVAILABLE);
    };
    let live = Live {
        connection: served.hub.attach(asking(&served, &standing)),
        served,
        standing,
        method,
        headers,
        at,
        _slot: slot,
        tick: tokio::time::interval_at(tokio::time::Instant::now() + RECHECK, RECHECK),
    };
    let stream = stream::unfold(live, |mut live| async move {
        loop {
            tokio::select! {
                text = live.connection.rx.recv() => {
                    let text = text?;
                    // It may have waited while the client wasn't reading.
                    if !live.served.guard.stands(&live.standing) {
                        return None;
                    }
                    let event = Event::default().data(text.as_ref());
                    return Some((Ok::<Event, Infallible>(event), live));
                }
                _ = live.tick.tick() => {
                    if !live.served.guard.still(&live.method, &live.headers, &live.at.host, false) {
                        return None;
                    }
                }
            }
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::new().interval(SSE_PING)).into_response()
}

#[derive(Deserialize)]
struct CommandRequest {
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    key: Option<String>,
    command: inbox_api::Command,
}

#[derive(Serialize)]
struct AnswerBody {
    answer: inbox_api::Answer,
}

#[derive(Serialize)]
struct FaultBody {
    fault: inbox_api::Fault,
}

/// One command, one answer: for scripts and phones that will not hold a socket. Status is 200
/// for an answer or a fault; only a refused client, a too-large or a malformed body is a 4xx.
async fn command(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let standing = match let_in(&served, &method, &headers, &at, false).await {
        Ok(standing) => standing,
        Err(response) => return response,
    };
    let _large = match large(&headers) {
        Ok(place) => place,
        Err(response) => return response,
    };
    let bytes = match read(body, inbox_api::wire::FRAME_LIMIT, BODY_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    if let Err(response) = still_in(&served, &standing) {
        return response;
    }
    let Ok(request) = serde_json::from_slice::<CommandRequest>(&bytes) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    let length = bytes.len();
    drop(bytes);
    let CommandRequest { at, key, command } = request;
    let message = inbox_api::wire::ClientMessage { id: 0, at, key, command };
    let answer = match crate::agents::shared::answer(&served, &message).await {
        Some(answer) => answer,
        None => served.hub.command(asking(&served, &standing), message, length).await,
    };
    // Signed out while it waited or ran: what it found is not for this client any more.
    if let Err(response) = still_in(&served, &standing) {
        return response;
    }
    match answer {
        Ok(answer) => json(StatusCode::OK, &AnswerBody { answer }),
        Err(fault) => json(StatusCode::OK, &FaultBody { fault }),
    }
}

/// A remote picture for the web UI, fetched under the reader's public-only rules. Every failure
/// is the same empty 404: the page shows nothing rather than why.
async fn image_get(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Query(query): Query<HashMap<String, String>>) -> Response {
    if let Err(response) = allow(&served, &method, &headers, &at).await {
        return response;
    }
    let Some(url) = query.get("url") else {
        return empty(StatusCode::NOT_FOUND);
    };
    let (store, wanted) = (served.pictures.clone(), url.clone());
    let kept = tokio::task::spawn_blocking(move || image::stored(&store, &wanted)).await.ok().flatten();
    let found = match (kept, served.images.as_ref()) {
        (Some(kept), _) => kept,
        (None, Some(client)) => image::fetch(client, url).await,
        (None, None) => return empty(StatusCode::NOT_FOUND),
    };
    match found {
        Ok(fetched) => {
            let image::Fetched { content_type, bytes } = fetched;
            let Ok(kind) = HeaderValue::from_str(&content_type) else {
                return empty(StatusCode::NOT_FOUND);
            };
            let mut response = Response::new(Body::from(bytes));
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, kind);
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
            headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
            headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
            response
        }
        Err(_) => empty(StatusCode::NOT_FOUND),
    }
}

#[derive(Serialize)]
struct FileId {
    id: String,
}

/// Bytes for a later download: an attachment the web client could not send as a command.
async fn files_post(
    State(served): State<Arc<Served>>,
    method: Method,
    headers: HeaderMap,
    Extension(at): Extension<Arrival>,
    Query(query): Query<HashMap<String, String>>,
    body: Body,
) -> Response {
    let standing = match let_in(&served, &method, &headers, &at, false).await {
        Ok(standing) => standing,
        Err(response) => return response,
    };
    let (Some(name), Some(mime)) = (query.get("name"), query.get("mime")) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    let _large = match large(&headers) {
        Ok(place) => place,
        Err(response) => return response,
    };
    let bytes = match read(body, FILE_LIMIT, BODY_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    if let Err(response) = still_in(&served, &standing) {
        return response;
    }
    match served.hub.files().put(name.clone(), mime.clone(), Held::Bytes(bytes.to_vec())) {
        Some(id) => json(StatusCode::OK, &FileId { id }),
        None => empty(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// A one-time download of the bytes an answer pointed at.
async fn files_get(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>) -> Response {
    if let Err(response) = allow(&served, &method, &headers, &at).await {
        return response;
    }
    // A HEAD takes nothing: the download is the GET's.
    if method == Method::HEAD {
        let mut response = empty(StatusCode::METHOD_NOT_ALLOWED);
        response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET"));
        return response;
    }
    let Some(file) = served.hub.files().take(&id) else {
        return empty(StatusCode::NOT_FOUND);
    };
    let mut response = Response::new(Body::from(file.bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(file_content_type(&file.mime)));
    headers.insert(header::CONTENT_DISPOSITION, disposition(&file.name));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    response
}

/// What a download may be shown as: only types a browser renders without a document around them;
/// everything else is bytes to save.
fn file_content_type(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        "image/gif" => "image/gif",
        "image/webp" => "image/webp",
        "image/avif" => "image/avif",
        "application/pdf" => "application/pdf",
        "text/plain" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// `attachment` with the file's name twice: an ASCII fallback for old clients and RFC 5987's
/// UTF-8 form for the rest. Quotes, backslashes and control characters never reach the header.
fn disposition(name: &str) -> HeaderValue {
    let fallback: String = name
        .chars()
        .map(|ch| if ch.is_ascii() && !ch.is_ascii_control() && ch != '"' && ch != '\\' { ch } else { '_' })
        .collect();
    let mut encoded = String::with_capacity(name.len());
    for byte in name.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'|' | b'~') {
            encoded.push(char::from(*byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    let value = format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}");
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

#[derive(Default, Deserialize)]
struct LoginBody {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    device: String,
}

#[derive(Serialize)]
struct SignedIn<'a> {
    token: &'a str,
    expires: u64,
    device: &'a auth::Device,
}

/// The sign-in page; a client that is already signed in goes to the site.
async fn login_form(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    match allow(&served, &method, &headers, &at).await {
        Ok(_) => redirect("/"),
        Err(_) => web::login_page(false),
    }
}

/// A password, from a page's form or an app's JSON. A browser gets the session cookie and its
/// page; anything else the token.
async fn login_post(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    // Read first, whatever is sent: an answer given before its body is read can be lost.
    let bytes = match read(body, SIGN_IN_LIMIT, SIGN_IN_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    if !is_json(&headers) && !same_site(&served, &headers, &at.host) {
        return error(StatusCode::FORBIDDEN, "origin");
    }
    let login = if is_json(&headers) {
        match serde_json::from_slice::<LoginBody>(&bytes) {
            Ok(login) => login,
            Err(_) => return empty(StatusCode::BAD_REQUEST),
        }
    } else {
        form_login(&bytes)
    };
    let refused = || if guard::wants_html(&headers) { failed_login() } else { error(StatusCode::UNAUTHORIZED, "unauthorized") };
    let Some(basis) = served.guard.password(&login.username, &login.password).await else {
        return refused();
    };
    let name = if login.device.is_empty() { browser_name(user_agent(&headers)) } else { login.device };
    if let Err(response) = person_says(&served, &at, &name, &basis, true).await {
        return response;
    }
    match served.auth.issue(&name, session_kind(&headers, &at.host), &basis, matches!(at.host, Host::Loopback(_))) {
        Ok(Some(session)) => {
            served.mesh.devices_gone(&session.gone);
            came(&served, &at, &session.device.id);
            signed_in(&served, &headers, &at, &session)
        }
        // The password changed meanwhile.
        Ok(None) => refused(),
        Err(_) => empty(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// How the session a sign-in makes is sent, and so how it may be used: a browser's cookie, bound to
/// where it signed in, or an app's token.
fn session_kind(headers: &HeaderMap, host: &Host) -> SessionKind {
    if guard::wants_html(headers) { host.cookie_kind() } else { SessionKind::Token }
}

/// The sign-in page after a failed attempt, as a 401.
fn failed_login() -> Response {
    let mut response = web::login_page(true);
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    response
}

/// A session just issued, answered the way its client asked: a cookie and a redirect for a
/// browser, the token for an app.
fn signed_in(served: &Served, headers: &HeaderMap, at: &Arrival, session: &auth::Session) -> Response {
    let principal = Principal::Device(session.device.id.clone());
    at.place.signed_in(&served.guard.standing(principal, served.auth.generation(), at.host.clone()));
    if session.device.kind == SessionKind::Token {
        return json(
            StatusCode::OK,
            &SignedIn { token: &session.token, expires: session.expires_s, device: &session.device },
        );
    }
    let secure = served.guard.secure(&at.host, headers);
    let cookie = auth::set_cookie(&at.host.cookie_name(secure), session, secure);
    let Ok(value) = HeaderValue::from_str(&cookie) else {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut response = redirect("/");
    response.headers_mut().insert(header::SET_COOKIE, value);
    response
}

/// Only the browser specifically invited by the installer can choose the service password.
async fn setup(State(served): State<Arc<Served>>, Path(code): Path<String>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if !crate::pairing::well_formed(&code) { return empty(StatusCode::NOT_FOUND); }
    let digest = crate::pairing::setup_digest(&code);
    let id = match allow(&served, &method, &headers, &at).await {
        Ok(Principal::Device(id)) => id,
        Ok(_) => return empty(StatusCode::FORBIDDEN),
        Err(response) => return response,
    };
    if method == Method::GET {
        return if served.auth.devices().iter().any(|d| d.id == id && d.setup.as_deref() == Some(&digest)) { web::setup_page(false) } else { empty(StatusCode::FORBIDDEN) };
    }
    if !same_site(&served, &headers, &at.host) { return empty(StatusCode::FORBIDDEN); }
    let bytes = match read(body, SIGN_IN_LIMIT, SIGN_IN_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let password = form_login(&bytes).password;
    if !(16..=256).contains(&password.len()) || password.chars().any(char::is_control) { return web::setup_page(true); }
    let before = devices_in(&served);
    match served.auth.setup_password(&id, &digest, password) {
        Ok(true) => { push_ends(&served, before); served.pairing.clear(); served.mesh.own_devices_gone(); redirect("/login") }
        Ok(false) => empty(StatusCode::FORBIDDEN),
        Err(_) => not_saved(),
    }
}

/// Ends this device's session, and those of the devices it paired, and clears its cookie. A browser goes back to the sign-in page;
/// anything else is a 204.
async fn logout(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    let principal = match allow(&served, &method, &headers, &at).await {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let mut kept = Ok(());
    if let Principal::Device(id) = &principal {
        let gone;
        (gone, kept) = served.auth.revoke(id);
        served.push.signed_out(&gone, Some(id));
        served.pairing.forget(&gone);
        served.mesh.devices_gone(&gone);
    }
    let secure = served.guard.secure(&at.host, &headers);
    let cookie = auth::clear_cookie(&at.host.cookie_name(secure), secure);
    let Ok(value) = HeaderValue::from_str(&cookie) else {
        return empty(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let mut response = match kept {
        _ if guard::wants_html(&headers) => redirect("/login"),
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(_) => not_saved(),
    };
    response.headers_mut().insert(header::SET_COOKIE, value);
    response
}

/// The pairing link's page: one button, so a link preview that opens it spends nothing.
async fn connect_form(State(served): State<Arc<Served>>, Path(code): Path<String>) -> Response {
    web::connect_page(&code, !served.pairing.known(&code, Instant::now()))
}

/// Spends a pairing code once: a browser gets the cookie and the site, an app the token. The
/// page's form post must come from this service's own page.
async fn connect_post(
    State(served): State<Arc<Served>>,
    Path(code): Path<String>,
    headers: HeaderMap,
    Extension(at): Extension<Arrival>,
    body: Body,
) -> Response {
    // Read first, whatever is sent: an answer given before its body is read can be lost.
    let bytes = match read(body, SIGN_IN_LIMIT, SIGN_IN_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    if !is_json(&headers) && !same_site(&served, &headers, &at.host) {
        return error(StatusCode::FORBIDDEN, "origin");
    }
    /// With a key, the device's signature (base64url of a DER ECDSA) over `inbox_mesh::pairing_proof`.
    #[derive(serde::Deserialize)]
    struct Proof {
        #[serde(default)]
        signature: Option<String>,
    }
    let (inbox_api::mesh::ConnectRequest { device, key, .. }, signature) = if is_json(&headers) && !bytes.is_empty() {
        match (serde_json::from_slice(&bytes), serde_json::from_slice::<Proof>(&bytes)) {
            (Ok(body), Ok(proof)) => (body, proof.signature),
            _ => return empty(StatusCode::BAD_REQUEST),
        }
    } else {
        (inbox_api::mesh::ConnectRequest { device: String::new(), key: None, signature: None }, None)
    };
    // A device's key, refused before the code is spent: an app's alone, whose session is a token.
    let key = match key.map(|key| mesh::routes::key_text(&key)) {
        Some(None) => return empty(StatusCode::BAD_REQUEST),
        Some(Some(_)) if session_kind(&headers, &at.host) != SessionKind::Token => return empty(StatusCode::BAD_REQUEST),
        key => key.flatten(),
    };
    let here = matches!(at.host, Host::Loopback(_));
    // A key goes into the list this person's Macs share, and signs in at all of them. At this computer's
    // own address only a program that shows the service's secret gives one: the app, for reading through
    // a linked Mac. Anything else there, a plain forward from elsewhere too, gets a session without: good
    // at this address alone. A wrong secret is refused before the code is spent.
    let key = match key {
        Some(key) if here && headers.contains_key(header::AUTHORIZATION) => match served.guard.principal(&Method::POST, &headers, &at.host, false).await {
            Ok(Principal::Local) => Some(key),
            Ok(_) | Err(_) => return error(StatusCode::UNAUTHORIZED, "unauthorized"),
        },
        Some(_) if here => None,
        key => key,
    };
    // It holds that key: it signed this Mac's id, the code and the Host it came to. Before the code is
    // spent, so a key that isn't the sender's spends nothing.
    if let Some(key) = &key {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        let proof = served.mesh.id().zip(host).map(|(server, host)| inbox_mesh::pairing_proof(&inbox_mesh::ServerId(server), &code, host));
        let signed = signature.as_deref().and_then(|s| mesh::routes::unbase64(s, 128));
        if !proof.zip(signed).is_some_and(|(proof, signed)| inbox_mesh::verify(key, &proof, &signed)) {
            served.guard.serve_wait().await;
            return error(StatusCode::UNAUTHORIZED, "signature");
        }
    }
    let gone = || {
        let mut response = web::connect_page(&code, true);
        *response.status_mut() = StatusCode::GONE;
        response
    };
    let name = if device.is_empty() { browser_name(user_agent(&headers)) } else { device };
    // Another is being asked about: said before this code is spent, which is good for the next try.
    if !matches!(at.host, Host::Loopback(_)) && served.pairing.known(&code, Instant::now()) && served.mesh.phones.busy() {
        return error_words(StatusCode::CONFLICT, "busy", inbox_api::connect::BUSY);
    }
    // Spent before anybody is asked: whoever hangs up, or hears a no, has no second try with it.
    let Some(basis) = served.pairing.redeem(&code, Instant::now()) else {
        return gone();
    };
    if let Err(response) = person_says(&served, &at, &name, &basis, false).await {
        return response;
    }
    let kind = session_kind(&headers, &at.host);
    // One with a key is the device of that key: the id it derives, here and on every Mac.
    // (Another Mac's phone may have connected here, too: its key is in the list already.)
    let before = key.as_ref().is_some_and(|key| served.mesh.device(&inbox_mesh::device_id(key)).is_some());
    let issued = match &key {
        Some(key) => served.auth.issue_keyed(&inbox_mesh::device_id(key), &key.text(), &name, kind, &basis, here),
        None => served.auth.issue(&name, kind, &basis, here),
    };
    match issued {
        Ok(Some(session)) => {
            served.mesh.devices_gone(&session.gone);
            // Best effort: one whose key can't be taken is signed in here all the same.
            if let Some(key) = key {
                let _here_alone = served.mesh.add_device(&session.device.name, key);
                if !served.mesh.still_there(&served, &session.device.id, Some(session.device.created_ms), before) {
                    return gone();
                }
            }
            came(&served, &at, &session.device.id);
            let mut response = signed_in(&served, &headers, &at, &session);
            if session.device.setup.is_some() && let Ok(url) = HeaderValue::from_str(&format!("/auth/setup/{code}")) {
                response.headers_mut().insert(header::LOCATION, url);
            }
            response
        }
        // The password changed, or the device that asked for the code was signed out.
        Ok(None) => gone(),
        Err(_) => empty(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// The site's files, and the rest of the service's 404 and 405. The web UI's own files need a
/// session as much as its API does: the wasm is only served to a signed-in device.
async fn site(State(served): State<Arc<Served>>, method: Method, uri: Uri, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    let path = uri.path();
    if path == "/api" || path.starts_with("/api/") || path == "/auth" || path.starts_with("/auth/") {
        return empty(StatusCode::NOT_FOUND);
    }
    if method != Method::GET && method != Method::HEAD {
        return empty(StatusCode::METHOD_NOT_ALLOWED);
    }
    if let Err(response) = allow(&served, &method, &headers, &at).await {
        return response;
    }
    let accept = headers.get(header::ACCEPT_ENCODING).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let tag = headers.get(header::IF_NONE_MATCH).and_then(|value| value.to_str().ok());
    served.site.serve(path, accept, tag).await
}

/// Whether a request's body is JSON: an app's sign-in and pairing answers are, a page's form is
/// not.
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim_start().to_ascii_lowercase().starts_with("application/json"))
}

/// Whether a form post came from a page this service served: an Origin naming it when one is
/// present, and a Sec-Fetch-Site that is same-origin or none when one is present. A page can
/// post a form from anywhere, so the Origin is the only thing that says it was ours.
fn same_site(served: &Served, headers: &HeaderMap, host: &Host) -> bool {
    if headers.contains_key(header::ORIGIN) {
        let secure = served.guard.secure(host, headers);
        if !served.guard.origin_ok(headers, host, secure) {
            return false;
        }
    }
    headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
        .is_none_or(|site| site.eq_ignore_ascii_case("same-origin") || site.eq_ignore_ascii_case("none"))
}

/// A browser's User-Agent, when it sent one.
fn user_agent(headers: &HeaderMap) -> &str {
    headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

/// A short device name from a browser's User-Agent: "Safari on iPhone", "Chrome on Mac",
/// "Firefox on Windows"; "Browser" for anything this does not name (an app, a script).
fn browser_name(user_agent: &str) -> String {
    let browser = if user_agent.contains("Edg/") {
        "Edge"
    } else if user_agent.contains("OPR/") {
        "Opera"
    } else if user_agent.contains("Firefox/") {
        "Firefox"
    } else if user_agent.contains("Chrome/") || user_agent.contains("Chromium/") {
        "Chrome"
    } else if user_agent.contains("Safari/") {
        "Safari"
    } else {
        return "Browser".to_owned();
    };
    let system = if user_agent.contains("iPhone") {
        "iPhone"
    } else if user_agent.contains("iPad") {
        "iPad"
    } else if user_agent.contains("Android") {
        "Android"
    } else if user_agent.contains("Macintosh") || user_agent.contains("Mac OS X") {
        "Mac"
    } else if user_agent.contains("Windows") {
        "Windows"
    } else if user_agent.contains("Linux") {
        "Linux"
    } else {
        return browser.to_owned();
    };
    format!("{browser} on {system}")
}

/// A sign-in form's fields.
fn form_login(body: &[u8]) -> LoginBody {
    let mut login = LoginBody::default();
    for (key, value) in form_fields(body) {
        match key.as_str() {
            "username" => login.username = value,
            "password" => login.password = value,
            "device" => login.device = value,
            _ => {}
        }
    }
    login
}

/// `application/x-www-form-urlencoded` fields. The crate's axum has no form feature, and these
/// three names are all the forms carry, so they are read here.
fn form_fields(body: &[u8]) -> Vec<(String, String)> {
    body.split(|byte| *byte == b'&')
        .filter(|field| !field.is_empty())
        .map(|field| match field.iter().position(|byte| *byte == b'=') {
            Some(at) => (form_decode(&field[..at]), form_decode(&field[at + 1..])),
            None => (form_decode(field), String::new()),
        })
        .collect()
}

/// One form name or value: `+` is a space and `%xx` a byte; an escape that does not parse is
/// kept as written. Bytes that are not UTF-8 are replaced, as a browser would have sent UTF-8.
fn form_decode(field: &[u8]) -> String {
    let mut out = Vec::with_capacity(field.len());
    let mut at = 0;
    while let Some(&byte) = field.get(at) {
        match byte {
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            b'%' => match (field.get(at + 1).and_then(hex), field.get(at + 2).and_then(hex)) {
                (Some(high), Some(low)) => {
                    out.push(high << 4 | low);
                    at += 3;
                }
                _ => {
                    out.push(byte);
                    at += 1;
                }
            },
            other => {
                out.push(other);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One hex digit.
fn hex(byte: &u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_answer_in_time_to_that_very_ping_is_a_sign_of_life() {
        let number = |ping: Message| if let Message::Ping(n) = ping { n } else { panic!("no ping") };
        let mut pings = Pings::default();
        let first = number(pings.ping(100_000));
        assert_eq!(pings.answered(&first, 100_200), Some(100_000));
        // Once; and never one without a number, or with one that wasn't given.
        assert_eq!(pings.answered(&first, 100_300), None);
        assert_eq!((pings.answered(b"", 100_300), pings.answered(&99_u64.to_be_bytes(), 100_300)), (None, None));
        // Asleep, and woken a while later: it answers what lay there. The newest of two may count.
        let (old, new) = (number(pings.ping(120_000)), number(pings.ping(122_000)));
        assert_eq!((pings.answered(&old, 124_500), pings.answered(&new, 124_500)), (None, Some(122_000)));
        // The clock was set back meanwhile.
        let ping = number(pings.ping(130_000));
        assert_eq!(pings.answered(&ping, 90_000), None);
        for at in 0..1_000 {
            let _ping = pings.ping(200_000 + at * 1_000);
        }
        assert!(pings.sent.len() <= 4);
    }
}
