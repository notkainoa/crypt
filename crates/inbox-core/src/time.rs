//! Wall-clock dates in the person's time zone. Every instant is read with its zone's rules for
//! that instant (a message from before a daylight-saving change shows the time its sender's
//! clock said here then), and "now" is passed in, so the app can move it on: at each minute it
//! asks again, and day headings, "Today" and the weekday names follow midnight.
//!
//! The process has one notion of the person's zone, "now" and 12- or 24-hour time ([`set_zone`],
//! [`set_now`], [`set_hour12`]); the app keeps them current, and the engine's clocks read them.
//! A clock made with [`LocalClock::new`] keeps one fixed offset instead (the demo mail's maker,
//! tests).

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use jiff::Timestamp;
use jiff::tz::TimeZone;

pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 3_600_000;
pub const DAY_MS: i64 = 86_400_000;

const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

static ZONE: RwLock<Option<TimeZone>> = RwLock::new(None);
static NOW: AtomicI64 = AtomicI64::new(i64::MIN);
static HOUR12: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static FORMATS: RwLock<Option<Formats>> = RwLock::new(None);

/// How the person's region writes dates and times: patterns in CLDR's letters (`d MMM`, `MMM d`,
/// `d.M.`, `h:mm a`, `HH:mm`) as the system's formatter gives them for the region, and the
/// first day of the week. The app isn't translated, so they're drawn here with English names and
/// Latin digits in the Gregorian calendar: a region with another calendar or digits (Saudi Arabia)
/// keeps its order and separators and stays Gregorian, so day headings, "this week" and mail's
/// own dates (always Gregorian) agree with what's shown. The defaults are the app's own forms,
/// used where the system can't say (tests, other platforms).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Formats {
    pub time24: String,
    pub time12: String,
    /// "12 Nov", "Nov 12", "12. Nov."
    pub day_month: String,
    pub day_month_year: String,
    /// A weekday, day and month, then the time ("Tue 12 Nov, 14:05"), on each clock; and with the
    /// year.
    pub dated_time24: String,
    pub dated_time12: String,
    pub dated_year_time24: String,
    pub dated_year_time12: String,
    /// "12 November 2026".
    pub long_date: String,
    /// "Wednesday 26 November".
    pub long_weekday: String,
    /// "Wednesday 26 November 2026", for a printed message's header.
    pub long_weekday_year: String,
    /// "November 2025".
    pub month_year: String,
    /// The week's first day, 0 for Monday to 6 for Sunday.
    pub first_weekday: u32,
}

impl Default for Formats {
    fn default() -> Self {
        Formats {
            time24: "HH:mm".into(),
            time12: "h:mm a".into(),
            day_month: "d MMM".into(),
            day_month_year: "d MMM y".into(),
            dated_time24: "EEE d MMM, HH:mm".into(),
            dated_time12: "EEE d MMM, h:mm a".into(),
            dated_year_time24: "EEE d MMM y, HH:mm".into(),
            dated_year_time12: "EEE d MMM y, h:mm a".into(),
            long_date: "d MMMM y".into(),
            long_weekday: "EEEE d MMMM".into(),
            long_weekday_year: "EEEE d MMMM y".into(),
            month_year: "MMMM y".into(),
            first_weekday: 0,
        }
    }
}

