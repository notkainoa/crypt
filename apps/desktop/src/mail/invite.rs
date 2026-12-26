//! Invitations in the reader (round 19): what a calendar message says, read from the engine's
//! facts (its invitation parser's, docs/engine.md "Round 12: invitations"), cleaned for showing.
//!
//! The facts are the engine's inbox_mail::invite::Invitation, mirrored here so the reader builds
//! before Command::Invitation reaches main: until then main gives only a title, a start, an end
//! and a place (Header.invite, the demo's), with no kind and no people, so nothing can be
//! answered. A debug build reads the engine's facts for its samples from INBOX_TEST_INVITES (a
//! JSON object from a calendar file's name to the engine's invitations) for walks.
//!
//! Everything in an invitation is the sender's text: lengths are capped, direction overrides
//! and control characters taken out, and nothing in it becomes a link.

use inbox_core::time::{LocalClock, formats, hour12, now_ms};
use serde::Deserialize;

/// What the calendar file asks for (its METHOD).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub enum Method {
    Request,
    Reply,
    Cancel,
    Publish,
    Counter,
    DeclineCounter,
    Refresh,
    Add,
    Other(String),
}

/// What the message means for the person. Unknown: the facts don't say (main's, for now).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum Kind {
    New,
    Update,
    Cancellation,
    Reply,
    Other,
    #[default]
    Unknown,
}

/// An attendee's answer.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub enum Partstat {
    NeedsAction,
    Accepted,
    Tentative,
    Declined,
    Delegated,
    Other(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Person {
    pub name: String,
    pub address: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Attendee {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub address: String,
    pub partstat: Partstat,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Recurrence {
    /// The RRULE as written, which says when the series stops.
    #[serde(default)]
    pub rule: String,
    pub words: Option<String>,
}

/// An instant as the file gave it: UTC, its zone, its wall clock ("2026-12-03T09:30"), whether it
/// floats (the same wall time everywhere) or is a date alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct When {
    pub utc_ms: i64,
    pub zone: Option<String>,
    pub wall: String,
    pub floating: bool,
    pub date_only: bool,
}

/// One invitation a message carries.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Facts {
    pub method: Option<Method>,
    pub uid: String,
    /// Its SEQUENCE: an organiser's change worth answering again raises it.
    pub sequence: i64,
    pub kind: Kind,
    pub summary: String,
    pub location: String,
    pub description: String,
    pub start: Option<When>,
    pub end: Option<When>,
    pub all_day: bool,
    pub organizer: Option<Person>,
    pub attendees: Vec<Attendee>,
    pub recurrence: Option<Recurrence>,
    pub recurrence_id: Option<When>,
    pub status: Option<String>,
}

impl Facts {
    /// Main's few facts (the demo's): a title, a start, an end and a place; no kind, no people.
    pub fn from_header(title: &str, start: i64, end: i64, location: &str) -> Facts {
        let at = |ms: i64| When { utc_ms: ms, ..When::default() };
        Facts { summary: title.to_owned(), location: location.to_owned(), start: Some(at(start)), end: Some(at(end)), ..Facts::default() }
    }

    /// Which date of a series it is, "" for the event itself, as `InvitationFacts.instance` says it.
    pub fn instance(&self) -> String {
        self.recurrence_id.as_ref().map(|w| w.utc_ms.to_string()).unwrap_or_default()
    }

    /// Whether the facts are the engine's whole reading (a kind), so the block says what the
    /// invitation's own page says and that page can fold away.
    pub fn whole(&self) -> bool {
        self.kind != Kind::Unknown
    }

    /// Whether the block says all the message does, so the invitation's own page can fold: the
    /// engine's whole reading, sent by the organiser's calendar itself (from the organiser's
    /// address: a forward, with its forwarder's words, comes from someone else), with the
    /// organiser's note shown whole.
    pub fn says_all(&self, from: Option<&str>) -> bool {
        self.whole()
            && self.organizer.as_ref().is_some_and(|o| !o.address.trim().is_empty() && from.is_some_and(|f| f.trim().eq_ignore_ascii_case(o.address.trim())))
            && note_and_whole(&self.description).1
    }

    /// The person's own answer in the file (a changed event sent again keeps it), if given.
    pub fn my_answer(&self, mine: &dyn Fn(&str) -> bool) -> Option<Partstat> {
        self.me(mine).map(|a| a.partstat.clone()).filter(|p| matches!(p, Partstat::Accepted | Partstat::Tentative | Partstat::Declined))
    }

    /// Whether the event is called off (a cancellation, or a STATUS of CANCELLED).
    pub fn cancelled(&self) -> bool {
        self.kind == Kind::Cancellation || self.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("cancelled"))
    }

    /// The person among the attendees (one of their addresses), if they're one.
    pub fn me<'a>(&'a self, mine: &dyn Fn(&str) -> bool) -> Option<&'a Attendee> {
        self.attendees.iter().find(|a| !a.address.is_empty() && mine(&a.address))
    }

    /// Whether it's behind us: its end (or its start) has passed. A series is once its rule has
    /// stopped; a time only written on a wall isn't told.
    pub fn over(&self, clock: &LocalClock) -> bool {
        const DAY_MS: i64 = 86_400_000;
        if let Some(r) = &self.recurrence {
            return inbox_api::series_ends(&r.rule).is_some_and(|end| end < clock.now_ms);
        }
        match (&self.start, &self.end) {
            // A whole day is the person's own day, whatever the hour is in Greenwich. Its end is the
            // day after it (RFC 5545, 3.6.1); without one it's a day long.
            (_, Some(end)) if end.date_only && end.utc_ms != 0 => clock.today() >= end.utc_ms.div_euclid(DAY_MS),
            (Some(start), None) if start.date_only && start.utc_ms != 0 => clock.today() > start.utc_ms.div_euclid(DAY_MS),
            (start, end) => end.as_ref().or(start.as_ref()).is_some_and(|w| !w.floating && !w.date_only && w.utc_ms != 0 && w.utc_ms < clock.now_ms),
        }
    }

    /// Whether the person can answer it here: a request (new or changed) that names them, not
    /// called off, and not one they organise.
    pub fn answerable(&self, mine: &dyn Fn(&str) -> bool) -> bool {
        matches!(self.method, Some(Method::Request)) && matches!(self.kind, Kind::New | Kind::Update) && !self.cancelled()
            && self.me(mine).is_some()
            && !self.organizer.as_ref().is_some_and(|o| !o.address.is_empty() && mine(&o.address))
    }
}

