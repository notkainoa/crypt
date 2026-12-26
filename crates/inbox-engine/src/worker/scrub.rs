//! A slow scrub at idle: one table a quiet minute checked by SQLite (quick_check of that table
//! and its indexes, on its own read-only connection, off the worker), every table in turn, so a
//! damaged page nobody reads is found before something needs it; then a day's rest. Reported as
//! DirectoryPage.damaged, with the check marker for the next start. Not in Low Power Mode or on
//! battery below half, where the system says so (pmset on the Mac, the platform's power state on
//! Windows and Linux).
use super::*;
use std::time::SystemTime;

struct Scrub {
    tables: Vec<String>,
    at: usize,
    last: Option<Instant>,
    running: bool,
    power: Option<(Instant, bool)>,
    passes: u32,
    /// When the last pass came to its end.
    ended: Option<SystemTime>,
}
static SCRUB: std::sync::Mutex<Scrub> = std::sync::Mutex::new(Scrub { tables: vec![], at: 0, last: None, running: false, power: None, passes: 0, ended: None });
const EVERY: Duration = Duration::from_secs(60);
/// From the end of a pass to the next one.
const REST: Duration = Duration::from_secs(86_400);
/// Messages with facts may be left without their authenticated domain; one fill at a time.
static AUTH_LEFT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static FILLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Messages may be left for the schema.org pass (until a pass finds none).
static MARKUP_LEFT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// The scrub may run on this power: on AC, or on battery at half or more, not in Low Power
/// Mode. Read at most every 10 minutes.
fn power_ok(s: &mut Scrub) -> bool {
    if let Some((_, ok)) = s.power.filter(|(t, _)| t.elapsed() < Duration::from_secs(600)) {
        return ok;
    }
    let ok = if cfg!(target_os = "macos") {
        let batt = std::process::Command::new("/usr/bin/pmset").args(["-g", "batt"]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let low_power = std::process::Command::new("/usr/bin/pmset").arg("-g").output().ok().is_some_and(|o| String::from_utf8_lossy(&o.stdout).lines().any(|l| l.split_whitespace().collect::<Vec<_>>() == ["lowpowermode", "1"]));
        let on_battery = batt.contains("'Battery Power'");
        let percent = batt.split(|c: char| c.is_whitespace() || c == ';').find_map(|w| w.strip_suffix('%').and_then(|v| v.parse::<u32>().ok())).unwrap_or(100);
        !low_power && !(on_battery && percent < 50)
    } else if cfg!(any(target_os = "windows", target_os = "linux")) {
        inbox_platform::scrub_power_ok()
    } else {
        true
    };
    s.power = Some((Instant::now(), ok));
    ok
}
impl Scrub {
    /// Every table was checked less than a day ago. By the wall clock, which goes on while the
    /// computer sleeps (Instant stands still on the Mac and Linux: a laptop would rest for days).
    /// A clock set back to before the pass ended means nothing is known: not resting.
    fn resting(&self, wall: SystemTime) -> bool {
        self.at >= self.tables.len() && self.ended.is_some_and(|t| wall.duration_since(t).is_ok_and(|e| e < REST))
    }
    /// The table to check now, if any: one a minute, in order, and a rest after the last. A test
    /// (`test`) waits for neither.
    fn next(&mut self, now: Instant, wall: SystemTime, test: bool, power: impl FnOnce(&mut Self) -> bool, tables: impl FnOnce() -> Result<Vec<String>>) -> Option<String> {
        if !test && (self.last.is_some_and(|t| now.saturating_duration_since(t) < EVERY) || self.resting(wall)) {
            return None;
        }
        self.last = Some(now);
        if !power(self) {
            return None;
        }
        if self.at >= self.tables.len() {
            let t = tables().ok()?;
            if !self.tables.is_empty() {
                self.passes += 1;
            }
            self.tables = t;
            self.at = 0;
        }
        let table = self.tables.get(self.at).cloned()?;
        self.at += 1;
        if self.at >= self.tables.len() {
            self.ended = Some(wall);
        }
        Some(table)
    }
}
impl Worker {
    /// After Ready, once a day at most: SQLite's quick check over the whole file, off the
    /// worker, so damage no read of this session would meet is found and repaired in this
    /// session (round 8), not when a read happens to land on it.
    pub(super) fn launch_check(&mut self) {
        let dir = self.dir.clone();
        let stamp = dir.join(inbox_store::salvage::LAST_CHECK);
        let due = std::fs::metadata(&stamp).and_then(|m| m.modified()).map_or(true, |t| t.elapsed().map_or(true, |e| e > Duration::from_secs(86_400)));
        if !due || crate::api::DAMAGED.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        // Track the SQLite reader itself. Aborting an async wrapper on quit detached
        // its blocking read, lost the completion stamp and raced the WAL checkpoint.
        self.jobs.spawn_blocking(move || {
            if inbox_store::salvage::whole_ok(&dir) {
                crate::log::ok_or_note("marker not written", std::fs::write(&stamp, b""));
            } else {
                crate::api::note_damage();
            }
            Done::LaunchChecked
        });
    }
    /// Messages that carry schema.org facts but were synced before Authentication-Results was
    /// read: their headers read again, 50 an account a quiet turn (Gmail: messages.get with
    /// metadata, 5 units each). Until then their match is unknown and nothing is offered.
    fn auth_fill(&mut self) {
        if !AUTH_LEFT.load(std::sync::atomic::Ordering::Relaxed) || FILLING.load(std::sync::atomic::Ordering::Relaxed) || self.accounts.values().any(|w| w.job.is_some()) || self.path == NetworkPath::Offline {
            return;
        }
        let mut todo = None;
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            if self.down.contains(&a) {
                continue;
            }
            match self.store.markup_without_auth(&a, 50) {
                Ok(v) if !v.is_empty() => {
                    todo = Some((a, v));
                    break;
                }
                _ => {}
            }
        }
        let Some((a, entries)) = todo else {
            AUTH_LEFT.store(false, std::sync::atomic::Ordering::Relaxed);
            return;
        };
        let Ok(remote) = self.remote(&a) else { return };
        let dir = self.dir.clone();
        FILLING.store(true, std::sync::atomic::Ordering::Relaxed);
        self.jobs.spawn(async move {
            let result = caught("look", async {
                let (src, _, _) = remote.open_source(&dir, false).await?;
                let mut got = vec![];
                for e in entries {
                    match src.compose_headers(&e).await {
                        Ok(h) => got.push((e, Some(h))),
                        // Gone from the server: nothing to read, marked read all the same.
                        Err(x) if x.not_found() => got.push((e, None)),
                        Err(x) if got.is_empty() => return Err(Fault::from(x)),
                        Err(_) => break,
                    }
                }
                Ok(got)
            })
            .await;
            Done::AuthFill { a, result }
        });
    }
    pub(super) fn finish_auth_fill(&mut self, a: String, result: Result<Vec<(String, Option<inbox_source::MailHeaders>)>>) {
        FILLING.store(false, std::sync::atomic::Ordering::Relaxed);
        let got = match result {
            Ok(got) => got,
            Err(f) => {
                // The same headers would be asked for again at once, and nobody waits for them: at the next
                // start. (A server that can't be reached is waited for elsewhere.)
                if !f.unavailable() {
                    AUTH_LEFT.store(false, std::sync::atomic::Ordering::Relaxed);
                }
                return;
            }
        };
        let mut keys = vec![];
        for (e, h) in got {
            let none = inbox_source::MailHeaders { unsubscribe: None, unsubscribe_post: false, bcc: vec![], delivery_addresses: Default::default(), mid: String::new(), refs: vec![], reply_to: vec![], subject: String::new(), signals: Default::default(), authenticated: None };
            let r = match &h {
                Some(h) => self.store.refresh_headers(&a, &e, h),
                None => self.store.refresh_headers(&a, &e, &none),
            };
            if r.is_ok()
                && let Ok(Some(t)) = self.store.conversation_for(&a, &e)
            {
                keys.push(Key::new(&a, &t));
            }
        }
        crate::log::ok_or_note("change not announced", self.changed(vec![a], keys, false, false, true, false));
    }
    pub(super) fn idle_scrub(&mut self) {
        // The schema.org pass over HTML already here, 50 messages a quiet turn, until none left.
        if MARKUP_LEFT.load(std::sync::atomic::Ordering::Relaxed) && !self.accounts.values().any(|w| w.job.is_some()) {
            match self.store.markup_pass(50) {
                Ok((0, _)) => MARKUP_LEFT.store(false, std::sync::atomic::Ordering::Relaxed),
                Ok((_, found)) if found > 0 => {
                    crate::log::ok_or_note("change not announced", self.changed(vec![], vec![], false, false, true, false));
                }
                Ok(_) => {}
                Err(e) => {
                    let _noted = Fault::from(e); // the conversion notes a full disk or damage, all that is wanted here
                    MARKUP_LEFT.store(false, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        self.auth_fill();
        let test = self.fixture && inbox_source::lab_var_os!("INBOX_TEST_SCRUB_NOW").is_some();
        let mut s = SCRUB.lock().unwrap_or_else(|p| p.into_inner());
        if s.running || self.accounts.values().any(|w| w.job.is_some()) || crate::api::DAMAGED.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        // The conversion to a Fault notes a full disk or damage, all that is wanted of an error here.
        let Some(table) = s.next(Instant::now(), SystemTime::now(), test, power_ok, || self.store.scrub_tables().map_err(Fault::from)) else { return };
        s.running = true;
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            let ok = tokio::task::spawn_blocking(move || inbox_store::salvage::check_table(&dir, &table)).await.ok().and_then(|r| r.ok()).unwrap_or(true);
            Done::Scrubbed { ok }
        });
    }
    pub(super) fn finish_scrub(&mut self, ok: bool) {
        SCRUB.lock().unwrap_or_else(|p| p.into_inner()).running = false;
        if !ok {
            // As a damaged read does: the directory says so, the next start checks and repairs.
            crate::api::note_damage();
            crate::log::ok_or_note("change not announced", self.changed(vec![], vec![], true, false, false, false));
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_store::{Store, salvage::check_table};
    use std::path::PathBuf;

    const MINUTE: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(3600);

    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!("inbox-engine-scrub-{name}-{}-{stamp}", std::process::id())))
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fresh() -> Scrub {
        Scrub { tables: vec![], at: 0, last: None, running: false, power: None, passes: 0, ended: None }
    }
    /// A made-up computer: its two clocks, and what the scrub asked of it.
    struct Desk {
        now: Instant,
        wall: SystemTime,
        tables: Vec<String>,
        plugged: bool,
        power_asked: usize,
    }
    impl Desk {
        fn new(tables: &[&str]) -> Self {
            // Far from the clocks' beginnings, so a test may set the wall clock back.
            Self { now: Instant::now(), wall: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000), tables: tables.iter().map(|t| (*t).to_owned()).collect(), plugged: true, power_asked: 0 }
        }
        /// Awake and quiet for this long.
        fn pass(&mut self, d: Duration) {
            self.now += d;
            self.wall += d;
        }
        fn turn(&mut self, s: &mut Scrub, test: bool) -> Option<String> {
            let (tables, plugged, asked) = (self.tables.clone(), self.plugged, &mut self.power_asked);
            s.next(self.now, self.wall, test, |_| { *asked += 1; plugged }, || Ok(tables))
        }
        /// A turn each quiet minute: the tables checked.
        fn quiet(&mut self, s: &mut Scrub, minutes: usize) -> Vec<String> {
            let mut seen = vec![];
            for _ in 0..minutes {
                seen.extend(self.turn(s, false));
                self.pass(MINUTE);
            }
            seen
        }
    }

    #[test]
    fn a_quiet_day_checks_each_table_once() {
        let dir = Profile::new("day");
        let mut store = Store::create(&dir.0, None, true).expect("create");
        // As the worker sets a profile up, so these are the tables a real one has.
        crate::worker::damage::setup(&store).expect("setup");
        store.enable_projection(0).expect("projection");
        let tables = store.scrub_tables().expect("tables");
        let names: Vec<&str> = tables.iter().map(String::as_str).collect();

        // As it was: no pass is remembered, so the next begins at once.
        let (mut desk, mut s, mut before) = (Desk::new(&names), fresh(), 0);
        for _ in 0..24 * 60 {
            s.ended = None;
            before += desk.quiet(&mut s, 1).len();
        }
        let power_before = desk.power_asked;

        let (mut desk, mut s) = (Desk::new(&names), fresh());
        let checked = desk.quiet(&mut s, 24 * 60);
        println!("24 quiet hours, {} tables: {before} checks before, {} after; power asked {power_before} times before, {} after", tables.len(), checked.len(), desk.power_asked);
        assert_eq!(before, 24 * 60);
        assert_eq!(checked, tables, "every table once, in order");
        assert_eq!(desk.power_asked, tables.len(), "a rest doesn't ask about power");
        for t in &checked {
            assert!(check_table(&dir.0, t).expect("check"), "{t}");
        }
    }

    #[test]
    fn the_next_pass_begins_a_day_after_the_last_ended() {
        let (mut desk, mut s) = (Desk::new(&["a", "b", "c"]), fresh());
        assert_eq!(desk.quiet(&mut s, 3), ["a", "b", "c"]);
        // The clock stands a minute after "c". A table made meanwhile is in the next pass.
        desk.tables.push("d".into());
        assert!(desk.quiet(&mut s, 24 * 60 - 1).is_empty());
        assert_eq!(desk.quiet(&mut s, 24 * 60), ["a", "b", "c", "d"]);
    }

    #[test]
    fn an_interrupted_pass_goes_on_where_it_was() {
        let (mut desk, mut s) = (Desk::new(&["a", "b", "c", "d"]), fresh());
        assert_eq!(desk.quiet(&mut s, 2), ["a", "b"]);
        // Someone at work for two days: no turns at all.
        desk.pass(48 * HOUR);
        assert_eq!(desk.quiet(&mut s, 1), ["c"]);
        // On a low battery: turns, but no checks, and no place lost.
        desk.plugged = false;
        assert!(desk.quiet(&mut s, 30 * 60).is_empty());
        desk.plugged = true;
        assert_eq!(desk.quiet(&mut s, 60), ["d"]);
    }

    #[test]
    fn neither_sleep_nor_a_changed_clock_stops_the_scrub() {
        let ended = || {
            let (mut desk, mut s) = (Desk::new(&["a", "b"]), fresh());
            assert_eq!(desk.quiet(&mut s, 2), ["a", "b"]);
            (desk, s)
        };
        // Asleep for a day: only the wall clock went on.
        let (mut desk, mut s) = ended();
        desk.wall += 24 * HOUR;
        assert_eq!(desk.quiet(&mut s, 10), ["a", "b"]);
        // Set back a year, to before the pass ended: checked again at once, then a day's rest.
        let (mut desk, mut s) = ended();
        desk.wall -= 365 * 24 * HOUR;
        assert_eq!(desk.quiet(&mut s, 24 * 60), ["a", "b"]);
        assert_eq!(desk.quiet(&mut s, 60), ["a", "b"]);
        // Set back within the rest: longer by as much, never more than a day from the change.
        let (mut desk, mut s) = ended();
        desk.pass(20 * HOUR);
        assert!(desk.turn(&mut s, false).is_none());
        desk.wall -= 20 * HOUR;
        assert!(desk.quiet(&mut s, 23 * 60).is_empty());
        assert_eq!(desk.quiet(&mut s, 2 * 60), ["a", "b"]);
        // Set a year ahead and, after a pass there, right again.
        let (mut desk, mut s) = ended();
        desk.wall += 365 * 24 * HOUR;
        assert_eq!(desk.quiet(&mut s, 60), ["a", "b"]);
        desk.wall -= 365 * 24 * HOUR;
        assert_eq!(desk.quiet(&mut s, 60), ["a", "b"]);
    }

    #[test]
    fn a_failed_list_of_tables_is_asked_again_and_a_test_waits_for_nothing() {
        let (mut desk, mut s) = (Desk::new(&["a", "b"]), fresh());
        assert!(s.next(desk.now, desk.wall, false, |_| true, || Err(Fault::Storage)).is_none());
        desk.pass(MINUTE);
        assert_eq!(desk.quiet(&mut s, 60), ["a", "b"]);
        // INBOX_TEST_SCRUB_NOW: no minute between, no rest.
        let seen: Vec<String> = (0..4).filter_map(|_| desk.turn(&mut s, true)).collect();
        assert_eq!(seen, ["a", "b", "a", "b"]);
    }
}
