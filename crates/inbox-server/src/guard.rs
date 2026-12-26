//! Who a request is from, and whether it may be answered: the line every byte of mail is behind.

use std::io;
use std::sync::Arc;

use axum::http::{HeaderMap, Method, Uri, header};
use inbox_mesh::{PublicKey, ServerId};
use ring::hmac;
use ring::rand::SystemRandom;
use tokio::sync::{Semaphore, watch};

use crate::auth::{self, Auth, Basis, SessionKind};
use crate::mesh;
use crate::tunnel;

/// The longest Authorization or Cookie header the guard reads. Nothing this service issues comes
/// near it; refusing more keeps what is parsed and compared bounded.
const HEADER_MAX: usize = 8 * 1024;

/// Wrong passwords kept waiting for their answer at once. One more is answered no at once, so a
/// flood holds no more than these.
const WAITING: usize = 32;

/// Who a request is from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Principal {
    /// A program on this computer holding the registration secret.
    Local,
    /// The service's own password, sent as Basic.
    Password,
    /// A signed-in device's session.
    Device(String),
    /// Another of the person's servers, by the key its connection proved. Only the mesh's own routes
    /// ever have one (peer): no credential a request carries makes it.
    Peer(String),
}

impl Principal {
    /// Whether the request is from this computer's own program: the only kind that may name a
    /// path here, change remote access or stop the service.
    pub fn is_local(&self) -> bool {
        matches!(self, Principal::Local)
    }
}

/// What let a request in, to be asked again while what it began goes on: who it was from, under
/// which password, and the name it came for.
#[derive(Clone, Debug)]
pub struct Standing {
    principal: Principal,
    generation: u64,
    host: Host,
}

impl Standing {
    /// Who it is.
    pub fn principal(&self) -> &Principal {
        &self.principal
    }
}

/// Why a request is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No credential, or one that does not hold.
    Unauthorized,
    /// A browser's request whose Origin is not the page this service served.
    Origin,
}

/// Why a request is refused, as the guard tells it apart: a wrong password serves a wait.
enum Wrong {
    Credential,
    Password,
    Origin,
}

impl Wrong {
    fn refused(self) -> Refused {
        match self {
            Wrong::Credential | Wrong::Password => Refused::Unauthorized,
            Wrong::Origin => Refused::Origin,
        }
    }
}

/// The listener a request arrived on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// The service's own: programs and browsers on this computer, and a proxy's.
    Loopback,
    /// The one only the tunnel's route leads to. A visitor there names whatever host it likes, so
    /// what arrived on it is never this computer's, whatever it says.
    Tunnel,
    /// The one the person's other servers and devices with a key reach, over the tailnet or a local
    /// network. Never this computer's either, and never a page's.
    Mesh,
}

/// A name this service answers to, with the authority that named it: lowercased, and the port
/// only when the request wrote one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    /// The service's own loopback address, at its port.
    Loopback(String),
    /// The OpenTunnel route, which serves https.
    Tunnel(String),
    /// A name the profile allows, for a proxy in front of the service.
    Allowed(String),
    /// An address the mesh's listener is at, with its port.
    Mesh(String),
}

impl Host {
    /// The authority as the request wrote it, lowercased: what its Origin has to name.
    fn authority(&self) -> &str {
        match self {
            Host::Loopback(authority) | Host::Tunnel(authority) | Host::Allowed(authority) | Host::Mesh(authority) => authority,
        }
    }

    /// The session cookie's name here. It carries the port the request came to, because cookies
    /// ignore ports and another service on this computer has its own.
    pub fn cookie_name(&self, secure: bool) -> String {
        auth::cookie_name(self.port(), secure)
    }

    /// The kind of session a browser's cookie here is.
    pub fn cookie_kind(&self) -> SessionKind {
        match self {
            Host::Loopback(_) => SessionKind::LoopbackCookie,
            Host::Tunnel(_) | Host::Allowed(_) | Host::Mesh(_) => SessionKind::RemoteCookie,
        }
    }

