//! Arrival-time background remote-image prefetcher.
//!
//! Feeds the profile's shared bounded on-disk cache (`<profile>/cache/images/`,
//! `inbox_store::image_cache::ImageDiskCache`) so the first open of a newly arrived newsletter or
//! receipt draws its images immediately with zero network wait.
//!
//! Privacy and resource rules:
//! - Runs only when `auto_images` is enabled (default true; immediately stops and fetches nothing
//!   when the user turns remote images off / "ask").
//! - Runs only on unmetered (or unknown) networks; pauses and cancels in-flight work on metered,
//!   constrained, or offline paths.
//! - Skips Spam, Trash, Drafts, and any message flagged by the impostor guard.
//! - Never fetches tracking pixels, hidden images, or known open-tracking URLs, nor follows
//!   redirects to trackers or private/local addresses.
//! - Bounded concurrency (4 global in-flight requests), recency window (7 days, newest/unread
//!   first), per-message URL/byte caps, bounded disk cache with LRU eviction, and exponential
//!   retry backoff so failing hosts are never hammered.

use super::*;
use inbox_store::images::PrefetchCandidate;
use inbox_store::image_cache::{ImageDiskCache, MAX_IMAGE_BYTES, image_size, image_too_large, is_picture};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

/// Maximum concurrent prefetch HTTP downloads across all accounts.
const CONCURRENCY: usize = 4;
/// Maximum name lookups running at once, counting those whose download has given up.
const LOOKUPS: usize = 4;
/// Only prefetch messages received within the last 7 days.
const RECENCY_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Maximum recent HTML messages inspected per prefetch pass.
const MAX_CANDIDATES: usize = 40;
/// Maximum remote image URLs prefetched per message.
const MAX_URLS_PER_MESSAGE: usize = 48;
/// Maximum total image bytes prefetched for one message.
const MAX_BYTES_PER_MESSAGE: usize = 12 * 1024 * 1024;
/// Maximum tracked scanned messages before trimming.
const MAX_SCANNED: usize = 2048;
/// Maximum tracked URL backoff entries before trimming.
const MAX_FAILS: usize = 2048;
/// Minimum interval between candidate scans unless forced (prevents redundant SQLite scans during sync bursts).
const SCAN_COOLDOWN: Duration = Duration::from_millis(250);

const POLICY_FILE: &str = "image-auto";

#[derive(Clone, Copy, Debug)]
struct FailState {
    attempts: u8,
    permanent: bool,
    retry_after: Instant,
}

#[derive(Default)]
struct SharedState {
    in_flight: HashSet<String>,
    failed: HashMap<String, FailState>,
}

/// Engine-owned arrival-time image prefetcher.
pub(super) struct ImagePrefetch {
    cache: ImageDiskCache,
    auto_images: bool,
    fixture: bool,
    fixture_ca: Option<PathBuf>,
    client: Option<reqwest::Client>,
    client_failed: bool,
    sem: Arc<Semaphore>,
    shared: Arc<Mutex<SharedState>>,
    tasks: Vec<AbortHandle>,
    scanned: HashSet<(String, String)>,
    last_scan: Option<Instant>,
}

impl ImagePrefetch {
    pub(super) fn new(profile_dir: &Path, fixture: bool) -> Self {
        let auto_images = read_policy(profile_dir).unwrap_or(true);
        let fixture_ca = inbox_source::lab_var_os!("INBOX_FIXTURE_CA")
            .map(PathBuf::from)
            .filter(|_| fixture);
        Self {
            cache: ImageDiskCache::open(profile_dir),
            auto_images,
            fixture,
            fixture_ca,
            client: None,
            client_failed: false,
            sem: Arc::new(Semaphore::new(CONCURRENCY)),
            shared: Arc::new(Mutex::new(SharedState::default())),
            tasks: Vec::new(),
            scanned: HashSet::new(),
            last_scan: None,
        }
    }

    pub(super) fn set_auto_images(&mut self, profile_dir: &Path, on: bool) {
        self.auto_images = on;
        write_policy(profile_dir, on);
        if !on {
            self.cancel();
        } else {
            // Re-scan recent mail when turned back on.
            self.scanned.clear();
            self.last_scan = None;
        }
    }

