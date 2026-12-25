//! Quiet hours schedule, daylight-saving-aware window calculation, and held-arrival summary
//! formatting.
//!
//! Pure logic with no UI or OS I/O: the desktop notification watcher calls [`QuietHours`] to
//! decide whether new-mail notifications should be silenced at a given instant, when the quiet
//! window next ends, and how to summarize held unread inbox mail once quiet hours finish.

use std::collections::HashSet;

use jiff::civil::{Date, Weekday};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

/// Minutes in a standard 24-hour clock cycle (`0..1440`).
pub const MINUTES_PER_DAY: u16 = 24 * 60;
/// Default quiet-hours start: 22:00 (10:00 PM).
pub const DEFAULT_START_MIN: u16 = 22 * 60;
/// Default quiet-hours end: 07:00 (7:00 AM).
pub const DEFAULT_END_MIN: u16 = 7 * 60;
/// Maximum number of conversations retained in a persisted hold queue.
pub const MAX_HELD_ARRIVALS: usize = 200;
/// Maximum number of sender names listed in a catch-up summary notification.
pub const MAX_SUMMARY_SENDERS: usize = 3;

/// Which days of the week quiet hours apply to.
///
/// For schedules that cross midnight (e.g. 10:00 PM to 7:00 AM), each quiet window belongs to
/// the local calendar day on which it *starts*:
/// - `Weekdays` (Mon–Fri): Monday 22:00 through Tuesday 07:00, …, Friday 22:00 through Saturday 07:00.
/// - `Weekends` (Sat–Sun): Saturday 22:00 through Sunday 07:00, and Sunday 22:00 through Monday 07:00.
///
/// Together `Weekdays` and `Weekends` partition the week with no overlap and no gap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuietDays {
    #[default]
    EveryDay,
    Weekdays,
    Weekends,
}

impl QuietDays {
    pub const ALL: [QuietDays; 3] = [QuietDays::EveryDay, QuietDays::Weekdays, QuietDays::Weekends];

    pub fn name(self) -> &'static str {
        match self {
            QuietDays::EveryDay => "Every day",
            QuietDays::Weekdays => "Weekdays",
            QuietDays::Weekends => "Weekends",
        }
    }

    /// Whether a quiet window starting on `weekday` is active under this day filter.
    pub fn includes(self, weekday: Weekday) -> bool {
        match self {
            QuietDays::EveryDay => true,
            QuietDays::Weekdays => matches!(
                weekday,
                Weekday::Monday
                    | Weekday::Tuesday
                    | Weekday::Wednesday
                    | Weekday::Thursday
                    | Weekday::Friday
            ),
            QuietDays::Weekends => matches!(weekday, Weekday::Saturday | Weekday::Sunday),
        }
    }
}

fn default_start_min() -> u16 {
    DEFAULT_START_MIN
}

fn default_end_min() -> u16 {
    DEFAULT_END_MIN
}

fn de_minute_of_day<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    Ok(u16::deserialize(d)? % MINUTES_PER_DAY)
}

/// Persisted quiet-hours preference: off by default, defaulting to 10:00 PM – 7:00 AM every day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QuietHours {
    /// Whether quiet hours are enabled (off by default).
    #[serde(default)]
    pub enabled: bool,
    /// Local start time as minutes since midnight (`0..1440`).
    #[serde(default = "default_start_min", deserialize_with = "de_minute_of_day")]
    pub start_min: u16,
    /// Local end time as minutes since midnight (`0..1440`).
    #[serde(default = "default_end_min", deserialize_with = "de_minute_of_day")]
    pub end_min: u16,
    /// Which days of the week the schedule applies to.
    #[serde(default)]
    pub days: QuietDays,
}

impl Default for QuietHours {
    fn default() -> Self {
        Self {
            enabled: false,
            start_min: DEFAULT_START_MIN,
            end_min: DEFAULT_END_MIN,
            days: QuietDays::EveryDay,
        }
    }
}

impl QuietHours {
    /// Constructs a normalized quiet-hours schedule (`start_min` and `end_min` reduced mod 1440).
    pub fn new(enabled: bool, start_min: u16, end_min: u16, days: QuietDays) -> Self {
        Self {
            enabled,
            start_min: start_min % MINUTES_PER_DAY,
            end_min: end_min % MINUTES_PER_DAY,
            days,
        }
    }