/// Whether a mail that brings an invitation says something of its own besides: a few words of the
/// sender's, not the calendar's page about the event.
pub fn has_note(text: &str, title: &str) -> bool {
    const MOST: usize = 600;
    const PAGE: [&str; 14] = ["http://", "https://", "when:", "where:", "who:", "organizer:", "organiser:", "you have been invited", "invited you", "invitation from", "reply for", "meeting id", "view this event", "has been canceled"];
    let low = text.trim().to_lowercase();
    let title = title.trim().to_lowercase();
    !low.is_empty() && low.chars().count() <= MOST && !PAGE.iter().any(|p| low.contains(p)) && (title.is_empty() || !low.contains(&title))
}

/// Where the person's answer to an invitation was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerFrom {
    /// Given in this session.
    Here,
    /// Their own REPLY further on in the conversation.
    Replied,
    /// The invitation file's PARTSTAT for them.
    File,
    /// Their answer to an earlier version at the same sequence: it stands.
    Earlier,
}

/// What became of an answer's outgoing REPLY, from the composer's outbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// Held, waiting or being handed over; whether it's being taken back to edit.
    Held { undoing: bool },
    Sent,
    /// Turned down, or looked for in Sent and not found.
    Failed,
}

/// Whether a file is a calendar file (an invitation's .ics).
pub fn calendar_file(mime: &str, name: &str) -> bool {
    matches!(mime.trim().to_ascii_lowercase().as_str(), "text/calendar" | "application/ics") || name.trim().to_ascii_lowercase().ends_with(".ics")
}

/// The longest a title, a place, a name or a note is shown (characters).
pub const TITLE_MAX: usize = 160;
pub const PLACE_MAX: usize = 200;
pub const NAME_MAX: usize = 80;
pub const NOTE_MAX: usize = 600;
const NOTE_LINES: usize = 8;