    pub(super) fn cancel(&mut self) {
        for h in self.tasks.drain(..) {
            h.abort();
        }
        if let Ok(mut s) = self.shared.lock() {
            s.in_flight.clear();
        }
    }

    pub(super) fn forget_message(&mut self, account: &str, entry: &str) {
        self.scanned.remove(&(account.to_owned(), entry.to_owned()));
        self.last_scan = None;
    }

    fn client(&mut self) -> Option<reqwest::Client> {
        if let Some(c) = &self.client {
            return Some(c.clone());
        }
        if self.client_failed {
            return None;
        }
        match build_client(self.fixture, self.fixture_ca.as_deref()) {
            Some(c) => {
                self.client = Some(c.clone());
                Some(c)
            }
            None => {
                self.client_failed = true;
                None
            }
        }
    }
}

impl Worker {
    /// Persist the user's automatic remote-image preference and start or stop background image
    /// prefetching accordingly.
    pub(super) fn set_auto_images(&mut self, on: bool) {
        self.image_prefetch.set_auto_images(&self.dir, on);
        if on {
            self.prefetch_images(true);
        } else {
            self.stop_waiting_for_images();
        }
    }

    /// Schedule background remote-image prefetching for recent eligible HTML mail. Never blocks
    /// the worker loop or slows down sync.
    pub(super) fn prefetch_images(&mut self, force: bool) {
        if !self.prefetch || !self.image_prefetch.auto_images {
            return;
        }
        if !scheduling::unmetered(self.real_path) {
            self.image_prefetch.cancel();
            return;
        }
        if !force
            && self
                .image_prefetch
                .last_scan
                .is_some_and(|t| t.elapsed() < SCAN_COOLDOWN)
        {
            return;
        }
        self.image_prefetch.last_scan = Some(Instant::now());

        let now_ms = submission::now();
        let cutoff_ms = now_ms.saturating_sub(RECENCY_MS);
        let Ok(candidates) = self.store.image_prefetch_candidates(cutoff_ms, MAX_CANDIDATES) else {
            return;
        };
        self.schedule_images(candidates, false);
    }

    /// Which auto-loadable URLs aren't on disk yet, including downloads already owned by
    /// another message. Skipped messages and disabled images have nothing to wait for.
    pub(super) fn arrival_images(&mut self, key: &Key, entry: &str) -> Result<BTreeSet<String>> {
        if !self.prefetch || !self.image_prefetch.auto_images || !scheduling::unmetered(self.real_path) {
            return Ok(BTreeSet::new());
        }
        let candidates = self.store.arrival_image_candidate(&key.account, entry)?;
        Ok(self.schedule_images(candidates, true))
    }