    /// True when start and end fall on the same minute of the day, representing an empty
    /// zero-length window (never quiet).
    pub fn is_empty_window(&self) -> bool {
        (self.start_min % MINUTES_PER_DAY) == (self.end_min % MINUTES_PER_DAY)
    }

    /// True when the schedule starts later in the day than it ends (e.g. 22:00 to 07:00).
    pub fn crosses_midnight(&self) -> bool {
        (self.start_min % MINUTES_PER_DAY) > (self.end_min % MINUTES_PER_DAY)
    }

    /// Whether notifications should be silenced at Unix timestamp `t_ms` in time zone `tz`.
    pub fn is_quiet_at(&self, t_ms: i64, tz: &TimeZone) -> bool {
        self.current_window(t_ms, tz).is_some()
    }

    /// If `t_ms` falls inside an active quiet window `[start_ms, end_ms)` in `tz`, returns that
    /// window's UTC millisecond bounds.
    pub fn current_window(&self, t_ms: i64, tz: &TimeZone) -> Option<(i64, i64)> {
        self.windows_around(t_ms, tz, 1)
            .into_iter()
            .find(|&(start, end)| start <= t_ms && t_ms < end)
    }

    /// If `t_ms` falls inside an active quiet window in `tz`, returns the UTC millisecond
    /// timestamp at which that quiet window ends.
    pub fn current_window_end(&self, t_ms: i64, tz: &TimeZone) -> Option<i64> {
        self.current_window(t_ms, tz).map(|(_, end)| end)
    }

    /// Returns the next UTC millisecond timestamp strictly after `t_ms` at which a quiet window
    /// ends in `tz`:
    /// - If currently quiet, returns the end of the current quiet window.
    /// - If currently not quiet (and enabled with `start != end`), returns the end of the next
    ///   upcoming quiet window.
    /// - Returns `None` if quiet hours are disabled or `start == end`.
    pub fn next_end_at(&self, t_ms: i64, tz: &TimeZone) -> Option<i64> {
        // Every QuietDays variant matches at least 2 days per 7-day week, so checking up to 8
        // days ahead is guaranteed to find the next active window.
        self.windows_around(t_ms, tz, 8)
            .into_iter()
            .find(|&(_, end)| end > t_ms)
            .map(|(_, end)| end)
    }