/// The region's ways of writing dates from now on (the app sets them, and again when the
/// system's change).
pub fn set_formats(f: Formats) {
    let mut cur = FORMATS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    if cur.as_ref() != Some(&f) {
        *cur = Some(f);
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
}

/// The region's ways of writing dates: the ones set, else the app's own.
pub fn formats() -> Formats {
    FORMATS.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone().unwrap_or_default()
}

/// Counts changes of the zone and the hour setting: anything that keeps formatted dates keys
/// on it (with the day) to know when they read differently.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// The person's time zone from now on (the app sets it when the system's changes).
pub fn set_zone(zone: TimeZone) {
    *ZONE.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(zone);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// The person's time zone: the one set, else the system's.
pub fn zone() -> TimeZone {
    if let Some(z) = ZONE.read().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() {
        return z.clone();
    }
    TimeZone::system()
}

/// Puts "now" at a given instant (headless checks of midnight and daylight-saving changes), or
/// back on the system clock with None.
pub fn set_now(ms: Option<i64>) {
    NOW.store(ms.unwrap_or(i64::MIN), Ordering::Relaxed);
}

/// The system's clock: the time since the Unix epoch, whatever [`set_now`] says. (std's clock
/// panics in a browser; this is std's on native and the page's there.)
pub fn since_epoch() -> std::time::Duration {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap_or_default()
}

/// "Now" in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    let set = NOW.load(Ordering::Relaxed);
    if set != i64::MIN {
        return set;
    }
    since_epoch().as_millis() as i64
}

/// Whether times of day show on a 12-hour clock ("2:05 PM"), as the system is set.
pub fn set_hour12(on: bool) {
    if HOUR12.swap(on, Ordering::Relaxed) != on {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn hour12() -> bool {
    HOUR12.load(Ordering::Relaxed)
}

/// Where a clock's offsets come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Zone {
    /// One offset from UTC, in seconds, for every instant.
    Fixed(i32),
    /// The person's zone ([`zone`]), with its rules for each instant.
    System,
}

/// "Now", the local offset from UTC at that moment in seconds, where every other instant's
/// offset comes from, and whether times show on a 12-hour clock (a clock in the person's zone
/// follows the hour setting as it is when it formats).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalClock {
    pub now_ms: i64,
    pub offset_s: i32,
    pub zone: Zone,
    pub hour12: bool,
}

/// A local calendar date and time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    /// 1 to 12.
    pub month: u32,
    /// 1 to 31.
    pub day: u32,
    /// 0 is Monday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
}

// Howard Hinnant's days_from_civil and civil_from_days.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}


impl LocalClock {
    /// A clock at `now_ms` with one fixed offset for every instant, on a 24-hour clock.
    pub fn new(now_ms: i64, offset_s: i32) -> Self {
        LocalClock { now_ms, offset_s, zone: Zone::Fixed(offset_s), hour12: false }
    }

    /// A clock at `now_ms` in the person's zone, as the app has it set.
    pub fn system(now_ms: i64) -> Self {
        let offset_s = zone().to_offset(Timestamp::from_millisecond(now_ms).unwrap_or(Timestamp::UNIX_EPOCH)).seconds();
        LocalClock { now_ms, offset_s, zone: Zone::System, hour12: hour12() }
    }

    /// A clock at [`now_ms`] in the person's zone.
    pub fn now() -> Self {
        Self::system(now_ms())
    }

    /// The offset from UTC at instant `t`, in milliseconds.
    fn offset_ms(&self, t: i64) -> i64 {
        match self.zone {
            Zone::Fixed(s) => i64::from(s) * 1000,
            Zone::System => match Timestamp::from_millisecond(t) {
                Ok(ts) => i64::from(zone().to_offset(ts).seconds()) * 1000,
                Err(_) => i64::from(self.offset_s) * 1000,
            },
        }
    }

    fn local(&self, t: i64) -> i64 {
        t + self.offset_ms(t)
    }

    /// The instant the local wall clock reads `hour:minute` on the day `days` after 1970-01-01
    /// (a time a spring change skips lands just after it; one an autumn change repeats, on its
    /// first showing).
    fn instant(&self, days: i64, hour: u32, minute: u32) -> i64 {
        let wall = days * DAY_MS + i64::from(hour) * HOUR_MS + i64::from(minute) * MINUTE_MS;
        if self.zone == Zone::System {
            let (y, m, d) = civil_from_days(days);
            if let (Ok(y), Ok(m), Ok(d), Ok(h), Ok(mi)) = (i16::try_from(y), i8::try_from(m), i8::try_from(d), i8::try_from(hour), i8::try_from(minute))
                && let Ok(dt) = jiff::civil::DateTime::new(y, m, d, h, mi, 0, 0)
                && let Ok(z) = dt.to_zoned(zone())
            {
                return z.timestamp().as_millisecond();
            }
        }
        wall - self.offset_ms(wall - self.offset_ms(wall))
    }

