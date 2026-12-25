//! Origin-pinned, GET-only mail transport with a per-account weighted limiter and refresh singleflight.
use crate::{Error, Result, oauth};
use reqwest::{Client, Response, StatusCode};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::sync::{
    Mutex as Lock,
    atomic::{AtomicU8, Ordering},
};
pub use inbox_api::provider::{ProbeLimit, ProbeReport};
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::{Mutex, Semaphore, watch};
use zeroize::Zeroizing;
tokio::task_local! {pub static INVENTORY_READ: Arc<dyn inbox_source::download::Download>;}
tokio::task_local! {pub static HISTORY: Arc<inbox_source::download::Progress>;}
pub const QUOTA_WINDOW: Duration = Duration::from_millis(1020);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Priority {
    Interactive,
    Fresh,
    Prefetch,
    Backfill,
}
#[derive(Clone)]
pub struct Lane(Arc<AtomicU8>);
tokio::task_local! {static LANE:Lane;}
impl Lane {
    pub fn new(p: Priority) -> Self {
        Self(Arc::new(AtomicU8::new(p as u8)))
    }
    pub(crate) fn background() -> bool {
        LANE.try_with(|l| l.rank() != Priority::Interactive as u8)
            .unwrap_or(false)
    }
    fn rank(&self) -> u8 {
        self.0.load(Ordering::Acquire)
    }
    pub async fn run<T>(&self, f: impl std::future::Future<Output = T>) -> T {
        LANE.scope(self.clone(), f).await
    }
}
tokio::task_local! {static DEMAND_READ:bool;}
pub(crate) async fn demand_read<T>(demand: bool, f: impl std::future::Future<Output = T>) -> T {
    DEMAND_READ.scope(demand, f).await
}
tokio::task_local! {static ASIDE: ();}
/// Small reads beside the mail (a label's count, 1 unit): they wait for quota like any other, but
/// take none of the places for requests under way, which mail reads need. The caller limits how
/// many run at once, and asks again itself: a refusal or a lost connection comes back at once.
pub(crate) async fn aside<T>(f: impl std::future::Future<Output = T>) -> T {
    ASIDE.scope((), f).await
}
struct Queue {
    tickets: BTreeMap<u64, (Lane, u32, Instant)>,
    serial: u64,
    active: usize,
    interactive_run: u8,
}
struct Ticket<'a> {
    api: &'a Api,
    id: u64,
    admitted: bool,
    aside: bool,
}
impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        let mut q = self.api.queue.lock().unwrap_or_else(|p| p.into_inner());
        if self.admitted {
            q.active -= usize::from(!self.aside);
        } else {
            q.tickets.remove(&self.id);
        }
        drop(q);
        self.api.wake();
    }
}
struct Budget {
    used: std::collections::VecDeque<(Instant, u32)>,
    ceiling: u32,
    recovery: Instant,
    // Even including a demand-read loan: 420 burst units + 60*93 = 6,000 per minute.
    full_at: Instant,
    blocked: Instant,
}
fn refill(units: u32) -> Duration {
    Duration::from_nanos((u64::from(units) * 1_000_000_000).div_ceil(inbox_source::download::GMAIL_UNIT_REFILL))
}
pub const CREDIT_CAPACITY: u32 = 300;
/// Units of the minute's credit background work never takes, so an open (60), Check now (2)
/// and new mail (20 a message) always find some at once, however large the backlog.
pub const RESERVE: u32 = 100;
/// How far past the minute's credit a read the person is waiting for may go (round 10): one
/// conversation's bodies (threads.get, 120). Everything else then waits until the credit is
/// back under its own limit, so the loan is repaid at once; a rolling minute holds at most this
/// much more than the credit allows. Measured: during a 20,000-message catch-up (new mail is
/// first-class too and may fill the credit), the reader's thread call waited 367 ms for it.
const BORROW: u32 = 120;
/// How far first-class work may go past the per-second ceiling in a burst (the minute's credit
/// still bounds it).
const BURST: u32 = 100;
impl Budget {
    fn new() -> Self {
        Self {
            used: Default::default(),
            ceiling: 100,
            recovery: Instant::now(),
            full_at: Instant::now(),
            blocked: Instant::now(),
        }
    }
    fn admit(&mut self, cost: u32, low: bool, interactive: bool) -> Result<Option<Instant>> {
        let now = Instant::now();
        let window = QUOTA_WINDOW; // guard dispatch jitter at the rolling-second boundary
        if self.blocked > now {
            let _observed = HISTORY.try_with(|p| p.slowdown(self.blocked));
            let left = self.blocked - now;
            if left > Duration::from_secs(30) {
                return Err(Error::RetryAfter(left.as_secs() + 1));
            }
            return Ok(Some(self.blocked));
        }
        if self.ceiling < 100 && now >= self.recovery {
            self.ceiling = (self.ceiling + 10).min(100);
            self.recovery = now + window;
        }
        while self.used.front().is_some_and(|(t, _)| *t + window <= now) {
            self.used.pop_front();
        }
        // Background keeps to the per-second ceiling; first-class work may burst past it.
        let max = (if low || self.ceiling < 100 { self.ceiling } else { self.ceiling + BURST }).max(cost);
        let sum: u32 = self.used.iter().map(|(_, n)| n).sum();
        // The minute's credit (300 units, refilled at 93 a second): background may not take
        // the last RESERVE units of it.
        let demand = DEMAND_READ.try_with(|v| *v).unwrap_or(false);
        let capacity = refill(if low {
            CREDIT_CAPACITY - RESERVE
        } else if interactive && demand && self.ceiling == 100 {
            CREDIT_CAPACITY + BORROW
        } else {
            CREDIT_CAPACITY
        });
        let full_after_charge = self.full_at.max(now) + refill(cost);
        if full_after_charge > now + capacity {
            return Ok(Some(full_after_charge - capacity));
        }
        let foreground =
            !low && self.ceiling == 100 && DEMAND_READ.try_with(|v| *v).unwrap_or(false);
        if sum + cost <= max || foreground {
            self.full_at = full_after_charge;
            self.used.push_back((now, cost));
            return Ok(None);
        }
        let mut left = sum;
        for (t, n) in &self.used {
            left -= n;
            if left + cost <= max {
                return Ok(Some(*t + window));
            }
        }
        Err(Error::Limit)
    }
    /// A small freshness check may use otherwise idle credit, even ahead of an aged
    /// interactive waiter, only if that waiter's earliest feasible dispatch is unchanged.
    fn spare_before(&self, now: Instant, waiting: u32, offer: u32) -> bool {
        if now < self.blocked {
            return false;
        }
        let limit = self.ceiling.max(waiting);
        let mut left: u32 = self
            .used
            .iter()
            .filter(|(at, _)| *at + QUOTA_WINDOW > now)
            .map(|(_, n)| *n)
            .sum();
        if left + waiting <= limit || left + offer > self.ceiling {
            return false;
        }
        for (at, n) in &self.used {
            let expires = *at + QUOTA_WINDOW;
            if expires <= now {
                continue;
            }
            left -= n;
            if left + waiting <= limit {
                return left
                    + waiting
                    + if expires < now + QUOTA_WINDOW {
                        offer
                    } else {
                        0
                    }
                    <= limit;
            }
        }
        false
    }
    fn throttle(&mut self, until: Instant) {
        if Instant::now() >= self.blocked {
            self.ceiling = (self.ceiling / 2).max(40);
        }
        self.blocked = self.blocked.max(until);
        self.recovery = self.blocked + Duration::from_secs(1);
    }
}