    /// Builds sorted, merged `[start_ms, end_ms)` quiet intervals anchored on local calendar days
    /// around `t_ms` (`local_date - 1` through `local_date + days_ahead`).
    fn windows_around(&self, t_ms: i64, tz: &TimeZone, days_ahead: i64) -> Vec<(i64, i64)> {
        if !self.enabled || self.is_empty_window() {
            return Vec::new();
        }
        let Ok(ts) = Timestamp::from_millisecond(t_ms) else {
            return Vec::new();
        };
        let local_date = ts.to_zoned(tz.clone()).date();
        let start_min = self.start_min % MINUTES_PER_DAY;
        let end_min = self.end_min % MINUTES_PER_DAY;
        let overnight = start_min > end_min;

        let mut windows: Vec<(i64, i64)> = Vec::new();
        for offset in -1..=days_ahead {
            let Ok(day) = local_date.checked_add(offset.days()) else {
                continue;
            };
            if !self.days.includes(day.weekday()) {
                continue;
            }
            let end_day = if overnight {
                let Ok(next) = day.tomorrow() else {
                    continue;
                };
                next
            } else {
                day
            };
            if let (Some(start_ms), Some(end_ms)) = (
                resolve_local_ms(day, start_min, tz),
                resolve_local_ms(end_day, end_min, tz),
            ) && start_ms < end_ms
            {
                windows.push((start_ms, end_ms));
            }
        }
        windows.sort_by_key(|&(start, _)| start);
        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(windows.len());
        for (start, end) in windows {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        merged
    }

    /// Formats a minute-of-day (`0..1440`) on a 12-hour (`"10:00 PM"`) or 24-hour (`"22:00"`) clock.
    pub fn format_time(minute_of_day: u16, hour12: bool) -> String {
        let m = minute_of_day % MINUTES_PER_DAY;
        let hour = m / 60;
        let minute = m % 60;
        if hour12 {
            let h12 = match hour % 12 {
                0 => 12,
                h => h,
            };
            let suffix = if hour < 12 { "AM" } else { "PM" };
            format!("{h12}:{minute:02} {suffix}")
        } else {
            format!("{hour:02}:{minute:02}")
        }
    }

    /// Formats this schedule's time range, e.g. `"10:00 PM – 7:00 AM"` or `"22:00 – 07:00"`.
    pub fn format_range(&self, hour12: bool) -> String {
        format!(
            "{} – {}",
            Self::format_time(self.start_min, hour12),
            Self::format_time(self.end_min, hour12),
        )
    }
}

/// Resolves a local wall-clock `(date, minute_of_day)` in `tz` to a UTC millisecond timestamp:
/// - **Unambiguous**: exact UTC instant.
/// - **Fall-back fold** (repeated local hour): takes the *first* (earlier) occurrence so a quiet
///   window never stops and restarts during the repeated hour.
/// - **Spring-forward gap** (skipped local hour): resolves to the exact transition instant where
///   the local clock jumps past `minute_of_day`, so quiet hours end (or start) the moment the
///   clocks spring past the configured time, and a window entirely inside the gap becomes empty.
fn resolve_local_ms(date: Date, minute_of_day: u16, tz: &TimeZone) -> Option<i64> {
    let m = minute_of_day % MINUTES_PER_DAY;
    let dt = date.at((m / 60) as i8, (m % 60) as i8, 0, 0);
    let amb = tz.to_ambiguous_timestamp(dt);
    match amb.offset() {
        AmbiguousOffset::Unambiguous { offset } => {
            offset.to_timestamp(dt).ok().map(Timestamp::as_millisecond)
        }
        AmbiguousOffset::Fold { before, .. } => {
            before.to_timestamp(dt).ok().map(Timestamp::as_millisecond)
        }
        AmbiguousOffset::Gap { after, .. } => {
            // `after` is the post-gap (larger) offset, so `dt - after` falls strictly *before*
            // the forward transition; `tz.following(...)` then lands on the exact transition
            // instant (e.g. 03:00 PDT for any skipped 02:xx time).
            if let Ok(before_transition) = after.to_timestamp(dt)
                && let Some(transition) = tz.following(before_transition).next()
            {
                return Some(transition.timestamp().as_millisecond());
            }
            amb.compatible().ok().map(Timestamp::as_millisecond)
        }
    }
}

/// One conversation held while quiet hours were active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldArrival {
    pub account: String,
    pub thread: String,
    pub sender: String,
    pub arrived_ms: i64,
}

/// Persisted queue of conversations held while quiet hours were active, so restarting the app
/// mid-quiet-hours or waking after sleeping past the end time still produces one accurate summary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHold {
    /// UTC millisecond timestamp when the quiet window during which mail was held ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<i64>,
    /// The newest arrival sorted during that window (`Arrival::seq`): where the app or the
    /// background service goes on from when one takes over from the other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    /// Deduplicated conversations held during quiet hours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<HeldArrival>,
}

/// Catch-up notification content built when quiet hours end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuietSummary {
    /// Number of still-unread conversations still in the inbox.
    pub count: usize,
    /// Up to [`MAX_SUMMARY_SENDERS`] unique sender display names, newest first.
    pub senders: Vec<String>,
    pub title: String,
    pub body: String,
}

impl QuietHold {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// The conversations held.
    pub fn held(&self) -> &[HeldArrival] {
        &self.items
    }

    pub fn clear(&mut self) -> bool {
        let changed = *self != Self::default();
        *self = Self::default();
        changed
    }

    /// Records a conversation that arrived while quiet hours were active (deduplicated by
    /// `(account, thread)`, keeping the newest arrival). Returns `true` if the hold changed.
    pub fn record(&mut self, item: HeldArrival, window_end_ms: i64) -> bool {
        let mut changed = self.until_ms != Some(window_end_ms);
        self.until_ms = Some(window_end_ms);
        if let Some(existing) = self
            .items
            .iter_mut()
            .find(|x| x.account == item.account && x.thread == item.thread)
        {
            if item.arrived_ms >= existing.arrived_ms
                && (existing.arrived_ms != item.arrived_ms || existing.sender != item.sender)
            {
                existing.arrived_ms = item.arrived_ms;
                existing.sender = item.sender;
                changed = true;
            }
            return changed;
        }
        self.items.push(item);
        if self.items.len() > MAX_HELD_ARRIVALS {
            self.items.sort_by(|a, b| b.arrived_ms.cmp(&a.arrived_ms));
            self.items.truncate(MAX_HELD_ARRIVALS);
        }
        true
    }