    /// The local day `t` falls on, as days since 1970-01-01.
    fn day(&self, t: i64) -> i64 {
        self.local(t).div_euclid(DAY_MS)
    }

    pub fn civil(&self, t: i64) -> Civil {
        let local = self.local(t);
        let days = local.div_euclid(DAY_MS);
        let ms = local.rem_euclid(DAY_MS);
        let (year, month, day) = civil_from_days(days);
        Civil {
            year,
            month,
            day,
            weekday: (days + 3).rem_euclid(7) as u32,
            hour: (ms / HOUR_MS) as u32,
            minute: ((ms % HOUR_MS) / MINUTE_MS) as u32,
        }
    }

    /// The instant local midnight began on `t`'s day.
    pub fn start_of_day(&self, t: i64) -> i64 {
        self.instant(self.day(t), 0, 0)
    }

    /// The instant local midnight began `days` days after `t`'s day (before it, when negative):
    /// calendar days, which a daylight-saving change makes 23 or 25 hours long.
    pub fn day_start(&self, t: i64, days: i64) -> i64 {
        self.instant(self.day(t) + days, 0, 0)
    }

    /// The instant at `hour:minute` local time, `days` days from today.
    pub fn at(&self, days: i64, hour: u32, minute: u32) -> i64 {
        self.instant(self.day(self.now_ms) + days, hour, minute)
    }

    /// The first instant of `t`'s local month.
    pub fn start_of_month(&self, t: i64) -> i64 {
        let c = self.civil(t);
        self.instant(days_from_civil(c.year, c.month, 1), 0, 0)
    }

    /// The local day "now" is on, as days since 1970-01-01: it changes at midnight.
    pub fn today(&self) -> i64 {
        self.day(self.now_ms)
    }

    /// Whether this clock shows times on a 12-hour clock.
    fn twelve(&self) -> bool {
        if self.zone == Zone::System { hour12() } else { self.hour12 }
    }

    /// `t` drawn in a CLDR pattern (`Formats`): English names, Latin digits, Gregorian.
    pub fn render(&self, pattern: &str, t: i64) -> String {
        self.render_civil(pattern, self.civil(t))
    }

    fn render_civil(&self, pattern: &str, c: Civil) -> String {
        let mut out = String::new();
        let chars: Vec<char> = pattern.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            if ch == '\'' {
                // '' is a quote; 'text' is literal.
                if chars.get(i + 1) == Some(&'\'') {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if chars.get(i + 1) == Some(&'\'') {
                            out.push('\'');
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    out.push(chars[i]);
                    i += 1;
                }
                i += 1;
                continue;
            }
            if !ch.is_ascii_alphabetic() {
                out.push(ch);
                i += 1;
                continue;
            }
            let mut n = 1;
            while chars.get(i + n) == Some(&ch) {
                n += 1;
            }
            i += n;
            let h12 = match c.hour % 12 {
                0 => 12,
                h => h,
            };
            match ch {
                'G' => out.push_str("AD"),
                'y' | 'Y' | 'u' => out.push_str(&if n == 2 { format!("{:02}", c.year.rem_euclid(100)) } else { c.year.to_string() }),
                'M' | 'L' => out.push_str(&match n {
                    1 => c.month.to_string(),
                    2 => format!("{:02}", c.month),
                    3 => MONTHS[c.month as usize - 1][..3].to_owned(),
                    _ => MONTHS[c.month as usize - 1].to_owned(),
                }),
                'd' => out.push_str(&if n == 2 { format!("{:02}", c.day) } else { c.day.to_string() }),
                'E' | 'c' | 'e' => out.push_str(if n >= 4 { WEEKDAYS[c.weekday as usize] } else { &WEEKDAYS[c.weekday as usize][..3] }),
                'h' => out.push_str(&if n == 2 { format!("{h12:02}") } else { h12.to_string() }),
                'K' => out.push_str(&if n == 2 { format!("{:02}", c.hour % 12) } else { (c.hour % 12).to_string() }),
                'H' => out.push_str(&if n == 2 { format!("{:02}", c.hour) } else { c.hour.to_string() }),
                'k' => out.push_str(&(if c.hour == 0 { 24 } else { c.hour }).to_string()),
                'm' => out.push_str(&if n == 2 { format!("{:02}", c.minute) } else { c.minute.to_string() }),
                's' => out.push_str(if n == 2 { "00" } else { "0" }),
                'a' | 'b' | 'B' => out.push_str(if c.hour < 12 { "AM" } else { "PM" }),
                // Zones and anything else a date pattern may carry: nothing here shows them.
                _ => {}
            }
        }
        // A pattern's spacing around a field left out ("h:mm a" without a zone) stays tidy.
        out.trim().to_owned()
    }