pub fn client(ep: &oauth::Endpoints, cfg: &oauth::ClientConfig) -> Result<Client> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| Error::Tls)?;
    let mut tls = if ep.fixture_tls() {
        // Trust this stand-in's generated root only; never modify the host trust store.
        // (A client kept in the credential store has no file beside it: loopback http only.)
        let oauth::ClientConfig::File(cfg) = cfg else { return Err(Error::Tls) };
        let cert = std::fs::read(cfg.with_extension("ca.der")).map_err(|_| Error::Tls)?;
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.into()).map_err(|_| Error::Tls)?;
        builder.with_root_certificates(roots)
    } else {
        builder.with_platform_verifier().map_err(|_| Error::Tls)?
    }
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Client::builder()
        .use_preconfigured_tls(tls)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .retry(reqwest::retry::never())
        .resolve("localhost", std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| Error::Protocol)
}
/// RFC 8058 one-click unsubscribe (round 10: by the rule every request a message can start goes
/// by, inbox_domain::public_target, the HTML reader's own): POST "List-Unsubscribe=One-Click" to
/// an https target on the standard port, no user name or password, a public host whose name
/// resolves to public addresses only (checked before, and again by the client's resolver), no
/// redirect followed, no cookies, no proxy, no referer, the platform's trust store, 12 s to
/// connect and 30 s in all; the answer's body isn't read. `test` (a test profile, and only in
/// a debug build): a loopback target, http or https, for the look-alike. Answers the HTTP status.
/// Refused targets: Provider Permission "unsubscribeTarget", before anything is sent.
pub async fn one_click_post(url: &str, test: bool) -> Result<u16> {
    use rustls_platform_verifier::BuilderVerifierExt;
    let test = one_click_gate(url, test).await?;
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| Error::Protocol)?;
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Tls)?
        .with_platform_verifier()
        .map_err(|_| Error::Tls)?
        .with_no_client_auth();
    let builder = Client::builder();
    let builder = if test { builder } else { builder.dns_resolver(Arc::new(PublicOnly)).https_only(true) };
    let client = builder
        .use_preconfigured_tls(tls)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .referer(false)
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| Error::Protocol)?;
    let r = client
        .post(parsed)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body("List-Unsubscribe=One-Click")
        .send()
        .await
        .map_err(transport)?;
    Ok(r.status().as_u16())
}
/// Whether a one-click target may be posted to (one_click_post's rule, nothing sent): Ok(true)
/// for a test profile's loopback target in a debug build, Ok(false) for a public https target
/// whose name resolves to public addresses only; else Permission "unsubscribeTarget".
pub async fn one_click_gate(url: &str, test: bool) -> Result<bool> {
    let refused = || Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::Permission, "unsubscribeTarget"));
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| refused())?;
    let host = parsed.host_str().unwrap_or("").trim_matches(['[', ']']).to_owned();
    let loopback = host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if test && cfg!(debug_assertions) && loopback && parsed.username().is_empty() && parsed.password().is_none() {
        return Ok(true);
    }
    if !inbox_domain::public_target(url) {
        return Err(refused());
    }
    // Every address the name has must be public (a name can point anywhere).
    let found = tokio::task::spawn_blocking(move || std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 443)).map(|a| a.collect::<Vec<_>>()))
        .await
        .map_err(|_| Error::Offline)?
        .map_err(|_| Error::NotSent)?;
    if found.is_empty() || found.iter().any(|a| inbox_domain::refused_address(a.ip())) {
        return Err(refused());
    }
    Ok(false)
}
/// Resolves names for requests a message starts, refusing any that resolve to the person's own
/// network (inbox_domain::refused_address), as the reader's picture downloads do.
pub(crate) struct PublicOnly;
impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found = tokio::task::spawn_blocking(move || std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 443)).map(|a| a.collect::<Vec<_>>()))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)??;
            if found.is_empty() || found.iter().any(|a| inbox_domain::refused_address(a.ip())) {
                return Err("refused: the name resolves to a private or local address".into());
            }
            let addrs: reqwest::dns::Addrs = Box::new(found.into_iter());
            Ok(addrs)
        })
    }
}
/// A messages.send refusal (a 4xx that isn't the rate limit), by what Gmail says.
fn send_failure(status: u16, json: &serde_json::Value) -> Error {
    use inbox_source::SendFailure as F;
    let text = json["error"]["message"].as_str().unwrap_or("");
    let lower = text.to_ascii_lowercase();
    let failure = match status {
        408 => return Error::Uncertain,
        401 => F::SignInNeeded,
        413 => F::MessageTooLarge,
        // Round 12: every way Google words a size refusal, before any address rule (a size
        // refusal read as a recipient one blamed the addresses).
        400 if lower.contains("too large") || lower.contains("too big") || lower.contains("size limit") || lower.contains("payload") || (lower.contains("exceed") && (lower.contains("size") || lower.contains("limit") || lower.contains("bytes"))) => F::MessageTooLarge,
        400 | 403 if lower.contains("sender") || lower.contains("from address") || lower.contains("send-as") => F::SenderNotAllowed,
        400 if lower.contains("recipient") || lower.contains("to header") => F::RecipientRefused,
        _ => F::server(Some(status), text),
    };
    Error::SendRejected(failure)
}
/// Above this a message goes by resumable upload; at or below it, as JSON (raw) as before.
pub const SIMPLE_SEND: usize = 4 * 1024 * 1024;
/// Resumable chunk: a multiple of 256 KiB, small enough to finish in the request timeout on a
/// slow link.
const CHUNK: usize = 4 * 1024 * 1024;
pub(crate) fn transport(e: reqwest::Error) -> Error {
    use std::error::Error as _;
    let mut cause = e.source();
    while let Some(c) = cause {
        if c.downcast_ref::<rustls::Error>().is_some() {
            return Error::Tls;
        }
        cause = c.source();
    }
    // Refused, the name not found, no route, no connection in time: the request never left.
    if e.is_connect() {
        return Error::NotSent;
    }
    Error::Offline
}
pub async fn bytes(mut r: Response, limit: usize) -> Result<Vec<u8>> {
    if r.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Error::Limit);
    }
    let mut out = Vec::new();
    while let Some(b) = r.chunk().await.map_err(|_| Error::Offline)? {
        if b.len() > limit - out.len() {
            return Err(Error::Limit);
        }
        out.extend_from_slice(&b);
    }
    Ok(out)
}
pub trait Vault: Send + Sync {
    fn load(&self) -> Result<Zeroizing<String>>;
    fn replace(&self, token: &str) -> Result<()>;
}
/// What a sent copy is looked for by: its Date (a Unix time), when it came there (ms), its subject and
/// whom it is to, sorted.
#[derive(Clone)]
pub(crate) struct SentMail {
    pub date: Option<i64>,
    pub at_ms: i64,
    pub subject: String,
    pub to: Vec<String>,
}
pub struct Api {
    pub diagnostics: bool,
    modify_grant: bool,
    writes_enabled: std::sync::atomic::AtomicBool,
    closed: std::sync::atomic::AtomicBool,
    client: Client,
    ep: oauth::Endpoints,
    access: Mutex<Option<oauth::Access>>,
    refresh: Option<(oauth::ClientConfig, Arc<dyn Vault>)>,
    budget: Lock<Budget>,
    queue: Lock<Queue>,
    signal: watch::Sender<u64>,
    pub(crate) bodies: Semaphore,
    pub(crate) identity: Mutex<Option<String>>,
    /// The profile and label list as last read (Gmail::discover), for 10 minutes: a quiet
    /// check is one history.list, not three calls.
    pub(crate) catalog: std::sync::Mutex<Option<(Instant, serde_json::Value, serde_json::Value)>>,
    /// Round 12: when the provider's counts were last read (every label once, then the Inbox at
    /// most once a minute, while a pass runs).
    pub(crate) counted: std::sync::Mutex<Option<Instant>>,
    /// When Google last answered anything here, whatever it said.
    answered: std::sync::Mutex<Option<Instant>>,
    /// The first count of every label, as far as it got (held while it goes on).
    pub(crate) counting: Mutex<crate::counts::Counting>,
    /// Messages in Sent, once read: what is kept of them never changes, and a look for a sent copy
    /// would read a hundred of them each time (Gmail::sent_mail).
    pub(crate) sent_mails: std::sync::Mutex<std::collections::HashMap<String, SentMail>>,
    /// Round 12: why the last refresh was refused ("grantEnded", "clientInvalid"…), if it was.
    refusal: std::sync::Mutex<Option<&'static str>>,
    /// Test only: divide every request's quota cost by this, so a backfill of tens of
    /// thousands of messages on a loopback stand-in runs in minutes. 1 everywhere else.
    cost_divisor: u32,
}
async fn slot(next: &Mutex<Instant>, cost: u32, rate: u32) {
    let at = {
        let mut n = next.lock().await;
        let at = Instant::now().max(*n);
        *n = at + Duration::from_micros(u64::from(cost) * 1_000_000 / u64::from(rate));
        at
    };
    let progress = HISTORY.try_with(Clone::clone).ok();
    let _wait = progress.as_ref().map(|p| p.waiting(inbox_source::download::Wait::Budget));
    tokio::time::sleep_until(at.into()).await;
}
static PROJECT: OnceLock<Mutex<Instant>> = OnceLock::new();
impl Api {
    pub fn new(
        base: Option<&str>,
        cfg: &oauth::ClientConfig,
        access: Option<oauth::Access>,
        vault: Option<Arc<dyn Vault>>,
    ) -> Result<Self> {
        let ep = oauth::Endpoints::new(base)?;
        // INBOX_TEST_QUOTA_SCALE applies only to a loopback API origin (a marked fixture).
        let cost_divisor = base
            .and_then(|b| url::Url::parse(b).ok())
            .filter(|u| match u.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                Some(url::Host::Domain(d)) => d == "localhost",
                None => false,
            })
            .and_then(|_| inbox_source::lab_var!("INBOX_TEST_QUOTA_SCALE").ok())
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| (1..=1000).contains(v))
            .unwrap_or(1);
        Ok(Self {
            cost_divisor,
            diagnostics: false,
            modify_grant: false,
            writes_enabled: false.into(),
            closed: false.into(),
            client: client(&ep, cfg)?,
            ep,
            access: Mutex::new(access),
            refresh: vault.map(|v| (cfg.clone(), v)),
            budget: Lock::new(Budget::new()),
            queue: Lock::new(Queue {
                tickets: Default::default(),
                serial: 0,
                active: 0,
                interactive_run: 0,
            }),
            signal: watch::channel(0).0,
            bodies: Semaphore::new(3),
            identity: Mutex::new(None),
            catalog: std::sync::Mutex::new(None),
            counted: std::sync::Mutex::new(None),
            answered: std::sync::Mutex::new(None),
            counting: Default::default(),
            sent_mails: Default::default(),
            refusal: std::sync::Mutex::new(None),
        })
    }
    /// Reconstitute the conservatively combined window from the previous exclusive owner.
    pub fn restore_budget(
        &mut self,
        remaining: Duration,
        units: u32,
        credit_delay: Option<Duration>,
    ) {
        let b = self.budget.get_mut().unwrap_or_else(|e| e.into_inner());
        b.full_at = Instant::now()
            + credit_delay
                .unwrap_or(refill(CREDIT_CAPACITY))
                .min(refill(CREDIT_CAPACITY));
        if remaining.is_zero() || units == 0 {
            return;
        }
        let b = self.budget.get_mut().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();

        if remaining > QUOTA_WINDOW {
            b.blocked = now + remaining;
            b.ceiling = 50;
            b.recovery = b.blocked + QUOTA_WINDOW;
        } else {
            b.used
                .push_back((now - (QUOTA_WINDOW - remaining), units.min(100)));
        }
    }
    pub async fn remaining_budget(&self) -> (Duration, u32, Duration) {
        let b = self.budget.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let pending = b.blocked.saturating_duration_since(now);
        let mut remaining = Duration::ZERO;
        let mut units = 0;
        for (t, n) in &b.used {
            let left = (*t + QUOTA_WINDOW).saturating_duration_since(now);
            if !left.is_zero() {
                remaining = remaining.max(left);
                units += n;
            }
        }
        if !pending.is_zero() {
            return (
                pending.max(remaining),
                100,
                b.full_at.saturating_duration_since(now),
            );
        }
        (
            remaining,
            units.min(100),
            b.full_at.saturating_duration_since(now),
        )
    }
    pub fn configure_grant(&mut self, modify: bool, enabled: bool) {
        self.modify_grant = modify;
        *self.writes_enabled.get_mut() = modify && enabled;
    }
    pub fn disable_writes(&self) {
        self.writes_enabled.store(false, Ordering::Release);
        self.wake();
    }
    fn writable(&self) -> Result<()> {
        if self.modify_grant && self.writes_enabled.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(Error::Unsupported)
        }
    }
    /// Stop future reads through a retired account, including already-queued rate-limited reads.
    pub fn retire(&self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Release);
        self.wake();
    }
    fn live(&self) -> Result<()> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            Err(Error::InvalidCheckpoint)
        } else {
            Ok(())
        }
    }
    async fn token(&self, previous: Option<&str>) -> Result<Zeroizing<String>> {
        let mut guard = self.access.lock().await;
        if let Some(v) = guard.as_ref()
            && v.expires > Instant::now()
            && previous != Some(v.token.as_str())
        {
            return Ok(v.token.clone());
        }
        let (client, vault) = self.refresh.as_ref().ok_or(Error::Authorization)?;
        let (client, v) = (client.clone(), vault.clone());
        let (cfg, token) =
            tokio::task::spawn_blocking(move || Ok((client.load()?, v.load()?)))
                .await
                .map_err(|_| Error::Offline)??;
        let refreshed = oauth::refresh(
            &self.client,
            &self.ep,
            &cfg,
            &token,
            self.diagnostics,
            self.modify_grant,
        )
        .await;
        // Round 12: why a refresh was refused, kept for the account's trouble (Api::refusal).
        let (new, rotated) = match refreshed {
            Err(Error::Provider(p)) if p.reason == "grantEnded" => {
                if std::env::var_os("INBOX_LOG").is_some() {
                    eprintln!("source-gmail: the refresh was refused: grantEnded");
                }
                *self.refusal.lock().unwrap_or_else(|e| e.into_inner()) = Some("grantEnded");
                return Err(Error::Authorization);
            }
            Err(Error::Provider(p)) if p.kind == inbox_source::FailureKind::Permission && p.reason.starts_with("client") => {
                *self.refusal.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.reason);
                return Err(Error::Provider(p));
            }
            other => other?,
        };
        *self.refusal.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(r) = rotated {
            let v = vault.clone();
            tokio::task::spawn_blocking(move || v.replace(&r))
                .await
                .map_err(|_| Error::Offline)??;
        }
        let t = new.token.clone();
        *guard = Some(new);
        Ok(t)
    }
    /// Round 12: why the last token refresh was refused: "grantEnded" (Google's invalid_grant:
    /// the grant expired or was revoked), or the client's own refusal ("clientInvalid",
    /// "clientDeleted", "clientDisabled", "clientNotFound"); None after a refresh that worked.
    pub fn refusal(&self) -> Option<&'static str> {
        *self.refusal.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// When Google last answered: what a round has from memory (the profile and the labels, for ten
    /// minutes) doesn't say that anybody is there.
    pub fn answered(&self) -> Option<Instant> {
        *self.answered.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn wake(&self) {
        self.signal.send_modify(|n| *n = n.wrapping_add(1));
    }
    /// One token refresh now (round 10: a client adopted from a configuration file is proven
    /// by it before the account uses it).
    pub async fn refresh_now(&self) -> Result<()> {
        self.token(None).await.map(|_| ())
    }
    /// Read the profile and labels again on the next round (a label changed).
    pub fn forget_catalog(&self) {
        *self.catalog.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
    pub fn promote(&self, lane: &Lane) {
        lane.0.store(Priority::Interactive as u8, Ordering::Release);
        self.wake();
    }
    async fn admit(&self, cost: u32) -> Result<Ticket<'_>> {
        let lane = LANE
            .try_with(Clone::clone)
            .unwrap_or_else(|_| Lane::new(Priority::Interactive));
        let mut wake = self.signal.subscribe();
        let id = {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.serial += 1;
            let id = q.serial;
            q.tickets.insert(id, (lane.clone(), cost, Instant::now()));
            id
        };
        let mut ticket = Ticket {
            api: self,
            id,
            admitted: false,
            aside: ASIDE.try_with(|()| ()).is_ok(),
        };
        self.wake();
        loop {
            self.live()?;
            let (deadline, reason) = {
                use inbox_source::download::Wait;
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                // Oldest within a lane. Give a waiting freshness check the next turn after four
                // interactive grants; an endless sequence of opens must not conceal new mail.
                let fair =
                    q.interactive_run >= 4 && q.tickets.values().any(|(l, _, _)| l.rank() == 1);
                let now = Instant::now();
                let free = {
                    let b = self.budget.lock().unwrap_or_else(|p| p.into_inner());
                    b.ceiling.saturating_sub(
                        b.used
                            .iter()
                            .filter(|(t, _)| *t + QUOTA_WINDOW > now)
                            .map(|(_, u)| u)
                            .sum(),
                    )
                };
                let urgent = q.tickets.values().any(|(l, _, _)| l.rank() == 0);
                let spare = if urgent
                    && !q
                        .tickets
                        .values()
                        .any(|(l, c, _)| l.rank() == 0 && *c <= free)
                {
                    let budget = self.budget.lock().unwrap_or_else(|p| p.into_inner());
                    (1..=5)
                        .rev()
                        .find(|&n| {
                            q.tickets
                                .values()
                                .filter(|(l, _, _)| l.rank() == 0)
                                .all(|(_, cost, _)| budget.spare_before(now, *cost, n))
                        })
                        .unwrap_or(0)
                } else {
                    0
                };
                let first = q
                    .tickets
                    .iter()
                    .min_by_key(|(id, (l, cost, since))| {
                        // Don't put a two-unit manual check behind a sixty-unit read that
                        // can't currently run. Aging bounds overtaking in a flood of cheap work.
                        let group = if l.rank() == 1 && (fair || *cost <= spare) {
                            0
                        } else if l.rank() == 0 {
                            if *cost <= free || now.duration_since(*since) >= QUOTA_WINDOW {
                                1
                            } else {
                                3
                            }
                        } else if l.rank() == 1 && *cost <= free && urgent {
                            2
                        } else {
                            4 + l.rank()
                        };
                        (group, l.rank() == Priority::Fresh as u8 && *cost > 5, **id)
                    })
                    .map(|(k, _)| *k);
                let rank = lane.rank();
                // Prefetch and backfill are "low": they leave the reserve alone and keep to the
                // per-second ceiling. Opens, Check now and new mail (Fresh) are first-class.
                let low = rank >= Priority::Prefetch as u8;
                let parallel = if rank == Priority::Backfill as u8 { 1 } else if low { 4 } else { 6 };
                if first != Some(id) || !ticket.aside && q.active >= parallel {
                    let foreground = first.and_then(|i| q.tickets.get(&i)).is_some_and(|(l, _, _)| l.rank() < rank);
                    (None, if foreground { Wait::Foreground } else { Wait::Budget })
                } else {
                    let wait = self
                        .budget
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .admit(cost, low, rank == Priority::Interactive as u8)?;
                    if wait.is_none() {
                        q.active += usize::from(!ticket.aside);
                        q.tickets.remove(&id);
                        ticket.admitted = true;
                        q.interactive_run = if rank == 0 {
                            q.interactive_run.saturating_add(1)
                        } else {
                            0
                        };
                        drop(q);
                        self.wake();
                        return Ok(ticket);
                    }
                    (wait, Wait::Budget)
                }
            };
            let progress = HISTORY.try_with(Clone::clone).ok();
            let _wait = progress.as_ref().map(|p| p.waiting(reason));
            if let Some(at) = deadline {
                // Expiry can elect a different waiter. Notify every ticket, not just the old leader.
                tokio::select! {_=wake.changed()=>(),_=tokio::time::sleep_until(at.into())=>self.wake()}
            } else {
                wake.changed().await.map_err(|_| Error::Offline)?;
            }
        }
    }
    /// The pause Google asked for is over.
    #[cfg(test)]
    pub(crate) fn pause_over(&self) {
        self.budget.lock().unwrap_or_else(|p| p.into_inner()).blocked = Instant::now();
    }
    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(String, String)],
        cost: u32,
        limit: usize,
    ) -> Result<T> {
        self.request(path, query, cost, limit, None).await
    }
    pub(crate) async fn mutate<T: DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<T> {
        self.writable()?;
        self.request(
            path,
            &[("fields".into(), "id,threadId,labelIds".into())],
            10,
            1024 * 1024,
            Some(body),
        )
        .await
    }
    pub(crate) async fn submit_mime<T: DeserializeOwned>(
        &self,
        body: serde_json::Value,
    ) -> Result<T> {
        self.writable()?;
        self.request(
            "messages/send",
            &[("fields".into(), "id,threadId".into())],
            100,
            64 * 1024,
            Some(body),
        )
        .await
    }
    /// messages.send by resumable upload (Google's protocol: a session started with the message's
    /// metadata, then the bytes in chunks, each answered 308 with the range kept). A dropped
    /// chunk is asked about (bytes */N) and resumed from what Google kept. `progress` gets the
    /// bytes Google has; `cancel` stops between chunks and ends the session, so nothing is sent.
    pub(crate) async fn upload_send<T: DeserializeOwned>(
        &self,
        raw: &[u8],
        meta: serde_json::Value,
        progress: &(dyn Fn(u64, u64) + Send + Sync),
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<T> {
        self.upload("messages/send", false, 100, raw, meta, progress, cancel).await
    }
    /// The same resumable upload for another method that takes a message (round 9: drafts.create,
    /// POST "drafts"; drafts.update, PUT "drafts/ID"), `cost` its quota units.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn upload<T: DeserializeOwned>(
        &self,
        path: &str,
        put: bool,
        units: u32,
        raw: &[u8],
        meta: serde_json::Value,
        progress: &(dyn Fn(u64, u64) + Send + Sync),
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<T> {
        use std::sync::atomic::Ordering::Relaxed;
        self.writable()?;
        self.live()?;
        let total = raw.len();
        let mut url = self.ep.api.join(path).map_err(|_| Error::Protocol)?;
        let upload_path = url.path().replacen("/gmail/", "/upload/gmail/", 1);
        if upload_path == url.path() {
            return Err(Error::Protocol);
        }
        url.set_path(&upload_path);
        let cost = units.div_ceil(self.cost_divisor);
        let mut previous = None;
        let mut refreshed = false;
        // Start the session (the quota is charged once, for the send).
        let session = loop {
            let token = self.token(previous.take().as_deref().map(String::as_str)).await?;
            slot(PROJECT.get_or_init(|| Mutex::new(Instant::now())), cost, 15000).await;
            let _permit = self.admit(cost).await?;
            self.writable()?;
            let r = if put { self.client.put(url.clone()) } else { self.client.post(url.clone()) }
                .query(&[("uploadType", "resumable"), ("fields", if put || path == "drafts" { "id,message(id,threadId)" } else { "id,threadId" })])
                .header("Content-Type", "application/json; charset=UTF-8")
                .header("X-Upload-Content-Type", "message/rfc822")
                .header("X-Upload-Content-Length", total.to_string())
                .bearer_auth(token.as_str())
                .body(meta.to_string())
                .send()
                .await
                .map_err(transport)?;
            let status = r.status();
            trace(self.diagnostics, if put { "PUT" } else { "POST" }, if path == "messages/send" { "upload/messages/send" } else { "upload/drafts" }, &[], Some(status.as_u16()), None);
            if status == StatusCode::UNAUTHORIZED && !refreshed {
                previous = Some(token);
                refreshed = true;
                continue;
            }
            if !status.is_success() {
                let body = bytes(r, 32768).await.unwrap_or_default();
                let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                    return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::RateLimited, "uploadStart")));
                }
                return Err(send_failure(status.as_u16(), &json));
            }
            let loc = r.headers().get("location").and_then(|v| v.to_str().ok()).ok_or(Error::Protocol)?;
            let loc = url.join(loc).map_err(|_| Error::Protocol)?;
            // The session lives where the API does, never elsewhere.
            if loc.origin() != self.ep.api.origin() {
                return Err(Error::Protocol);
            }
            break (loc, token);
        };
        let (session, mut token) = session;
        let mut offset = 0usize;
        let mut trouble = 0u32;
        progress(0, total as u64);
        loop {
            if cancel.load(Relaxed) {
                // Nothing to do if the other side has gone: no one waits for this.
                let _unheard = self.client.delete(session.clone()).bearer_auth(token.as_str()).send().await;
                return Err(Error::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::InvalidRequest, "sendCancelled")));
            }
            let end = (offset + CHUNK).min(total);
            // After a failure, ask what Google kept before sending again.
            let (range, body) = if trouble > 0 {
                tokio::time::sleep(Duration::from_millis(500 << trouble.min(5))).await;
                (format!("bytes */{total}"), Vec::new())
            } else {
                (format!("bytes {offset}-{}/{total}", end.saturating_sub(1)), raw[offset..end].to_vec())
            };
            let r = self
                .client
                .put(session.clone())
                .header("Content-Range", range)
                .header("Content-Type", "message/rfc822")
                .bearer_auth(token.as_str())
                .timeout(Duration::from_secs(120))
                .body(body)
                .send()
                .await;
            let r = match r {
                Ok(r) => r,
                Err(e) => {
                    let e = transport(e);
                    if matches!(e, Error::Tls) || trouble >= 6 {
                        return Err(if offset >= total { Error::Uncertain } else { e });
                    }
                    trouble += 1;
                    continue;
                }
            };
            let status = r.status().as_u16();
            match status {
                200 | 201 => {
                    progress(total as u64, total as u64);
                    let raw = bytes(r, 64 * 1024).await.map_err(|_| Error::Uncertain)?;
                    // Accepted: an answer that doesn't fit leaves it uncertain (looked for in Sent).
                    return decode(if path == "messages/send" { "messages.send" } else { "drafts.upload" }, &raw).map_err(|_| Error::Uncertain);
                }
                308 => {
                    // "Range: bytes=0-N" is what Google kept; none means nothing yet.
                    offset = r
                        .headers()
                        .get("range")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.strip_prefix("bytes=0-"))
                        .and_then(|v| v.parse::<usize>().ok())
                        .map_or(0, |n| n + 1)
                        .min(total);
                    trouble = 0;
                    progress(offset as u64, total as u64);
                }
                401 if !refreshed => {
                    token = self.token(Some(token.as_str())).await?;
                    refreshed = true;
                    trouble = trouble.max(1);
                }
                // The session ended (a week old, or Google dropped it): nothing was sent.
                404 | 410 => return Err(Error::Offline),
                500..=599 | 408 | 429 if trouble < 6 => trouble += 1,
                _ => {
                    let body = bytes(r, 32768).await.unwrap_or_default();
                    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                    return Err(send_failure(status, &json));
                }
            }
        }
    }
    /// probe_rate on the newest message's metadata (20 units a read; one messages.list first).
    pub async fn probe_newest(&self, steps: &[(u32, Duration)]) -> Result<ProbeReport> {
        #[derive(serde::Deserialize)]
        struct L {
            #[serde(default)]
            messages: Vec<I>,
        }
        #[derive(serde::Deserialize)]
        struct I {
            id: String,
        }
        let q = |p: &[(&str, &str)]| p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        let l: L = self.get("messages", &q(&[("maxResults", "1"), ("fields", "messages(id)")]), 5, 65536).await?;
        let id = l.messages.into_iter().next().ok_or(Error::Gone)?.id;
        if !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Error::Protocol);
        }
        self.probe_rate(&format!("messages/{id}"), &q(&[("format", "metadata"), ("metadataHeaders", "Subject"), ("fields", "id")]), 20, steps).await
    }
    /// Diagnostics, read-only: GET one path at the given paces (units a second, for how long),
    /// bypassing the scheduler, and stop at Google's first rate-limit answer (403 or 429 with
    /// a rate reason). Each request is charged `cost` units by Google.
    pub async fn probe_rate(&self, path: &str, query: &[(String, String)], cost: u32, steps: &[(u32, Duration)]) -> Result<ProbeReport> {
        use futures_util::stream::{FuturesUnordered, StreamExt};
        let url = self.ep.api.join(path).map_err(|_| Error::Protocol)?;
        if url.origin() != self.ep.api.origin() || !url.path().starts_with(self.ep.api.path()) {
            return Err(Error::Protocol);
        }
        let start = Instant::now();
        let mut report = ProbeReport::default();
        let mut sent: std::collections::VecDeque<(Instant, u32)> = Default::default();
        let mut inflight = FuturesUnordered::new();
        let token = self.token(None).await?;
        'steps: for &(rate, span) in steps {
            let gap = Duration::from_secs_f64(f64::from(cost) / f64::from(rate.max(1)));
            let step_end = Instant::now() + span;
            let mut next = Instant::now();
            while Instant::now() < step_end {
                while inflight.len() >= 32 || Instant::now() < next {
                    let wait = next.saturating_duration_since(Instant::now());
                    tokio::select! {
                        Some(r) = inflight.next(), if !inflight.is_empty() => {
                            if Self::probe_seen(&mut report, r, start, &sent, rate) { break 'steps; }
                        }
                        _ = tokio::time::sleep(wait), if !wait.is_zero() => {}
                    }
                    if inflight.len() < 32 && Instant::now() >= next { break; }
                }
                next += gap;
                let now = Instant::now();
                sent.push_back((now, cost));
                while sent.front().is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(60)) {
                    sent.pop_front();
                }
                report.requests += 1;
                report.units += u64::from(cost);
                let req = self.client.get(url.clone()).query(query).bearer_auth(token.as_str()).send();
                inflight.push(async move {
                    match req.await {
                        Ok(r) => {
                            let status = r.status().as_u16();
                            let body = bytes(r, 32768).await.unwrap_or_default();
                            let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                            let reason = json["error"]["errors"][0]["reason"].as_str().or(json["error"]["status"].as_str()).unwrap_or("").to_owned();
                            (status, reason)
                        }
                        Err(_) => (0, "transport".to_owned()),
                    }
                });
            }
        }
        while let Some(r) = inflight.next().await {
            Self::probe_seen(&mut report, r, start, &sent, 0);
        }
        report.seconds = start.elapsed().as_secs_f64();
        Ok(report)
    }
    fn probe_seen(report: &mut ProbeReport, (status, reason): (u16, String), start: Instant, sent: &std::collections::VecDeque<(Instant, u32)>, rate: u32) -> bool {
        *report.statuses.entry(status).or_default() += 1;
        let limited = status == 429 || status == 403 && matches!(reason.as_str(), "rateLimitExceeded" | "userRateLimitExceeded" | "quotaExceeded" | "RESOURCE_EXHAUSTED");
        if limited && report.limited.is_none() {
            let now = Instant::now();
            let last_minute: u32 = sent.iter().filter(|(t, _)| now.duration_since(*t) <= Duration::from_secs(60)).map(|(_, c)| *c).sum();
            let last_second: u32 = sent.iter().filter(|(t, _)| now.duration_since(*t) <= Duration::from_secs(1)).map(|(_, c)| *c).sum();
            report.limited = Some(ProbeLimit { at_seconds: start.elapsed().as_secs_f64(), status, reason, step_rate: rate, units_last_minute: last_minute, units_last_second: last_second });
        }
        limited
    }
    /// DELETE a resource (drafts.delete answers 204 with no body).
    pub(crate) async fn delete(&self, path: &str, cost: u32) -> Result<()> {
        self.writable()?;
        let _: serde_json::Value = self.call(true, path, &[], cost, 64 * 1024, None).await?;
        Ok(())
    }
    async fn request<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(String, String)],
        cost: u32,
        limit: usize,
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        self.call(false, path, query, cost, limit, body).await
    }
    /// PATCH a resource with a JSON body (labels.patch: a rename).
    pub(crate) async fn patch<T: DeserializeOwned>(&self, path: &str, body: serde_json::Value, cost: u32) -> Result<T> {
        self.writable()?;
        self.call_m("PATCH", path, &[], cost, 64 * 1024, Some(body)).await
    }
    /// POST a JSON body that answers nothing (messages.batchModify).
    pub(crate) async fn post_empty(&self, path: &str, body: serde_json::Value, cost: u32) -> Result<()> {
        self.writable()?;
        let _: serde_json::Value = self.call_m("POST", path, &[], cost, 64 * 1024, Some(body)).await?;
        Ok(())
    }
    /// PUT a JSON body and read the answer (drafts.update).
    pub(crate) async fn put<T: DeserializeOwned>(&self, path: &str, body: serde_json::Value, cost: u32) -> Result<T> {
        self.writable()?;
        self.call_m("PUT", path, &[], cost, 64 * 1024, Some(body)).await
    }
    /// POST a JSON body and read the answer (labels.create).
    pub(crate) async fn post<T: DeserializeOwned>(&self, path: &str, body: serde_json::Value, cost: u32) -> Result<T> {
        self.writable()?;
        self.call_m("POST", path, &[], cost, 64 * 1024, Some(body)).await
    }
    async fn call<T: DeserializeOwned>(
        &self,
        delete: bool,
        path: &str,
        query: &[(String, String)],
        cost: u32,
        limit: usize,
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        let method = if delete { "DELETE" } else if body.is_some() { "POST" } else { "GET" };
        self.call_m(method, path, query, cost, limit, body).await
    }
    async fn call_m<T: DeserializeOwned>(
        &self,
        method: &'static str,
        path: &str,
        query: &[(String, String)],
        cost: u32,
        limit: usize,
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        let delete = method == "DELETE";
        self.live()?;
        // threads.get, format=full (120) is the costliest read the engine makes.
        if cost > 120 {
            return Err(Error::Limit);
        }
        let cost = cost.div_ceil(self.cost_divisor);
        let url = self.ep.api.join(path).map_err(|_| Error::Protocol)?;
        if url.origin() != self.ep.api.origin() || !url.path().starts_with(self.ep.api.path()) {
            return Err(Error::Protocol);
        }
        let mut previous = None;
        let mut refreshed = false;
        let mut tries = 0;
        // Reads are idempotent: a dropped connection, a cut-off body or a 5xx is asked again a
        // few times with a short backoff before the whole page fails. Writes never are.
        // (Nor are the small reads beside the mail, which can wait for the next page: `aside`.)
        let idempotent = !delete && body.is_none() && ASIDE.try_with(|()| ()).is_err();
        let mut transient = 0u32;
        loop {
            if transient > 0 {
                tokio::time::sleep(Duration::from_millis(250 << transient.min(4))).await;
            }
            let token = self
                .token(previous.take().as_deref().map(String::as_str))
                .await?;
            slot(
                PROJECT.get_or_init(|| Mutex::new(Instant::now())),
                cost,
                inbox_source::download::GMAIL_PROJECT_UNITS_PER_SECOND,
            )
            .await;
            let download = INVENTORY_READ.try_with(Clone::clone).ok();
            if let Some(d) = &download { d.wait(0).await; }
            let _permit = self.admit(cost).await?;
            self.live()?;
            if body.is_some() || delete {
                self.writable()?;
            }
            let request = match &body {
                _ if delete => self.client.delete(url.clone()),
                Some(b) if method == "PATCH" => self
                    .client
                    .patch(url.clone())
                    .header("Content-Type", "application/json")
                    .body(b.to_string()),
                Some(b) if method == "PUT" => self
                    .client
                    .put(url.clone())
                    .header("Content-Type", "application/json")
                    .body(b.to_string()),
                Some(b) => self
                    .client
                    .post(url.clone())
                    .header("Content-Type", "application/json")
                    .body(b.to_string()),
                None => self.client.get(url.clone()),
            };
            let started = Instant::now();
            let r = request
                .query(query)
                .bearer_auth(token.as_str())
                .send()
                .await
                .map_err(|e| {
                    trace(self.diagnostics, method, template(path), query, None, None);
                    transport(e)
                });
            let r = match r {
                // A request that never left may be asked again, a write too.
                Err(Error::NotSent) if transient < 4 => {
                    transient += 1;
                    continue;
                }
                Err(Error::Offline) if idempotent && transient < 4 => {
                    transient += 1;
                    continue;
                }
                other => other?,
            };
            if let Some(d) = &download { d.response(started.elapsed()); }
            *self.answered.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
            let status = r.status();
            if status.is_success() {
                trace(
                    self.diagnostics,
                    method,
                    template(path),
                    query,
                    Some(status.as_u16()),
                    None,
                );
                let mut raw = match bytes(r, limit).await {
                    Err(Error::Offline) if idempotent && transient < 4 => {
                        transient += 1;
                        continue;
                    }
                    other => other?,
                };
                if let Some(d) = &download { d.wait(raw.len()).await; }
                // An empty answer: DELETE and messages.batchModify (204) answer nothing (null).
                // Round 12 (real Gmail, the send check's messages.list): a read asked for some
                // fields (a partial response) answers nothing when none of them is there, so it
                // reads as an empty object; any other read with nothing in it is asked again,
                // then refused as empty, naming its call (never read as "no messages").
                if raw.iter().all(u8::is_ascii_whitespace) {
                    if delete || body.is_some() {
                        raw = b"null".to_vec();
                    } else if query.iter().any(|(k, _)| k == "fields") {
                        raw = b"{}".to_vec();
                    } else if transient < 4 {
                        transient += 1;
                        continue;
                    } else {
                        return Err(Error::Provider(inbox_source::ProviderFailure::shape(&format!("{} (the answer): empty", call_name(method, path)))));
                    }
                }
                // Round 12: bytes that aren't UTF-8 (JSON must be) read as U+FFFD, so one broken
                // item (an ID it makes unusable is left out) doesn't refuse the whole answer.
                if std::str::from_utf8(&raw).is_err() {
                    raw = String::from_utf8_lossy(&raw).into_owned().into_bytes();
                }
                // Round 12: a lone UTF-16 surrogate written as an escape (legal JSON grammar, not
                // Unicode: what JavaScript writes for a string cut inside an emoji) is read as
                // U+FFFD rather than refusing the whole answer.
                if let Err(first) = serde_json::from_slice::<serde_json::Value>(&raw)
                    && first.to_string().contains("hex escape")
                    && let Some(fixed) = lone_surrogates(&raw)
                {
                    raw = fixed;
                }
                return decode(call_name(method, path), &raw);
            }
            let hint = r
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| {
                    v.parse::<u64>().ok().or_else(|| {
                        httpdate::parse_http_date(v).ok().map(|t| {
                            t.duration_since(SystemTime::now())
                                .unwrap_or_default()
                                .as_secs()
                                + 1
                        })
                    })
                });
            // Even an oversized, malformed or unreadable error envelope still has an HTTP status.
            let body = bytes(r, 32768).await.unwrap_or_default();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let rate = status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::FORBIDDEN
                    && (json["error"]["status"].as_str() == Some("RESOURCE_EXHAUSTED")
                        || ["errors", "details"].into_iter().any(|field| {
                            json["error"][field].as_array().is_some_and(|v| {
                                v.iter().any(|e| {
                                    matches!(
                                        e["reason"].as_str(),
                                        Some(
                                            "userRateLimitExceeded"
                                                | "rateLimitExceeded"
                                                | "quotaExceeded"
                                                | "dailyLimitExceeded"
                                                | "RATE_LIMIT_EXCEEDED"
                                                | "QUOTA_EXCEEDED"
                                        )
                                    )
                                })
                            })
                        }));
            let mut issue = issue(status.as_u16(), &json, rate);
            trace(
                self.diagnostics,
                method,
                template(path),
                query,
                Some(status.as_u16()),
                Some(issue),
            );
            if path == "messages/send" && status.is_client_error() && !rate {
                return Err(send_failure(status.as_u16(), &json));
            }
            if status == StatusCode::UNAUTHORIZED {
                if path == "messages/send" {
                    return Err(Error::Authorization);
                }
                if refreshed {
                    return Err(Error::Authorization);
                }
                previous = Some(token);
                refreshed = true;
                continue;
            }
            if status == StatusCode::BAD_REQUEST && query.iter().any(|(k, _)| k == "pageToken") {
                return Err(Error::InvalidCheckpoint);
            }
            if rate {
                if let Some(d) = &download { d.throttled(); }
                let delay = hint.unwrap_or_else(|| if idempotent {
                    inbox_source::download::retry_delay(tries).as_secs_f64().ceil() as u64
                } else { 1 << tries }).max(1);
                let until = Instant::now()
                    .checked_add(Duration::from_secs(delay))
                    .ok_or(Error::Limit)?;
                self.budget
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .throttle(until);
                self.wake();
                if !idempotent || tries >= 5 || delay > 30 {
                    issue.retry_after = Some(delay);
                    return Err(Error::Provider(issue));
                }
                tries += 1;
                continue;
            }
            if idempotent
                && transient < 4
                && matches!(status.as_u16(), 500 | 502 | 503 | 504)
                && hint.is_none_or(|h| h <= 5)
            {
                transient += 1;
                continue;
            }
            return Err(Error::Provider(issue));
        }
    }
}

