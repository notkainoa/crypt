//! The mesh's routes: the app's and the devices' on the service's own listeners (api), and the other
//! servers' on theirs (listener).
//!
//! What a member may do is this file: read the mail of an account this server has, hand changes to
//! make in it, give a message to send, say how its own accounts stand, and compare lists. None of
//! these runs a Command or takes a path, and every id is held to the account it names. Who asks is
//! the key its connection proved, looked up again at each request, again before each answer, and
//! while an answer is waited for.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use futures_util::FutureExt as _;
use inbox_api::Fault;
use inbox_api::mesh::{Challenge, ChallengeRequest, DeviceKey, Invited, JoinRequest, KeySession, KeySessionRequest, MeshName, Offering, OfferingRequest, PairingAnswer, Prefer, Reach, Reached, RemoveServer, STALE_LIST, SignedInDevice};
use inbox_engine::mesh::{Claim, HandedJob, RelayedSend, Role};
use inbox_mesh::PublicKey;
use ring::hmac;
use ring::rand::SystemRandom;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tower_service::Service as _;

use super::listener::Proved;
use super::{AddRefused, Core, join, peers, phones, random};
use crate::auth::SessionKind;
use crate::connections::Place;
use crate::guard::{Principal, Via};
use crate::http::{self, Arrival, Served, empty, error, json};

/// The header a server names itself in. It proves nothing: only a removed one's refusal is worded by
/// it, so that it knows.
pub const WHO: &str = "x-inbox-server";
/// The largest bodies: what anyone may send, a member's claims, its jobs, and a message to send.
const SMALL: usize = 8 * 1024;
const CLAIMS: usize = 128 * 1024;
const JOBS: usize = 1024 * 1024;
const SEND: usize = 48 * 1024 * 1024;
/// How long one may take to arrive.
const WAIT: Duration = Duration::from_secs(10);
const SEND_WAIT: Duration = Duration::from_secs(120);
/// Messages to send, read at once.
static SENDS: Semaphore = Semaphore::const_new(2);
/// Requests one member may have waiting.
const MEMBER: usize = 32;
/// A page asked for is about this much.
const PAGE: usize = 4 * 1024 * 1024;
/// How much longer than asked an answer may take the engine.
const ENGINE: Duration = Duration::from_secs(20);
const BODY: Duration = Duration::from_secs(75);
/// How often a waiting request's key is looked at again, besides at each change of the list.
const RECHECK: Duration = Duration::from_secs(1);
/// What one member may claim, and hand at once.
const ACCOUNTS: usize = 64;
const HANDED: usize = 256;
const ID: usize = 1024;
const SEED: usize = 256;
/// The largest term or position taken from another server: one past it can still be counted, and read
/// as a number by any client.
pub const COUNT: u64 = 1 << 53;
/// How long a challenge may be answered.
const CHALLENGE: Duration = Duration::from_secs(60);
const SPENT: usize = 4096;

// The service's own listeners.

/// /api/mesh and what is under it, /api/devices/key and /auth/key/*.
pub fn api() -> Router<Arc<Served>> {
    Router::new()
        .route("/api/mesh", get(mesh))
        .route("/api/mesh/invite", post(invite))
        .route("/api/mesh/join/preview", post(join_preview))
        .route("/api/mesh/join", post(join_post))
        .route("/api/mesh/servers/{id}", delete(server_delete))
        .route("/api/mesh/reach", get(reach_get).put(reach_put))
        .route("/api/mesh/name", put(name_put))
        .route("/api/mesh/accounts/{id}/prefer", put(prefer))
        .route("/api/mesh/offering", put(offering))
        .route("/api/mesh/offer", put(offer))
        .route("/api/mesh/offers", get(offers))
        .route("/api/mesh/offers/{id}/connect", post(connect))
        .route("/api/mesh/pairings/{id}", get(pairing_get).post(pairing_post).delete(pairing_delete))
        .route("/api/devices/key", post(device_key))
        .route("/auth/key/challenge", post(challenge))
        .route("/auth/key/session", post(session))
        .merge(phones::api())
}

/// A constant JSON error.
fn refusal(join::Refusal(status, word): join::Refusal) -> Response {
    error(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), word)
}

#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
async fn sent<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, Response> {
    let bytes = http::read(body, SMALL, WAIT).await?;
    serde_json::from_slice(&bytes).map_err(|_| empty(StatusCode::BAD_REQUEST))
}

async fn mesh(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    let local = match http::allow(&served, &method, &headers, &at).await {
        Ok(principal) => principal.is_local(),
        Err(response) => return response,
    };
    match (served.mesh.view(), served.mesh.off()) {
        (Some(view), _) => json(StatusCode::OK, &if local { view } else { view.without_loopback() }),
        (None, off) => error(StatusCode::CONFLICT, off.map_or("off", super::Off::word)),
    }
}

async fn invite(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    match join::invite(&served.mesh, &served, None).await {
        Ok((invite, expires_in)) => json(StatusCode::OK, &Invited { invite, expires_in }),
        Err(why) => refusal(why),
    }
}

async fn join_preview(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let request: JoinRequest = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    match join::preview(&served.mesh, &served, &request.invite).await {
        Ok(preview) => json(StatusCode::OK, &preview),
        Err(why) => refusal(why),
    }
}

async fn join_post(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let request: JoinRequest = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    match join::join(&served.mesh, &served, &request).await {
        Ok(view) => json(StatusCode::OK, &view),
        Err(why) => refusal(why),
    }
}

