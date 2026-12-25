//! The app's clock. Dates read in the person's zone with each instant's own rules
//! (`inbox_core::time`); this keeps that zone, "now" and 12- or 24-hour time current while the
//! app stays open: at each minute it reads the system's zone and hour setting again, and says
//! when the day, the zone or the hour setting changed, so lists ask the engine again (day
//! headings, "Today", weekday names). Late after a sleep, the first poll on waking catches up.
//!
//! The region's ways of writing dates (its order and separators, 12- or 24-hour, the week's first
//! day) are read the same way, at start and each minute, from the system's formatter (`inbox_mac`
//! on macOS, `inbox_platform` on Windows and Linux), and drawn by `inbox_core::time::Formats`.
//!
//! Headless checks can put "now" anywhere with `INBOX_NOW` (RFC 3339 with an offset, e.g.
//! `2026-11-01T01:30:00-04:00`), which then moves on with the run's frame clock, pick the hour
//! setting with `INBOX_HOUR12=1` or `0` and the region with `INBOX_REGION` (a locale such as
//! `de_DE`, `ja_JP`, `ar_SA`); `TZ` picks the zone as usual. `INBOX_CLOCK_FILE` names a JSON file
//! read again each minute, `{"zone": "Europe/Berlin", "hour12": true, "region": "en_GB", "now":
//! "2026-…"}` (any of them), so a check can change them while the app runs, as a person changes
//! the Mac's settings. Windowed runs ignore all of these but `TZ`.

use inbox_core::LocalClock;
use inbox_core::time;

pub struct Ticker {
    /// Headless "now" at frame time zero.
    base: Option<i64>,
    /// Headless hour setting.
    hour12_set: Option<bool>,
    minute: i64,
    day: i64,
    zone: Option<String>,
    hour12: bool,
    /// Headless region (`INBOX_REGION`).
    region_set: Option<String>,
    /// Headless settings changed while running (`INBOX_CLOCK_FILE`).
    file: Option<std::path::PathBuf>,
    /// The last "now" the file put, and the frame time it was put at.
    file_now: Option<String>,
    formats: time::Formats,
}

/// What `INBOX_CLOCK_FILE` says now.
#[derive(Default, serde::Deserialize)]
struct Overrides {
    zone: Option<String>,
    hour12: Option<bool>,
    region: Option<String>,
    now: Option<String>,
}

impl Ticker {
    fn overrides(&self) -> Overrides {
        self.file.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
}

/// The person's region ("US", "GB", "DE"), or the one `region` names.
fn platform_region(region: Option<&str>) -> Option<String> {
    #[cfg(target_os = "macos")]
    return inbox_mac::region(region);
    #[cfg(not(target_os = "macos"))]
    inbox_platform::region(region)
}

/// The system's date pattern for a skeleton ("yMMMd", "Hmm") in `region`.
fn platform_date_pattern(skeleton: &str, region: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    return inbox_mac::date_pattern(skeleton, region);
    #[cfg(not(target_os = "macos"))]
    inbox_platform::date_pattern(skeleton, region)
}

/// The week's first day, 1 for Sunday to 7 for Saturday: the person's setting, or the region's.
fn platform_first_weekday(region: Option<&str>) -> Option<u32> {
    #[cfg(target_os = "macos")]
    return inbox_mac::first_weekday(region);
    #[cfg(not(target_os = "macos"))]
    inbox_platform::first_weekday(region)
}

/// Whether the system shows times on a 12-hour clock.
fn platform_hour12() -> Option<bool> {
    #[cfg(target_os = "macos")]
    return inbox_mac::hour12();
    #[cfg(not(target_os = "macos"))]
    inbox_platform::hour12()
}

/// The region's ways of writing dates, from the system's formatter: the person's region, or the
/// one a headless check names. The app's own forms where it can't say.
fn read_formats(region: Option<&str>) -> time::Formats {
    let mut f = time::Formats::default();
    let Some(r) = platform_region(region) else { return f };
    let p = |skeleton: &str, into: &mut String| {
        if let Some(pattern) = platform_date_pattern(skeleton, &r) {
            *into = pattern;
        }
    };
    p("Hmm", &mut f.time24);
    p("hmma", &mut f.time12);
    p("dMMM", &mut f.day_month);
    p("yMMMd", &mut f.day_month_year);
    p("EEEdMMMHmm", &mut f.dated_time24);
    p("EEEdMMMhmma", &mut f.dated_time12);
    p("yEEEdMMMHmm", &mut f.dated_year_time24);
    p("yEEEdMMMhmma", &mut f.dated_year_time12);
    p("yMMMMd", &mut f.long_date);
    p("EEEEdMMMM", &mut f.long_weekday);
    p("yEEEEdMMMM", &mut f.long_weekday_year);
    p("yMMMM", &mut f.month_year);
    // The system counts 1 for Sunday; the app 0 for Monday.
    if let Some(n) = platform_first_weekday(region) {
        f.first_weekday = (n + 5) % 7;
    }
    f
}

impl Ticker {
    /// Reads the zone and hour setting; call before anything formats a date or starts the engine.
    pub fn start(headless: bool) -> Ticker {
        let base = headless.then(|| inbox_api::lab_var!("INBOX_NOW").ok()).flatten().and_then(|v| v.trim().parse::<jiff::Timestamp>().ok()).map(|t| t.as_millisecond());
        let hour12_set = headless.then(|| inbox_api::lab_var!("INBOX_HOUR12").ok()).flatten().map(|v| v.trim() == "1");
        let region_set = headless.then(|| inbox_api::lab_var!("INBOX_REGION").ok()).flatten().filter(|r| !r.trim().is_empty());
        let file = headless.then(|| inbox_api::lab_var_os!("INBOX_CLOCK_FILE")).flatten().map(std::path::PathBuf::from);
        time::set_now(base);
        let mut t = Ticker { base, hour12_set, minute: 0, day: 0, zone: None, hour12: false, region_set, file, file_now: None, formats: time::Formats::default() };
        t.read(0.0);
        let now = time::now_ms();
        t.minute = now.div_euclid(time::MINUTE_MS);
        t.day = LocalClock::now().today();
        t
    }