    fn schedule_images(&mut self, candidates: Vec<PrefetchCandidate>, arrival: bool) -> BTreeSet<String> {
        self.image_prefetch.tasks.retain(|h| !h.is_finished());
        let mut missing = BTreeSet::new();

        let mut owners: HashMap<String, Vec<String>> = HashMap::new();
        let fixture = self.image_prefetch.fixture;
        let mut jobs: Vec<(Vec<String>, Arc<HashSet<String>>)> = Vec::new();

        for cand in candidates {
            if !arrival && self.down.contains(&cand.account) {
                continue;
            }
            if self.peers.is_some() && (!self.fetches(&cand.account) || (!arrival && self.mesh_rests())) {
                continue;
            }
            let key = (cand.account.clone(), cand.entry.clone());
            if !arrival && self.image_prefetch.scanned.contains(&key) {
                continue;
            }
            // Mark scanned before network work so we never re-parse the same message repeatedly.
            if self.image_prefetch.scanned.len() >= MAX_SCANNED {
                self.image_prefetch.scanned.clear();
            }
            self.image_prefetch.scanned.insert(key);

            // Impostor guard: never prefetch images for suspicious messages.
            if crate::knowing::doubted(
                &self.store,
                &mut owners,
                &cand.account,
                &cand.entry,
                &cand.author,
                cand.endpoint.as_deref(),
                &cand.preview,
            ) {
                continue;
            }

            let Ok(Some(bundle)) = self
                .store
                .html_bundle(&cand.account, &cand.conversation, &cand.entry, false)
            else {
                continue;
            };
            let extracted = inbox_mail::trackers::extract_remote_images(&bundle.html);
            if extracted.urls.is_empty() {
                continue;
            }
            let refused_keys: HashSet<String> = extracted
                .tracker_urls
                .iter()
                .filter_map(|u| inbox_domain::url_key(u))
                .collect();

            let mut urls = Vec::new();
            let now = Instant::now();
            let Ok(mut shared) = self.image_prefetch.shared.lock() else {
                continue;
            };
            if shared.failed.len() > MAX_FAILS {
                shared.failed.retain(|_, f| !f.permanent && f.retry_after > now);
                if shared.failed.len() > MAX_FAILS {
                    shared.failed.clear();
                }
            }
            for u in extracted.urls {
                if !allowed(&u, fixture) || refused(&u, &refused_keys) {
                    continue;
                }
                if self.image_prefetch.cache.contains(&u) {
                    continue;
                }
                if arrival {
                    missing.insert(u.clone());
                }
                if urls.len() >= MAX_URLS_PER_MESSAGE || shared.in_flight.contains(&u) {
                    continue;
                }
                if let Some(fail) = shared.failed.get(&u)
                    && (fail.permanent || now < fail.retry_after)
                {
                    continue;
                }
                shared.in_flight.insert(u.clone());
                urls.push(u);
            }
            drop(shared);

            if !urls.is_empty() {
                jobs.push((urls, Arc::new(refused_keys)));
            }
        }

        if jobs.is_empty() {
            return missing;
        }
        let Some(client) = self.image_prefetch.client() else {
            // Release in-flight marks if client could not be constructed.
            if let Ok(mut shared) = self.image_prefetch.shared.lock() {
                for (urls, _) in jobs {
                    for u in urls {
                        shared.in_flight.remove(&u);
                    }
                }
            }
            return missing;
        };

        for (urls, blocked) in jobs {
            let msg_bytes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            for url in urls {
                let client = client.clone();
                let cache = self.image_prefetch.cache.clone();
                let sem = self.image_prefetch.sem.clone();
                let shared = self.image_prefetch.shared.clone();
                let blocked = blocked.clone();
                let msg_bytes = msg_bytes.clone();
                let push = self.push.clone();
                let handle = tokio::spawn(async move {
                    let Ok(_permit) = sem.acquire().await else {
                        if let Ok(mut s) = shared.lock() {
                            s.in_flight.remove(&url);
                        }
                        return;
                    };
                    if msg_bytes.load(std::sync::atomic::Ordering::Relaxed) >= MAX_BYTES_PER_MESSAGE
                        || cache.contains(&url)
                    {
                        if let Ok(mut s) = shared.lock() {
                            s.in_flight.remove(&url);
                        }
                        return;
                    }
                    let outcome = download_one(&client, &url, &blocked, fixture).await;
                    match outcome {
                        DownloadOutcome::Ok(bytes) => {
                            let len = bytes.len();
                            let prev_bytes = msg_bytes.fetch_add(len, std::sync::atomic::Ordering::Relaxed);
                            if prev_bytes.saturating_add(len) <= MAX_BYTES_PER_MESSAGE {
                                let dims = image_size(&bytes);
                                let c = cache.clone();
                                let u = url.clone();
                                if matches!(tokio::task::spawn_blocking(move || c.put(&u, &bytes, dims)).await, Ok(true)) {
                                    let _closed = push.send(Push::ImageStored(url.clone())).await;
                                }
                            }
                            if let Ok(mut s) = shared.lock() {
                                s.in_flight.remove(&url);
                                s.failed.remove(&url);
                            }
                        }
                        DownloadOutcome::Failed { permanent } => {
                            if let Ok(mut s) = shared.lock() {
                                s.in_flight.remove(&url);
                                let prev = s.failed.get(&url).copied();
                                let attempts = prev.map_or(1, |p| p.attempts.saturating_add(1));
                                let permanent = permanent || attempts >= 3;
                                let backoff = match attempts {
                                    1 => Duration::from_secs(5 * 60),
                                    2 => Duration::from_secs(30 * 60),
                                    _ => Duration::from_secs(24 * 60 * 60),
                                };
                                s.failed.insert(
                                    url,
                                    FailState {
                                        attempts,
                                        permanent,
                                        retry_after: Instant::now() + backoff,
                                    },
                                );
                            }
                        }
                    }
                })
                .abort_handle();
                self.image_prefetch.tasks.push(handle);
            }
        }
        missing
    }
}

