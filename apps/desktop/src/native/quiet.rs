//! Quiet hours, kept by whoever is there to tell of new mail: the app while it runs (`watch`),
//! the service while it doesn't (`away`). Both sort what arrives by the same rules (`sort`) into
//! one file (`Keeper`), so what one held the other sums up, once.
//!
//! The file also says how far through the arrivals the holding has got (`QuietHold::after`): the
//! one that takes over goes on from there rather than from the newest, so mail that came in
//! between is held too. It's read, changed and written under a lock. The service asks again,
//! holding the lock, whether the app has started, and leaves the arrivals to it if it has.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use inbox_api::{Arrival, Key};
use inbox_core::{HeldArrival, QuietHold, QuietHours, QuietSummary};

use super::watch::{PageRow, QuietDecision, evaluate_quiet_hours};

const FILE: &str = "quiet-hold.json";
const LOCK: &str = "quiet-hold.lock";
/// Rows `Command::Summaries` answers at most.
const ROWS: usize = 500;

/// Where what's held is kept; with no path (a headless run) nothing is.
#[derive(Clone, Debug, Default)]
pub(crate) struct Keeper {
    dir: Option<PathBuf>,
    /// The same for every copy of this keeper.
    memory: Arc<Mutex<Memory>>,
}

/// What this process last knew was held, for when the file can't be written or read: a full disk
/// or a damaged file then loses nothing while the process runs.
#[derive(Debug, Default)]
struct Memory {
    hold: QuietHold,
    /// The file doesn't have it yet: it's written with the next change or look.
    unsaved: bool,
}

impl Keeper {
    /// Beside the preferences, in a file of its own: the app writes its preferences whole from
    /// what it read at launch, which would undo what the service wrote.
    pub(crate) fn beside(prefs: &rune::prefs::Prefs) -> Keeper {
        Keeper::at(prefs.path().and_then(Path::parent).map(Path::to_path_buf))
    }

    fn at(dir: Option<PathBuf>) -> Keeper {
        Keeper { dir, memory: Arc::default() }
    }

    /// What's held now.
    pub(crate) fn read(&self) -> QuietHold {
        let Some(dir) = self.dir.as_deref() else { return QuietHold::default() };
        load(dir, &self.memory.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Changes what's held, with the other process kept out meanwhile.
    pub(crate) fn with<T>(&self, change: impl FnOnce(&mut QuietHold) -> T) -> T {
        let Some(dir) = self.dir.as_deref() else {
            return change(&mut QuietHold::default());
        };
        // A lock that can't be had (a read-only folder) doesn't stop the look.
        let lock = std::fs::create_dir_all(dir).and_then(|()| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(LOCK)));
        let locked = lock.as_ref().is_ok_and(|f| f.lock().is_ok());
        let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let mut hold = load(dir, &memory);
        let before = hold.clone();
        let answer = change(&mut hold);
        if memory.unsaved || hold != before {
            let saved = save(dir, &hold);
            if let Err(e) = &saved {
                eprintln!("inbox: what quiet hours hold not saved: {e}");
            }
            memory.unsaved = saved.is_err();
        }
        memory.hold = hold;
        if locked && let Ok(f) = &lock {
            let _unlocked = f.unlock();
        }
        answer
    }
}

/// The file's, where it can be read. No file is nothing held: the last of it was said.
fn load(dir: &Path, memory: &Memory) -> QuietHold {
    if memory.unsaved {
        return memory.hold.clone();
    }
    match std::fs::read(dir.join(FILE)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => QuietHold::default(),
        read => read.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| memory.hold.clone()),
    }
}

/// Whole or not at all, a power cut included: written beside it, flushed to the disk and renamed.
/// Nothing held is no file.
fn save(dir: &Path, hold: &QuietHold) -> std::io::Result<()> {
    use std::io::Write as _;
    let path = dir.join(FILE);
    if *hold == QuietHold::default() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let new = dir.join(format!("{FILE}.new"));
    let mut file = std::fs::File::create(&new)?;
    file.write_all(&serde_json::to_vec(hold)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&new, &path)
}