/// The sender's text made safe to show on one line: direction overrides and isolates, and
/// control characters, out; runs of space (newlines too) one space; at most max characters,
/// cut at a word with "…".
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in s.chars() {
        if bidi_control(c) {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    cap(&out, max)
}

/// A place written over lines ("Café Einstein\nKurfürstenstraße 58") on one: its lines joined
/// with ", ".
pub fn place(s: &str) -> String {
    let lines: Vec<String> = s.lines().map(|l| clean(l, PLACE_MAX)).filter(|l| !l.is_empty()).collect();
    clean(&lines.join(", "), PLACE_MAX)
}

/// The note a person wrote in the invitation (its description), without what calendar programs
/// add after it (Google's "-::~:~::~" block with Meet's joining words, Outlook's and Teams'
/// underscored rule and joining block): a few lines, capped, plain.
pub fn note(s: &str) -> String {
    note_and_whole(s).0
}

/// The note, and whether it's all of what the person wrote (not cut for length or lines).
pub fn note_and_whole(s: &str) -> (String, bool) {
    let mut whole = true;
    let mut lines: Vec<String> = Vec::new();
    for l in s.lines() {
        let t = l.trim();
        if t.starts_with("-::~") || t.starts_with("____") || t.starts_with("Join with Google Meet") || t.starts_with("Microsoft Teams") || t.starts_with("Join on your computer") {
            break;
        }
        let c = clean(t, NOTE_MAX);
        if c.is_empty() && lines.last().is_none_or(|x| x.is_empty()) {
            continue;
        }
        // A line longer than the note's room is cut: the note isn't whole.
        whole &= t.chars().count() <= NOTE_MAX;
        if lines.len() >= NOTE_LINES && !c.is_empty() {
            whole = false;
            break;
        }
        if lines.len() >= NOTE_LINES {
            continue;
        }
        lines.push(c);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let text = lines.join("\n");
    whole &= text.chars().count() <= NOTE_MAX;
    (cap(&text, NOTE_MAX), whole)
}

fn cap(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let cut: String = s.chars().take(max).collect();
    let at = cut.rfind(char::is_whitespace).filter(|&i| i > cut.len() / 2).unwrap_or(cut.len());
    format!("{}…", cut[..at].trim_end())
}

/// Characters that change the direction of the text after them (U+202A–202E, U+2066–2069, the
/// marks U+200E, U+200F and U+061C): an invitation's title can't turn its own words around.
fn bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')
}

const YEAR_MS: i64 = 366 * 86_400_000;

/// A wall clock ("2026-12-03T09:30", "2026-12-03") as if it were UTC, in ms.
fn wall_ms(wall: &str) -> Option<i64> {
    let num = |a: usize, b: usize| wall.get(a..b).and_then(|s| s.parse::<i64>().ok());
    let (y, m, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let (h, mi) = if wall.len() >= 16 { (num(11, 13)?, num(14, 16)?) } else { (0, 0) };
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400_000 + h * 3_600_000 + mi * 60_000)
}

/// A zone as people say it: a city for an IANA name ("America/Los_Angeles" is "Los Angeles"),
/// Windows' names as written ("W. Europe Standard Time"), capped.
pub fn zone_words(zone: &str) -> String {
    let z = clean(zone, 48);
    match z.rsplit_once('/') {
        Some((_, city)) if !city.is_empty() && !z.contains(' ') => city.replace('_', " "),
        _ => z,
    }
}

/// When it is, in the person's zone, with the original zone's clock after it where that reads
/// differently: "Thursday 3 December, 18:30–19:30 (9:30–10:30 in Los Angeles)". A floating time
/// is the same wall time everywhere; a date alone is a day ("Thursday 24 December, all day").
pub fn when_words(clock: &LocalClock, start: &When, end: Option<&When>, all_day: bool) -> String {
    let f = formats();
    let now = now_ms();
    let fixed = LocalClock::new(now, 0);
    let time_of = |c: &LocalClock, t: i64| if hour12() { c.render(&f.time12, t) } else { c.render(&f.time24, t) };
    let year_now = clock.civil(now).year;
    let day_of = |c: &LocalClock, t: i64| if c.civil(t).year == year_now { c.render(&f.long_weekday, t) } else { c.render(&f.long_weekday_year, t) };
    let same_day = |c: &LocalClock, s: i64, e: i64| {
        let (a, b) = (c.civil(s), c.civil(e));
        (a.year, a.month, a.day) == (b.year, b.month, b.day)
    };
    // A date alone, or a time as written (floating), drawn as a UTC wall clock.
    if start.date_only || all_day || start.floating {
        let Some(s) = wall_ms(&start.wall).or((start.utc_ms != 0).then_some(start.utc_ms)) else { return String::new() };
        // An end over a year on is the sender's nonsense (a hostile file's year 9999): left out.
        let e = end.and_then(|e| wall_ms(&e.wall)).filter(|&e| e - s <= YEAR_MS);
        if start.date_only || all_day {
            // An all-day end is the day after the last (DTEND is exclusive).
            return match e.map(|e| e - 86_400_000).filter(|&l| l > s) {
                Some(l) => format!("{} – {}, all day", day_of(&fixed, s), day_of(&fixed, l)),
                None => format!("{}, all day", day_of(&fixed, s)),
            };
        }
        return match e.filter(|&e| e >= s) {
            Some(e) if same_day(&fixed, s, e) => format!("{}, {}–{}", day_of(&fixed, s), time_of(&fixed, s), time_of(&fixed, e)),
            Some(e) => format!("{}, {} – {}, {}", day_of(&fixed, s), time_of(&fixed, s), day_of(&fixed, e), time_of(&fixed, e)),
            None => format!("{}, {}", day_of(&fixed, s), time_of(&fixed, s)),
        };
    }
    let s = start.utc_ms;
    let e = end.map(|e| e.utc_ms).filter(|&e| e >= s && e - s <= YEAR_MS);
    let local = match e {
        Some(e) if same_day(clock, s, e) => format!("{}, {}–{}", day_of(clock, s), time_of(clock, s), time_of(clock, e)),
        Some(e) => format!("{}, {} – {}, {}", day_of(clock, s), time_of(clock, s), day_of(clock, e), time_of(clock, e)),
        None => format!("{}, {}", day_of(clock, s), time_of(clock, s)),
    };
    // The organiser's zone where its clock reads differently from the person's.
    // UTC is how calendars write a time down, not where anyone is.
    let nowhere = |z: &str| ["", "utc", "etc/utc", "z", "gmt", "etc/gmt"].contains(&z.trim().to_lowercase().as_str());
    let theirs = start.zone.as_deref().filter(|z| !nowhere(z)).and_then(|z| {
        let w = wall_ms(&start.wall)?;
        let (c, o) = (clock.civil(s), fixed.civil(w));
        if (c.year, c.month, c.day, c.hour, c.minute) == (o.year, o.month, o.day, o.hour, o.minute) {
            return None;
        }
        let ew = end.and_then(|e| wall_ms(&e.wall)).filter(|&ew| ew >= w && ew - w <= YEAR_MS);
        let hours = match ew {
            Some(ew) if same_day(&fixed, w, ew) => format!("{}–{}", time_of(&fixed, w), time_of(&fixed, ew)),
            _ => time_of(&fixed, w),
        };
        // Its day too when it's another day there.
        let day = if (c.year, c.month, c.day) != (o.year, o.month, o.day) { format!("{}, ", day_of(&fixed, w)) } else { String::new() };
        Some(format!("{day}{hours} in {}", zone_words(z)))
    });
    match theirs {
        Some(t) => format!("{local} ({t})"),
        None => local,
    }
}

/// What an update changed from the invitation before it, in words for the block: the parts that
/// differ, each as it was ("Was Thursday, December 3, 12:30 PM–1:30 PM", "Was in Room 4B", "Was
/// called Design review").
pub fn changes(clock: &LocalClock, before: &Facts, now: &Facts) -> Vec<String> {
    let mut out = Vec::new();
    let at = |f: &Facts| (f.start.as_ref().map(|w| (w.utc_ms, w.wall.clone())), f.end.as_ref().map(|w| (w.utc_ms, w.wall.clone())), f.all_day);
    if at(before) != at(now)
        && let Some(s) = before.start.as_ref()
    {
        let w = when_words(clock, s, before.end.as_ref(), before.all_day);
        if !w.is_empty() {
            out.push(format!("Was {w}"));
        }
    }
    let (p0, p1) = (place(&before.location), place(&now.location));
    if p0 != p1 {
        out.push(if p0.is_empty() { "No place was given before".to_owned() } else { format!("Was in {p0}") });
    }
    let (t0, t1) = (clean(&before.summary, TITLE_MAX), clean(&now.summary, TITLE_MAX));
    if t0 != t1 && !t0.is_empty() {
        out.push(format!("Was called {t0}"));
    }
    let often = |f: &Facts| f.recurrence.as_ref().and_then(|r| r.words.as_deref()).map(|w| clean(w, PLACE_MAX));
    if often(before) != often(now) {
        out.push(match often(before) {
            Some(w) => format!("Was {}", w.to_lowercase()),
            None => "Didn't repeat before".to_owned(),
        });
    }
    out
}

/// The engine's facts for the walks' samples, by calendar file name (debug builds only).
#[cfg(debug_assertions)]
pub fn fixture(name: &str) -> Option<Facts> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static MAP: OnceLock<HashMap<String, Facts>> = OnceLock::new();
    MAP.get_or_init(|| {
        let Some(path) = inbox_api::lab_var_os!("INBOX_TEST_INVITES") else { return HashMap::new() };
        let Ok(bytes) = std::fs::read(path) else { return HashMap::new() };
        let Ok(all) = serde_json::from_slice::<HashMap<String, serde_json::Value>>(&bytes) else { return HashMap::new() };
        all.into_iter()
            .filter_map(|(k, v)| {
                let first = v.as_array()?.first()?.clone();
                Some((k, serde_json::from_value::<Facts>(first).ok()?))
            })
            .collect()
    })
    .get(name)
    .cloned()
}