enum DownloadOutcome {
    Ok(Vec<u8>),
    Failed { permanent: bool },
}

async fn download_one(
    client: &reqwest::Client,
    start_url: &str,
    blocked: &HashSet<String>,
    fixture: bool,
) -> DownloadOutcome {
    let mut current = start_url.to_owned();
    for hop in 0..=3 {
        if !allowed(&current, fixture) || refused(&current, blocked) {
            return DownloadOutcome::Failed { permanent: true };
        }
        let Ok(mut res) = client.get(&current).send().await else {
            return DownloadOutcome::Failed { permanent: false };
        };
        let status = res.status();
        if status.is_redirection() {
            if hop >= 3 {
                return DownloadOutcome::Failed { permanent: true };
            }
            let Some(loc) = res.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()) else {
                return DownloadOutcome::Failed { permanent: true };
            };
            let Ok(base) = url::Url::parse(&current) else {
                return DownloadOutcome::Failed { permanent: true };
            };
            let Ok(next) = base.join(loc.trim()) else {
                return DownloadOutcome::Failed { permanent: true };
            };
            if next.scheme() != "https" {
                return DownloadOutcome::Failed { permanent: true };
            }
            current = next.to_string();
            continue;
        }
        if status.is_client_error() {
            // 408 / 429 are transient; other 4xx (403, 404, 410) are permanent.
            let transient = matches!(status.as_u16(), 408 | 429);
            return DownloadOutcome::Failed { permanent: !transient };
        }
        if !status.is_success() {
            return DownloadOutcome::Failed { permanent: false };
        }
        if res.content_length().is_some_and(|n| n as usize > MAX_IMAGE_BYTES) {
            return DownloadOutcome::Failed { permanent: true };
        }
        let mut bytes = Vec::new();
        loop {
            let chunk = match res.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => return DownloadOutcome::Failed { permanent: false },
            };
            if bytes.len() + chunk.len() > MAX_IMAGE_BYTES {
                return DownloadOutcome::Failed { permanent: true };
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() || !is_picture(&bytes) || image_too_large(&bytes) {
            return DownloadOutcome::Failed { permanent: true };
        }
        return DownloadOutcome::Ok(bytes);
    }
    DownloadOutcome::Failed { permanent: true }
}

fn allowed(url: &str, fixture: bool) -> bool {
    if !fixture {
        return inbox_domain::web_target(url).is_some();
    }
    #[cfg(debug_assertions)]
    if let Ok(want) = inbox_source::lab_var!("INBOX_TEST_PICTURE_HOST") {
        let Some((host, port)) = want.trim().rsplit_once(':') else { return false };
        let Ok(port) = port.parse::<u16>() else { return false };
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return false;
        }
        let Ok(u) = url::Url::parse(url.trim()) else { return false };
        return u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str() == Some(host)
            && u.port_or_known_default() == Some(port);
    }
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

fn refused(url: &str, blocked: &HashSet<String>) -> bool {
    inbox_domain::url_key(url)
        .is_none_or(|key| inbox_mail::trackers::is_tracker(&key) || blocked.contains(&key))
}

fn build_client(fixture: bool, ca: Option<&Path>) -> Option<reqwest::Client> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    use rustls_platform_verifier::BuilderVerifierExt;
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .ok()?;
    let mut tls = if fixture {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(ca?).ok()?).ok()?;
        builder.with_root_certificates(roots)
    } else {
        builder.with_platform_verifier().ok()?
    }
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let builder = reqwest::Client::builder();
    let builder = if fixture {
        builder
    } else {
        builder.dns_resolver(Arc::new(PublicOnly {
            lookups: Arc::new(Semaphore::new(LOOKUPS)),
        }))
    };
    builder
        .use_preconfigured_tls(tls)
        // Redirects are checked hop-by-hop in `download_one` so one pooled client enforces
        // each message's own tracker-key refusal set while keeping connections warm across mail.
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .no_proxy()
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .user_agent("Mozilla/5.0")
        .build()
        .ok()
}