/// How far one reader of the arrivals has got.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Place {
    /// The newest arrival's number, once learnt (the first look only learns it).
    pub(crate) last: Option<i64>,
    /// `last` is where the other one left off: what came since is only looked at for what quiet
    /// hours should have held.
    taken_over: bool,
}

/// What a look brought from the arrivals.
pub(crate) struct Fed {
    pub(crate) arrivals: Vec<Arrival>,
    pub(crate) last: i64,
    taken_over: bool,
}

impl Place {
    /// Goes on from where the other left off, where quiet hours have got to a place at all.
    pub(crate) fn take_over(&mut self, schedule: &QuietHours, hold: &QuietHold) {
        if schedule.enabled && let Some(after) = hold.after {
            *self = Place { last: Some(after), taken_over: true };
        }
    }

    /// The feed answered. True beside it where this wasn't the first look, which only learns
    /// where the feed is and brings nothing.
    pub(crate) fn fed(&mut self, arrivals: Vec<Arrival>, last: i64) -> (Fed, bool) {
        let primed = self.last.is_some();
        let fed = Fed { arrivals: if primed { arrivals } else { Vec::new() }, last, taken_over: self.taken_over };
        *self = Place { last: Some(last), taken_over: false };
        (fed, primed)
    }
}

/// What an arrival is to quiet hours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// It wouldn't notify at any hour.
    Nothing,
    /// A sign-in code or link: it comes through. Someone is waiting for it, it's no use by
    /// morning, and a banner makes no sound (inbox_mac::notify asks for alerts alone), so one
    /// that someone else set off wakes no one.
    SignIn,
    Mail,
}

/// What one look comes to.
#[derive(Debug, Default)]
pub(crate) struct Sorted {
    /// To post now, each conversation's newest.
    pub(crate) post: HashMap<Key, Arrival>,
    /// Held just now, with the message held.
    pub(crate) held: Vec<(Key, String)>,
    /// Quiet hours are over: what they held, or None inside where all of it has been read.
    pub(crate) ended: Option<Option<QuietSummary>>,
}

/// Puts what's held in order, before each look and after each change. Quiet hours that have begun
/// keep how far through the arrivals the one there had got (`last`), and their end is the one they
/// have now: it can have been moved, or the computer slept into the next night, and an end that has
/// gone by would be waited for all night long. Over with notifications `off`, what they held is
/// forgotten: off is off. True where anything changed.
pub(super) fn tidy(schedule: &QuietHours, hold: &mut QuietHold, last: Option<i64>, off: bool, now_ms: i64, tz: &jiff::tz::TimeZone) -> bool {
    let before = hold.clone();
    if let Some(end) = schedule.current_window_end(now_ms, tz) {
        if hold.after.is_none() && last.is_some() {
            hold.after = last;
            hold.until_ms = Some(end);
        } else if hold.until_ms.is_some() {
            hold.until_ms = Some(end);
        }
    } else if off && hold.should_flush(schedule, now_ms, tz) {
        let _changed = hold.clear();
    }
    *hold != before
}

/// The conversations whose rows a look asks for by name (`Command::Summaries`), beside the newest
/// page: what quiet hours held, once it's to be said, and what still shows as a notification. A
/// night's newsletters push them off the page, and off it they would count as read.
pub(super) fn asked_for<'a>(hold: Option<&QuietHold>, posted: impl Iterator<Item = &'a Key>) -> Vec<Key> {
    let mut keys: Vec<Key> = hold.into_iter().flat_map(QuietHold::held).map(|h| Key::new(h.account.clone(), h.thread.clone())).collect();
    keys.extend(posted.cloned());
    let mut seen = std::collections::HashSet::new();
    keys.retain(|k| seen.insert(k.clone()));
    keys.truncate(ROWS);
    keys
}