    /// The port the request reached the service on: the one its authority wrote, or 443 for a
    /// name that wrote none, which is where the tunnel and a proxy answer.
    fn port(&self) -> u16 {
        let Some((_, port)) = self.authority().rsplit_once(':') else { return 443 };
        port.parse().unwrap_or(443)
    }
}

/// The guard for a service: the names it answers to, and who may be answered.
pub struct Guard {
    auth: Arc<Auth>,
    /// The registration secret a program on this computer sends instead of signing in.
    secret: String,
    /// The port the service listens on, which a loopback request must name.
    port: u16,
    /// What remote access is doing: when it is on, its host is the one the tunnel answers under.
    tunnel: watch::Receiver<tunnel::Status>,
    /// Places for wrong passwords waiting for their answer.
    waiting: Semaphore,
    /// The key the registration secret is compared under: both sides are HMACs, the same length
    /// whatever was sent, and the key is random per process.
    secret_key: hmac::Key,
    /// Who the other servers are, and where this one listens for them; None: no listener of theirs.
    mesh: Option<Arc<mesh::Core>>,
}

impl Guard {
    /// The guard for a service on `port`: the profile's auth, the registration secret from its
    /// registration file, and its remote access status.
    pub fn new(auth: Arc<Auth>, secret: String, port: u16, tunnel: watch::Receiver<tunnel::Status>) -> io::Result<Guard> {
        let rng = SystemRandom::new();
        let secret_key = hmac::Key::generate(hmac::HMAC_SHA256, &rng).map_err(|_| io::Error::other("no random source"))?;
        Ok(Guard { auth, secret, port, tunnel, waiting: Semaphore::new(WAITING), secret_key, mesh: None })
    }

    /// The same, for a service that the person's other servers may reach.
    pub fn with_mesh(self, mesh: Arc<mesh::Core>) -> Guard {
        Guard { mesh: Some(mesh), ..self }
    }

    /// The server with this key, while it is one of the person's.
    pub fn peer(&self, key: &PublicKey) -> Option<ServerId> {
        self.mesh.as_ref()?.member(key)
    }

    /// The name the request came for, when this service answers to it: exactly one Host header
    /// naming loopback at this port or a host the profile allows, or on the tunnel's listener the
    /// tunnel's current host and nothing else.
    /// None for anything else, which the router answers 421: a name this service does not serve
    /// must not reach the mail, whatever DNS says (rebinding).
    ///
    /// An absolute-form target names its own authority, which has to agree with the Host header;
    /// one that differs was rewritten on the way and is refused.
    pub fn host(&self, via: Via, headers: &HeaderMap, uri: &Uri) -> Option<Host> {
        let mut values = headers.get_all(header::HOST).iter();
        let value = values.next()?;
        // Two Host headers are a request whose host two readers could disagree on.
        if values.next().is_some() {
            return None;
        }
        let authority = Authority::parse(value.to_str().ok()?)?;
        if let Some(target) = uri.authority() {
            let target = Authority::parse(target.as_str())?;
            if target != authority {
                return None;
            }
        }
        let name = authority.name.as_str();
        if via == Via::Mesh {
            let here = self.mesh.as_ref().is_some_and(|mesh| mesh.listens_at(name, authority.port));
            return here.then(|| Host::Mesh(authority.text()));
        }
        if via == Via::Tunnel {
            let status = self.tunnel.borrow();
            return match &*status {
                tunnel::Status::On { host } if name.eq_ignore_ascii_case(host) && matches!(authority.port, None | Some(443)) => Some(Host::Tunnel(authority.text())),
                _ => None,
            };
        }
        if name == "127.0.0.1" {
            // The service's own address, the only one it listens on: not "localhost" or [::1],
            // which another program on this computer may hold. The same name on another port is
            // another service, or plain http on 80.
            if authority.port != Some(self.port) {
                return None;
            }
            // A proxy on this computer that rewrites Host to the address it asks (OpenCan does)
            // names the host it was asked for beside it. It answers only as that host, and only
            // when it's an allowed one: a page can't set this header on a request it makes here
            // without asking first, and a program here that sets it gets no more than it had.
            let mut named = headers.get_all("x-forwarded-host").iter();
            let Some(value) = named.next() else { return Some(Host::Loopback(authority.text())) };
            if named.next().is_some() {
                return None;
            }
            let asked = Authority::parse(value.to_str().ok()?)?;
            return self.auth.allows_host(&asked.name).then(|| Host::Allowed(asked.text()));
        }
        self.auth.allows_host(name).then(|| Host::Allowed(authority.text()))
    }

