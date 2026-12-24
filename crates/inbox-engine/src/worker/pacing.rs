use super::*;
use s::download::{self, Download};
use std::{future::Future, pin::Pin, sync::Mutex};

/// One non-bursting clock for all background readers of this engine. No lock held over IO.
#[derive(Default)]
pub(super) struct Link {
    next: Mutex<Option<Instant>>,
    pub busy: watch::Sender<bool>,
}
#[derive(Default)]
pub(super) struct Cooldown {
    until: Option<Instant>,
    attempts: u32,
}
impl Cooldown {
    pub fn remaining(&self) -> Duration {
        self.until.map_or(Duration::ZERO, |t| t.saturating_duration_since(Instant::now()))
    }
    pub fn slow(&mut self, hint: Option<u64>) -> Duration {
        let wait = hint.map(Duration::from_secs).unwrap_or_else(|| download::retry_delay(self.attempts))
            .max(Duration::from_millis(100)).max(self.remaining());
        self.attempts = self.attempts.saturating_add(1);
        // Some proxies send a huge unsigned Retry-After. Keep the account waiting rather
        // than overflowing Instant when computing the scheduler's next wakeup.
        let wait = wait.min(Duration::from_secs(100 * 365 * 86400));
        self.until = Some(Instant::now() + wait);
        wait
    }
    pub fn recovering(&self) -> bool { self.attempts > 0 }
}
/// What a person asks for waits while a page is stored: one that takes longer than this is followed by
/// smaller ones.
const STORED_WITHIN: Duration = Duration::from_millis(100);
/// Windows that went well before the next is twice as large: at first, and after one that didn't.
const CALM: [u32; 2] = [2, 16];
struct State {
    floor: Option<Duration>,
    slow_until: Instant,
    /// How many messages the next window asks for (`stored`).
    window: usize,
    calm: u32,
    /// None: not again in this job.
    grow_after: Option<u32>,
}
impl State {
    fn smaller(&mut self) {
        self.window = (self.window / 2).max(download::WINDOW);
        self.calm = 0;
        self.grow_after = self.grow_after.map(|_| CALM[1]);
    }
}
pub(super) struct Backfill {
    shared: Arc<Link>,
    pub progress: Arc<download::Progress>,
    state: Mutex<State>,
    rate: usize,
}
impl Backfill {
    pub fn new(shared: Arc<Link>, gmail_imap: bool) -> Self {
        Self { shared, progress: Arc::default(), state: Mutex::new(State { floor: None, slow_until: Instant::now(), window: download::WINDOW, calm: 0, grow_after: Some(CALM[0]) }),
            rate: if gmail_imap { download::GMAIL_IMAP_RATE } else { download::BYTES_PER_SECOND } }
    }
    /// Bytes already read, counted on the shared clock without waiting: the next background read
    /// waits for them instead (a read whose answer is wanted now, as list previews are).
    pub fn charge(&self, bytes: usize) {
        let charge = Duration::from_secs_f64(bytes as f64 / self.rate as f64);
        let mut next = self.shared.next.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        *next = Some(next.unwrap_or(now).max(now) + charge);
    }
    pub fn window(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.slow_until > Instant::now() { 2 } else { state.window }
    }
    /// A window of older IMAP mail is stored, which took this long. The bytes a second stay limited
    /// as they are (`wait`); only the questions become fewer. (Gmail's windows stay as they are.)
    pub fn stored(&self, took: Duration) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.slow_until > Instant::now() { return }
        if took > STORED_WITHIN { return state.smaller() }
        state.calm = state.calm.saturating_add(1);
        if state.grow_after.is_some_and(|n| state.calm >= n) {
            state.window = (state.window * 2).min(download::WINDOW_MOST);
            state.calm = 0;
        }
    }
    fn slow(&self) -> bool {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).slow_until > Instant::now()
    }
}
impl Download for Backfill {
    fn wait(&self, bytes: usize) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            if bytes > 0 {
                let rate = if self.slow() { self.rate / 2 } else { self.rate };
                let charge = Duration::from_secs_f64(bytes as f64 / rate as f64);
                let until = {
                    let mut next = self.shared.next.lock().unwrap_or_else(|p| p.into_inner());
                    let now = Instant::now();
                    let end = next.unwrap_or(now).max(now) + charge;
                    *next = Some(end);
                    end
                };
                let _wait = self.progress.waiting(download::Wait::Budget);
                tokio::time::sleep_until(until.into()).await;
            }
            let mut priority = self.shared.busy.subscribe();
            let _wait = self.progress.waiting(download::Wait::Foreground);
            let _ready = priority.wait_for(|busy| !busy).await;
        })
    }
    fn response(&self, elapsed: Duration) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let floor = state.floor.map_or(elapsed, |f| f.min(elapsed));
        state.floor = Some(floor);
        if elapsed > floor * 2 + Duration::from_millis(40) {
            // (A larger question may take longer to answer: once for each time it slows down.)
            if state.slow_until <= Instant::now() { state.smaller() }
            state.slow_until = state.slow_until.max(Instant::now() + Duration::from_secs(10));
        }
    }
    fn throttled(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.slow_until = Instant::now() + Duration::from_secs(60);
        // The server said it is too much.
        state.window = download::WINDOW;
        state.grow_after = None;
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    const QUICK: Duration = Duration::from_millis(20);
    fn windows(pace: &Backfill, n: usize) -> Vec<usize> {
        (0..n).map(|_| { let window = pace.window(); pace.stored(QUICK); window }).collect()
    }
    /// The ten seconds of a slow server are over.
    fn later(pace: &Backfill) {
        pace.state.lock().unwrap_or_else(|p| p.into_inner()).slow_until = Instant::now();
    }

    #[test]
    fn windows_grow_while_all_goes_well() {
        let pace = Backfill::new(Arc::default(), false);
        assert_eq!(windows(&pace, 8), [8, 8, 16, 16, 32, 32, 64, 64]);
        assert_eq!(windows(&pace, 100), [64; 100]);
        // Gmail's pages are never reported as stored: eight, always.
        assert_eq!(Backfill::new(Arc::default(), true).window(), download::WINDOW);
    }
    #[test]
    fn a_slow_disk_makes_them_smaller_but_never_smaller_than_before() {
        let pace = Backfill::new(Arc::default(), false);
        windows(&pace, 8);
        for size in [32, 16, 8, 8] {
            pace.stored(STORED_WITHIN * 2);
            assert_eq!(pace.window(), size);
        }
        // Then carefully up again.
        assert_eq!(windows(&pace, 17)[15..], [8, 16]);
    }
    #[test]
    fn a_slow_server_is_asked_for_two_and_then_for_less_than_before() {
        let pace = Backfill::new(Arc::default(), false);
        windows(&pace, 8);
        pace.response(Duration::from_millis(100));
        for _ in 0..3 {
            pace.response(Duration::from_millis(900));
            pace.stored(QUICK);
            assert_eq!(pace.window(), 2);
        }
        later(&pace);
        assert_eq!(pace.window(), 32);
    }
    #[test]
    fn a_server_that_says_it_is_too_much_is_asked_as_before() {
        let pace = Backfill::new(Arc::default(), false);
        windows(&pace, 8);
        pace.throttled();
        assert_eq!(pace.window(), 2);
        later(&pace);
        assert_eq!(windows(&pace, 100), [download::WINDOW; 100]);
    }
}