/// Sorts what arrived: held in quiet hours, or posted; and what was held summed up once they're
/// over. `page` and `fed` are None where the engine didn't answer, and then nothing is summed up
/// yet: the next look does.
pub(super) fn sort(
    schedule: &QuietHours,
    hold: &mut QuietHold,
    now_ms: i64,
    tz: &jiff::tz::TimeZone,
    page: Option<&HashMap<Key, PageRow>>,
    fed: Option<Fed>,
    kind: impl Fn(&Key, &Arrival) -> Kind,
) -> Sorted {
    let mut sorted = Sorted::default();
    let answered = fed.is_some();
    let window = schedule.current_window_end(now_ms, tz);
    // Mail from just before the end, seen just after it, belongs to the summary.
    let ended = hold.until_ms.filter(|_| schedule.enabled);
    if let Some(Fed { arrivals, last, taken_over }) = fed {
        let mut newest: HashMap<Key, Arrival> = HashMap::new();
        for a in arrivals {
            if newest.get(&a.key).is_none_or(|b| a.arrived_ms >= b.arrived_ms) {
                newest.insert(a.key.clone(), a);
            }
        }
        for (key, a) in newest {
            let Some(until) = window.or(ended.filter(|u| a.arrived_ms < *u)) else {
                if !taken_over {
                    sorted.post.insert(key, a);
                }
                continue;
            };
            match kind(&key, &a) {
                Kind::Nothing => {}
                Kind::SignIn => {
                    sorted.post.insert(key, a);
                }
                Kind::Mail => {
                    let sender = if a.from.trim().is_empty() { a.address.clone().unwrap_or_default() } else { a.from.clone() };
                    let _changed = hold.record(HeldArrival { account: key.account.clone(), thread: key.id.clone(), sender, arrived_ms: a.arrived_ms }, until);
                    sorted.held.push((key, a.message));
                }
            }
        }
        if window.is_some() {
            hold.after = Some(last);
        }
    }
    if window.is_some() {
        hold.until_ms = window;
    }
    let nothing = HashMap::new();
    if let (QuietDecision::FlushSummary(summary), _) = evaluate_quiet_hours(schedule, hold, now_ms, tz, page.is_some() && answered, page.unwrap_or(&nothing)) {
        sorted.ended = Some(summary);
    }
    sorted
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    const EVENING: &str = "2026-06-15T21:00:00Z";
    const NIGHT: &str = "2026-06-15T23:00:00Z";
    const LATER: &str = "2026-06-16T02:00:00Z";
    const LAST_MINUTE: &str = "2026-06-16T06:59:59Z";
    const MORNING: &str = "2026-06-16T07:00:01Z";
    const NOON: &str = "2026-06-16T12:00:00Z";

    fn ms(s: &str) -> i64 {
        s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }

    /// One mailbox, the file, and the two that tell of its mail, each as `watch` and `away` use
    /// this module.
    struct World {
        dir: PathBuf,
        keeper: Keeper,
        schedule: QuietHours,
        feed: Vec<Arrival>,
        read: Vec<String>,
        app: Option<Place>,
        service: Place,
        app_ran: bool,
        /// Notifications are off in Settings.
        off: bool,
        said: Vec<String>,
    }

    impl World {
        fn new(name: &str) -> World {
            let dir = std::env::temp_dir().join(format!("aplos-quiet-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            World {
                keeper: Keeper::at(Some(dir.clone())),
                dir,
                schedule: QuietHours::new(true, 22 * 60, 7 * 60, inbox_core::QuietDays::EveryDay),
                feed: Vec::new(),
                read: Vec::new(),
                app: None,
                service: Place::default(),
                app_ran: false,
                off: false,
                said: Vec::new(),
            }
        }

        /// Mail from `who`, heard of by nobody yet.
        fn arrives(&mut self, who: &str, at: &str) {
            let seq = self.feed.len() as i64 + 1;
            self.feed.push(Arrival { code_to_copy: None, code_verified: false, held_back: false, security_alert: false, body_incomplete: false, seq, key: Key::new("acc", who), message: format!("m{seq}"), from: who.into(), address: None, subject: String::new(), preview: String::new(), arrived_ms: ms(at), date_ms: ms(at), watched: false });
        }

        fn mail(&mut self, who: &str, at: &str) {
            self.arrives(who, at);
            self.look(at);
        }

        fn app_opens(&mut self) {
            let mut place = Place::default();
            place.take_over(&self.schedule, &self.keeper.read());
            self.app = Some(place);
        }

        /// A look by whoever is there, as mail or a timer brings one.
        fn look(&mut self, at: &str) {
            let running = self.app.is_some();
            if !running && (self.service.last.is_none() || self.app_ran) {
                self.service.take_over(&self.schedule, &self.keeper.read());
            }
            self.app_ran = running;
            // As `watch` and `away` do before they look.
            let (now, tz) = (ms(at), jiff::tz::TimeZone::UTC);
            let last = self.app.and_then(|app| app.last);
            let hold = self.keeper.with(|hold| {
                let _changed = tidy(&self.schedule, hold, last, self.off, now, &tz);
                hold.clone()
            });
            if !hold.should_flush(&self.schedule, now, &tz) {
                assert!(hold.until_ms.is_none_or(|end| end > now), "an end that has gone by is waited for four times a second");
            }
            let newest = self.feed.last().map_or(0, |a| a.seq);
            let feed = self.feed.clone();
            let since = |p: &Place| feed.iter().filter(|a| p.last.is_none_or(|l| a.seq > l)).cloned().collect::<Vec<_>>();
            let fed = match &mut self.app {
                Some(app) => {
                    let _learnt = self.service.fed(Vec::new(), newest);
                    let items = since(app);
                    app.fed(items, newest).0
                }
                None => {
                    let items = since(&self.service);
                    self.service.fed(items, newest).0
                }
            };
            let row = |a: &Arrival| (a.key.clone(), PageRow { category: "People".into(), unread: !self.read.contains(&a.key.id), impostor: false, signin: None, subject: String::new(), preview: String::new(), date_ms: a.date_ms });
            let mut page: HashMap<Key, PageRow> = self.feed.iter().rev().take(super::super::watch::PAGE).map(row).collect();
            let named = asked_for(hold.should_flush(&self.schedule, now, &tz).then_some(&hold), std::iter::empty());
            page.extend(self.feed.iter().filter(|a| named.contains(&a.key)).map(row));
            let off = self.off;
            let kind = |k: &Key, _: &Arrival| match k.id.as_str() {
                _ if off => Kind::Nothing,
                "code" => Kind::SignIn,
                shop if shop.starts_with("shop") => Kind::Nothing,
                _ => Kind::Mail,
            };
            let sorted = self.keeper.with(|hold| sort(&self.schedule, hold, ms(at), &jiff::tz::TimeZone::UTC, Some(&page), Some(fed), kind));
            let mut posts: Vec<String> = sorted.post.into_keys().map(|k| k.id).filter(|id| !off && !id.starts_with("shop")).collect();
            posts.sort();
            self.said.extend(posts);
            self.said.extend(sorted.ended.flatten().map(|s| s.body));
        }

        #[track_caller]
        fn said(&self, want: &[&str]) {
            assert_eq!(self.said, want);
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn with_the_app_closed_mail_waits_codes_come_and_one_summary_is_said() {
        let mut w = World::new("closed");
        w.look(EVENING);
        w.mail("Ana", EVENING);
        w.mail("Ben", NIGHT);
        w.mail("shop", NIGHT);
        w.mail("code", LATER);
        w.mail("Cho", LATER);
        w.said(&["Ana", "code"]);
        w.look(MORNING);
        w.said(&["Ana", "code", "2 new conversations from Cho and Ben"]);
        // Said once, and mail notifies again.
        w.look(NOON);
        w.mail("Dee", NOON);
        w.said(&["Ana", "code", "2 new conversations from Cho and Ben", "Dee"]);
        assert_eq!(w.keeper.read(), QuietHold::default());
    }

    #[test]
    fn held_by_the_service_and_said_by_the_app_opened_before_the_end() {
        let mut w = World::new("opened-before");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.app_opens();
        w.mail("Ben", LATER);
        w.look(MORNING);
        w.look(NOON);
        w.said(&["2 new conversations from Ben and Ana"]);
        // Closed again: the service has nothing left to say.
        w.app = None;
        w.look(NOON);
        w.said(&["2 new conversations from Ben and Ana"]);
    }

    #[test]
    fn held_by_the_service_which_had_no_look_at_the_end_before_the_app_opened() {
        let mut w = World::new("opened-after");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.app_opens();
        w.look(NOON);
        w.said(&["1 new conversation from Ana"]);
    }

    #[test]
    fn said_by_the_service_and_not_again_by_the_app() {
        let mut w = World::new("said-first");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.look(MORNING);
        w.app_opens();
        w.look(MORNING);
        w.look(NOON);
        w.said(&["1 new conversation from Ana"]);
    }

    #[test]
    fn held_by_the_app_and_said_by_the_service() {
        let mut w = World::new("app-first");
        w.app_opens();
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.app = None;
        w.mail("Ben", LATER);
        w.said(&[]);
        w.look(MORNING);
        w.look(NOON);
        w.said(&["2 new conversations from Ben and Ana"]);
        // Opened after it was said.
        w.app_opens();
        w.look(NOON);
        w.said(&["2 new conversations from Ben and Ana"]);
    }

    #[test]
    fn back_and_forth_through_the_night_is_still_one_summary() {
        let mut w = World::new("back-and-forth");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.app_opens();
        w.mail("Ben", "2026-06-16T00:30:00Z");
        w.app = None;
        w.mail("Cho", LATER);
        w.app_opens();
        w.look(LATER);
        w.app = None;
        w.mail("Dee", LAST_MINUTE);
        w.look(MORNING);
        w.look(NOON);
        w.said(&["4 new conversations from Dee, Cho, Ben, and 1 other"]);
    }

    #[test]
    fn mail_nobody_was_there_for_is_held_by_whoever_comes() {
        // Between the service's last look and the app's first.
        let mut w = World::new("gap-to-app");
        w.look(EVENING);
        w.look(NIGHT);
        w.arrives("Ana", LATER);
        w.app_opens();
        w.look(LATER);
        w.look(MORNING);
        w.said(&["1 new conversation from Ana"]);

        // Between the app's last look and its closing: the service learnt of it while the app
        // ran and left it to the app.
        let mut w = World::new("gap-to-service");
        w.app_opens();
        w.look(EVENING);
        w.look(NIGHT);
        w.arrives("Ana", LATER);
        let _learnt = w.service.fed(Vec::new(), 1);
        w.app = None;
        w.look(LATER);
        w.look(MORNING);
        w.said(&["1 new conversation from Ana"]);

        // The service itself restarted, over the end.
        let mut w = World::new("gap-service");
        w.look(EVENING);
        w.look(NIGHT);
        w.service = Place::default();
        w.arrives("Ana", LATER);
        w.look(MORNING);
        w.said(&["1 new conversation from Ana"]);
    }

    #[test]
    fn what_came_after_the_end_with_nobody_there_isnt_said_late() {
        // As at any launch: only what quiet hours should have held is looked back for.
        let mut w = World::new("late");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.arrives("Ben", NOON);
        w.app_opens();
        w.look(NOON);
        w.said(&["1 new conversation from Ana"]);
    }

    #[test]
    fn just_before_the_end_seen_just_after_it() {
        let mut w = World::new("edge");
        w.look(EVENING);
        w.look(NIGHT);
        w.arrives("Ana", LAST_MINUTE);
        w.look(MORNING);
        w.said(&["1 new conversation from Ana"]);
    }

    #[test]
    fn turned_on_off_and_moved_while_the_service_runs() {
        let mut w = World::new("changed");
        w.schedule.enabled = false;
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.said(&["Ana"]);
        assert!(!w.dir.join(FILE).exists());
        w.schedule.enabled = true;
        w.mail("Ben", NIGHT);
        w.said(&["Ana"]);
        // An earlier end: said then.
        w.schedule.end_min = 60;
        w.look(LATER);
        w.said(&["Ana", "1 new conversation from Ben"]);
        // Off with something held: it's dropped, as in the app, and nothing comes in the morning.
        w.schedule.end_min = 7 * 60;
        w.mail("Cho", LATER);
        w.schedule.enabled = false;
        w.look(LATER);
        w.look(MORNING);
        w.said(&["Ana", "1 new conversation from Ben"]);
        assert_eq!(w.keeper.read(), QuietHold::default());
    }

    /// Forty-five newsletters after Ana's mail: it's no longer among the newest forty.
    #[test]
    fn a_night_of_newsletters_doesnt_hide_a_persons_mail() {
        for app in [false, true] {
            let mut w = World::new(if app { "newsletters-app" } else { "newsletters" });
            if app {
                w.app_opens();
            }
            w.look(EVENING);
            w.mail("Ana", NIGHT);
            for n in 0..45 {
                w.mail(&format!("shop{n}"), LATER);
            }
            w.look(MORNING);
            w.said(&["1 new conversation from Ana"]);
        }
    }

    /// Turned off in the night: the morning brings no summary, and neither does turning them on.
    #[test]
    fn off_is_off_in_the_morning_too() {
        for app in [false, true] {
            let mut w = World::new(if app { "off-app" } else { "off" });
            if app {
                w.app_opens();
            }
            w.look(EVENING);
            w.mail("Ana", NIGHT);
            w.off = true;
            w.mail("Ben", LATER);
            w.look(MORNING);
            w.said(&[]);
            assert_eq!(w.keeper.read(), QuietHold::default());
            w.off = false;
            w.look(NOON);
            w.said(&[]);
            w.mail("Dee", NOON);
            w.said(&["Dee"]);
        }
    }

    /// The end is moved to nine while they last: it's waited for, and what came before it is said then.
    #[test]
    fn an_end_that_was_moved_is_the_one_waited_for() {
        let mut w = World::new("moved");
        w.app_opens();
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.schedule.end_min = 9 * 60;
        w.look(MORNING);
        assert_eq!(w.keeper.read().until_ms, Some(ms("2026-06-16T09:00:00Z")));
        w.look("2026-06-16T09:00:01Z");
        w.said(&["1 new conversation from Ana"]);
    }

    /// The computer slept from one night into the next.
    #[test]
    fn slept_into_the_next_night_the_next_end_is_waited_for() {
        let mut w = World::new("slept");
        w.app_opens();
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.look("2026-06-16T22:30:00Z");
        assert_eq!(w.keeper.read().until_ms, Some(ms("2026-06-17T07:00:00Z")));
        w.look("2026-06-17T07:00:01Z");
        w.said(&["1 new conversation from Ana"]);
    }

    #[test]
    fn rows_are_asked_for_once_each_and_never_too_many() {
        let mut hold = QuietHold::default();
        let _changed = hold.record(HeldArrival { account: "acc".into(), thread: "Ana".into(), sender: "Ana".into(), arrived_ms: 1 }, 2);
        let shown: Vec<Key> = std::iter::once(Key::new("acc", "Ana")).chain((0..600).map(|n| Key::new("acc", format!("k{n}")))).collect();
        let keys = asked_for(Some(&hold), shown.iter());
        assert_eq!((keys.len(), &keys[0], &keys[1]), (500, &shown[0], &shown[1]));
        assert!(asked_for(None, std::iter::empty()).is_empty());
    }

    #[test]
    fn read_overnight_is_not_summed_up() {
        let mut w = World::new("read");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        w.read.push("Ana".into());
        w.look(MORNING);
        w.said(&[]);
        assert_eq!(w.keeper.read(), QuietHold::default());
    }

    #[test]
    fn an_engine_that_doesnt_answer_loses_nothing() {
        let mut w = World::new("no-answer");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        let held = w.keeper.read();
        for (page, fed) in [(None, Some(Fed { arrivals: Vec::new(), last: 1, taken_over: false })), (Some(HashMap::new()), None)] {
            let sorted = w.keeper.with(|hold| sort(&w.schedule, hold, ms(MORNING), &jiff::tz::TimeZone::UTC, page.as_ref(), fed, |_, _| Kind::Mail));
            assert!(sorted.ended.is_none());
            assert_eq!(w.keeper.read(), held);
        }
        w.look(MORNING);
        w.said(&["1 new conversation from Ana"]);
    }

    #[test]
    fn two_at_once_say_it_once() {
        let mut w = World::new("at-once");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        let page: HashMap<Key, PageRow> = [(Key::new("acc", "Ana"), PageRow { category: "People".into(), unread: true, impostor: false, signin: None, subject: String::new(), preview: String::new(), date_ms: 0 })].into();
        let said: usize = std::thread::scope(|s| {
            let looks: Vec<_> = (0..8)
                .map(|_| {
                    // Each as a process of its own would, knowing only the file.
                    let keeper = Keeper::at(Some(w.dir.clone()));
                    let (schedule, page) = (&w.schedule, &page);
                    s.spawn(move || {
                        let fed = Fed { arrivals: Vec::new(), last: 1, taken_over: false };
                        let sorted = keeper.with(|hold| sort(schedule, hold, ms(MORNING), &jiff::tz::TimeZone::UTC, Some(page), Some(fed), |_, _| Kind::Mail));
                        usize::from(sorted.ended.flatten().is_some())
                    })
                })
                .collect();
            looks.into_iter().map(|l| l.join().unwrap()).sum()
        });
        assert_eq!(said, 1);
    }

    #[test]
    fn a_damaged_file_loses_nothing_while_the_process_runs() {
        let mut w = World::new("damaged");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        std::fs::write(w.dir.join(FILE), b"{ not json").unwrap();
        w.mail("Ben", LATER);
        w.look(MORNING);
        w.look(NOON);
        w.said(&["2 new conversations from Ben and Ana"]);
    }

    #[test]
    fn a_disk_that_refuses_loses_nothing_and_says_it_once() {
        let mut w = World::new("refused");
        w.look(EVENING);
        w.mail("Ana", NIGHT);
        // A folder where the new file goes: it can't be written, as on a full disk.
        let blocked = w.dir.join(format!("{FILE}.new"));
        std::fs::create_dir(&blocked).unwrap();
        w.mail("Ben", LATER);
        assert_eq!(load(&w.dir, &Memory::default()).len(), 1, "the file couldn't take it");
        // Room again: the next look writes what it missed.
        std::fs::remove_dir(&blocked).unwrap();
        w.look(LATER);
        assert_eq!(load(&w.dir, &Memory::default()).len(), 2);
        // And refusing for good, still said once.
        std::fs::create_dir(&blocked).unwrap();
        w.mail("Cho", "2026-06-16T03:00:00Z");
        w.look(MORNING);
        w.look(NOON);
        w.said(&["3 new conversations from Cho, Ben, and Ana"]);
    }

    #[test]
    fn a_file_that_cant_be_read_starts_empty() {
        let w = World::new("broken");
        std::fs::create_dir_all(&w.dir).unwrap();
        std::fs::write(w.dir.join(FILE), b"{ not json").unwrap();
        assert_eq!(w.keeper.read(), QuietHold::default());
        w.keeper.with(|hold| hold.after = Some(4));
        assert_eq!(w.keeper.read().after, Some(4));
    }
}