    /// Whether the request reached the service over TLS: a tunnel always, a loopback connection
    /// never, and a proxied name only when exactly one X-Forwarded-Proto says https, so a chain
    /// that disagrees or says nothing is not taken as secure.
    pub fn secure(&self, host: &Host, headers: &HeaderMap) -> bool {
        match host {
            Host::Tunnel(_) | Host::Mesh(_) => true,
            Host::Loopback(_) => false,
            Host::Allowed(_) => {
                let mut values = headers.get_all("x-forwarded-proto").iter();
                values.next().is_some_and(|value| value.as_bytes() == b"https") && values.next().is_none()
            }
        }
    }

    pub(crate) fn credential_transport(&self, host: &Host, headers: &HeaderMap) -> bool {
        match host {
            Host::Loopback(_) => !forwarded(headers) && !headers.contains_key("x-forwarded-proto"),
            _ => self.secure(host, headers),
        }
    }

    /// Whether the request's Origin is its own: exactly one, naming the scheme and authority it
    /// arrived at. Missing is not ok. A browser sends it with anything that changes state, so an
    /// Origin naming another site is that site's page using this visitor's cookies.
    pub fn origin_ok(&self, headers: &HeaderMap, host: &Host, secure: bool) -> bool {
        let mut values = headers.get_all(header::ORIGIN).iter();
        let Some(origin) = values.next() else { return false };
        if values.next().is_some() {
            return false;
        }
        let Ok(origin) = origin.to_str() else { return false };
        let scheme = if secure { "https" } else { "http" };
        origin.eq_ignore_ascii_case(&format!("{scheme}://{}", host.authority()))
    }

    /// Whether the service still answers to a name a request came for. One through the tunnel goes
    /// on while remote access is on under that name or finding its way back to it.
    fn answers(&self, host: &Host) -> bool {
        match host {
            Host::Loopback(_) => true,
            Host::Tunnel(authority) => {
                let name = authority.split(':').next().unwrap_or(authority);
                match &*self.tunnel.borrow() {
                    tunnel::Status::On { host } => name.eq_ignore_ascii_case(host),
                    tunnel::Status::SettingUp { .. } | tunnel::Status::Connecting { .. } => self.auth.remote(),
                    tunnel::Status::Off | tunnel::Status::Failed { .. } => false,
                }
            }
            Host::Allowed(authority) => self.auth.allows_host(authority.split(':').next().unwrap_or(authority)),
            Host::Mesh(authority) => {
                let at = Authority::parse(authority);
                at.is_some_and(|at| self.mesh.as_ref().is_some_and(|mesh| mesh.listens_at(&at.name, at.port)))
            }
        }
    }

    /// What lets in a request from this principal at this name. `generation` is the password's as it
    /// was before the principal was told (Auth::generation): one changed meanwhile lets nothing in.
    pub fn standing(&self, principal: Principal, generation: u64, host: Host) -> Standing {
        Standing { principal, generation, host }
    }

    /// Whether what let a request in still would: the device is signed in, the password the same,
    /// the name one the service answers to. Cheap, and nothing is written.
    pub fn stands(&self, standing: &Standing) -> bool {
        let holds = match &standing.principal {
            Principal::Local => true,
            Principal::Password => self.auth.stands(standing.generation, None),
            Principal::Device(id) => self.auth.stands(standing.generation, Some(id)),
            Principal::Peer(id) => self.mesh.as_ref().is_some_and(|mesh| mesh.is_member(id)),
        };
        holds && self.answers(&standing.host)
    }

