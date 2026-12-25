//! Read-only inventory policy. The engine supplies the asynchronous wait; source types stay
//! usable without a runtime (including wasm). Wire sizes exclude TLS and TCP framing.
use std::{future::Future, pin::Pin, time::{Duration, SystemTime, UNIX_EPOCH}};

pub trait Download: Send + Sync {
    /// Before dispatch (zero), or after receiving a chunk of this many bytes.
    fn wait(&self, bytes: usize) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    /// Time to first response bytes, excluding local quota and bandwidth waits.
    fn response(&self, elapsed: Duration);
    fn throttled(&self);
}

/// Observations of one inventory job. Concurrent Gmail reads can wait independently;
/// cancelling one drops its wait without disturbing another account or its replacement job.
#[derive(Clone, Copy)]
pub struct Observation {
    pub stage: &'static str,
    pub position: Option<(usize, usize)>,
    pub estimate: Option<usize>,
    pub slow_until: Option<std::time::Instant>,
    sample: Option<StageSample>,
    waits: [usize; 2],
    /// The server took the sign-in.
    pub let_in: bool,
}

#[derive(Clone, Copy)]
struct StageSample {
    name: &'static str,
    total: usize,
    start: usize,
    last: usize,
    since: std::time::Instant,
}

#[derive(Clone, Copy)]
pub enum Wait { Budget, Foreground }

impl Observation {
    pub fn stage_seconds_left(&self) -> Option<u64> {
        let (done, total) = self.position?;
        let sample = self.sample?;
        let elapsed = sample.since.elapsed().as_secs_f64();
        if done <= sample.start || done >= total || elapsed < 1.0 { return None }
        Some(((total - done) as f64 * elapsed / (done - sample.start) as f64).ceil() as u64)
    }
    pub fn waiting(&self) -> Option<&'static str> {
        if self.slow_until.is_some_and(|t| t > std::time::Instant::now()) { Some("serverSlowdown") }
        else if self.waits[Wait::Foreground as usize] != 0 { Some("foregroundWork") }
        else if self.waits[Wait::Budget as usize] != 0 { Some("budget") }
        else { None }
    }
}

pub struct Progress(std::sync::Mutex<Observation>);
impl Default for Progress {
    fn default() -> Self {
        Self(std::sync::Mutex::new(Observation { stage: "connect", position: None, estimate: None, slow_until: None, sample: None, waits: [0; 2], let_in: false }))
    }
}
impl Progress {
    fn lock(&self) -> std::sync::MutexGuard<'_, Observation> { self.0.lock().unwrap_or_else(|p| p.into_inner()) }
    pub fn snapshot(&self) -> Observation { *self.lock() }
    pub fn stage(&self, stage: &'static str, position: Option<(usize, usize)>) {
        let mut state = self.lock();
        // EXAMINE and commit sit between two pages of the same measured stage.
        // Keep the sample across those boundaries, but only expose it with a position.
        if let Some((done, total)) = position {
            match &mut state.sample {
                Some(s) if s.name == stage && s.total == total && done >= s.last => s.last = done,
                _ => state.sample = Some(StageSample { name: stage, total, start: done, last: done, since: std::time::Instant::now() }),
            }
        }
        state.stage = stage;
        state.position = position;
    }
    pub fn let_in(&self) { self.lock().let_in = true; }
    pub fn estimate(&self, total: usize) { self.lock().estimate = Some(total); }
    pub fn slowdown(&self, until: std::time::Instant) {
        let mut state = self.lock();
        state.slow_until = state.slow_until.max(Some(until));
    }
    pub fn waiting(&self, reason: Wait) -> Waiting<'_> {
        self.lock().waits[reason as usize] += 1;
        Waiting(self, reason)
    }
}
pub struct Waiting<'a>(&'a Progress, Wait);
impl Drop for Waiting<'_> {
    fn drop(&mut self) { self.0.lock().waits[self.1 as usize] -= 1; }
}

pub const RECENT_MS: i64 = 21 * 86_400_000;
pub const WINDOW: usize = 8;
pub const WINDOW_PAUSE: Duration = Duration::from_millis(80);
/// Shared by all accounts: about 1 Mbit/s at most on old metadata. Idle credit never accrues.
pub const BYTES_PER_SECOND: usize = 128 * 1024;
// Provider limits reviewed 2026-11-30:
// https://support.google.com/a/answer/1071518 — Workspace IMAP download 2,500 MB/day.
// 20 KiB/s sustained is 1.77 GB/day, leaving room for foreground reads and other clients.
// https://support.google.com/mail/answer/7126229 — 15 simultaneous IMAP connections;
// one serial inventory session per account, separate from IDLE and interactive sessions.
// Apple publishes no numeric concurrent IMAP allowance in https://support.apple.com/102525.
// Exchange uses IMAP here, not Graph (no Graph quota units). On the identity endpoint,
// https://learn.microsoft.com/entra/identity-platform/reference-error-codes recommends
// obeying Retry-After on 429 and backing off on transient server errors, including 503.
pub const GMAIL_IMAP_RATE: usize = 20 * 1024;
/// What an account reads from Gmail by IMAP before that rate applies, each time the engine runs:
/// a new account's newest few thousand messages in a minute rather than an hour. It comes out of
/// the 700 MB a day the rate leaves unused.
pub const GMAIL_IMAP_HEAD_START: usize = 32 * 1024 * 1024;
// https://developers.google.com/workspace/gmail/api/reference/quota (2026-11-30):
// 6,000 units/user/project/minute; 1,200,000/project/minute. Metadata messages.get: 20,
// full: 60, messages.list: 5, history.list: 2. Use less to leave interactive headroom.
pub const GMAIL_UNIT_REFILL: u64 = 93;
pub const GMAIL_PROJECT_UNITS_PER_SECOND: u32 = 15_000;

/// Equal jitter from one to two seconds initially, growing up to five minutes.
/// Retry-After takes precedence; a server-provided time is never jittered down.
pub fn retry_delay(attempt: u32) -> Duration {
    let ceiling = Duration::from_secs((2u64 << attempt.min(8)).min(300));
    let half_ms = ceiling.as_millis() as u64 / 2;
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_nanos();
    Duration::from_millis(half_ms + u64::from(nanos) % (half_ms + 1))
}