    /// Days since the week began, by the region's first day (`Formats::first_weekday`).
    pub fn days_into_week(&self, t: i64) -> i64 {
        i64::from((self.civil(t).weekday + 7 - formats().first_weekday % 7) % 7)
    }

    /// "14:05", or "2:05 PM" on a 12-hour clock, as the region writes times.
    pub fn time(&self, t: i64) -> String {
        let f = formats();
        self.render(if self.twelve() { &f.time12 } else { &f.time24 }, t)
    }

    /// The short date a list row shows: the time today, the weekday within the last week, the
    /// day and month this year, and the year too before that (and for mail dated after today).
    pub fn list_date(&self, t: i64) -> String {
        thread_local! {
            static NOW_DAY: std::cell::Cell<(i64, i32, Zone, u64, i64, i64)> =
                const { std::cell::Cell::new((i64::MIN, 0, Zone::System, u64::MAX, 0, 0)) };
        }
        let g = generation();
        let (today, now_year) = NOW_DAY.with(|cell| {
            let (ms, off, z, cg, d, y) = cell.get();
            if ms == self.now_ms && off == self.offset_s && z == self.zone && cg == g {
                (d, y)
            } else {
                let d = self.day(self.now_ms);
                let y = civil_from_days(d).0;
                cell.set((self.now_ms, self.offset_s, self.zone, g, d, y));
                (d, y)
            }
        });
        let local = self.local(t);
        let day = local.div_euclid(DAY_MS);
        let ms = local.rem_euclid(DAY_MS);
        let (year, month, dom) = civil_from_days(day);
        let c = Civil {
            year,
            month,
            day: dom,
            weekday: (day + 3).rem_euclid(7) as u32,
            hour: (ms / HOUR_MS) as u32,
            minute: ((ms % HOUR_MS) / MINUTE_MS) as u32,
        };
        if day == today {
            let f = formats();
            return self.render_civil(if self.twelve() { &f.time12 } else { &f.time24 }, c);
        }
        if day < today && day >= today - 6 {
            return WEEKDAYS[c.weekday as usize][..3].to_owned();
        }
        let f = formats();
        self.render_civil(if c.year == now_year { &f.day_month } else { &f.day_month_year }, c)
    }

    /// When a message in an open conversation came: the list's short date, and the time of day
    /// after it on every day but today. "Wed" alone on three messages says neither their order
    /// nor how long each answer took.
    pub fn message_date(&self, t: i64) -> String {
        let (date, time) = (self.list_date(t), self.time(t));
        match self.today() - self.day(t) {
            0 => time,
            1..=6 => format!("{date} {time}"),
            _ => format!("{date}, {time}"),
        }
    }

    /// "Tue 12 Nov, 14:05" (the year added outside this one), as the region writes it.
    pub fn full_date(&self, t: i64) -> String {
        let f = formats();
        let this_year = self.civil(t).year == self.civil(self.now_ms).year;
        let p = match (this_year, self.twelve()) {
            (true, false) => &f.dated_time24,
            (true, true) => &f.dated_time12,
            (false, false) => &f.dated_year_time24,
            (false, true) => &f.dated_year_time12,
        };
        self.render(p, t)
    }