#[cfg(not(debug_assertions))]
pub fn fixture(_: &str) -> Option<Facts> {
    None
}

#[cfg(test)]
mod over_tests {
    use super::*;

    #[test]
    fn a_whole_day_is_over_when_the_persons_own_day_is() {
        const DAY: i64 = 86_400_000;
        let date = |day: i64| Some(When { utc_ms: day * DAY, date_only: true, ..When::default() });
        // December 24 (day 20,811), at one minute past four in the afternoon in California: it's
        // already the 25th in Greenwich.
        let four = 20_812 * DAY + 60_000;
        let today = Facts { start: date(20_811), ..Facts::default() };
        let four = LocalClock::new(four, -8 * 3600);
        assert!(!today.over(&four), "it's still the 24th here");
        assert!(!Facts { end: date(20_812), ..today.clone() }.over(&four) && today.over(&LocalClock::new(four.now_ms, 0)));
        // The end of a whole day is the day after it (RFC 5545): the 23rd is over on the 24th.
        let yesterday = Facts { start: date(20_810), end: date(20_811), ..Facts::default() };
        assert!(yesterday.over(&four));
    }

    #[test]
    fn one_whose_end_has_passed_is_over() {
        let at = |ms: i64| Some(When { utc_ms: ms, ..When::default() });
        let hour = 3_600_000;
        let f = Facts { start: at(10 * hour), end: at(11 * hour), ..Facts::default() };
        let clock = |ms: i64| LocalClock::new(ms, 0);
        assert!(!f.over(&clock(9 * hour)) && !f.over(&clock(10 * hour + 1)) && f.over(&clock(11 * hour + 1)));
        // With no end it's its start; a date alone lasts its day; a series goes on.
        assert!(Facts { end: None, ..f.clone() }.over(&clock(10 * hour + 1)));
        let day = Facts { start: Some(When { utc_ms: 24 * hour, date_only: true, ..When::default() }), end: None, ..Facts::default() };
        assert!(!day.over(&clock(40 * hour)) && day.over(&clock(49 * hour)));
        assert!(!Facts { recurrence: Some(Recurrence::default()), ..f }.over(&clock(1_000 * hour)));
    }

    #[test]
    fn a_few_words_of_the_senders_are_a_note() {
        assert!(has_note("It's off. Sorry, the room fell through.\n", "Budget talk"));
        assert!(!has_note("  \n", "Budget talk"));
        assert!(!has_note("Budget talk\nWhen: Tuesday\nWhere: Room 4", "Budget talk"));
        assert!(!has_note("Join the call: https://meet.example/abc", "Standup"));
    }

    #[test]
    fn a_time_in_utc_names_no_place() {
        let clock = LocalClock::new(1_800_000_000_000, -8 * 3600);
        let start = |zone: &str| When { utc_ms: 1_799_766_000_000, zone: Some(zone.into()), wall: "2027-01-12T15:00".into(), ..When::default() };
        assert!(!when_words(&clock, &start("UTC"), None, false).contains(" in "));
        assert!(when_words(&clock, &start("Europe/London"), None, false).contains(" in London"));
    }
}