async fn server_delete(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let bytes = match http::read(body, SMALL, WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    // No body: the strict removal. A keep is this Mac's own person's (allow_local), and narrows only
    // what lies outside the cascade.
    let keep = if bytes.is_empty() {
        None
    } else {
        match serde_json::from_slice::<RemoveServer>(&bytes) {
            Ok(request) => Some(request.keep),
            Err(_) => return empty(StatusCode::BAD_REQUEST),
        }
    };
    match served.mesh.remove_server(&id, keep.as_deref()) {
        Some(Ok(())) => empty(StatusCode::NO_CONTENT),
        Some(Err(_)) => http::not_saved(),
        None => empty(StatusCode::NOT_FOUND),
    }
}

async fn reach_get(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    match served.mesh.reach() {
        Some(reach) => json(StatusCode::OK, &reached(&served.mesh, reach)),
        None => error(StatusCode::CONFLICT, served.mesh.off().map_or("off", super::Off::word)),
    }
}

async fn reach_put(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let reach: Reach = match sent(body).await {
        Ok(reach) => reach,
        Err(response) => return response,
    };
    match served.mesh.set_reach(reach) {
        Some(Ok(())) => json(StatusCode::OK, &reached(&served.mesh, reach)),
        Some(Err(_)) => http::not_saved(),
        None => error(StatusCode::CONFLICT, served.mesh.off().map_or("off", super::Off::word)),
    }
}

fn reached(core: &Core, reach: Reach) -> Reached {
    Reached { tailnet: reach.tailnet, lan: reach.lan, listening: core.listening() }
}

async fn name_put(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let request: MeshName = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    if request.name.trim().is_empty() {
        return empty(StatusCode::BAD_REQUEST);
    }
    match served.mesh.rename(&request.name) {
        Some((name, Ok(()))) => json(StatusCode::OK, &MeshName { name }),
        Some((_, Err(_))) => http::not_saved(),
        None => error(StatusCode::CONFLICT, served.mesh.off().map_or("off", super::Off::word)),
    }
}

async fn prefer(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let request: Prefer = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    if !known(&served.mesh).contains(&id) {
        return empty(StatusCode::NOT_FOUND);
    }
    match served.mesh.prefer(&id, request.server.as_deref()) {
        Some(Ok(Ok(()))) => empty(StatusCode::NO_CONTENT),
        Some(Ok(Err(_))) => http::not_saved(),
        Some(Err(_)) => empty(StatusCode::NOT_FOUND),
        None => error(StatusCode::CONFLICT, "off"),
    }
}

async fn offering(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    offered(&served, &method, &headers, &at, body, false).await
}

async fn offer(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    offered(&served, &method, &headers, &at, body, true).await
}

async fn offered(served: &Served, method: &Method, headers: &HeaderMap, at: &Arrival, body: Body, offer: bool) -> Response {
    if let Err(response) = http::allow_local(served, method, headers, at).await {
        return response;
    }
    let request: OfferingRequest = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    match join::offering(&served.mesh, offer, request.open) {
        Ok(expires_in) => json(StatusCode::OK, &Offering { open: request.open, expires_in }),
        Err(why) => refusal(why),
    }
}

async fn offers(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    json(StatusCode::OK, &join::offers(&served.mesh))
}

async fn connect(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    match join::connect(&served.mesh, &id).await {
        Ok(pairing) => json(StatusCode::OK, &pairing),
        Err(why) => refusal(why),
    }
}

async fn pairing_get(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    match join::pairing(&served.mesh, &id) {
        Some(pairing) => json(StatusCode::OK, &pairing),
        None => empty(StatusCode::NOT_FOUND),
    }
}

async fn pairing_post(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>, body: Body) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    let request: PairingAnswer = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    match join::answer(&served.mesh, &served, &id, request.confirm).await {
        Ok(pairing) => json(StatusCode::OK, &pairing),
        Err(why) => refusal(why),
    }
}

async fn pairing_delete(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, Path(id): Path<String>) -> Response {
    if let Err(response) = http::allow_local(&served, &method, &headers, &at).await {
        return response;
    }
    match join::take_back(&served.mesh, &id) {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(why) => refusal(why),
    }
}

// A device's key.