    /// Who the request is from, or why it is refused. The Authorization header, when there is
    /// one, is the whole credential: a token that fails never falls through to the cookie.
    /// Otherwise the session cookie, which names the device its token was issued to.
    ///
    /// A request from a page that would change something, or open a socket, must also carry its
    /// own Origin. A script's Authorization header is not attached by a browser, so one sent with
    /// no cookie beside it has no page behind it and needs no Origin.
    pub async fn principal(&self, method: &Method, headers: &HeaderMap, host: &Host, websocket: bool) -> Result<Principal, Refused> {
        let who = self.who(method, headers, host, websocket);
        if matches!(who, Err(Wrong::Password)) {
            self.serve_wait().await;
        }
        who.map_err(Wrong::refused)
    }

    /// Whether an open stream or socket's request would still be answered: a device signed out, a
    /// password changed or a host taken away since ends it. Waits for nothing.
    pub fn still(&self, method: &Method, headers: &HeaderMap, host: &Host, websocket: bool) -> bool {
        self.answers(host) && self.who(method, headers, host, websocket).is_ok()
    }

    fn who(&self, method: &Method, headers: &HeaderMap, host: &Host, websocket: bool) -> Result<Principal, Wrong> {
        if oversized(headers) {
            return Err(Wrong::Credential);
        }
        let secure = self.secure(host, headers);
        let (principal, by_header) = if headers.contains_key(header::AUTHORIZATION) {
            (self.authorization(headers, host)?, true)
        } else {
            (self.session(headers, host, secure)?, false)
        };
        let by_page = !by_header || headers.contains_key(header::COOKIE);
        if by_page && (websocket || !reads(method)) && !self.origin_ok(headers, host, secure) {
            return Err(Wrong::Origin);
        }
        Ok(principal)
    }

    /// Whether user and pass are the service's own, and what a session made from them rests on. A
    /// right one is answered at once, whoever else is guessing: nobody can keep the owner out. A
    /// wrong one waits for its answer, and past the places for waiting is answered at once. The
    /// password is 192 random bits, so the wait only keeps a flood of guesses cheap.
    pub async fn password(&self, user: &str, pass: &str) -> Option<Basis> {
        if let Some(basis) = self.auth.check_password(user, pass) {
            return Some(basis);
        }
        self.serve_wait().await;
        None
    }

    /// A wrong password's wait, when there is a place for it.
    pub(crate) async fn serve_wait(&self) {
        let delay = self.auth.note_failure();
        if !delay.is_zero()
            && let Ok(_place) = self.waiting.try_acquire()
        {
            tokio::time::sleep(delay).await;
        }
    }

    /// The principal an Authorization header names. Two headers, or one that does not parse, are
    /// refused: there has to be one credential, and it has to be this service's.
    fn authorization(&self, headers: &HeaderMap, host: &Host) -> Result<Principal, Wrong> {
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        let Some(value) = values.next() else { return Err(Wrong::Credential) };
        if values.next().is_some() {
            return Err(Wrong::Credential);
        }
        let Ok(value) = value.to_str() else { return Err(Wrong::Credential) };
        match auth::parse_authorization(value) {
            Some(auth::Credential::Bearer(token)) if self.is_secret(&token) => {
                // The secret belongs to a program beside the service. A forwarded request is not
                // one: the tunnel's arrive on a listener of their own, which is never loopback's
                // whatever Host they name, and a proxy's say so or name its host.
                if matches!(host, Host::Loopback(_)) && !forwarded(headers) {
                    Ok(Principal::Local)
                } else {
                    Err(Wrong::Credential)
                }
            }
            Some(auth::Credential::Bearer(token)) => match self.auth.verify(&token, SessionKind::Token) {
                // One that signed in as a program of this computer is one: from elsewhere it isn't known.
                Some(device) if !matches!(host, Host::Loopback(_)) && self.auth.is_here(&device) => Err(Wrong::Credential),
                Some(device) => Ok(Principal::Device(device)),
                None => Err(Wrong::Credential),
            },
            // A device's token alone comes to the mesh's listener.
            Some(auth::Credential::Basic { .. }) if matches!(host, Host::Mesh(_)) => Err(Wrong::Credential),
            Some(auth::Credential::Basic { user, pass }) => {
                if self.auth.check_password(&user, &pass).is_some() {
                    Ok(Principal::Password)
                } else {
                    Err(Wrong::Password)
                }
            }
            None => Err(Wrong::Credential),
        }
    }