/// Round 12: an answer read into its type; one that doesn't fit says the call and the field
/// path and what was wrong there (missing, the wrong type, not JSON), never a value.
pub(crate) fn decode<T: DeserializeOwned>(call: &str, raw: &[u8]) -> Result<T> {
    let fail = |at: String| {
        if std::env::var_os("INBOX_LOG").is_some() {
            eprintln!("source-gmail: an answer didn't fit: {at}");
        }
        Error::Provider(inbox_source::ProviderFailure::shape(&at))
    };
    let mut de = serde_json::Deserializer::from_slice(raw);
    let v = serde_path_to_error::deserialize(&mut de).map_err(|e| fail(format!("{call} {}: {}", field_path(e.path()), what_was_wrong(e.inner()))))?;
    de.end().map_err(|e| fail(format!("{call} (the answer): {}", what_was_wrong(&e))))?;
    Ok(v)
}
/// decode for an answer already read as JSON (the cached profile and labels).
pub(crate) fn decode_value<T: DeserializeOwned>(call: &str, v: serde_json::Value) -> Result<T> {
    serde_path_to_error::deserialize(v).map_err(|e| {
        let at = format!("{call} {}: {}", field_path(e.path()), what_was_wrong(e.inner()));
        Error::Provider(inbox_source::ProviderFailure::shape(&at))
    })
}
/// A field path with only the schema's names and positions: a key that isn't a plain name
/// (a map's key is data) shows as "?".
fn field_path(p: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    let mut out = String::new();
    for s in p.iter() {
        match s {
            Segment::Seq { index } => out.push_str(&format!("[{index}]")),
            Segment::Map { key } | Segment::Enum { variant: key } => {
                if !out.is_empty() {
                    out.push('.');
                }
                let plain = !key.is_empty() && key.len() <= 40 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
                out.push_str(if plain { key } else { "?" });
            }
            Segment::Unknown => out.push_str(".?"),
        }
    }
    if out.is_empty() { "(the answer)".into() } else { out }
}
/// What was wrong, in words that carry no value from the answer.
fn what_was_wrong(e: &serde_json::Error) -> String {
    use serde_json::error::Category;
    match e.classify() {
        Category::Eof => "cut short".into(),
        Category::Io => "unreadable".into(),
        Category::Syntax => format!("not JSON at line {} column {}", e.line(), e.column()),
        Category::Data => {
            let m = e.to_string();
            let m = m.split(" at line ").next().unwrap_or("");
            if let Some(rest) = m.strip_prefix("missing field `") {
                format!("missing field {}", rest.split('`').next().unwrap_or("?"))
            } else if let Some(rest) = m.strip_prefix("invalid type: ") {
                // "invalid type: string "…", expected u32": the found type's first word only;
                // what was expected comes from the schema.
                let found = rest.split([' ', ',']).next().unwrap_or("?");
                let expected = rest.rsplit_once(", expected ").map_or("?", |(_, x)| x);
                format!("the wrong type ({found} where {expected} was expected)")
            } else if m.starts_with("invalid value") {
                "a value out of range".into()
            } else if m.starts_with("invalid length") {
                "the wrong number of items".into()
            } else if let Some(rest) = m.strip_prefix("duplicate field `") {
                format!("field {} written twice", rest.split('`').next().unwrap_or("?"))
            } else if m.starts_with("unknown variant") {
                "an unknown kind".into()
            } else if m.chars().all(|c| c.is_ascii_alphanumeric() || " -_()".contains(c)) && m.len() < 80 {
                // Our own deserializers' words ("invalid message date").
                m.to_owned()
            } else {
                "a value that doesn't fit".into()
            }
        }
    }
}
/// The Gmail API method a request is, for errors ("messages.get").
fn call_name(method: &str, path: &str) -> &'static str {
    let v = path.split('?').next().unwrap_or("").split('/').collect::<Vec<_>>();
    let get = method == "GET";
    match (v.as_slice(), get) {
        (["profile"], _) => "getProfile",
        (["labels"], true) => "labels.list",
        (["labels"], false) => "labels.create",
        (["labels", _], true) => "labels.get",
        (["labels", _], false) => "labels.patch",
        (["history"], _) => "history.list",
        (["messages"], _) => "messages.list",
        (["messages", "send"], _) => "messages.send",
        (["messages", "batchModify"], _) => "messages.batchModify",
        (["messages", _], true) => "messages.get",
        (["messages", _, "modify"], _) => "messages.modify",
        (["messages", _, "trash"], _) => "messages.trash",
        (["messages", _, "untrash"], _) => "messages.untrash",
        (["messages", _, "attachments", _], _) => "messages.attachments.get",
        (["threads"], _) => "threads.list",
        (["threads", _], true) => "threads.get",
        (["threads", _, "modify"], _) => "threads.modify",
        (["drafts"], true) => "drafts.list",
        (["drafts"], false) => "drafts.create",
        (["drafts", "send"], _) => "drafts.send",
        (["drafts", _], true) => "drafts.get",
        (["drafts", _], false) => "drafts.update",
        (["settings", "sendAs"], _) => "settings.sendAs.list",
        (["settings", "sendAs", _], _) => "settings.sendAs.get",
        (["settings", ..], _) => "settings",
        _ => "a Gmail call",
    }
}
fn template(path: &str) -> &'static str {
    let v = path.split('/').collect::<Vec<_>>();
    match v.as_slice() {
        ["profile"] => "/gmail/v1/users/me/profile",
        ["labels"] => "/gmail/v1/users/me/labels",
        ["history"] => "/gmail/v1/users/me/history",
        ["messages"] => "/gmail/v1/users/me/messages",
        ["messages", _] => "/gmail/v1/users/me/messages/{message}",
        ["threads", _] => "/gmail/v1/users/me/threads/{thread}",
        ["messages", _, "attachments", _] => {
            "/gmail/v1/users/me/messages/{message}/attachments/{attachment}"
        }
        _ => "/{resource}",
    }
}
fn symbol(v: Option<&str>, allowed: &[&'static str]) -> &'static str {
    match v {
        Some(s) => allowed
            .iter()
            .copied()
            .find(|v| *v == s)
            .unwrap_or("unrecognized"),
        None => "absent",
    }
}
pub(crate) fn issue(
    status: u16,
    json: &serde_json::Value,
    rate: bool,
) -> inbox_source::ProviderFailure {
    use inbox_source::FailureKind::*;
    let err = &json["error"];
    let detail = err
        .get("errors")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .chain(
            err.get("details")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten(),
        )
        .find(|v| v.get("reason").is_some());
    let reason = symbol(
        detail
            .and_then(|v| v["reason"].as_str())
            .or_else(|| err.get("status").and_then(|v| v.as_str()))
            .or_else(|| err.as_str()),
        &[
            "invalid_grant",
            "invalid_client",
            "access_denied",
            "insufficientPermissions",
            "forbidden",
            "authError",
            "accessNotConfigured",
            "badRequest",
            "invalidArgument",
            "invalidParameter",
            "invalid",
            "parseError",
            "notFound",
            "failedPrecondition",
            "domainPolicy",
            "userRateLimitExceeded",
            "rateLimitExceeded",
            "quotaExceeded",
            "dailyLimitExceeded",
            "ACCESS_TOKEN_SCOPE_INSUFFICIENT",
            "SERVICE_DISABLED",
            "RATE_LIMIT_EXCEEDED",
            "QUOTA_EXCEEDED",
            "INVALID_ARGUMENT",
            "PERMISSION_DENIED",
            "RESOURCE_EXHAUSTED",
            "NOT_FOUND",
            "UNAUTHENTICATED",
            "FAILED_PRECONDITION",
            "backendError",
            "internalError",
            "UNAVAILABLE",
            "INTERNAL",
        ],
    );
    // The Gmail API isn't turned on in the client's project (a person's own client): said as
    // such, with the project in the client ID, rather than as a refusal.
    let reason = match reason {
        "accessNotConfigured" | "SERVICE_DISABLED" => "apiNotEnabled",
        r => r,
    };
    let domain = symbol(
        detail.and_then(|v| v["domain"].as_str()),
        &[
            "global",
            "usageLimits",
            "gmail",
            "gmail.googleapis.com",
            "googleapis.com",
            "serviceusage.googleapis.com",
        ],
    );
    inbox_source::ProviderFailure {
        kind: if rate {
            RateLimited
        } else {
            match status {
                400 | 422 => InvalidRequest,
                401 | 403 => Permission,
                404 => NotFound,
                // Too many requests, whoever answers (round 10: the token endpoint's 429 was
                // Refused, a refusal, where it only means later).
                429 => RateLimited,
                500..=599 => Unavailable,
                _ => Refused,
            }
        },
        status: Some(status),
        reason,
        domain,
        retry_after: None,
    }
}
pub(crate) fn trace(
    enabled: bool,
    method: &'static str,
    path: &'static str,
    q: &[(String, String)],
    status: Option<u16>,
    issue: Option<inbox_source::ProviderFailure>,
) {
    if !enabled {
        return;
    }
    let mut params = std::collections::BTreeSet::new();
    for (k, v) in q {
        params.insert(match k.as_str() {
            "format" if ["full", "metadata", "minimal"].contains(&v.as_str()) => {
                format!("format={v}")
            }
            "maxResults" if v.parse::<u16>().is_ok_and(|n| n <= 500) => format!("maxResults={v}"),
            "fields"
                if v.split([',', '/', '(', ')'])
                    .filter(|s| !s.is_empty())
                    .all(|s| {
                        [
                            "id",
                            "threadId",
                            "labelIds",
                            "internalDate",
                            "sizeEstimate",
                            "snippet",
                            "payload",
                            "headers",
                            "mimeType",
                            "filename",
                            "partId",
                            "body",
                            "size",
                            "attachmentId",
                            "data",
                            "parts",
                            "messages",
                            "emailAddress",
                            "historyId",
                            "labels",
                            "name",
                            "type",
                            "nextPageToken",
                            "history",
                            "messagesAdded",
                            "labelsAdded",
                            "labelsRemoved",
                            "messagesDeleted",
                        ]
                        .contains(&s)
                    }) =>
            {
                format!("fields={v}")
            }
            "format" | "fields" | "maxResults" | "includeSpamTrash" | "metadataHeaders"
            | "labelIds" | "pageToken" | "startHistoryId" => k.clone(),
            _ => "other".to_string(),
        });
    }
    let outcome = status
        .map(|s| s.to_string())
        .unwrap_or_else(|| "no-response".into());
    let error = issue
        .map(|p| format!(" reason={} domain={}", p.reason, p.domain))
        .unwrap_or_default();
    eprintln!(
        "http method={method} path={path} query=[{}] status={outcome}{error}",
        params.into_iter().collect::<Vec<_>>().join(" ")
    );
}
/// Round 12: an answer's lone surrogate escapes ("\ud83d" not followed by a low surrogate, or a
/// low one alone) replaced by "\ufffd". None when there were none.
fn lone_surrogates(raw: &[u8]) -> Option<Vec<u8>> {
    let hex = |b: &[u8]| -> Option<u16> { std::str::from_utf8(b).ok().and_then(|s| u16::from_str_radix(s, 16).ok()) };
    let mut out = Vec::with_capacity(raw.len());
    let mut changed = false;
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'\\' && i + 1 < raw.len() {
            if raw[i + 1] == b'u' && i + 6 <= raw.len() && let Some(v) = hex(&raw[i + 2..i + 6]) {
                let paired = (0xD800..=0xDBFF).contains(&v)
                    && raw.get(i + 6) == Some(&b'\\')
                    && raw.get(i + 7) == Some(&b'u')
                    && raw.get(i + 8..i + 12).and_then(hex).is_some_and(|w| (0xDC00..=0xDFFF).contains(&w));
                if paired {
                    out.extend_from_slice(&raw[i..i + 12]);
                    i += 12;
                    continue;
                }
                if (0xD800..=0xDFFF).contains(&v) {
                    out.extend_from_slice(b"\\ufffd");
                    changed = true;
                    i += 6;
                    continue;
                }
                out.extend_from_slice(&raw[i..i + 6]);
                i += 6;
                continue;
            }
            out.extend_from_slice(&raw[i..i + 2]);
            i += 2;
            continue;
        }
        out.push(raw[i]);
        i += 1;
    }
    changed.then_some(out)
}