    /// Whether the window that was held for is over, so what it held should now be verified
    /// against the inbox and summarized: true when quiet hours are enabled and `now_ms` is outside
    /// them (whether they just ended, the computer slept past the end time, or the app restarted
    /// after it).
    pub fn should_flush(&self, schedule: &QuietHours, now_ms: i64, tz: &TimeZone) -> bool {
        self.until_ms.is_some() && schedule.enabled && !schedule.is_quiet_at(now_ms, tz)
    }

    /// Builds one catch-up summary from the held conversations that are **still unread and still
    /// in the inbox** (as reported by `is_still_unread_in_inbox(account, thread)`).
    ///
    /// Returns `None` when no held conversations remain unread in the inbox.
    pub fn build_summary<F>(&self, is_still_unread_in_inbox: F) -> Option<QuietSummary>
    where
        F: Fn(&str, &str) -> bool,
    {
        let mut kept: Vec<&HeldArrival> = self
            .items
            .iter()
            .filter(|item| is_still_unread_in_inbox(&item.account, &item.thread))
            .collect();
        if kept.is_empty() {
            return None;
        }
        kept.sort_by(|a, b| {
            b.arrived_ms
                .cmp(&a.arrived_ms)
                .then_with(|| a.account.cmp(&b.account))
                .then_with(|| a.thread.cmp(&b.thread))
        });

        let mut seen_senders: HashSet<String> = HashSet::new();
        let mut unique_senders: Vec<String> = Vec::new();
        for item in &kept {
            let trimmed = item.sender.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed.to_lowercase();
            if seen_senders.insert(key) {
                unique_senders.push(trimmed.to_owned());
            }
        }

        let count = kept.len();
        let extra = unique_senders.len().saturating_sub(MAX_SUMMARY_SENDERS);
        let senders: Vec<String> = unique_senders.into_iter().take(MAX_SUMMARY_SENDERS).collect();

        let count_phrase = if count == 1 {
            "1 new conversation".to_owned()
        } else {
            format!("{count} new conversations")
        };

        let body = match senders.as_slice() {
            [] => count_phrase,
            [a] => format!("{count_phrase} from {a}"),
            [a, b] => format!("{count_phrase} from {a} and {b}"),
            [a, b, c] if extra == 0 => format!("{count_phrase} from {a}, {b}, and {c}"),
            [a, b, c] if extra == 1 => format!("{count_phrase} from {a}, {b}, {c}, and 1 other"),
            [a, b, c] => format!("{count_phrase} from {a}, {b}, {c}, and {extra} others"),
            _ => count_phrase,
        };

        Some(QuietSummary {
            count,
            senders,
            title: "Quiet hours ended".to_owned(),
            body,
        })
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn tz_la() -> TimeZone {
        TimeZone::get("America/Los_Angeles").expect("America/Los_Angeles tzdb entry")
    }

    fn ms(rfc3339: &str) -> i64 {
        rfc3339
            .parse::<Timestamp>()
            .expect("valid RFC3339 timestamp")
            .as_millisecond()
    }

    #[test]
    fn defaults_off_and_serde_backward_compatible() {
        let d = QuietHours::default();
        assert!(!d.enabled);
        assert_eq!(d.start_min, 22 * 60);
        assert_eq!(d.end_min, 7 * 60);
        assert_eq!(d.days, QuietDays::EveryDay);

        // Partial JSON fills sensible defaults.
        let partial: QuietHours = serde_json::from_str(r#"{"enabled":true}"#).expect("partial json");
        assert!(partial.enabled);
        assert_eq!(partial.start_min, 22 * 60);
        assert_eq!(partial.end_min, 7 * 60);
        assert_eq!(partial.days, QuietDays::EveryDay);

        // Out-of-range minutes wrap cleanly into 0..1440.
        let wrapped: QuietHours =
            serde_json::from_str(r#"{"enabled":true,"start_min":1440,"end_min":1500}"#).expect("wrap");
        assert_eq!(wrapped.start_min, 0);
        assert_eq!(wrapped.end_min, 60);

        // Disabled schedule is never quiet and has no next_end.
        let utc = TimeZone::UTC;
        assert!(!d.is_quiet_at(ms("2026-06-15T23:00:00Z"), &utc));
        assert_eq!(d.next_end_at(ms("2026-06-15T23:00:00Z"), &utc), None);
    }

    #[test]
    fn overnight_window_crossing_midnight_boundaries() {
        let q = QuietHours::new(true, 22 * 60, 7 * 60, QuietDays::EveryDay);
        let utc = TimeZone::UTC;
        assert!(q.crosses_midnight());

        // Just before start: not quiet; next end is tomorrow 07:00.
        assert!(!q.is_quiet_at(ms("2026-06-15T21:59:59Z"), &utc));
        assert_eq!(
            q.next_end_at(ms("2026-06-15T21:59:59Z"), &utc),
            Some(ms("2026-06-16T07:00:00Z"))
        );

        // Exact start (inclusive): quiet until tomorrow 07:00.
        assert!(q.is_quiet_at(ms("2026-06-15T22:00:00Z"), &utc));
        assert_eq!(
            q.current_window_end(ms("2026-06-15T22:00:00Z"), &utc),
            Some(ms("2026-06-16T07:00:00Z"))
        );

        // After midnight: still quiet until same morning 07:00.
        assert!(q.is_quiet_at(ms("2026-06-16T00:00:00Z"), &utc));
        assert!(q.is_quiet_at(ms("2026-06-16T06:59:59Z"), &utc));
        assert_eq!(
            q.current_window_end(ms("2026-06-16T03:15:00Z"), &utc),
            Some(ms("2026-06-16T07:00:00Z"))
        );

        // Exact end (exclusive): no longer quiet; next end is the following morning 07:00.
        assert!(!q.is_quiet_at(ms("2026-06-16T07:00:00Z"), &utc));
        assert_eq!(
            q.next_end_at(ms("2026-06-16T07:00:00Z"), &utc),
            Some(ms("2026-06-17T07:00:00Z"))
        );
    }

    #[test]
    fn same_day_window_works_cleanly() {
        let q = QuietHours::new(true, 13 * 60, 17 * 60, QuietDays::EveryDay);
        let utc = TimeZone::UTC;
        assert!(!q.crosses_midnight());

        assert!(!q.is_quiet_at(ms("2026-06-15T12:59:59Z"), &utc));
        assert!(q.is_quiet_at(ms("2026-06-15T13:00:00Z"), &utc));
        assert!(q.is_quiet_at(ms("2026-06-15T16:59:59Z"), &utc));
        assert!(!q.is_quiet_at(ms("2026-06-15T17:00:00Z"), &utc));
        assert_eq!(
            q.current_window_end(ms("2026-06-15T14:30:00Z"), &utc),
            Some(ms("2026-06-15T17:00:00Z"))
        );
    }

    #[test]
    fn start_equals_end_is_empty_window_never_quiet_and_never_loops() {
        let utc = TimeZone::UTC;
        for (days, min) in [
            (QuietDays::EveryDay, 22 * 60),
            (QuietDays::EveryDay, 0),
            (QuietDays::Weekdays, 9 * 60),
            (QuietDays::Weekends, 12 * 60),
        ] {
            let q = QuietHours::new(true, min, min, days);
            assert!(q.is_empty_window());
            assert!(!q.is_quiet_at(ms("2026-06-15T22:00:00Z"), &utc));
            assert!(!q.is_quiet_at(ms("2026-06-15T00:00:00Z"), &utc));
            assert_eq!(q.current_window_end(ms("2026-06-15T22:00:00Z"), &utc), None);
            assert_eq!(q.next_end_at(ms("2026-06-15T22:00:00Z"), &utc), None);
        }
    }

    #[test]
    fn weekdays_and_weekends_partition_overnight_windows_cleanly() {
        let utc = TimeZone::UTC;
        // 2026-06-19 is Friday; 2026-06-20 is Saturday; 2026-06-21 is Sunday; 2026-06-22 is Monday.
        let weekdays = QuietHours::new(true, 22 * 60, 7 * 60, QuietDays::Weekdays);
        let weekends = QuietHours::new(true, 22 * 60, 7 * 60, QuietDays::Weekends);

        // Friday night -> Saturday morning belongs to Weekdays (started Friday).
        assert!(weekdays.is_quiet_at(ms("2026-06-19T22:30:00Z"), &utc));
        assert!(weekdays.is_quiet_at(ms("2026-06-20T06:30:00Z"), &utc));
        assert_eq!(
            weekdays.current_window_end(ms("2026-06-19T22:30:00Z"), &utc),
            Some(ms("2026-06-20T07:00:00Z"))
        );
        assert!(!weekends.is_quiet_at(ms("2026-06-19T22:30:00Z"), &utc));
        assert!(!weekends.is_quiet_at(ms("2026-06-20T06:30:00Z"), &utc));

        // Saturday night -> Sunday morning belongs to Weekends.
        assert!(!weekdays.is_quiet_at(ms("2026-06-20T22:30:00Z"), &utc));
        assert!(!weekdays.is_quiet_at(ms("2026-06-21T06:30:00Z"), &utc));
        assert!(weekends.is_quiet_at(ms("2026-06-20T22:30:00Z"), &utc));
        assert!(weekends.is_quiet_at(ms("2026-06-21T06:30:00Z"), &utc));

        // Sunday night -> Monday morning belongs to Weekends (started Sunday).
        assert!(!weekdays.is_quiet_at(ms("2026-06-21T22:30:00Z"), &utc));
        assert!(!weekdays.is_quiet_at(ms("2026-06-22T06:30:00Z"), &utc));
        assert!(weekends.is_quiet_at(ms("2026-06-21T22:30:00Z"), &utc));
        assert!(weekends.is_quiet_at(ms("2026-06-22T06:30:00Z"), &utc));

        // Next end for Weekdays on Saturday noon jumps to Tuesday 07:00 (Monday night's end).
        assert_eq!(
            weekdays.next_end_at(ms("2026-06-20T12:00:00Z"), &utc),
            Some(ms("2026-06-23T07:00:00Z"))
        );
        // Next end for Weekends on Monday noon jumps to Sunday 07:00 (Saturday night's end).
        assert_eq!(
            weekends.next_end_at(ms("2026-06-22T12:00:00Z"), &utc),
            Some(ms("2026-06-28T07:00:00Z"))
        );
    }

    #[test]
    fn dst_spring_forward_handles_overnight_and_skipped_wall_times() {
        let la = tz_la();
        // America/Los_Angeles springs forward on Sun 2026-03-08: 01:59:59-08:00 -> 03:00:00-07:00 (10:00Z).

        // 1. Standard overnight 22:00–07:00 spans 8 real hours and ends at 07:00 PDT (14:00Z).
        let overnight = QuietHours::new(true, 22 * 60, 7 * 60, QuietDays::EveryDay);
        let sat_2230_pst = ms("2026-03-08T06:30:00Z"); // Sat 22:30 PST
        let sun_0700_pdt = ms("2026-03-08T14:00:00Z"); // Sun 07:00 PDT
        assert!(overnight.is_quiet_at(sat_2230_pst, &la));
        assert_eq!(overnight.current_window_end(sat_2230_pst, &la), Some(sun_0700_pdt));
        assert!(overnight.is_quiet_at(sun_0700_pdt - 1, &la));
        assert!(!overnight.is_quiet_at(sun_0700_pdt, &la));

        // 2. End falls inside the skipped 02:00–03:00 gap (22:00–02:30): ends right at 03:00 PDT (10:00Z).
        let end_in_gap = QuietHours::new(true, 22 * 60, 2 * 60 + 30, QuietDays::EveryDay);
        let jump_instant = ms("2026-03-08T10:00:00Z"); // 03:00 PDT
        assert!(end_in_gap.is_quiet_at(jump_instant - 1, &la)); // 01:59:59.999 PST
        assert_eq!(end_in_gap.current_window_end(jump_instant - 1, &la), Some(jump_instant));
        assert!(!end_in_gap.is_quiet_at(jump_instant, &la)); // 03:00:00 PDT

        // Start inside it (02:30–07:00): starts right as the clocks jump, neither early nor late.
        let start_in_gap = QuietHours::new(true, 2 * 60 + 30, 7 * 60, QuietDays::EveryDay);
        assert!(!start_in_gap.is_quiet_at(jump_instant - 1, &la));
        assert_eq!(start_in_gap.current_window(jump_instant, &la), Some((jump_instant, sun_0700_pdt)));

        // Every skipped minute is the jump itself, also where the clocks move by half an hour
        // (Lord Howe Island, Sun 2026-10-04: 02:00+10:30 -> 02:30+11:00, 15:30Z the day before).
        for m in 120..180 {
            assert_eq!(resolve_local_ms(jiff::civil::date(2026, 3, 8), m, &la), Some(jump_instant), "02:{:02}", m - 120);
        }
        let lord_howe = TimeZone::get("Australia/Lord_Howe").expect("tzdb");
        for m in 120..150 {
            assert_eq!(resolve_local_ms(jiff::civil::date(2026, 10, 4), m, &lord_howe), Some(ms("2026-10-03T15:30:00Z")), "02:{:02}", m - 120);
        }

        // 3. Window entirely inside the skipped gap (02:15–02:45): empty on spring-forward day.
        let all_in_gap = QuietHours::new(true, 2 * 60 + 15, 2 * 60 + 45, QuietDays::EveryDay);
        assert!(!all_in_gap.is_quiet_at(jump_instant - 1, &la));
        assert!(!all_in_gap.is_quiet_at(jump_instant, &la));
        assert!(!all_in_gap.is_quiet_at(jump_instant + 30 * 60_000, &la));
    }

    #[test]
    fn dst_fall_back_handles_overnight_and_repeated_hour_without_double_trigger() {
        let la = tz_la();
        // America/Los_Angeles falls back on Sun 2026-11-01: 01:59:59-07:00 -> 01:00:00-08:00 (09:00Z).

        // 1. Standard overnight 22:00–07:00 spans 10 real hours and ends at 07:00 PST (15:00Z).
        let overnight = QuietHours::new(true, 22 * 60, 7 * 60, QuietDays::EveryDay);
        let sat_2230_pdt = ms("2026-11-01T05:30:00Z"); // Sat 22:30 PDT
        let sun_0700_pst = ms("2026-11-01T15:00:00Z"); // Sun 07:00 PST
        assert!(overnight.is_quiet_at(sat_2230_pdt, &la));
        assert_eq!(overnight.current_window_end(sat_2230_pdt, &la), Some(sun_0700_pst));
        assert!(overnight.is_quiet_at(ms("2026-11-01T08:30:00Z"), &la)); // 1st 01:30 PDT
        assert!(overnight.is_quiet_at(ms("2026-11-01T09:30:00Z"), &la)); // 2nd 01:30 PST
        assert!(!overnight.is_quiet_at(sun_0700_pst, &la));

        // 2. End falls in the repeated hour (22:00–01:30): ends ONCE at the first 01:30 PDT (08:30Z)
        // and does NOT re-enter quiet hours during the second 01:00–01:30 PST.
        let end_in_fold = QuietHours::new(true, 22 * 60, 1 * 60 + 30, QuietDays::EveryDay);
        let first_0130 = ms("2026-11-01T08:30:00Z"); // 01:30 PDT
        let second_0115 = ms("2026-11-01T09:15:00Z"); // 01:15 PST (repeated)
        assert!(end_in_fold.is_quiet_at(first_0130 - 1, &la));
        assert_eq!(end_in_fold.current_window_end(sat_2230_pdt, &la), Some(first_0130));
        assert!(!end_in_fold.is_quiet_at(first_0130, &la));
        assert!(!end_in_fold.is_quiet_at(second_0115, &la));
    }

    #[test]
    fn held_arrivals_deduplicate_filter_unread_in_inbox_and_format_up_to_three_senders() {
        let mut hold = QuietHold::default();
        let end = ms("2026-06-16T07:00:00Z");

        // Same conversation gets two messages overnight -> counted once, keeps newest sender/time.
        assert!(hold.record(
            HeldArrival {
                account: "work".into(),
                thread: "t1".into(),
                sender: "Ana".into(),
                arrived_ms: ms("2026-06-15T22:15:00Z"),
            },
            end,
        ));
        assert!(hold.record(
            HeldArrival {
                account: "work".into(),
                thread: "t1".into(),
                sender: "Ana Rivera".into(),
                arrived_ms: ms("2026-06-15T23:00:00Z"),
            },
            end,
        ));
        assert_eq!(hold.len(), 1);

        // Add four more conversations: one will be read/archived before morning.
        for (thread, sender, at) in [
            ("t2", "Sam", "2026-06-16T01:00:00Z"),
            ("t3", "Priya", "2026-06-16T02:00:00Z"),
            ("t4", "Marcus", "2026-06-16T03:00:00Z"),
            ("t5", "Theo", "2026-06-16T04:00:00Z"),
            ("t6", "Priya", "2026-06-16T05:00:00Z"),
        ] {
            hold.record(
                HeldArrival {
                    account: "work".into(),
                    thread: thread.into(),
                    sender: sender.into(),
                    arrived_ms: ms(at),
                },
                end,
            );
        }

        // Round-trip through JSON (simulating app restart during quiet hours).
        let json = serde_json::to_string(&hold).expect("serialize hold");
        let restored: QuietHold = serde_json::from_str(&json).expect("deserialize hold");
        assert_eq!(restored, hold);

        // t5 ("Theo") was read/archived before 07:00 -> excluded; t6 & t3 share sender "Priya" -> deduplicated.
        let summary = restored
            .build_summary(|_, thread| thread != "t5")
            .expect("summary for remaining 5");
        assert_eq!(summary.count, 5);
        assert_eq!(summary.senders, vec!["Priya", "Marcus", "Sam"]);
        assert_eq!(summary.title, "Quiet hours ended");
        assert_eq!(
            summary.body,
            "5 new conversations from Priya, Marcus, Sam, and 1 other"
        );

        // Exactly 1 unread remaining.
        let one = restored
            .build_summary(|_, thread| thread == "t2")
            .expect("summary for 1");
        assert_eq!(one.count, 1);
        assert_eq!(one.body, "1 new conversation from Sam");

        // Exactly 2 unread remaining.
        let two = restored
            .build_summary(|_, thread| matches!(thread, "t2" | "t3"))
            .expect("summary for 2");
        assert_eq!(two.count, 2);
        assert_eq!(two.body, "2 new conversations from Priya and Sam");

        // Exactly 3 unique senders remaining.
        let three = restored
            .build_summary(|_, thread| matches!(thread, "t2" | "t3" | "t4"))
            .expect("summary for 3");
        assert_eq!(three.count, 3);
        assert_eq!(three.body, "3 new conversations from Marcus, Priya, and Sam");

        // None still unread in inbox -> no notification!
        assert_eq!(restored.build_summary(|_, _| false), None);
    }

    #[test]
    fn sleep_through_end_and_restart_during_quiet_behave_sensibly() {
        let utc = TimeZone::UTC;
        let q = QuietHours::new(true, 22 * 60, 7 * 60, QuietDays::EveryDay);
        let mut hold = QuietHold::default();
        let end = q.current_window_end(ms("2026-06-15T23:00:00Z"), &utc).unwrap();
        hold.record(
            HeldArrival {
                account: "work".into(),
                thread: "t1".into(),
                sender: "Ana".into(),
                arrived_ms: ms("2026-06-15T23:00:00Z"),
            },
            end,
        );

        // Restart during quiet hours (01:00): still quiet -> must NOT flush yet.
        assert!(!hold.should_flush(&q, ms("2026-06-16T01:00:00Z"), &utc));

        // Computer slept past 07:00 and woke at 09:30 -> outside quiet hours -> flushes!
        assert!(hold.should_flush(&q, ms("2026-06-16T09:30:00Z"), &utc));

        // Computer slept all day and woke inside NEXT night's quiet hours (22:30) -> stays quiet!
        assert!(!hold.should_flush(&q, ms("2026-06-16T22:30:00Z"), &utc));

        // Quiet hours disabled -> never flushes.
        let disabled = QuietHours { enabled: false, ..q };
        assert!(!hold.should_flush(&disabled, ms("2026-06-16T09:30:00Z"), &utc));
    }

    #[test]
    fn format_time_supports_12h_and_24h() {
        assert_eq!(QuietHours::format_time(0, true), "12:00 AM");
        assert_eq!(QuietHours::format_time(0, false), "00:00");
        assert_eq!(QuietHours::format_time(7 * 60, true), "7:00 AM");
        assert_eq!(QuietHours::format_time(7 * 60, false), "07:00");
        assert_eq!(QuietHours::format_time(12 * 60, true), "12:00 PM");
        assert_eq!(QuietHours::format_time(12 * 60, false), "12:00");
        assert_eq!(QuietHours::format_time(22 * 60 + 30, true), "10:30 PM");
        assert_eq!(QuietHours::format_time(22 * 60 + 30, false), "22:30");
    }
}