    /// The principal a session cookie names, when that session was made the way it comes: on
    /// loopback for loopback, elsewhere for elsewhere.
    fn session(&self, headers: &HeaderMap, host: &Host, secure: bool) -> Result<Principal, Wrong> {
        if matches!(host, Host::Mesh(_)) {
            return Err(Wrong::Credential);
        }
        let Some(token) = cookie(headers, &host.cookie_name(secure)) else {
            return Err(Wrong::Credential);
        };
        match self.auth.verify(token, host.cookie_kind()) {
            Some(device) => Ok(Principal::Device(device)),
            None => Err(Wrong::Credential),
        }
    }

    /// Whether `presented` is the registration secret, compared as HMACs under this process's
    /// key: both sides are the same length whatever was sent, and the comparison takes the same
    /// time whether or not they agree.
    fn is_secret(&self, presented: &str) -> bool {
        let expected = hmac::sign(&self.secret_key, self.secret.as_bytes());
        hmac::verify(&self.secret_key, presented.as_bytes(), expected.as_ref()).is_ok()
    }
}

/// Whether Accept asks for a page: the sign-in and pairing pages answer a browser, JSON a script.
pub fn wants_html(headers: &HeaderMap) -> bool {
    headers.get_all(header::ACCEPT).iter().filter_map(|value| value.to_str().ok()).any(|accept| accept.contains("text/html"))
}

/// Whether a method only reads: one from another site's page changes nothing, so it needs no
/// Origin.
fn reads(method: &Method) -> bool {
    *method == Method::GET || *method == Method::HEAD
}

/// Whether the request says it came through a proxy or the tunnel. Any such header means the
/// connection is not the caller's own.
fn forwarded(headers: &HeaderMap) -> bool {
    ["x-forwarded-for", "x-forwarded-host", "forwarded", "via"].iter().any(|name| headers.contains_key(*name))
}

/// Whether an Authorization or Cookie header is longer than the guard reads.
fn oversized(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::AUTHORIZATION)
        .iter()
        .chain(headers.get_all(header::COOKIE).iter())
        .any(|value| value.as_bytes().len() > HEADER_MAX)
}

/// The session token a request's cookies hold for `name`, when exactly one cookie of that name is
/// set. Two are refused rather than picked between, so a parser in front of this one cannot be
/// given a different token to find than the one checked here.
fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut token = None;
    for header in headers.get_all(header::COOKIE) {
        let header = header.to_str().ok()?;
        for pair in header.split(';') {
            let Some(value) = auth::session_cookie(pair, name) else { continue };
            if token.replace(value).is_some() {
                return None;
            }
        }
    }
    token
}

/// A Host header's authority, split into what the checks compare: a name and an optional port.
#[derive(Debug, PartialEq, Eq)]
struct Authority {
    /// Lowercase.
    name: String,
    port: Option<u16>,
}

impl Authority {
    /// The authority `text` names, when it is one: a host name or an IPv4 address, and an optional
    /// port. Userinfo, a path, whitespace, a trailing dot, an IPv6 address (this service answers to
    /// none) and anything else a browser would not send are None.
    fn parse(text: &str) -> Option<Authority> {
        if text.is_empty() || !text.bytes().all(|b| (b'!'..=b'~').contains(&b)) {
            return None;
        }
        let (name, port) = match text.split_once(':') {
            Some((name, port)) if !port.contains(':') => (name, Some(port)),
            Some(_) => return None,
            None => (text, None),
        };
        if name.is_empty() || name.ends_with('.') {
            return None;
        }
        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
            return None;
        }
        let port = match port {
            Some(port) => {
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                Some(port.parse().ok()?)
            }
            None => None,
        };
        Some(Authority { name: name.to_ascii_lowercase(), port })
    }

    /// The authority in the form an Origin names it: lowercase, the port only when one was
    /// written.
    fn text(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.name),
            None => self.name.clone(),
        }
    }
}