    /// Reads the zone, the hour setting and the region's formats again (the system's, or a
    /// headless check's); true when any of them changed.
    fn read(&mut self, frame_s: f64) -> bool {
        let o = self.overrides();
        if let Some(now) = o.now.as_ref().filter(|n| Some(*n) != self.file_now.as_ref())
            && let Ok(ts) = now.trim().parse::<jiff::Timestamp>()
        {
            // The clock moved: "now" goes on from there with the frame clock.
            self.base = Some(ts.as_millisecond() - (frame_s * 1000.0) as i64);
            self.file_now = Some(now.clone());
            time::set_now(self.base.map(|b| b + (frame_s * 1000.0) as i64));
        }
        let mut changed = false;
        let zone = o.zone.or_else(zone_name);
        if zone != self.zone || self.minute == 0 {
            apply_zone(zone.as_deref());
            changed |= zone != self.zone;
            self.zone = zone;
        }
        // A region named for a check brings its own clock (the "j" skeleton: "h" or "K" is 12-hour).
        let region = o.region.clone().or_else(|| self.region_set.clone());
        let region_hour12 = region.as_deref().and_then(|r| platform_region(Some(r))).and_then(|code| platform_date_pattern("j", &code)).map(|p| p.contains('h') || p.contains('K'));
        let hour12 = o.hour12.or(self.hour12_set).or(region_hour12).unwrap_or_else(system_hour12);
        if hour12 != self.hour12 || self.minute == 0 {
            time::set_hour12(hour12);
            changed |= hour12 != self.hour12;
            self.hour12 = hour12;
        }
        let formats = read_formats(region.as_deref());
        if formats != self.formats || self.minute == 0 {
            time::set_formats(formats.clone());
            changed |= formats != self.formats;
            self.formats = formats;
        }
        changed
    }

    /// Moves "now" on to frame time `frame_s`; at a new minute, reads the system again. True when
    /// what dates read changed: the day, the zone or the hour setting.
    pub fn tick(&mut self, frame_s: f64) -> bool {
        if let Some(base) = self.base {
            time::set_now(Some(base + (frame_s * 1000.0) as i64));
        }
        let now = time::now_ms();
        let minute = now.div_euclid(time::MINUTE_MS);
        if minute == self.minute {
            return false;
        }
        self.minute = minute;
        let mut changed = self.read(frame_s);
        let day = LocalClock::now().today();
        if day != self.day {
            self.day = day;
            changed = true;
        }
        changed
    }

    /// The frame time of the next minute's start, a beat after it.
    pub fn next_minute(&self, frame_s: f64) -> f64 {
        let ms = time::now_ms();
        frame_s + (time::MINUTE_MS - ms.rem_euclid(time::MINUTE_MS)) as f64 / 1000.0 + 0.05
    }
}

/// The system's zone by name: `TZ` when set, else where /etc/localtime points (macOS and Linux
/// move it when the zone changes), or on Linux /etc/timezone when a container copied the zone file
/// instead of linking it. None leaves the zone to jiff's own reading, which on Windows is the live
/// system time zone.
fn zone_name() -> Option<String> {
    if let Ok(tz) = std::env::var("TZ")
        && !tz.trim().is_empty()
    {
        return Some(tz.trim().trim_start_matches(':').to_owned());
    }
    #[cfg(unix)]
    {
        if let Ok(link) = std::fs::read_link("/etc/localtime") {
            let link = link.to_string_lossy();
            if let Some(at) = link.find("zoneinfo/") {
                return Some(link[at + "zoneinfo/".len()..].to_owned());
            }
        }
        #[cfg(target_os = "linux")]
        if let Ok(name) = std::fs::read_to_string("/etc/timezone") {
            let name = name.trim();
            if !name.is_empty() {
                return Some(name.to_owned());
            }
        }
        None
    }
    #[cfg(not(unix))]
    None
}

/// The system's time zone as it is now. The service reads the clock's once, when it starts, and may
/// run for weeks, across a trip.
#[cfg(target_os = "macos")]
pub(crate) fn zone_now() -> jiff::tz::TimeZone {
    zone_name().and_then(|n| jiff::tz::TimeZone::get(&n).ok()).unwrap_or_else(jiff::tz::TimeZone::system)
}

/// Sets the zone dates are read in. With no name (Windows, or a system that can't say) it reads
/// `jiff::tz::TimeZone::system()` again rather than keeping one read before.
fn apply_zone(name: Option<&str>) {
    let zone = name.and_then(|n| jiff::tz::TimeZone::get(n).ok()).unwrap_or_else(jiff::tz::TimeZone::system);
    time::set_zone(zone);
}

/// Whether the system shows times on a 12-hour clock (macOS: Language & Region and the 24-hour
/// switch in Date & Time); 24-hour where it can't say.
fn system_hour12() -> bool {
    platform_hour12().unwrap_or(false)
}