/// A device already signed in adds its key. An app's token alone: a browser's cookie can be sent by
/// another page here, and must not become something that lasts.
async fn device_key(State(served): State<Arc<Served>>, method: Method, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let standing = match http::let_in(&served, &method, &headers, &at, false).await {
        Ok(standing) => standing,
        Err(response) => return response,
    };
    let Principal::Device(id) = standing.principal().clone() else { return empty(StatusCode::FORBIDDEN) };
    if served.auth.kind(&id) != Some(SessionKind::Token) {
        return empty(StatusCode::FORBIDDEN);
    }
    // The list is all of this person's Macs'. What signed in as a program of this computer is let in here
    // alone, and has no key in it.
    if matches!(at.host, crate::guard::Host::Loopback(_)) || served.auth.is_here(&id) {
        return error(StatusCode::FORBIDDEN, "here");
    }
    let request: DeviceKey = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    // Signed out while its body came.
    if let Err(response) = http::still_in(&served, &standing) {
        return response;
    }
    let Some(key) = key_text(&request.key) else { return empty(StatusCode::BAD_REQUEST) };
    // It holds that key: it signed, with it, this Mac's id, its own session's device id and the Host it
    // came to. Before anything is taken, so a token alone claims nobody else's key.
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let proof = served.mesh.id().zip(host).map(|(server, host)| inbox_mesh::key_claim_proof(&inbox_mesh::ServerId(server), &id, host));
    let signed = request.signature.as_deref().and_then(|s| unbase64(s, 128));
    if !proof.zip(signed).is_some_and(|(proof, signed)| inbox_mesh::verify(&key, &proof, &signed)) {
        served.guard.serve_wait().await;
        return error(StatusCode::UNAUTHORIZED, "signature");
    }
    let Some(here) = served.auth.devices().into_iter().find(|d| d.id == id) else { return empty(StatusCode::UNAUTHORIZED) };
    // One that came by its key was paired on another Mac: this one vouches for nothing of it.
    if here.by_key {
        return empty(StatusCode::FORBIDDEN);
    }
    if here.key.as_deref().is_some_and(|there| there != key.text()) {
        return error(StatusCode::CONFLICT, "key");
    }
    // The list first (its entry, or this Mac's voucher for it): a key it won't take leaves the device
    // as it was, with the token it has.
    let derived = inbox_mesh::device_id(&key);
    let before = served.mesh.device(&derived).is_some();
    if let Err(refused) = served.mesh.add_device(&here.name, key) {
        return added(Err(refused));
    }
    let taken = served.auth.take_key(&id, &key.text(), &derived);
    match &taken {
        Ok(Some(_)) => {}
        // Signed out meanwhile: the key it would have had isn't left behind. Not when it is signed in under
        // that key already: it sent the key twice, and the other was first.
        Ok(None) | Err(_) => {
            let _there = served.mesh.still_there(&served, &derived, None, before);
        }
    }
    match taken {
        Ok(Some(session)) => {
            let device = session.device;
            let device = SignedInDevice { id: device.id, name: device.name, created_ms: device.created_ms, seen_ms: device.seen_ms, expires_s: session.expires_s, kind: "token".to_owned(), by: device.by };
            json(StatusCode::OK, &KeySession { token: session.token, expires: session.expires_s, device })
        }
        Ok(None) => error(StatusCode::CONFLICT, "key"),
        Err(_) => empty(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

fn added(done: Result<(), AddRefused>) -> Response {
    match done {
        Ok(()) | Err(AddRefused::There) => empty(StatusCode::NO_CONTENT),
        Err(AddRefused::Taken) => error(StatusCode::CONFLICT, "key"),
        Err(AddRefused::Many | AddRefused::Full | AddRefused::Marks | AddRefused::NoRoom) => error(StatusCode::TOO_MANY_REQUESTS, "many"),
        Err(AddRefused::Off) => error(StatusCode::CONFLICT, "off"),
    }
}

/// A key as a device says it.
pub fn key_text(text: &str) -> Option<PublicKey> {
    (text.len() <= 128).then(|| PublicKey::parse(text)).flatten()
}

/// 16 lowercase hex.
fn device_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The challenges given: nothing is kept for one until it is answered, so nobody can crowd out
/// another's. A nonce says when it was made and for which device, under a key of this process's; one
/// that was answered rightly is spent.
pub struct Challenges {
    key: Option<hmac::Key>,
    began: Instant,
    spent: Mutex<HashMap<[u8; 32], Instant>>,
}

impl Challenges {
    pub fn new() -> Challenges {
        Challenges { key: hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new()).ok(), began: Instant::now(), spent: Mutex::default() }
    }

    fn tag(&self, device: &str, head: &[u8]) -> Option<[u8; 16]> {
        let mut tag = hmac::Context::with_key(self.key.as_ref()?);
        tag.update(b"inbox-device-challenge-v1");
        tag.update(head);
        tag.update(device.as_bytes());
        tag.sign().as_ref().get(..16)?.try_into().ok()
    }

    pub fn give(&self, device: &str) -> Option<[u8; 32]> {
        let at = u64::try_from(self.began.elapsed().as_millis()).ok()?;
        let mut nonce = [0u8; 32];
        nonce[..8].copy_from_slice(&at.to_be_bytes());
        nonce[8..16].copy_from_slice(&random::<8>()?);
        let tag = self.tag(device, &nonce[..16])?;
        nonce[16..].copy_from_slice(&tag);
        Some(nonce)
    }

    /// Whether a nonce is one given to this device, lately, and not spent.
    pub fn good(&self, device: &str, nonce: &[u8; 32]) -> bool {
        let Some(tag) = self.tag(device, &nonce[..16]) else { return false };
        let differs = tag.iter().zip(&nonce[16..]).fold(0u8, |all, (a, b)| all | (a ^ b));
        let mut at = [0u8; 8];
        at.copy_from_slice(&nonce[..8]);
        let age = self.began.elapsed().as_millis().checked_sub(u128::from(u64::from_be_bytes(at)));
        let spent = self.spent.lock().unwrap_or_else(|p| p.into_inner()).contains_key(nonce);
        differs == 0 && age.is_some_and(|age| age < CHALLENGE.as_millis()) && !spent
    }

    /// Spends it: true the one time.
    pub fn spend(&self, nonce: &[u8; 32]) -> bool {
        let mut spent = self.spent.lock().unwrap_or_else(|p| p.into_inner());
        spent.retain(|_, at| at.elapsed() < CHALLENGE * 2);
        spent.len() < SPENT && spent.insert(*nonce, Instant::now()).is_none()
    }
}

impl Default for Challenges {
    fn default() -> Self {
        Challenges::new()
    }
}

/// No session: "removed" when that device was signed out for good, and only then. A phone takes its
/// mail and drafts off on that word, so a nonce that ran out, a service that began again, a device
/// it never knew, a list that can't be read, or a Mac that another removed (its list says nothing
/// certain of the phones paired on it) is "unauthorized", which says nothing of the kind.
fn turned_down(served: &Served, device: &str) -> Response {
    let here = || served.auth.devices().iter().any(|d| d.id == device);
    if device_id(device) && served.mesh.says_removed(device) && !here() {
        served.mesh.told(device);
        return http::error_words(StatusCode::UNAUTHORIZED, "removed", &inbox_api::connect::said(inbox_api::connect::REMOVED, &served.mesh.phone_was(device)));
    }
    error(StatusCode::UNAUTHORIZED, "unauthorized")
}

async fn challenge(State(served): State<Arc<Served>>, body: Body) -> Response {
    let request: ChallengeRequest = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    let given = (device_id(&request.device) && served.mesh.device(&request.device).is_some()).then(|| served.mesh.challenges.give(&request.device)).flatten();
    let (Some(nonce), Some(server)) = (given, served.mesh.id()) else {
        served.guard.serve_wait().await;
        return turned_down(&served, &request.device);
    };
    json(StatusCode::OK, &Challenge { nonce: base64(&nonce), server, expires_in: CHALLENGE.as_secs() })
}

async fn session(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let request: KeySessionRequest = match sent(body).await {
        Ok(request) => request,
        Err(response) => return response,
    };
    let here = matches!(at.host, crate::guard::Host::Loopback(_));
    // A program of this computer has its sessions here alone, whoever holds its key.
    if !here && served.auth.is_here(&request.device) {
        served.guard.serve_wait().await;
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    match key_session(&served, &headers, &request) {
        Ok(session) => {
            // (Not a phone let in by the window's code, wherever it is tried.)
            if here && session.device.phone.is_none() {
                served.auth.set_here(&session.device.id);
            }
            let principal = Principal::Device(session.device.id.clone());
            at.place.signed_in(&served.guard.standing(principal, served.auth.generation(), at.host.clone()));
            let device = session.device;
            let device = SignedInDevice { id: device.id, name: device.name, created_ms: device.created_ms, seen_ms: device.seen_ms, expires_s: session.expires_s, kind: "token".to_owned(), by: device.by };
            json(StatusCode::OK, &KeySession { token: session.token, expires: session.expires_s, device })
        }
        Err(StatusCode::CONFLICT) => error(StatusCode::CONFLICT, STALE_LIST),
        Err(StatusCode::UNAUTHORIZED) => {
            served.guard.serve_wait().await;
            turned_down(&served, &request.device)
        }
        Err(status) => empty(status),
    }
}

/// A session for a device that signed this server's nonce for it, at the name it came for. What
/// this server may say is looked at only once the device has shown who it is.
fn key_session(served: &Served, headers: &HeaderMap, request: &KeySessionRequest) -> Result<crate::auth::Session, StatusCode> {
    let no = StatusCode::UNAUTHORIZED;
    let mesh = &served.mesh;
    let device = Some(&request.device).filter(|id| device_id(id)).and_then(|id| mesh.device(id)).ok_or(no)?;
    let nonce: [u8; 32] = unbase64(&request.nonce, 64).and_then(|n| n.try_into().ok()).ok_or(no)?;
    let signature = unbase64(&request.signature, 128).ok_or(no)?;
    let server = mesh.id().ok_or(no)?;
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).ok_or(no)?;
    if !mesh.challenges.good(&device.id, &nonce) {
        return Err(no);
    }
    let proof = inbox_mesh::device_proof(&inbox_mesh::ServerId(server), host, &nonce);
    // (A build that makes no proof signs nothing.)
    if proof.is_empty() || !inbox_mesh::verify(&device.key, &proof, &signature) || !mesh.challenges.spend(&nonce) {
        return Err(no);
    }
    let until = mesh.vouches_until().ok_or(StatusCode::CONFLICT)?;
    let session = served.auth.issue_for_key(&device.id, &device.name, &device.key.text(), until).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?.ok_or(no)?;
    mesh.devices_gone(&session.gone);
    // Removed while it was made: what was made goes too.
    if mesh.device(&device.id).is_none() {
        let _gone = served.auth.revoke(&device.id);
        return Err(no);
    }
    Ok(session)
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn unbase64(text: &str, max: usize) -> Option<Vec<u8>> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    (text.len() <= max).then(|| URL_SAFE_NO_PAD.decode(text).ok()).flatten()
}

// The other servers' listener.

/// Everything that listener answers: the other servers' routes, a device's key, and the API for a
/// device's token. Nothing else is there: no page, no sign-in by password or code, no cookie.
pub fn listener(served: Arc<Served>) -> Router {
    let main = http::router(served.clone());
    let mesh = Router::new()
        .route("/mesh/v1/join/preview", post(peer_preview))
        .route("/mesh/v1/join", post(peer_join))
        .route("/mesh/v1/offer", get(peer_offer))
        .route("/mesh/v1/pair", post(peer_pair))
        .route("/mesh/v1/pair/{id}", get(peer_pair_end).delete(peer_pair_back))
        .route("/mesh/v1/pair/{id}/open", post(peer_pair_open))
        .route("/mesh/v1/list", post(peer_list))
        .route("/mesh/v1/claim", post(peer_claim))
        .route("/mesh/v1/changes", get(peer_changes))
        .route("/mesh/v1/body", get(peer_body))
        .route("/mesh/v1/jobs", post(peer_jobs))
        .route("/mesh/v1/send", post(peer_send))
        .fallback(|| async { empty(StatusCode::NOT_FOUND) })
        .method_not_allowed_fallback(|| async { empty(StatusCode::NOT_FOUND) })
        .with_state(served.clone());
    let phones = phones::listener().with_state(served.clone());
    Router::new().fallback(move |request: Request| dispatch(served.clone(), main.clone(), mesh.clone(), phones.clone(), request))
}

async fn dispatch(served: Arc<Served>, main: Router, mesh: Router, phones: Router, mut request: Request) -> Response {
    let (Some(place), Some(_proved)) = (request.extensions().get::<Arc<Place>>().cloned(), request.extensions().get::<Proved>()) else {
        return http::answered(empty(StatusCode::INTERNAL_SERVER_ERROR));
    };
    let Some(host) = served.guard.host(Via::Mesh, request.headers(), request.uri()) else {
        return http::answered(empty(StatusCode::MISDIRECTED_REQUEST));
    };
    let path = request.uri().path();
    // A phone with the code the Mac's window shows, or waiting for the answer: only while there is one.
    let phone = *request.method() == Method::POST && phones::is_path(path) && served.mesh.phones.open();
    // A Mac alone (no other Macs, no device's key) is there only to be joined: no device is served
    // here. (What a server asks takes a key the list has; a removed one is told so.) One that is there
    // for a phone alone answers that phone and nothing else.
    // Or one that was signed out: it hears that, and nothing else.
    let farewell = served.mesh.farewell();
    // Whether Aplos runs here is nobody's business at this address: a proxy asks at its own.
    if path == "/api/health" {
        return http::answered(empty(StatusCode::NOT_FOUND));
    }
    let for_phones = (served.mesh.phones.open() || farewell) && !served.mesh.joinable();
    let asks = farewell && *request.method() == Method::POST && path == "/auth/key/challenge";
    if served.mesh.lone() && !phone && !asks && (for_phones || !path.starts_with("/mesh/v1/")) {
        return http::answered(empty(StatusCode::NOT_FOUND));
    }
    let mut to = if phone {
        phones
    } else if path.starts_with("/mesh/v1/") {
        request.extensions_mut().insert(Arrival { host, place });
        mesh
    } else if *request.method() == Method::POST && matches!(path, "/auth/key/challenge" | "/auth/key/session" | "/api/push/stop") {
        main
    } else if path.starts_with("/api/") {
        if !bearer(request.headers()) {
            return http::answered(error(StatusCode::UNAUTHORIZED, "unauthorized"));
        }
        main
    } else {
        return http::answered(empty(StatusCode::NOT_FOUND));
    };
    match std::panic::AssertUnwindSafe(to.call(request)).catch_unwind().await {
        Ok(Ok(response)) => http::answered(response),
        Ok(Err(never)) => match never {},
        Err(_) => http::answered(empty(StatusCode::INTERNAL_SERVER_ERROR)),
    }
}

/// Whether a request carries one token, and no cookie.
fn bearer(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let one = values.next().and_then(|v| v.to_str().ok()).is_some_and(|v| v.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer ")));
    one && values.next().is_none() && !headers.contains_key(header::COOKIE)
}

/// Which member asks: its key is one in the list now.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
fn member(served: &Served, proved: &Proved, headers: &HeaderMap, at: &Arrival) -> Result<Member, Response> {
    let Some(key) = proved.key else { return Err(error(StatusCode::UNAUTHORIZED, "key")) };
    let Some(id) = served.guard.peer(&key) else {
        // One that says it was a member, and was removed, hears so; nothing depends on the word.
        let said = headers.get(WHO).and_then(|v| v.to_str().ok());
        return Err(if said.is_some_and(|id| served.mesh.was_removed(id)) { error(StatusCode::FORBIDDEN, "removed") } else { error(StatusCode::UNAUTHORIZED, "unknown") });
    };
    at.place.signed_in(&served.guard.standing(Principal::Peer(id.0.clone()), served.auth.generation(), at.host.clone()));
    served.mesh.table.heard_from(&id.0);
    Ok(Member { id: id.0, key })
}

struct Member {
    id: String,
    key: PublicKey,
}

/// Waits until a member is one no more.
async fn no_longer(core: &Core, member: &Member) {
    let mut changed = core.changed.subscribe();
    while core.member(&member.key).is_some_and(|id| id.0 == member.id) {
        let _looked = tokio::time::timeout(RECHECK, changed.changed()).await;
    }
}

/// Does a member's work while it is one; what was found is not for one that isn't any more.
async fn while_member(core: &Core, member: &Member, work: impl Future<Output = Response>) -> Response {
    tokio::select! {
        () = no_longer(core, member) => error(StatusCode::UNAUTHORIZED, "unknown"),
        response = work => if core.member(&member.key).is_some() { response } else { error(StatusCode::UNAUTHORIZED, "unknown") },
    }
}

/// How many requests each member has waiting.
#[derive(Default)]
struct Waiting(Mutex<BTreeMap<String, usize>>);

static WAITING: Waiting = Waiting(Mutex::new(BTreeMap::new()));

struct Slot(String);

impl Waiting {
    #[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
    fn take(&self, member: &Member) -> Result<Slot, Response> {
        let mut all = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let own = all.entry(member.key.text()).or_insert(0);
        if *own >= MEMBER {
            return Err(empty(StatusCode::SERVICE_UNAVAILABLE));
        }
        *own += 1;
        Ok(Slot(member.key.text()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut all = WAITING.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(own) = all.get_mut(&self.0) {
            *own = own.saturating_sub(1);
            if *own == 0 {
                all.remove(&self.0);
            }
        }
    }
}

// What anyone may ask.

async fn peer_preview(State(served): State<Arc<Served>>, Extension(proved): Extension<Proved>, body: Body) -> Response {
    let asked: join::PreviewAsked = match sent(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    if let Err(why) = served.mesh.invites.check(&asked.code, proved.key.as_ref()) {
        served.guard.serve_wait().await;
        return refusal(why);
    }
    json(StatusCode::OK, &join::PreviewSaid { accounts: join::invited_accounts(&served.mesh) })
}

async fn peer_join(State(served): State<Arc<Served>>, Extension(proved): Extension<Proved>, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let Some(key) = proved.key else { return error(StatusCode::UNAUTHORIZED, "key") };
    let asked: join::JoinAsked = match sent(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    let id = asked.id.clone();
    match join::admit(&served.mesh, asked, key) {
        Ok(list) => {
            at.place.signed_in(&served.guard.standing(Principal::Peer(id), served.auth.generation(), at.host.clone()));
            bytes(list)
        }
        Err(why) => {
            served.guard.serve_wait().await;
            refusal(why)
        }
    }
}

async fn peer_offer(State(served): State<Arc<Served>>, Extension(proved): Extension<Proved>) -> Response {
    match join::offered(&served.mesh, proved.from) {
        Some(offered) => json(StatusCode::OK, &offered),
        None => empty(StatusCode::NOT_FOUND),
    }
}

async fn peer_pair(State(served): State<Arc<Served>>, Extension(proved): Extension<Proved>, body: Body) -> Response {
    let Some(key) = proved.key else { return empty(StatusCode::NOT_FOUND) };
    let asked: join::PairAsked = match sent(body).await {
        Ok(asked) => asked,
        Err(response) => return response,
    };
    match join::pair_asked(&served.mesh, proved.from, key, &asked) {
        Ok(said) => json(StatusCode::OK, &said),
        Err(why) => refusal(why),
    }
}

async fn peer_pair_open(State(served): State<Arc<Served>>, Extension(proved): Extension<Proved>, Path(id): Path<String>, body: Body) -> Response {
    let Some(key) = proved.key else { return empty(StatusCode::NOT_FOUND) };
    let opened: join::PairOpened = match sent(body).await {
        Ok(opened) => opened,
        Err(response) => return response,
    };
    match join::pair_opened(&served.mesh, &id, key, &opened) {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(why) => refusal(why),
    }
}

async fn peer_pair_end(State(served): State<Arc<Served>>, Extension(proved): Extension<Proved>, Path(id): Path<String>) -> Response {
    let Some(key) = proved.key else { return empty(StatusCode::NOT_FOUND) };
    match join::pair_end(&served.mesh, &id, key, join::PAIR_WAIT).await {
        Ok(end) => json(StatusCode::OK, &end),
        Err(why) => refusal(why),
    }
}

async fn peer_pair_back(State(served): State<Arc<Served>>, Extension(proved): Extension<Proved>, Path(id): Path<String>) -> Response {
    let Some(key) = proved.key else { return empty(StatusCode::NOT_FOUND) };
    match join::pair_taken_back(&served.mesh, &id, key) {
        Ok(()) => empty(StatusCode::NO_CONTENT),
        Err(why) => refusal(why),
    }
}

// What a member may ask.

async fn peer_list(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(proved): Extension<Proved>, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let member = match member(&served, &proved, &headers, &at) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let theirs = match http::read(body, peers::LIST, WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    if served.mesh.member(&member.key).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unknown");
    }
    if served.mesh.merge(&theirs).is_err() {
        return error(StatusCode::BAD_REQUEST, "list");
    }
    // Their list may have said that they, or this server, are no more.
    match (served.mesh.member(&member.key), served.mesh.list_bytes()) {
        (Some(_), Some(ours)) => bytes(ours),
        _ => error(StatusCode::FORBIDDEN, "removed"),
    }
}

async fn peer_claim(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(proved): Extension<Proved>, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let member = match member(&served, &proved, &headers, &at) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let told: peers::Told = match http::read(body, CLAIMS, WAIT).await {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(told) => told,
            Err(_) => return empty(StatusCode::BAD_REQUEST),
        },
        Err(response) => return response,
    };
    if served.mesh.member(&member.key).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unknown");
    }
    if !take_claims(&served.mesh, &member.id, told.claims) {
        return error(StatusCode::FORBIDDEN, "claim");
    }
    let Some(list) = served.mesh.digest() else { return error(StatusCode::FORBIDDEN, "removed") };
    if list == told.list {
        served.mesh.compared();
    }
    json(StatusCode::OK, &peers::Told { claims: served.mesh.table.own_claims(&served.mesh), list })
}

/// A member's own claims, or none of them (false): it says nothing of another's.
pub fn take_claims(core: &Arc<Core>, id: &str, claims: Vec<Claim>) -> bool {
    let counts = |c: &Claim| c.term <= COUNT && c.seq <= COUNT && c.final_seq.is_none_or(|seq| c.release && seq <= COUNT);
    let fits = |c: &Claim| c.server == id && account_fits(&c.account) && counts(c);
    let mut accounts = std::collections::BTreeSet::new();
    if claims.len() > ACCOUNTS || !claims.iter().all(|c| fits(c) && accounts.insert(c.account.clone())) {
        return false;
    }
    core.table.claims_from(id, claims.clone());
    if let Some(engine) = core.engine() {
        for claim in claims {
            engine.heard(claim);
        }
    }
    true
}

/// An account's id as the engine makes them.
pub fn account_fits(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
}

/// A seed cursor as it travels: opaque, and no longer than this.
pub fn seed_fits(seed: &str) -> bool {
    (1..=SEED).contains(&seed.len()) && seed.bytes().all(|b| b.is_ascii_graphic())
}

/// The accounts this server has.
fn known(core: &Core) -> Vec<String> {
    let Some(engine) = core.engine() else { return vec![] };
    let mut all: Vec<String> = engine.view().accounts.into_iter().map(|a| a.id).chain(engine.claims().into_iter().map(|c| c.account)).collect();
    all.sort();
    all.dedup();
    all
}

/// Whether an id is in an account's: one account's id may begin another's.
fn belongs(known: &[String], account: &str, id: &str) -> bool {
    let within = |a: &str| id.strip_prefix(a).is_some_and(|rest| rest.len() > 1 && rest.starts_with(':'));
    id.len() <= ID && !id.chars().any(char::is_control) && known.iter().filter(|a| within(a)).max_by_key(|a| a.len()).is_some_and(|a| a == account)
}

/// Whether this server fetches an account; the answer to send when it doesn't.
#[allow(clippy::result_large_err, reason = "a refusal is one built response, not a stored error")]
fn leads(core: &Core, account: &str) -> Result<(), Response> {
    #[derive(Serialize)]
    struct NotLead {
        error: &'static str,
        lead: Option<String>,
        term: u64,
    }
    let Some(engine) = core.engine() else { return Err(empty(StatusCode::SERVICE_UNAVAILABLE)) };
    if engine.claims().iter().any(|c| c.account == account && c.role == Role::Lead) {
        return Ok(());
    }
    let view = engine.view();
    let (lead, term) = view.accounts.iter().find(|a| a.id == account).map(|a| (a.lead.clone(), a.term)).unwrap_or_default();
    Err(json(StatusCode::CONFLICT, &NotLead { error: "not_lead", lead, term }))
}

/// What a fault of the engine's is to another server.
fn faulted(fault: Fault) -> Response {
    match fault {
        Fault::Invalid => empty(StatusCode::BAD_REQUEST),
        Fault::Stale => error(StatusCode::CONFLICT, "behind"),
        _ => empty(StatusCode::SERVICE_UNAVAILABLE),
    }
}

fn bytes(body: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert(header::CONTENT_TYPE, axum::http::HeaderValue::from_static("application/octet-stream"));
    response
}

async fn peer_changes(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(proved): Extension<Proved>, Extension(at): Extension<Arrival>, Query(query): Query<HashMap<String, String>>) -> Response {
    let member = match member(&served, &proved, &headers, &at) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let number = |name: &str| query.get(name).and_then(|v| v.parse::<u64>().ok());
    let (Some(account), Some(after), Some(wait)) = (query.get("account"), number("after"), number("wait")) else { return empty(StatusCode::BAD_REQUEST) };
    let seed = query.get("seed").cloned();
    if seed.as_deref().is_some_and(|seed| !seed_fits(seed)) {
        return empty(StatusCode::BAD_REQUEST);
    }
    if !account_fits(account) || !known(&served.mesh).contains(account) {
        return empty(StatusCode::NOT_FOUND);
    }
    if let Err(response) = leads(&served.mesh, account) {
        return response;
    }
    let _slot = match WAITING.take(&member) {
        Ok(slot) => slot,
        Err(response) => return response,
    };
    if seed.is_none() {
        served.mesh.table.asked_past(&member.id, account, after);
    }
    let wait = Duration::from_secs(wait).min(peers::WAIT);
    let Some(engine) = served.mesh.engine() else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
    while_member(&served.mesh, &member, async {
        match tokio::time::timeout(wait + ENGINE, engine.page(account, after, seed, wait, PAGE)).await {
            Ok(Ok(page)) => match tokio::task::spawn_blocking(move || page.pack()).await {
                Ok(Ok(packed)) => bytes(packed),
                _ => empty(StatusCode::INTERNAL_SERVER_ERROR),
            },
            Ok(Err(fault)) => faulted(fault),
            Err(_) => empty(StatusCode::SERVICE_UNAVAILABLE),
        }
    })
    .await
}

async fn peer_body(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(proved): Extension<Proved>, Extension(at): Extension<Arrival>, Query(query): Query<HashMap<String, String>>) -> Response {
    let member = match member(&served, &proved, &headers, &at) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let (Some(account), Some(entry), Some(part)) = (query.get("account"), query.get("entry"), query.get("part")) else { return empty(StatusCode::BAD_REQUEST) };
    let opened = query.get("opened").is_some_and(|v| v == "1");
    let known = known(&served.mesh);
    if !known.contains(account) || !belongs(&known, account, entry) || part.len() > ID || part.chars().any(char::is_control) {
        return empty(StatusCode::NOT_FOUND);
    }
    let _slot = match WAITING.take(&member) {
        Ok(slot) => slot,
        Err(response) => return response,
    };
    let Some(engine) = served.mesh.engine() else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
    while_member(&served.mesh, &member, async {
        match tokio::time::timeout(BODY, engine.body(account, entry, part, opened)).await {
            Ok(Ok(body)) => bytes(body),
            Ok(Err(fault)) => faulted(fault),
            Err(_) => empty(StatusCode::SERVICE_UNAVAILABLE),
        }
    })
    .await
}

/// POST /mesh/v1/jobs.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jobs {
    pub account: String,
    pub jobs: Vec<HandedJob>,
}
#[derive(Serialize, Deserialize)]
pub struct Accepted {
    pub accepted: Vec<i64>,
}

async fn peer_jobs(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(proved): Extension<Proved>, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let member = match member(&served, &proved, &headers, &at) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let _slot = match WAITING.take(&member) {
        Ok(slot) => slot,
        Err(response) => return response,
    };
    let sent: Jobs = match http::read(body, JOBS, WAIT).await {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(sent) => sent,
            Err(_) => return empty(StatusCode::BAD_REQUEST),
        },
        Err(response) => return response,
    };
    let known = known(&served.mesh);
    if !known.contains(&sent.account) {
        return empty(StatusCode::NOT_FOUND);
    }
    if sent.jobs.len() > HANDED || !sent.jobs.iter().all(|job| job_fits(&known, &sent.account, job)) {
        return empty(StatusCode::BAD_REQUEST);
    }
    if let Err(response) = leads(&served.mesh, &sent.account) {
        return response;
    }
    let Some(engine) = served.mesh.engine() else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
    // Not given up half way: once the engine has them, they are its own.
    if served.mesh.member(&member.key).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unknown");
    }
    match tokio::time::timeout(ENGINE, engine.accept_jobs(&member.id, &sent.account, sent.jobs)).await {
        Ok(Ok(accepted)) => json(StatusCode::OK, &Accepted { accepted }),
        Ok(Err(fault)) => faulted(fault),
        Err(_) => empty(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// What SubmitMail makes, in this account, and nothing else.
fn job_fits(known: &[String], account: &str, job: &HandedJob) -> bool {
    let here = |id: &str| belongs(known, account, id);
    let field = |(field, _, _): &(String, bool, bool)| matches!(field.as_str(), "unread" | "starred") || field.strip_prefix("box:").is_some_and(here);
    job.j > 0
        && job.group > 0
        && here(&job.entry)
        && here(&job.thread)
        && matches!(job.verb.as_str(), "flag" | "labels" | "trash" | "untrash" | "move")
        && (job.dest.is_empty() || here(&job.dest))
        && job.patches.len() <= 64
        && job.patches.iter().all(field)
        && job.inverse.is_none_or(|j| j > 0)
        && job.wait_for.is_none_or(|j| j > 0)
        && job.term <= COUNT
}

async fn peer_send(State(served): State<Arc<Served>>, headers: HeaderMap, Extension(proved): Extension<Proved>, Extension(at): Extension<Arrival>, body: Body) -> Response {
    let member = match member(&served, &proved, &headers, &at) {
        Ok(member) => member,
        Err(response) => return response,
    };
    let Ok(_place) = SENDS.try_acquire() else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
    let read = match http::read(body, SEND, SEND_WAIT).await {
        Ok(bytes) => bytes,
        Err(response) => return response,
    };
    let parsed = tokio::task::spawn_blocking(move || serde_json::from_slice::<RelayedSend>(&read).ok()).await;
    let Ok(Some(send)) = parsed else { return empty(StatusCode::BAD_REQUEST) };
    if !known(&served.mesh).contains(&send.account) {
        return empty(StatusCode::NOT_FOUND);
    }
    let Some(send) = send_fits(send) else { return empty(StatusCode::BAD_REQUEST) };
    let Some(engine) = served.mesh.engine() else { return empty(StatusCode::SERVICE_UNAVAILABLE) };
    if served.mesh.member(&member.key).is_none() {
        return error(StatusCode::UNAUTHORIZED, "unknown");
    }
    match tokio::time::timeout(ENGINE, engine.accept_send(&member.id, send)).await {
        Ok(Ok(ack)) => json(StatusCode::OK, &ack),
        Ok(Err(fault)) => faulted(fault),
        Err(_) => empty(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// One message for the account it names. Its files are in it: the giver's names for its own copies
/// of them are nothing here, and never a path.
fn send_fits(mut send: RelayedSend) -> Option<RelayedSend> {
    let line = |text: &str, max: usize| !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control);
    let mid = line(&send.mid, 512) && send.mid.is_ascii() && !send.mid.contains([' ', '<', '>']);
    let people = !send.envelope.is_empty() && send.envelope.len() <= 1000 && send.envelope.iter().all(|a| line(a, 320) && a.contains('@'));
    let from = line(&send.from, 320) && (send.name.is_empty() || line(&send.name, 998));
    if !mid || !people || !from || send.raw.is_empty() || send.draft.account != send.account || send.draft.attachments.len() > 256 {
        return None;
    }
    for file in &mut send.draft.attachments {
        file.blob.clear();
        file.source = None;
    }
    Some(send)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use axum::http::header::CONTENT_TYPE;
    use inbox_api::{Answer, Command};
    use inbox_mesh::Identity;
    use serde_json::{Value, json};

    use crate::connections::Places;
    use crate::mesh::reach::{Lab, Place as ReachPlace};

    pub(crate) async fn test_served(profile: &std::path::Path) -> Arc<Served> {
        let handle = tokio::runtime::Handle::current();
        let place = ReachPlace::Lab(Lab { machine: "lab".into(), name: "Lab".into(), ..Lab::default() });
        let mesh = crate::mesh::Core::open(profile, "lab", false, place, handle.clone()).await;
        let mut options = inbox_engine::Options::new(profile);
        options.fixture = true;
        options.demo = false;
        options.automatic_sync = false;
        options.prefetch = false;
        let hub = crate::hub::Hub::start(options, handle.clone()).expect("engine");
        let auth = Arc::new(crate::auth::Auth::open(profile).expect("auth"));
        let remote = crate::tunnel::Remote::new(handle, 1, profile.to_owned());
        let guard = Arc::new(crate::guard::Guard::new(auth.clone(), "secret".to_owned(), 1, remote.status()).expect("guard").with_mesh(mesh.clone()));
        let served = Arc::new(Served {
            hub,
            auth,
            pairing: crate::pairing::Pairing::new(),
            remote,
            guard,
            mesh,
            streams: Arc::default(),
            site: crate::web::Site::find(),
            push: crate::push::Push::open(profile, true, None),
            pictures: inbox_store::image_cache::ImageDiskCache::open(profile),
            images: None,
            port: 1,
            version: "lab".to_owned(),
            stop: tokio::sync::watch::channel(false).0,
        });
        for _ in 0..600 {
            if matches!(crate::agents::ask(&served, Command::Directory).await, Ok(Answer::Directory(_))) {
                return served;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("engine did not start");
    }

    async fn send_at_entrance(served: &Arc<Served>, places: &Arc<Places>, host: &str, method: Method, path: &str, bearer: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut app = listener(served.clone());
        let place = places.admit_from(Via::Mesh, IpAddr::V4(Ipv4Addr::LOCALHOST)).expect("admit");
        let mut builder = Request::builder().method(method).uri(path).header(header::HOST, host);
        if let Some(token) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = match body {
            Some(v) => {
                builder = builder.header(CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let mut req = builder.body(body).unwrap();
        req.extensions_mut().insert(place);
        req.extensions_mut().insert(Proved { key: None, from: IpAddr::V4(Ipv4Addr::LOCALHOST) });
        let resp = app.call(req).await.unwrap();
        let status = resp.status();
        let bytes = http::read(resp.into_body(), 64 * 1024, Duration::from_secs(5)).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    fn stop_word(key: &[u8; 32]) -> String {
        base64(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), b"aplos push stop 1\n").as_ref())
    }

    #[tokio::test]
    async fn push_stop_at_mac_entrance_needs_no_session_and_lone_mac_answers_404() {
        let dir = std::env::temp_dir().join(format!("aplos-routes-push-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let served = test_served(&dir).await;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 49888));
        let host = addr.to_string();
        served.mesh.bound.lock().unwrap().push(addr);
        let places = Arc::new(Places::new(64, served.guard.clone()));

        let key1 = [11u8; 32];
        let key2 = [22u8; 32];
        let word1 = stop_word(&key1);

        // A lone Mac that serves no phone answers 404.
        assert!(served.mesh.lone());
        let (st, _) = send_at_entrance(&served, &places, &host, Method::POST, "/api/push/stop", None, Some(json!({ "stop": word1 }))).await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Pair two phones so this Mac serves phones, and register both for Apple push.
        let mut tokens = Vec::new();
        for (idx, (name, key)) in [("iPhone 1", key1), ("iPhone 2", key2)].into_iter().enumerate() {
            let id_key = Identity::generate().unwrap().0;
            let device = inbox_mesh::device_id(&id_key.public());
            served.mesh.add_device(name, id_key.public()).unwrap();
            let until = served.mesh.vouches_until().unwrap();
            let session = served.auth.issue_for_key(&device, name, &id_key.public().text(), until).unwrap().unwrap();
            let reg = json!({
                "apple": {
                    "token": format!("{:02x}", idx + 1).repeat(32),
                    "topic": "me.kainoa.aplos.ios",
                    "sandbox": true,
                    "key": base64(&key),
                },
                "what": "needs_you",
            });
            let (st, _) = send_at_entrance(&served, &places, &host, Method::PUT, "/api/push", Some(&session.token), Some(reg)).await;
            assert_eq!(st, StatusCode::NO_CONTENT);
            tokens.push(session.token);
        }
        assert!(!served.mesh.lone());

        // Without a bearer token: other methods and other /api/ paths are still refused with 401.
        for (method, path) in [(Method::GET, "/api/push/stop"), (Method::GET, "/api/push"), (Method::PUT, "/api/push"), (Method::DELETE, "/api/push")] {
            let (st, _) = send_at_entrance(&served, &places, &host, method.clone(), path, None, None).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {path}");
        }

        // A wrong stop word does not stop either phone, and reveals nothing (204).
        let (st, _) = send_at_entrance(&served, &places, &host, Method::POST, "/api/push/stop", None, Some(json!({ "stop": stop_word(&[99u8; 32]) }))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (st, about1) = send_at_entrance(&served, &places, &host, Method::GET, "/api/push", Some(&tokens[0]), None).await;
        assert_eq!((st, about1["on"].as_bool(), about1["apple"]["on"].as_bool()), (StatusCode::OK, Some(true), Some(true)));

        // The first phone's stop word works without a bearer token and ends only its own notifications.
        let (st, _) = send_at_entrance(&served, &places, &host, Method::POST, "/api/push/stop", None, Some(json!({ "stop": word1 }))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (st1, about1) = send_at_entrance(&served, &places, &host, Method::GET, "/api/push", Some(&tokens[0]), None).await;
        assert_eq!((st1, about1["on"].as_bool(), about1["apple"]["on"].as_bool()), (StatusCode::OK, Some(false), Some(false)));
        let (st2, about2) = send_at_entrance(&served, &places, &host, Method::GET, "/api/push", Some(&tokens[1]), None).await;
        assert_eq!((st2, about2["on"].as_bool(), about2["apple"]["on"].as_bool()), (StatusCode::OK, Some(true), Some(true)));

        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn push_stop_refuses_origin_at_every_entrance() {
        let dir = std::env::temp_dir().join(format!("aplos-routes-push-stop-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let served = test_served(&dir).await;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 49889));
        let mesh_host = addr.to_string();
        served.mesh.bound.lock().unwrap().push(addr);
        let places = Arc::new(Places::new(64, served.guard.clone()));

        let key = [33u8; 32];
        let word = stop_word(&key);
        let id_key = Identity::generate().unwrap().0;
        let device = inbox_mesh::device_id(&id_key.public());
        served.mesh.add_device("iPhone", id_key.public()).unwrap();
        let until = served.mesh.vouches_until().unwrap();
        let session = served.auth.issue_for_key(&device, "iPhone", &id_key.public().text(), until).unwrap().unwrap();
        let reg = json!({
            "apple": { "token": "11".repeat(32), "topic": "me.kainoa.aplos.ios", "sandbox": true, "key": base64(&key) },
            "what": "needs_you",
        });
        let (st, _) = send_at_entrance(&served, &places, &mesh_host, Method::PUT, "/api/push", Some(&session.token), Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // 1. Mesh entrance with Origin: 403, phone stays registered.
        let mut mesh_app = listener(served.clone());
        let place = places.admit_from(Via::Mesh, IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/push/stop")
            .header(header::HOST, &mesh_host)
            .header(header::ORIGIN, "https://evil.example")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "stop": word }).to_string()))
            .unwrap();
        req.extensions_mut().insert(place);
        req.extensions_mut().insert(Proved { key: None, from: IpAddr::V4(Ipv4Addr::LOCALHOST) });
        assert_eq!(mesh_app.call(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert!(served.push.has_phone(&device));

        // 2. Main HTTP router (loopback) with Origin: 403, phone stays registered.
        let mut main_app = http::router(served.clone());
        let place = places.admit_from(Via::Loopback, IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/push/stop")
            .header(header::HOST, format!("127.0.0.1:{}", served.port))
            .header(header::ORIGIN, "https://evil.example")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "stop": word }).to_string()))
            .unwrap();
        req.extensions_mut().insert(place);
        assert_eq!(main_app.call(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert!(served.push.has_phone(&device));

        // 3. Allowed host (proxy) entrance with Origin: 403, phone stays registered.
        served.auth.set_allowed_hosts(&["mail.example".into()]).unwrap();
        let place = places.admit_from(Via::Loopback, IpAddr::V4(Ipv4Addr::LOCALHOST)).unwrap();
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/push/stop")
            .header(header::HOST, "mail.example")
            .header("x-forwarded-proto", "https")
            .header(header::ORIGIN, "https://mail.example")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "stop": word }).to_string()))
            .unwrap();
        req.extensions_mut().insert(place);
        assert_eq!(main_app.call(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert!(served.push.has_phone(&device));

        // Without Origin: 204 and phone is stopped.
        let (st, _) = send_at_entrance(&served, &places, &mesh_host, Method::POST, "/api/push/stop", None, Some(json!({ "stop": word }))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(!served.push.has_phone(&device));

        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn push_stop_slows_after_misses_without_slowing_a_right_word() {
        let dir = std::env::temp_dir().join(format!("aplos-routes-push-stop-slow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let served = test_served(&dir).await;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 49890));
        let host = addr.to_string();
        served.mesh.bound.lock().unwrap().push(addr);
        let places = Arc::new(Places::new(64, served.guard.clone()));

        let key = [44u8; 32];
        let right = stop_word(&key);
        let wrong = stop_word(&[99u8; 32]);
        let id_key = Identity::generate().unwrap().0;
        let device = inbox_mesh::device_id(&id_key.public());
        served.mesh.add_device("iPhone", id_key.public()).unwrap();
        let until = served.mesh.vouches_until().unwrap();
        let session = served.auth.issue_for_key(&device, "iPhone", &id_key.public().text(), until).unwrap().unwrap();
        let reg = json!({
            "apple": { "token": "22".repeat(32), "topic": "me.kainoa.aplos.ios", "sandbox": true, "key": base64(&key) },
            "what": "needs_you",
        });
        let (st, _) = send_at_entrance(&served, &places, &host, Method::PUT, "/api/push", Some(&session.token), Some(reg)).await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        // First 3 misses are free; 4th waits 250 ms, 5th waits 500 ms.
        for _ in 0..3 {
            let (st, _) = send_at_entrance(&served, &places, &host, Method::POST, "/api/push/stop", None, Some(json!({ "stop": wrong }))).await;
            assert_eq!(st, StatusCode::NO_CONTENT);
        }
        let miss_start = std::time::Instant::now();
        let (st, _) = send_at_entrance(&served, &places, &host, Method::POST, "/api/push/stop", None, Some(json!({ "stop": wrong }))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let miss_took = miss_start.elapsed();
        assert!(miss_took >= Duration::from_millis(200), "expected miss slow-down >= 200ms, got {miss_took:?}");

        // A right word right after misses is answered immediately without serving the failure wait.
        let hit_start = std::time::Instant::now();
        let (st, _) = send_at_entrance(&served, &places, &host, Method::POST, "/api/push/stop", None, Some(json!({ "stop": right }))).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let hit_took = hit_start.elapsed();
        assert!(hit_took < Duration::from_millis(200), "right word was slowed down: {hit_took:?}");
        assert!(!served.push.has_phone(&device));

        assert!(served.hub.stop(Duration::from_secs(10)).await);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