struct PublicOnly {
    lookups: Arc<Semaphore>,
}

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        let lookups = self.lookups.clone();
        Box::pin(async move {
            let found = look_up(lookups, move || {
                use std::net::ToSocketAddrs;
                (host.as_str(), 443)
                    .to_socket_addrs()
                    .map(|a| a.collect::<Vec<_>>())
            })
            .await?;
            if found.is_empty() || found.iter().any(|a| inbox_domain::refused_address(a.ip())) {
                return Err("refused: the name resolves to a private or local address".into());
            }
            let addrs: reqwest::dns::Addrs = Box::new(found.into_iter());
            Ok(addrs)
        })
    }
}

/// Runs one name lookup on a blocking thread. A download that gives up can't stop a lookup that
/// has started, so the permit goes with the lookup and comes back when that really ends.
async fn look_up(
    lookups: Arc<Semaphore>,
    find: impl FnOnce() -> std::io::Result<Vec<std::net::SocketAddr>> + Send + 'static,
) -> std::result::Result<Vec<std::net::SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
    let permit = lookups.acquire_owned().await?;
    let found = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        find()
    });
    Ok(found.await??)
}

fn read_policy(profile_dir: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(profile_dir.join(POLICY_FILE)).ok()?;
    match text.trim() {
        "0" | "false" => Some(false),
        "1" | "true" => Some(true),
        _ => None,
    }
}

fn write_policy(profile_dir: &Path, on: bool) {
    let tmp = profile_dir.join(format!("{POLICY_FILE}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, if on { b"1
" } else { b"0
" }).is_ok() {
        #[cfg(windows)]
        let r = inbox_platform::atomic_replace(&tmp, &profile_dir.join(POLICY_FILE));
        #[cfg(not(windows))]
        let r = std::fs::rename(&tmp, profile_dir.join(POLICY_FILE));
        if r.is_err() {
            let _removed = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::Condvar;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// Jobs that stay on their thread until the gate opens, counted as they start.
    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        opened: Condvar,
        started: AtomicUsize,
    }

    impl Gate {
        fn park(&self) {
            self.started.fetch_add(1, SeqCst);
            let open = self.open.lock().unwrap();
            drop(self.opened.wait_while(open, |open| !*open).unwrap());
        }

        fn open(&self) {
            *self.open.lock().unwrap() = true;
            self.opened.notify_all();
        }

        /// How many have started, once `n` have or five seconds are up.
        async fn started(&self, n: usize) -> usize {
            let until = Instant::now() + Duration::from_secs(5);
            while self.started.load(SeqCst) < n && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            self.started.load(SeqCst)
        }
    }

    /// A name server that never answers: each picture gives up on its lookup, but the lookup
    /// keeps its thread. Sign-in, the daily check and the rest must still get theirs.
    #[test]
    fn stuck_picture_lookups_leave_threads_for_other_work() {
        let runtime = io_runtime().unwrap();
        let (stuck, others) = (Arc::new(Gate::default()), Arc::new(Gate::default()));
        let lookups = Arc::new(Semaphore::new(LOOKUPS));
        let address = std::net::SocketAddr::from(([192, 0, 2, 1], 443));

        let (gave_up, at_once, beside, in_all, after) = runtime.block_on(async {
            let mut pictures = JoinSet::new();
            for _ in 0..MAX_URLS_PER_MESSAGE {
                let (stuck, lookups) = (stuck.clone(), lookups.clone());
                pictures.spawn(async move {
                    let find = move || {
                        stuck.park();
                        Ok(Vec::new())
                    };
                    tokio::time::timeout(Duration::from_millis(50), look_up(lookups, find))
                        .await
                        .is_err()
                });
            }
            let gave_up = pictures.join_all().await;
            let at_once = stuck.started(LOOKUPS).await;

            // Four other jobs, all on a thread at the same moment.
            let mut jobs = JoinSet::new();
            for _ in 0..4 {
                let others = others.clone();
                jobs.spawn_blocking(move || others.park());
            }
            let beside = others.started(4).await;

            // The name server is back: nothing abandoned runs late, and lookups work again.
            others.open();
            stuck.open();
            jobs.join_all().await;
            let after = tokio::time::timeout(
                Duration::from_secs(5),
                look_up(lookups, move || Ok(vec![address])),
            )
            .await;
            (gave_up, at_once, beside, stuck.started.load(SeqCst), after)
        });

        assert_eq!(gave_up, [true; MAX_URLS_PER_MESSAGE]);
        assert_eq!((at_once, beside, in_all), (4, 4, 4));
        assert_eq!(after.unwrap().unwrap(), [address]);
    }
}