    /// When a scheduled message goes, after "Goes when this Mac is next awake after": "8:00 AM
    /// tomorrow", "8:00 AM Friday" within the week, else "8:00 AM on 3 Dec" as the region writes
    /// the day (send later, round 15).
    pub fn when(&self, t: i64) -> String {
        let ahead = self.day(t) - self.day(self.now_ms);
        let day = match ahead {
            0 => "today".to_owned(),
            1 => "tomorrow".to_owned(),
            2..=6 => WEEKDAYS[self.civil(t).weekday as usize].to_owned(),
            _ => {
                let f = formats();
                format!("on {}", self.render(if self.civil(t).year == self.civil(self.now_ms).year { &f.day_month } else { &f.day_month_year }, t))
            }
        };
        format!("{} {day}", self.time(t))
    }

    /// A time typed as a person says it, for send later and reminders: "tomorrow", "friday 3pm",
    /// "dec 3", "3 dec 9:30", "12/3", "2026-12-03 14:00", "noon", "monday morning", "in 3 hours",
    /// "30m", "2 weeks", "next week" (its Monday), "weekend", "tomorrow 9". A day without a time
    /// is 8:00 AM; a time without a day is today, or tomorrow once it has passed. None for words
    /// it doesn't read, and for a time less than a minute ahead.
    pub fn parse_when(&self, text: &str) -> Option<i64> {
        const MONTHS_L: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
        const DAYS_L: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
        let lower = text.trim().to_lowercase();
        if lower.is_empty() {
            return None;
        }
        // "9 am" and "9 pm" as one word; "9.30" as "9:30".
        let joined = lower.replace(" am", "am").replace(" pm", "pm").replace(" a.m.", "am").replace(" p.m.", "pm");
        let words: Vec<&str> = joined.split(|c: char| c.is_whitespace() || c == ',').filter(|w| !w.is_empty() && !matches!(*w, "at" | "on" | "next" | "this" | "in" | "the" | "and" | "from" | "now")).collect();
        let today = self.day(self.now_ms);
        let now = self.civil(self.now_ms);
        let (mut day, mut time): (Option<i64>, Option<(u32, u32)>) = (None, None);
        let (mut month, mut mday, mut year): (Option<u32>, Option<u32>, Option<i64>) = (None, None, None);
        let month_first = formats().day_month.trim_start().starts_with('M');
        let clock_time = |w: &str| -> Option<(u32, u32)> {
            let (body, half) = if let Some(b) = w.strip_suffix("am") { (b, Some(false)) } else if let Some(b) = w.strip_suffix("pm") { (b, Some(true)) } else { (w, None) };
            let (h, m) = match body.split_once([':', '.']) {
                Some((h, m)) => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
                None if half.is_some() => (body.parse::<u32>().ok()?, 0),
                None => return None,
            };
            if m > 59 {
                return None;
            }
            match half {
                Some(pm) if (1..=12).contains(&h) => Some(((h % 12) + if pm { 12 } else { 0 }, m)),
                Some(_) => None,
                None if h <= 23 => Some((h, m)),
                None => None,
            }
        };
        // Numbers that stand alone: a day of a month, an hour.
        let mut numbers: Vec<u32> = Vec::new();
        let mut later_ms = 0i64;
        let mut i = 0;
        while i < words.len() {
            let w = &words[i];
            // "3 hours", "3h", "an hour", "half an hour": how far from now.
            let digits = w.len() - w.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let spelt = match *w {
                "a" | "an" | "one" => Some(1.0),
                "half" => Some(0.5),
                "two" => Some(2.0),
                "three" => Some(3.0),
                _ => None,
            };
            let (n, unit, used) = if digits > 0 && digits < w.len() {
                (w[..digits].parse::<f64>().ok(), Some(&w[digits..]), 1)
            } else if digits > 0 || spelt.is_some() {
                let article = usize::from(*w == "half" && matches!(words.get(i + 1), Some(&("a" | "an"))));
                (spelt.or_else(|| w.parse::<f64>().ok()), words.get(i + 1 + article).copied(), 2 + article)
            } else {
                (None, None, 0)
            };
            if let (Some(n), Some(unit)) = (n.filter(|n| *n > 0.0 && *n <= 10_000.0), unit) {
                let whole = n as i64;
                let read = match unit {
                    "m" | "min" | "mins" | "minute" | "minutes" => {
                        later_ms += (n * 60_000.0) as i64;
                        true
                    }
                    "h" | "hr" | "hrs" | "hour" | "hours" => {
                        later_ms += (n * 3_600_000.0) as i64;
                        true
                    }
                    "d" | "day" | "days" if whole >= 1 => {
                        day = Some(today + whole);
                        true
                    }
                    "w" | "wk" | "wks" | "week" | "weeks" if whole >= 1 => {
                        day = Some(today + 7 * whole);
                        true
                    }
                    "mo" | "month" | "months" if whole >= 1 => {
                        let months = i64::from(now.month) - 1 + whole;
                        let (y, m) = (now.year + months.div_euclid(12), months.rem_euclid(12) as u32 + 1);
                        let last = days_from_civil(y + i64::from(m == 12), m % 12 + 1, 1) - days_from_civil(y, m, 1);
                        day = Some(days_from_civil(y, m, (now.day as i64).min(last) as _));
                        true
                    }
                    "y" | "yr" | "year" | "years" if (1..=10).contains(&whole) => {
                        day = Some(days_from_civil(now.year + whole, now.month, now.day.min(28)));
                        true
                    }
                    _ => false,
                };
                if read {
                    i += used;
                    continue;
                }
            }
            i += 1;
            match *w {
                "today" => day = Some(today),
                "tonight" => {
                    day = Some(today);
                    time = time.or(Some((18, 0)));
                }
                "later" => later_ms += 3 * 3_600_000,
                "week" => day = Some(today + 7 - i64::from(now.weekday)),
                "weekend" => {
                    let ahead = (5 - i64::from(now.weekday)).rem_euclid(7);
                    day = Some(today + if ahead == 0 { 7 } else { ahead });
                }
                "midnight" => time = Some((0, 0)),
                "tomorrow" | "tmrw" | "tmr" => day = Some(today + 1),
                "noon" | "midday" => time = Some((12, 0)),
                "morning" => time = time.or(Some((8, 0))),
                "afternoon" => time = time.or(Some((13, 0))),
                "evening" => time = time.or(Some((18, 0))),
                _ => {
                    if let Some(i) = DAYS_L.iter().position(|d| w.len() >= 3 && d.starts_with(*w)) {
                        let ahead = (i as i64 - now.weekday as i64).rem_euclid(7);
                        day = Some(today + if ahead == 0 { 7 } else { ahead });
                    } else if let Some(i) = MONTHS_L.iter().position(|m| w.len() >= 3 && m.starts_with(*w)) {
                        month = Some(i as u32 + 1);
                    } else if let Some(hm) = clock_time(w) {
                        time = Some(hm);
                    } else if w.len() == 10 && w.as_bytes()[4] == b'-' {
                        let p: Vec<&str> = w.split('-').collect();
                        year = p[0].parse().ok();
                        month = p.get(1).and_then(|m| m.parse().ok());
                        mday = p.get(2).and_then(|d| d.parse().ok());
                    } else if w.contains('/') {
                        let p: Vec<u32> = w.split('/').filter_map(|x| x.parse().ok()).collect();
                        let (a, b) = (*p.first()?, *p.get(1)?);
                        let (m, d) = if month_first { (a, b) } else { (b, a) };
                        month = Some(m);
                        mday = Some(d);
                        year = p.get(2).map(|y| if *y < 100 { 2000 + i64::from(*y) } else { i64::from(*y) });
                    } else if let Ok(n) = w.strip_suffix("st").or_else(|| w.strip_suffix("nd")).or_else(|| w.strip_suffix("rd")).or_else(|| w.strip_suffix("th")).unwrap_or(*w).parse::<u32>() {
                        if n >= 1000 { year = Some(i64::from(n)) } else if (1..=31).contains(&n) { numbers.push(n) } else { return None }
                    } else {
                        return None;
                    }
                }
            }
        }
        let mut numbers = numbers.into_iter();
        if month.is_some() && mday.is_none() {
            mday = numbers.next();
        }
        // "tomorrow 9", "dec 5 3": an hour, in the working day.
        if let Some(h) = numbers.next() {
            if time.is_some() || (day.is_none() && mday.is_none()) || h > 23 || numbers.next().is_some() {
                return None;
            }
            time = Some((if (1..=6).contains(&h) { h + 12 } else { h }, 0));
        }
        // So long from now; "later today" is that too.
        if later_ms > 0 {
            let today_only = day.is_none_or(|d| d == today) && time.is_none() && month.is_none();
            return today_only.then_some(self.now_ms + later_ms).filter(|t| *t >= self.now_ms + 60_000);
        }
        if let (Some(m), Some(d)) = (month, mday) {
            if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                return None;
            }
            let y = year.unwrap_or(now.year);
            let mut at = days_from_civil(y, m, d);
            if year.is_none() && at < today {
                at = days_from_civil(y + 1, m, d);
            }
            day = Some(at);
        } else if month.is_some() || mday.is_some() || year.is_some() {
            return None;
        }
        let (h, mi) = time.unwrap_or((8, 0));
        let mut t = self.instant(day.unwrap_or(today), h, mi);
        if day.is_none() && t <= self.now_ms + 60_000 {
            t = self.instant(today + 1, h, mi);
        }
        (t > self.now_ms + 60_000).then_some(t)
    }

    /// "Wed, 25 Nov 2026 at 14:05": a date for mail that will be read elsewhere and later (a
    /// reply's attribution, a forward's header), so always with its year.
    pub fn mail_date(&self, t: i64) -> String {
        let c = self.civil(t);
        format!("{}, {} {} {} at {}", &WEEKDAYS[c.weekday as usize][..3], c.day, &MONTHS[c.month as usize - 1][..3], c.year, self.time(t))
    }

    /// "12 Nov".
    pub fn day_month(&self, t: i64) -> String {
        self.render(&formats().day_month, t)
    }

    /// "12 November 2026".
    pub fn long_date(&self, t: i64) -> String {
        self.render(&formats().long_date, t)
    }

    /// "Wednesday 25 November 2026 at 9:24 PM", in the region's order and on its clock: the one
    /// date a printed message's header uses, whichever way it's printed (82), the year always
    /// there since paper outlasts the year.
    pub fn print_date(&self, t: i64) -> String {
        format!("{} at {}", self.render(&formats().long_weekday_year, t), self.time(t))
    }

    /// "November".
    pub fn month_name(&self, t: i64) -> &'static str {
        MONTHS[self.civil(t).month as usize - 1]
    }

    /// "November", or "November 2025" outside this year.
    pub fn month_heading(&self, t: i64) -> String {
        let c = self.civil(t);
        let name = MONTHS[c.month as usize - 1];
        if c.year == self.civil(self.now_ms).year { name.to_owned() } else { self.render(&formats().month_year, t) }
    }

    /// "Wednesday 26 November, 14:00–15:00".
    pub fn span(&self, start: i64, end: i64) -> String {
        format!("{}, {}–{}", self.render(&formats().long_weekday, start), self.time(start), self.time(end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Messages of one conversation keep their order and their gaps on every day, not only today.
    #[test]
    fn a_message_says_its_time_on_every_day() {
        let day = days_from_civil(2026, 11, 26) * DAY_MS;
        let clock = LocalClock::new(day + 15 * HOUR_MS, 0);
        let at = |days: i64, hour: i64, minute: i64| clock.message_date(day - days * DAY_MS + hour * HOUR_MS + minute * MINUTE_MS);
        assert_eq!(at(0, 9, 5), "09:05");
        assert_eq!(at(1, 14, 35), "Wed 14:35");
        assert_eq!(at(1, 14, 50), "Wed 14:50");
        assert_eq!(at(6, 0, 0), "Fri 00:00");
        assert_eq!(at(7, 23, 59), "19 Nov, 23:59");
        assert_eq!(at(365, 14, 5), "26 Nov 2025, 14:05");
        // Mail dated after today is never called by a weekday that has passed.
        assert_eq!(at(-1, 8, 0), "27 Nov, 08:00");
    }
}
