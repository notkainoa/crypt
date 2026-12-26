//! Calendar invitations: iCalendar (RFC 5545) sent by mail (iMIP, RFC 6047). [parse] reads
//! each event's facts for the app to show; [reply] writes the REPLY (RFC 5546) a person sends to
//! answer one.
//!
//! Everything is bounded, whatever the input: at most 1 MiB in, 64 KiB per unfolded line, 64
//! events, 500 attendees each, a few dozen time zones; no input makes it panic.
use serde::{Deserialize, Serialize};

const MAX_INPUT: usize = 1024 * 1024;
const MAX_LINE: usize = 64 * 1024;
const MAX_EVENTS: usize = 64;
const MAX_ATTENDEES: usize = 500;
const MAX_DEPTH: usize = 8;
const MAX_DESCRIPTION: usize = 4096;
/// Summary, location, names and addresses.
const MAX_TEXT: usize = 2048;
const MAX_ZONES: usize = 64;
const MAX_OBSERVANCES: usize = 256;
const MAX_RDATES: usize = 1024;
/// A VTIMEZONE kept to repeat in a reply.
const MAX_ZONE_BLOCK: usize = 32 * 1024;
const MAX_PARAMS: usize = 64;
/// Distinct zone names looked up per file (each may cost a system database lookup).
const MAX_ZONE_NAMES: usize = 64;

/// What the calendar file asks for (its METHOD).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    Request,
    Reply,
    Cancel,
    Publish,
    Counter,
    DeclineCounter,
    Refresh,
    Add,
    /// Any other value, uppercased.
    Other(String),
}

/// What this message means for the person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// A first invitation (REQUEST, SEQUENCE 0).
    New,
    /// A changed event: REQUEST with SEQUENCE above 0, a REQUEST for one instance of a series
    /// (RECURRENCE-ID), or ADD.
    Update,
    Cancellation,
    /// Someone answered (REPLY).
    Reply,
    /// A published event, a plain .ics, a counter-proposal and the rest.
    Other,
}

/// An attendee's answer (PARTSTAT).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Partstat {
    NeedsAction,
    Accepted,
    Tentative,
    Declined,
    Delegated,
    /// Any other value, uppercased.
    Other(String),
}

impl Partstat {
    /// The value as iCalendar writes it ("ACCEPTED").
    pub fn as_str(&self) -> &str {
        match self {
            Self::NeedsAction => "NEEDS-ACTION",
            Self::Accepted => "ACCEPTED",
            Self::Tentative => "TENTATIVE",
            Self::Declined => "DECLINED",
            Self::Delegated => "DELEGATED",
            Self::Other(v) => v,
        }
    }
    fn parse(v: &str) -> Self {
        match v.trim().to_ascii_uppercase().as_str() {
            "" | "NEEDS-ACTION" => Self::NeedsAction,
            "ACCEPTED" => Self::Accepted,
            "TENTATIVE" => Self::Tentative,
            "DECLINED" => Self::Declined,
            "DELEGATED" => Self::Delegated,
            o => Self::Other(o.to_string()),
        }
    }
}

/// The organizer: their name (CN) and address (without "mailto:").
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    pub address: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attendee {
    pub name: String,
    pub address: String,
    /// REQ-PARTICIPANT (the default), OPT-PARTICIPANT, CHAIR, NON-PARTICIPANT…
    pub role: String,
    pub partstat: Partstat,
    /// The organizer asked this attendee to answer.
    pub rsvp: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recurrence {
    /// The RRULE as written.
    pub rule: String,
    /// Short English for common rules ("Every weekday"); None for the rest (the app says
    /// "repeats").
    pub words: Option<String>,
    /// Dates left out of the series (EXDATE values).
    pub exceptions: usize,
}

/// A time as the file gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct When {
    /// The instant in UTC milliseconds. A floating time is read as if it were UTC; a date is
    /// its midnight UTC.
    pub utc_ms: i64,
    /// The TZID as written, or "UTC" for a time ending in Z; None for floating times and dates.
    pub zone: Option<String>,
    /// The local date-time as written: "2026-12-03T09:30" (":SS" added when not zero), or
    /// "2026-12-03" for a date.
    pub wall: String,
    /// No zone at all: the same wall time wherever the person is.
    pub floating: bool,
    /// A whole day (VALUE=DATE).
    pub date_only: bool,
    /// The file names a zone that is neither in it nor in the system's list: `utc_ms` reads the time as
    /// if it were UTC, and can be half a day off.
    #[serde(default)]
    pub unknown_zone: bool,
}

/// One event of a calendar file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invitation {
    /// None when the file has no METHOD (a plain .ics: read it as PUBLISH).
    pub method: Option<Method>,
    pub uid: String,
    /// 0 when absent.
    pub sequence: i64,
    pub kind: Kind,
    pub summary: String,
    pub location: String,
    /// At most 4 KB, without Google's "-::~:~::~" footer.
    pub description: String,
    /// DTSTART. None only for a CANCEL or REPLY without a readable one (RFC 5546 lets them
    /// leave it out); any other event without it is dropped.
    pub start: Option<When>,
    /// DTEND, or DTSTART + DURATION; None when the file gives neither, or there is no start.
    pub end: Option<When>,
    pub all_day: bool,
    pub organizer: Option<Person>,
    /// At most 500.
    pub attendees: Vec<Attendee>,
    pub recurrence: Option<Recurrence>,
    /// Set when this is one instance of a series.
    pub recurrence_id: Option<When>,
    /// CONFIRMED, TENTATIVE, CANCELLED, uppercased.
    pub status: Option<String>,
    /// A meeting link (http or https): X-GOOGLE-CONFERENCE, X-MICROSOFT-SKYPETEAMSMEETINGURL,
    /// else URL.
    pub url: Option<String>,
    /// The file's VTIMEZONE blocks for the zones of start and recurrence_id (unfolded lines
    /// joined by "\n"), so a reply can repeat them: RFC 5545 wants one for every TZID used.
    pub vtimezones: Vec<String>,
}

/// A start or an end, as far as it says when an event is over (the fields of `When`).
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub utc_ms: i64,
    pub date_only: bool,
    pub floating: bool,
    pub unknown_zone: bool,
}

/// Where a series stops by its rule.
enum Until {
    Utc(i64),
    /// A time on a wall, no zone told.
    Wall(i64),
    /// Midnight of the last day.
    Day(i64),
}
fn until(rule: &str) -> Option<Until> {
    let v = rule.split(';').find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case("UNTIL")).map(|(_, v)| v.trim()))?;
    let digits: String = v.chars().filter(char::is_ascii_digit).collect();
    let n = |r: std::ops::Range<usize>| digits.get(r).and_then(|d| d.parse::<i64>().ok());
    let (y, m, d) = (n(0..4)?, u32::try_from(n(4..6)?).ok()?, u32::try_from(n(6..8)?).ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let day = days_from_civil(y, m, d) * DAY_MS;
    Some(match (n(8..10), n(10..12), n(12..14)) {
        (Some(h @ 0..24), Some(mi @ 0..60), Some(s @ 0..=60)) => {
            let at = day + ((h * 60 + mi) * 60 + s) * 1000;
            if v.ends_with(['Z', 'z']) { Until::Utc(at) } else { Until::Wall(at) }
        }
        _ => Until::Day(day),
    })
}

const DAY_MS: i64 = 86_400_000;
/// How far behind Greenwich the last place on earth is.
const LAST_ZONE_MS: i64 = 12 * 3_600_000;

/// The moment an event is over, for everything that offers to answer it or sends the answer. None: not
/// told, or it goes on (also a series that stops after a number of times). `offset_ms` is how far the
/// person's clock is ahead of UTC at a moment. A whole day, and a time without a zone, are the person's
/// own. In doubt (a zone nobody here knows, a rule that doesn't say whose clock it means) it is the
/// latest it can be: an event taken for over can't be answered any more.
pub fn over_ms(start: Option<Point>, end: Option<Point>, rule: Option<&str>, offset_ms: &dyn Fn(i64) -> i64) -> Option<i64> {
    let told = |p: Option<Point>| p.filter(|p| p.utc_ms != 0);
    let (start, end) = (told(start), told(end));
    // What the person's clock shows then; the later one where it is changed that night.
    let own = |wall: i64| {
        let about = wall - offset_ms(wall);
        about.max(wall - offset_ms(about))
    };
    let at = |wall: i64, by: Point| match by {
        Point { date_only: true, .. } | Point { floating: true, .. } => own(wall),
        Point { unknown_zone: true, .. } => wall + LAST_ZONE_MS,
        _ => wall,
    };
    // An end that is a date is the day after the last (RFC 5545, 3.6.1); some write the last day itself,
    // or none: a whole day is a day long at least.
    let least = start.map(|s| if s.date_only { DAY_MS } else { 0 });
    let once = end.or(start).map(|by| at(by.utc_ms.max(start.map_or(i64::MIN, |s| s.utc_ms + least.unwrap_or(0))), by));
    let Some(rule) = rule else { return once };
    // UNTIL is when the last one may still begin: it goes on for as long as each does.
    let long = start.zip(end).map_or(0, |(s, e)| e.utc_ms - s.utc_ms).max(least.unwrap_or(0));
    let last = match (until(rule)?, start) {
        (Until::Day(day), Some(s)) if s.date_only => own(day + long),
        (Until::Utc(ms) | Until::Wall(ms), Some(s)) if s.date_only => own(ms.div_euclid(DAY_MS) * DAY_MS + long).max(ms + long),
        (Until::Utc(ms), _) => ms + long,
        (Until::Wall(ms), Some(s)) if s.floating => own(ms) + long,
        (Until::Day(day), Some(s)) if s.floating => own(day + DAY_MS) + long,
        (Until::Wall(ms), _) => ms + LAST_ZONE_MS + long,
        (Until::Day(day), _) => day + DAY_MS + LAST_ZONE_MS + long,
    };
    Some(once.map_or(last, |once| last.max(once)))
}

impl Invitation {
    /// Whether it's called off: a cancellation, or a STATUS of CANCELLED.
    pub fn called_off(&self) -> bool {
        self.kind == Kind::Cancellation || self.status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("cancelled"))
    }
    /// Whether it asks the person, whose addresses are `mine`: a request that names them, not of
    /// their own making.
    pub fn asks(&self, mine: &dyn Fn(&str) -> bool) -> bool {
        self.method == Some(Method::Request)
            && matches!(self.kind, Kind::New | Kind::Update)
            && self.attendees.iter().any(|a| !a.address.is_empty() && mine(&a.address))
            && !self.organizer.as_ref().is_some_and(|o| !o.address.is_empty() && mine(&o.address))
    }
    /// When it's over (`over_ms`).
    pub fn over_ms(&self, offset_ms: &dyn Fn(i64) -> i64) -> Option<i64> {
        let point = |w: &When| Point { utc_ms: w.utc_ms, date_only: w.date_only, floating: w.floating, unknown_zone: w.unknown_zone };
        over_ms(self.start.as_ref().map(point), self.end.as_ref().map(point), self.recurrence.as_ref().map(|r| r.rule.as_str()), offset_ms)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InviteError {
    /// Over 1 MiB.
    TooLarge,
    /// No complete VEVENT with a readable DTSTART (or a CANCEL or REPLY without one).
    NoEvent,
    /// A reply was asked for something that isn't a REQUEST (or a plain event).
    NotRequest,
    NoOrganizer,
    /// The address isn't an attendee of the event.
    NotAttendee,
    /// A reply's answer must be Accepted, Tentative or Declined.
    NotAnAnswer,
    /// A value can't be written (a control character, a malformed time).
    BadValue,
}

impl std::fmt::Display for InviteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "calendar file over 1 MiB",
            Self::NoEvent => "no event in the calendar file",
            Self::NotRequest => "only an invitation (REQUEST) can be answered",
            Self::NoOrganizer => "the invitation has no organizer",
            Self::NotAttendee => "not an attendee of this invitation",
            Self::NotAnAnswer => "the answer must be accepted, tentative or declined",
            Self::BadValue => "a value can't be written",
        })
    }
}

impl std::error::Error for InviteError {}

// ---------------------------------------------------------------------------------------------
// Content lines.

/// One property: name and parameter names uppercased, parameter values unquoted.
struct Prop {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl Prop {
    fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// Lines unfolded (CRLF or LF, then a space or tab) at the byte level, so a character split
/// across a fold comes back whole, then read as UTF-8 (lossily). Lines over 64 KiB are dropped.
fn unfold(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut have = false;
    let mut too_long = false;
    for raw in bytes.split(|b| *b == b'\n') {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if have && matches!(raw.first(), Some(b' ' | b'\t')) {
            let rest = raw.get(1..).unwrap_or_default();
            if too_long || cur.len().saturating_add(rest.len()) > MAX_LINE {
                too_long = true;
                cur.clear();
            } else {
                cur.extend_from_slice(rest);
            }
            continue;
        }
        if have && !too_long && !cur.is_empty() {
            out.push(String::from_utf8_lossy(&cur).into_owned());
        }
        cur.clear();
        too_long = raw.len() > MAX_LINE;
        if !too_long {
            cur.extend_from_slice(raw);
        }
        have = true;
    }
    if have && !too_long && !cur.is_empty() {
        out.push(String::from_utf8_lossy(&cur).into_owned());
    }
    out
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// "NAME;P=v;Q=\"a;b:c\",d:value". None for a malformed line (no name, an unterminated quote,
/// no colon).
fn parse_line(line: &str) -> Option<Prop> {
    let end = line.find([';', ':'])?;
    let name = line.get(..end)?;
    if !is_name(name) {
        return None;
    }
    let mut rest = line.get(end..)?;
    let mut params = Vec::new();
    loop {
        if let Some(value) = rest.strip_prefix(':') {
            return Some(Prop { name: name.to_ascii_uppercase(), params, value: value.to_string() });
        }
        let r = rest.strip_prefix(';')?;
        let pend = r.find(['=', ';', ':'])?;
        let pname = r.get(..pend)?;
        if !is_name(pname) {
            return None;
        }
        let mut r = r.get(pend..)?;
        let mut value = String::new();
        if let Some(v) = r.strip_prefix('=') {
            r = v;
            loop {
                if let Some(q) = r.strip_prefix('"') {
                    let close = q.find('"')?;
                    value.push_str(q.get(..close)?);
                    r = q.get(close + 1..)?;
                } else {
                    let vend = r.find([',', ';', ':'])?;
                    value.push_str(r.get(..vend)?);
                    r = r.get(vend..)?;
                }
                match r.strip_prefix(',') {
                    Some(n) => {
                        value.push(',');
                        r = n;
                    }
                    None => break,
                }
            }
        }
        if params.len() < MAX_PARAMS {
            params.push((pname.to_ascii_uppercase(), clean(&caret_decode(&value))));
        }
        rest = r;
    }
}

/// RFC 6868 parameter escapes: ^n newline, ^' double quote, ^^ caret.
fn caret_decode(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '^' {
            match chars.peek() {
                Some('n') => {
                    out.push('\n');
                    chars.next();
                }
                Some('\'') => {
                    out.push('"');
                    chars.next();
                }
                Some('^') => {
                    out.push('^');
                    chars.next();
                }
                _ => out.push('^'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Control characters dropped, except newline and tab.
fn clean(v: &str) -> String {
    v.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect()
}

/// TEXT unescaped (\n \N \, \; \\), control characters dropped.
fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        let c = if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => '\n',
                Some(o) => o,
                None => break,
            }
        } else {
            c
        };
        if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

/// At most max bytes, cut at a character boundary.
fn truncate(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut i = max;
        while !s.is_char_boundary(i) {
            i = i.saturating_sub(1);
        }
        s.truncate(i);
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Components.

struct RawEvent {
    calendar: usize,
    depth: usize,
    props: Vec<Prop>,
}

struct RawObs {
    daylight: bool,
    depth: usize,
    props: Vec<Prop>,
    /// Its property lines as written, to repeat in a reply.
    lines: Vec<String>,
}

struct RawZone {
    tzid: String,
    depth: usize,
    obs: Vec<RawObs>,
    /// Its own property lines as written (TZID, X-LIC-LOCATION…).
    lines: Vec<String>,
    size: usize,
    /// False when too large or a line has control characters: then no reply repeats it.
    block_ok: bool,
}

impl RawZone {
    /// Keeps a property line for the reply's copy, within the size limit.
    fn keep(&mut self, line: &str) -> Option<String> {
        self.size = self.size.saturating_add(line.len());
        if self.size > MAX_ZONE_BLOCK || line.chars().any(|c| c.is_control() && c != '\t') {
            self.block_ok = false;
        }
        self.block_ok.then(|| line.to_string())
    }

    /// The block rebuilt from the lines kept: BEGIN and END written here, so it is always whole.
    fn block(&self) -> Option<String> {
        if !self.block_ok || self.tzid.is_empty() {
            return None;
        }
        let mut out = vec!["BEGIN:VTIMEZONE"];
        out.extend(self.lines.iter().map(String::as_str));
        for o in &self.obs {
            out.push(if o.daylight { "BEGIN:DAYLIGHT" } else { "BEGIN:STANDARD" });
            out.extend(o.lines.iter().map(String::as_str));
            out.push(if o.daylight { "END:DAYLIGHT" } else { "END:STANDARD" });
        }
        out.push("END:VTIMEZONE");
        Some(out.join("\n"))
    }
}

fn parse_method(v: &str) -> Method {
    match v.trim().to_ascii_uppercase().as_str() {
        "REQUEST" => Method::Request,
        "REPLY" => Method::Reply,
        "CANCEL" => Method::Cancel,
        "PUBLISH" => Method::Publish,
        "COUNTER" => Method::Counter,
        "DECLINECOUNTER" => Method::DeclineCounter,
        "REFRESH" => Method::Refresh,
        "ADD" => Method::Add,
        o => Method::Other(truncate(clean(o), 64)),
    }
}

/// Every VEVENT of the file (at most 64), with their facts.
pub fn parse(bytes: &[u8]) -> Result<Vec<Invitation>, InviteError> {
    if bytes.len() > MAX_INPUT {
        return Err(InviteError::TooLarge);
    }
    let mut stack: Vec<String> = Vec::new();
    // Index 0: outside any VCALENDAR.
    let mut methods: Vec<Option<Method>> = vec![None];
    let mut cal = 0usize;
    let mut events: Vec<RawEvent> = Vec::new();
    let mut event: Option<RawEvent> = None;
    let mut zones: Vec<RawZone> = Vec::new();
    let mut zone: Option<RawZone> = None;
    let mut obs: Option<RawObs> = None;
    for line in unfold(bytes) {
        let Some(p) = parse_line(&line) else { continue };
        match p.name.as_str() {
            "BEGIN" => {
                let comp = p.value.trim().to_ascii_uppercase();
                // Too deep, or no name: the line is ignored (its END then matches nothing, or
                // closes an outer component early).
                if stack.len() >= MAX_DEPTH || !is_name(&comp) {
                    continue;
                }
                let top_level = matches!(stack.last().map(String::as_str), None | Some("VCALENDAR"));
                let depth = stack.len().saturating_add(1);
                match comp.as_str() {
                    "VCALENDAR" if stack.is_empty() => {
                        if methods.len() < 1024 {
                            methods.push(None);
                        }
                        cal = methods.len().saturating_sub(1);
                    }
                    "VEVENT" if top_level && event.is_none() && events.len() < MAX_EVENTS => {
                        event = Some(RawEvent { calendar: cal, depth, props: Vec::new() });
                    }
                    "VTIMEZONE" if top_level && zone.is_none() && zones.len() < MAX_ZONES => {
                        zone = Some(RawZone { tzid: String::new(), depth, obs: Vec::new(), lines: Vec::new(), size: 0, block_ok: true });
                    }
                    "STANDARD" | "DAYLIGHT" if obs.is_none() => {
                        if let Some(z) = &zone
                            && z.depth.saturating_add(1) == depth
                            && z.obs.len() < MAX_OBSERVANCES
                        {
                            obs = Some(RawObs { daylight: comp == "DAYLIGHT", depth, props: Vec::new(), lines: Vec::new() });
                        }
                    }
                    _ => {}
                }
                stack.push(comp);
            }
            "END" => {
                let comp = p.value.trim().to_ascii_uppercase();
                let Some(pos) = stack.iter().rposition(|c| *c == comp) else { continue };
                // Close it and anything left open inside it.
                while stack.len() > pos {
                    let depth = stack.len();
                    let Some(closed) = stack.pop() else { break };
                    match closed.as_str() {
                        "VEVENT" if event.as_ref().is_some_and(|e| e.depth == depth) => {
                            if let Some(e) = event.take() {
                                events.push(e);
                            }
                        }
                        "STANDARD" | "DAYLIGHT" if obs.as_ref().is_some_and(|o| o.depth == depth) => {
                            if let (Some(o), Some(z)) = (obs.take(), zone.as_mut()) {
                                z.obs.push(o);
                            }
                        }
                        "VTIMEZONE" if zone.as_ref().is_some_and(|z| z.depth == depth) => {
                            if let Some(z) = zone.take() {
                                zones.push(z);
                            }
                        }
                        "VCALENDAR" => cal = 0,
                        _ => {}
                    }
                }
            }
            _ => {
                let depth = stack.len();
                if let Some(e) = event.as_mut().filter(|e| e.depth == depth) {
                    e.props.push(p);
                } else if let Some(o) = obs.as_mut().filter(|o| o.depth == depth) {
                    if let Some(kept) = zone.as_mut().and_then(|z| z.keep(&line)) {
                        o.lines.push(kept);
                    }
                    o.props.push(p);
                } else if let Some(z) = zone.as_mut().filter(|z| z.depth == depth) {
                    if p.name == "TZID" {
                        if !z.tzid.is_empty() {
                            continue;
                        }
                        z.tzid = truncate(clean(p.value.trim()), 256);
                    }
                    if let Some(kept) = z.keep(&line) {
                        z.lines.push(kept);
                    }
                } else if p.name == "METHOD"
                    && stack.len() == 1
                    && stack.first().is_some_and(|c| c == "VCALENDAR")
                    && let Some(m) = methods.get_mut(cal)
                {
                    *m = Some(parse_method(&p.value));
                }
            }
        }
    }
    let mut zones = Zones::new(zones.into_iter().map(Zone::from_raw).collect());
    let out: Vec<Invitation> = events
        .into_iter()
        .filter_map(|e| {
            let method = methods.get(e.calendar).cloned().flatten();
            invitation(e, method, &mut zones)
        })
        .collect();
    if out.is_empty() {
        return Err(InviteError::NoEvent);
    }
    Ok(out)
}

fn strip_mailto(v: &str) -> &str {
    let v = v.trim();
    match v.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("mailto:") => v.get(7..).unwrap_or_default().trim(),
        _ => v,
    }
}

/// Name and address of an ORGANIZER or ATTENDEE; the EMAIL parameter when the value isn't a
/// mailto address.
fn person(p: &Prop) -> Person {
    let value = p.value.trim();
    let mut address = strip_mailto(value);
    if address.len() == value.len()
        && let Some(e) = p.param("EMAIL").filter(|e| e.contains('@'))
    {
        address = e.trim();
    }
    Person {
        name: truncate(p.param("CN").unwrap_or_default().trim().to_string(), MAX_TEXT),
        address: truncate(clean(address), MAX_TEXT),
    }
}

/// The meeting link, when it is http(s) and has no spaces.
fn link(v: &str) -> Option<String> {
    let v = v.trim();
    let lower = v.get(..8).unwrap_or(v).to_ascii_lowercase();
    (v.len() <= MAX_TEXT
        && (lower.starts_with("https://") || lower.starts_with("http://"))
        && !v.chars().any(|c| c.is_whitespace() || c.is_control()))
    .then(|| v.to_string())
}

/// The description without Google's footer (from the "-::~:~::~" line on), at most 4 KB.
fn description(v: &str) -> String {
    let mut text = unescape(v);
    if let Some(i) = text.find("-::~:~::~") {
        let start = text.get(..i).and_then(|s| s.rfind('\n')).map_or(0, |n| n.saturating_add(1));
        // Only when the marker starts its line.
        if text.get(start..i).is_some_and(|s| s.trim().is_empty()) {
            text.truncate(start);
        }
    }
    let text = text.trim_end().to_string();
    truncate(text, MAX_DESCRIPTION)
}

fn invitation(e: RawEvent, method: Option<Method>, zones: &mut Zones) -> Option<Invitation> {
    let first = |name: &str| e.props.iter().find(|p| p.name == name);
    let text = |name: &str| first(name).map(|p| truncate(unescape(&p.value), MAX_TEXT)).unwrap_or_default();
    let parsed = first("DTSTART").and_then(|p| zones.time(p));
    // A CANCEL or REPLY may leave DTSTART out; any other event needs it.
    if parsed.is_none() && !matches!(method, Some(Method::Cancel | Method::Reply)) {
        return None;
    }
    let end = match &parsed {
        None => None,
        Some(_) if first("DTEND").is_some() => first("DTEND").and_then(|p| zones.time(p)).map(|(w, _, _)| w),
        Some((start, civil, frame)) => first("DURATION").and_then(|p| zones.plus(start, civil, frame, &p.value)),
    };
    let (start, start_civil) = match parsed {
        Some((w, c, _)) => (Some(w), Some(c)),
        None => (None, None),
    };
    let recurrence_id = first("RECURRENCE-ID").and_then(|p| zones.time(p)).map(|(w, _, _)| w);
    let sequence = first("SEQUENCE").and_then(|p| p.value.trim().parse::<i64>().ok()).filter(|n| *n >= 0).unwrap_or(0);
    let kind = match &method {
        Some(Method::Request) if sequence > 0 || recurrence_id.is_some() => Kind::Update,
        Some(Method::Request) => Kind::New,
        Some(Method::Add) => Kind::Update,
        Some(Method::Cancel) => Kind::Cancellation,
        Some(Method::Reply) => Kind::Reply,
        _ => Kind::Other,
    };
    let organizer = first("ORGANIZER").map(person).filter(|p| !p.address.is_empty() || !p.name.is_empty());
    let attendees = e
        .props
        .iter()
        .filter(|p| p.name == "ATTENDEE")
        .take(MAX_ATTENDEES)
        .map(|p| {
            let Person { name, address } = person(p);
            let role = p.param("ROLE").map(|r| truncate(r.trim().to_ascii_uppercase(), 64)).filter(|r| !r.is_empty());
            Attendee {
                name,
                address,
                role: role.unwrap_or_else(|| "REQ-PARTICIPANT".to_string()),
                partstat: Partstat::parse(&truncate(p.param("PARTSTAT").unwrap_or_default().to_string(), 64)),
                rsvp: p.param("RSVP").is_some_and(|v| v.trim().eq_ignore_ascii_case("TRUE")),
            }
        })
        .collect();
    let recurrence = first("RRULE").map(|p| {
        let rule = truncate(clean(p.value.trim()), 1024);
        let exceptions = e
            .props
            .iter()
            .filter(|p| p.name == "EXDATE")
            .map(|p| p.value.split(',').filter(|v| !v.trim().is_empty()).count())
            .fold(0usize, usize::saturating_add);
        Recurrence { words: words(&rule, start_civil.as_ref()), rule, exceptions }
    });
    let status = first("STATUS")
        .map(|p| p.value.trim().to_ascii_uppercase())
        .filter(|s| is_name(s) && s.len() <= 64);
    let url = ["X-GOOGLE-CONFERENCE", "X-MICROSOFT-SKYPETEAMSMEETINGURL", "URL"]
        .iter()
        .find_map(|n| first(n).and_then(|p| link(&p.value)));
    let mut vtimezones = Vec::new();
    for w in start.iter().chain(recurrence_id.as_ref()) {
        if let Some(block) = w.zone.as_deref().filter(|_| !w.floating).and_then(|z| zones.block(z))
            && !vtimezones.contains(&block)
        {
            vtimezones.push(block);
        }
    }
    Some(Invitation {
        method,
        uid: truncate(unescape(first("UID").map(|p| p.value.trim()).unwrap_or_default()), MAX_TEXT),
        sequence,
        kind,
        summary: text("SUMMARY"),
        location: text("LOCATION"),
        description: first("DESCRIPTION").map(|p| description(&p.value)).unwrap_or_default(),
        all_day: start.as_ref().is_some_and(|w| w.date_only),
        start,
        end,
        organizer,
        attendees,
        recurrence,
        recurrence_id,
        status,
        url,
        vtimezones,
    })
}

// ---------------------------------------------------------------------------------------------
// Dates and times. Years 1 to 9999 only, so no arithmetic below can overflow.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Civil {
    y: i64,
    mo: u32,
    d: u32,
    h: u32,
    mi: u32,
    s: u32,
}

/// The first and last second of years 1 to 9999.
const MIN_SECS: i64 = -62_135_596_800;
const MAX_SECS: i64 = 253_402_300_799;

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's days_from_civil).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let (m, d) = (i64::from(m), i64::from(d));
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day number (civil_from_days); only for days within years 1 to 9999.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, u32::try_from(m).unwrap_or(1), u32::try_from(d).unwrap_or(1))
}

impl Civil {
    fn secs(&self) -> i64 {
        days_from_civil(self.y, self.mo, self.d) * 86_400 + i64::from(self.h * 3600 + self.mi * 60 + self.s)
    }
    fn from_secs(secs: i64) -> Option<Self> {
        if !(MIN_SECS..=MAX_SECS).contains(&secs) {
            return None;
        }
        let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
        let t = u32::try_from(secs.rem_euclid(86_400)).ok()?;
        Some(Self { y, mo, d, h: t / 3600, mi: t / 60 % 60, s: t % 60 })
    }
    /// Monday 0 … Sunday 6.
    fn weekday(&self) -> u32 {
        weekday(days_from_civil(self.y, self.mo, self.d))
    }
    fn wall(&self, date_only: bool) -> String {
        let date = format!("{:04}-{:02}-{:02}", self.y, self.mo, self.d);
        if date_only {
            date
        } else if self.s == 0 {
            format!("{date}T{:02}:{:02}", self.h, self.mi)
        } else {
            format!("{date}T{:02}:{:02}:{:02}", self.h, self.mi, self.s)
        }
    }
}

fn weekday(days: i64) -> u32 {
    u32::try_from((days + 3).rem_euclid(7)).unwrap_or(0)
}

fn digits(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// "YYYYMMDD" or "YYYYMMDDTHHMMSS" (Z handled by the caller); checked for a real date.
fn parse_civil(v: &str) -> Option<(Civil, bool)> {
    let date = v.get(..8)?;
    let y = i64::from(digits(date.get(..4)?)?);
    let mo = digits(date.get(4..6)?)?;
    let d = digits(date.get(6..8)?)?;
    if y < 1 || !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) {
        return None;
    }
    let rest = v.get(8..)?;
    if rest.is_empty() {
        return Some((Civil { y, mo, d, h: 0, mi: 0, s: 0 }, true));
    }
    let t = rest.strip_prefix(['T', 't'])?;
    if t.len() != 6 {
        return None;
    }
    let (h, mi, s) = (digits(t.get(..2)?)?, digits(t.get(2..4)?)?, digits(t.get(4..6)?)?);
    if h > 23 || mi > 59 || s > 60 {
        return None;
    }
    // A leap second reads as the second before it.
    Some((Civil { y, mo, d, h, mi, s: s.min(59) }, false))
}

/// "+0100", "-0800", "+053000"; at most 24 hours either way.
fn parse_offset(v: &str) -> Option<i32> {
    let v = v.trim();
    let sign = match v.get(..1)? {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let n = v.get(1..)?;
    if n.len() != 4 && n.len() != 6 {
        return None;
    }
    let h = i32::try_from(digits(n.get(..2)?)?).ok()?;
    let m = i32::try_from(digits(n.get(2..4)?)?).ok()?;
    let s = if n.len() == 6 { i32::try_from(digits(n.get(4..6)?)?).ok()? } else { 0 };
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    Some(sign * (h * 3600 + m * 60 + s))
}

/// How a time is placed: a date, floating, UTC or a named zone.
enum Frame {
    Date,
    Floating,
    Utc,
    Zone(String),
}

/// One STANDARD or DAYLIGHT observance of a VTIMEZONE.
struct Obs {
    daylight: bool,
    from: i32,
    to: i32,
    start: Option<Civil>,
    rule: Option<TzRule>,
    /// RDATE onsets, local seconds.
    rdates: Vec<i64>,
}

/// The yearly rule of an observance: in this month, on this day.
struct TzRule {
    month: Option<u32>,
    day: TzDay,
    until: Option<(i64, bool)>,
    count: Option<i64>,
}

enum TzDay {
    /// The n-th weekday (1 to 5, or -1 to -5 from the end).
    Nth(i32, u32),
    MonthDay(i32),
    /// The weekday that falls on one of these days ("BYDAY=SU;BYMONTHDAY=8,9,…,14").
    WeekdayIn(u32, Vec<u32>),
    /// DTSTART's day.
    Same,
}

fn weekday_code(s: &str) -> Option<u32> {
    let i = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"].iter().position(|c| s.eq_ignore_ascii_case(c))?;
    u32::try_from(i).ok()
}

/// "2TU", "+2TU", "-1FR": the ordinal (None when absent) and weekday.
fn byday(s: &str) -> Option<(Option<i32>, u32)> {
    let s = s.trim();
    if !s.is_ascii() || s.len() < 2 {
        return None;
    }
    let cut = s.len() - 2;
    let wd = weekday_code(s.get(cut..)?)?;
    let n = s.get(..cut)?;
    if n.is_empty() {
        return Some((None, wd));
    }
    let n: i32 = n.strip_prefix('+').unwrap_or(n).parse().ok()?;
    ((1..=53).contains(&n.unsigned_abs())).then_some((Some(n), wd))
}

/// The day of month of the n-th weekday wd in a month.
fn nth_weekday(y: i64, m: u32, n: i32, wd: u32) -> Option<u32> {
    let dim = days_in_month(y, m);
    if dim == 0 || n == 0 || n.unsigned_abs() > 5 {
        return None;
    }
    let n_abs = n.unsigned_abs();
    let day = if n > 0 {
        let first = weekday(days_from_civil(y, m, 1));
        1 + (wd + 7 - first) % 7 + 7 * (n_abs - 1)
    } else {
        let last = weekday(days_from_civil(y, m, dim));
        let back = (last + 7 - wd) % 7 + 7 * (n_abs - 1);
        if back >= dim {
            return None;
        }
        dim - back
    };
    (day <= dim).then_some(day)
}

fn tz_rule(v: &str) -> Option<TzRule> {
    let mut month = None;
    let mut days: Option<&str> = None;
    let mut monthdays: Option<&str> = None;
    let mut until = None;
    let mut count = None;
    let mut yearly = false;
    for part in v.split(';') {
        let Some((k, val)) = part.split_once('=') else { continue };
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => yearly = val.trim().eq_ignore_ascii_case("YEARLY"),
            "BYMONTH" => month = Some(digits(val.trim()).filter(|m| (1..=12).contains(m))?),
            "BYDAY" => days = Some(val),
            "BYMONTHDAY" => monthdays = Some(val),
            "UNTIL" => {
                let val = val.trim();
                let utc = val.ends_with(['Z', 'z']);
                let (c, _) = parse_civil(val.trim_end_matches(['Z', 'z']))?;
                until = Some((c.secs(), utc));
            }
            "COUNT" => count = Some(i64::from(digits(val.trim())?)),
            _ => {}
        }
    }
    if !yearly {
        return None;
    }
    let day = match (days, monthdays) {
        (Some(d), None) => match byday(d)? {
            (Some(n), wd) => TzDay::Nth(n, wd),
            (None, _) => return None,
        },
        (None, Some(md)) => {
            let md = md.trim();
            let n: i32 = md.parse().ok().filter(|n: &i32| (1..=31).contains(&n.unsigned_abs()))?;
            TzDay::MonthDay(n)
        }
        (Some(d), Some(md)) => match byday(d)? {
            (None, wd) => TzDay::WeekdayIn(wd, md.split(',').take(31).filter_map(|x| digits(x.trim())).collect()),
            _ => return None,
        },
        (None, None) => TzDay::Same,
    };
    Some(TzRule { month, day, until, count })
}

/// A VTIMEZONE: its observances, and its text for a reply.
struct Zone {
    tzid: String,
    obs: Vec<Obs>,
    block: Option<String>,
}

impl Zone {
    fn from_raw(z: RawZone) -> Self {
        let block = z.block();
        let mut obs = Vec::new();
        let mut rdates = 0usize;
        for o in z.obs {
            let first = |n: &str| o.props.iter().find(|p| p.name == n);
            let Some(to) = first("TZOFFSETTO").and_then(|p| parse_offset(&p.value)) else { continue };
            let from = first("TZOFFSETFROM").and_then(|p| parse_offset(&p.value)).unwrap_or(to);
            let start = first("DTSTART").and_then(|p| parse_civil(p.value.trim().trim_end_matches(['Z', 'z']))).map(|(c, _)| c);
            let mut list = Vec::new();
            for p in o.props.iter().filter(|p| p.name == "RDATE") {
                for v in p.value.split(',') {
                    if rdates >= MAX_RDATES {
                        break;
                    }
                    if let Some((c, _)) = parse_civil(v.trim().trim_end_matches(['Z', 'z'])) {
                        list.push(c.secs());
                        rdates = rdates.saturating_add(1);
                    }
                }
            }
            let rule = first("RRULE").and_then(|p| tz_rule(&p.value));
            obs.push(Obs { daylight: o.daylight, from, to, start, rule, rdates: list });
        }
        Self { tzid: z.tzid, obs, block }
    }

    /// The last standard offset (else the last of any), when nothing else works.
    fn fallback(&self) -> Option<i32> {
        self.obs.iter().rev().find(|o| !o.daylight).or_else(|| self.obs.last()).map(|o| o.to)
    }

    /// Transitions (UTC seconds, offset before, offset after) around a year, sorted.
    fn transitions(&self, year: i64) -> Vec<(i64, i32, i32)> {
        let mut out = Vec::new();
        for o in &self.obs {
            let Some(start) = o.start else { continue };
            let start_local = start.secs();
            let from = i64::from(o.from);
            out.push((start_local - from, o.from, o.to));
            out.extend(o.rdates.iter().map(|r| (r - from, o.from, o.to)));
            let Some(rule) = &o.rule else { continue };
            for y in year - 1..=year + 1 {
                if y < start.y || rule.count.is_some_and(|c| y - start.y >= c) {
                    continue;
                }
                let m = rule.month.unwrap_or(start.mo);
                let day = match &rule.day {
                    TzDay::Nth(n, wd) => nth_weekday(y, m, *n, *wd),
                    TzDay::MonthDay(n) => {
                        let dim = i32::try_from(days_in_month(y, m)).unwrap_or(0);
                        let d = if *n > 0 { *n } else { dim + 1 + *n };
                        u32::try_from(d).ok().filter(|d| *d >= 1 && i32::try_from(*d).unwrap_or(0) <= dim)
                    }
                    TzDay::WeekdayIn(wd, days) => days
                        .iter()
                        .copied()
                        .find(|d| *d >= 1 && *d <= days_in_month(y, m) && weekday(days_from_civil(y, m, *d)) == *wd),
                    TzDay::Same => Some(start.d).filter(|d| *d <= days_in_month(y, m)),
                };
                let Some(d) = day else { continue };
                let local = Civil { y, mo: m, d, ..start }.secs();
                if local < start_local {
                    continue;
                }
                let utc = local - from;
                if let Some((until, until_utc)) = rule.until
                    && (if until_utc { utc > until } else { local > until })
                {
                    continue;
                }
                out.push((utc, o.from, o.to));
            }
        }
        out.sort_unstable();
        out
    }

    fn offset_in(trans: &[(i64, i32, i32)], utc: i64) -> Option<i32> {
        match trans.iter().rev().find(|t| t.0 <= utc) {
            Some(t) => Some(t.2),
            None => trans.first().map(|t| t.1),
        }
    }

    /// The offset in effect at a UTC instant.
    fn offset_at(&self, utc: i64) -> Option<i32> {
        let year = Civil::from_secs(utc)?.y;
        Self::offset_in(&self.transitions(year), utc)
    }

    /// The UTC instant of a local time. In a gap (spring forward) the offset before it is used;
    /// a time that happens twice (fall back) is its first occurrence (RFC 5545 3.3.5).
    fn to_utc(&self, local: i64) -> Option<i64> {
        let year = Civil::from_secs(local)?.y;
        let trans = self.transitions(year);
        if trans.is_empty() {
            return None;
        }
        for &(utc, from, to) in &trans {
            let (from, to) = (i64::from(from), i64::from(to));
            if to > from && (utc + from..utc + to).contains(&local) {
                return Some(local - from);
            }
        }
        let mut best: Option<i64> = None;
        for &(_, from, to) in &trans {
            for o in [from, to] {
                let o = i64::from(o);
                if Self::offset_in(&trans, local - o).map(i64::from) == Some(o) && best.is_none_or(|b| o > b) {
                    best = Some(o);
                }
            }
        }
        let o = best.or_else(|| Self::offset_in(&trans, local).map(i64::from))?;
        Some(local - o)
    }
}

/// How a zone name was resolved.
enum Resolved {
    /// A VTIMEZONE of the file, by index.
    Vtz(usize),
    Iana(jiff::tz::TimeZone),
    Fixed(i32),
    /// Neither the file nor the system knows it: read as UTC.
    Unknown,
}

/// The file's VTIMEZONEs, and the zone names looked up so far.
struct Zones {
    list: Vec<Zone>,
    cache: Vec<(String, Resolved)>,
}

/// A name the system database may know: letters, digits and "/_+-.", no "..".
fn iana_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains("..")
        && !name.starts_with('/')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_+-.".contains(&b))
}

impl Zones {
    fn new(list: Vec<Zone>) -> Self {
        Self { list, cache: Vec::new() }
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.list
            .iter()
            .position(|z| z.tzid == name)
            .or_else(|| self.list.iter().position(|z| z.tzid.eq_ignore_ascii_case(name)))
    }

    /// The file's VTIMEZONE first; else the system database (a "/vendor/…/Area/City" name by
    /// its last parts too); else the VTIMEZONE's last standard offset; else UTC.
    /// The index of the name's entry in the cache.
    fn resolve(&mut self, name: &str) -> usize {
        if let Some(i) = self.cache.iter().position(|(n, _)| n == name) {
            return i;
        }
        let vtz = self.find(name);
        let r = match vtz {
            Some(i) if self.list.get(i).is_some_and(|z| z.obs.iter().any(|o| o.start.is_some())) => Resolved::Vtz(i),
            _ => {
                let iana = if self.cache.len() < MAX_ZONE_NAMES {
                    let parts: Vec<&str> = name.split('/').filter(|p| !p.is_empty()).collect();
                    let mut found = None;
                    for k in (1..=parts.len().min(4)).rev() {
                        let candidate = parts.get(parts.len() - k..).map(|p| p.join("/")).unwrap_or_default();
                        if (k == parts.len() || k >= 2) && iana_name(&candidate)
                            && let Ok(tz) = jiff::tz::TimeZone::get(&candidate)
                        {
                            found = Some(tz);
                            break;
                        }
                    }
                    found
                } else {
                    None
                };
                match iana {
                    Some(tz) => Resolved::Iana(tz),
                    None => vtz.and_then(|i| self.list.get(i)).and_then(Zone::fallback).map_or(Resolved::Unknown, Resolved::Fixed),
                }
            }
        };
        if self.cache.len() >= MAX_ZONE_NAMES.saturating_mul(2) {
            self.cache.clear();
        }
        self.cache.push((name.to_string(), r));
        self.cache.len().saturating_sub(1)
    }

    fn block(&self, name: &str) -> Option<String> {
        self.find(name).and_then(|i| self.list.get(i)).and_then(|z| z.block.clone())
    }

    /// UTC seconds of a local time in a frame.
    fn utc_of(&mut self, frame: &Frame, local: i64) -> Option<i64> {
        let Frame::Zone(name) = frame else { return Some(local) };
        let name = name.clone();
        let at = self.resolve(&name);
        let utc = match self.cache.get(at).map(|(_, r)| r) {
            Some(Resolved::Vtz(i)) => {
                self.list.get(*i).and_then(|z| z.to_utc(local).or_else(|| z.fallback().map(|o| local - i64::from(o))))
            }
            Some(Resolved::Iana(tz)) => {
                let c = Civil::from_secs(local)?;
                let dt = jiff::civil::DateTime::new(
                    i16::try_from(c.y).ok()?,
                    i8::try_from(c.mo).ok()?,
                    i8::try_from(c.d).ok()?,
                    i8::try_from(c.h).ok()?,
                    i8::try_from(c.mi).ok()?,
                    i8::try_from(c.s).ok()?,
                    0,
                )
                .ok()?;
                tz.to_ambiguous_timestamp(dt).compatible().ok().map(|t| t.as_second())
            }
            Some(Resolved::Fixed(o)) => Some(local - i64::from(*o)),
            Some(Resolved::Unknown) | None => None,
        };
        Some(utc.unwrap_or(local))
    }

    /// The offset of a frame at a UTC instant (0 for UTC, floating and dates).
    fn offset_of(&mut self, frame: &Frame, utc: i64) -> i64 {
        let Frame::Zone(name) = frame else { return 0 };
        let name = name.clone();
        let at = self.resolve(&name);
        let o = match self.cache.get(at).map(|(_, r)| r) {
            Some(Resolved::Vtz(i)) => self.list.get(*i).and_then(|z| z.offset_at(utc).or_else(|| z.fallback())),
            Some(Resolved::Iana(tz)) => jiff::Timestamp::from_second(utc).ok().map(|t| tz.to_offset(t).seconds()),
            Some(Resolved::Fixed(o)) => Some(*o),
            Some(Resolved::Unknown) | None => None,
        };
        i64::from(o.unwrap_or(0))
    }

    /// A DTSTART, DTEND or RECURRENCE-ID: the When, its local date-time, and its frame.
    fn time(&mut self, p: &Prop) -> Option<(When, Civil, Frame)> {
        let v = p.value.trim();
        let v = v.split(',').next().unwrap_or(v).trim();
        let utc_suffix = v.ends_with(['Z', 'z']);
        let (civil, date) = parse_civil(v.trim_end_matches(['Z', 'z']))?;
        let as_date = p.param("VALUE").is_some_and(|x| x.trim().eq_ignore_ascii_case("DATE"));
        if as_date && !date {
            return None;
        }
        let tzid = p.param("TZID").map(str::trim).filter(|z| !z.is_empty()).map(|z| truncate(z.to_string(), 256));
        let frame = if date {
            Frame::Date
        } else if utc_suffix {
            Frame::Utc
        } else if let Some(z) = tzid {
            Frame::Zone(z)
        } else {
            Frame::Floating
        };
        let local = civil.secs();
        let utc = self.utc_of(&frame, local)?;
        let unknown_zone = if let Frame::Zone(z) = &frame {
            let at = self.resolve(z);
            matches!(self.cache.get(at), Some((_, Resolved::Unknown)))
        } else {
            false
        };
        let zone = match &frame {
            Frame::Utc => Some("UTC".to_string()),
            Frame::Zone(z) => Some(z.clone()),
            _ => None,
        };
        let when = When {
            utc_ms: utc.saturating_mul(1000),
            zone,
            wall: civil.wall(date),
            floating: matches!(frame, Frame::Floating),
            date_only: date,
            unknown_zone,
        };
        Some((when, civil, frame))
    }

    /// DTSTART + DURATION: days and weeks are nominal (the same wall time on a later day), hours,
    /// minutes and seconds exact (RFC 5545 3.3.6).
    fn plus(&mut self, start: &When, civil: &Civil, frame: &Frame, duration: &str) -> Option<When> {
        let (days, secs) = parse_duration(duration)?;
        if start.date_only {
            let c = Civil::from_secs(civil.secs().checked_add(days.checked_mul(86_400)?)?)?;
            return Some(When { utc_ms: c.secs() * 1000, zone: None, wall: c.wall(true), floating: false, date_only: true, unknown_zone: false });
        }
        let local = civil.secs().checked_add(days.checked_mul(86_400)?)?;
        Civil::from_secs(local)?;
        let utc = self.utc_of(frame, local)?.checked_add(secs)?;
        let wall_secs = utc.checked_add(self.offset_of(frame, utc))?;
        let c = Civil::from_secs(wall_secs)?;
        Civil::from_secs(utc)?;
        Some(When { utc_ms: utc * 1000, zone: start.zone.clone(), wall: c.wall(false), floating: start.floating, date_only: false, unknown_zone: start.unknown_zone })
    }
}

/// "P1D", "PT1H30M", "-P2W", "P1DT12H": (days, seconds), signed.
fn parse_duration(v: &str) -> Option<(i64, i64)> {
    let v = v.trim();
    let (neg, v) = match v.get(..1)? {
        "-" => (true, v.get(1..)?),
        "+" => (false, v.get(1..)?),
        _ => (false, v),
    };
    let v = v.strip_prefix(['P', 'p'])?;
    let (mut days, mut secs) = (0i64, 0i64);
    let mut num = String::new();
    let mut in_time = false;
    let mut any = false;
    for c in v.chars() {
        if c.is_ascii_digit() {
            if num.len() >= 9 {
                return None;
            }
            num.push(c);
            continue;
        }
        let c = c.to_ascii_uppercase();
        if c == 'T' && num.is_empty() && !in_time {
            in_time = true;
            continue;
        }
        let n: i64 = num.parse().ok()?;
        num.clear();
        any = true;
        match (c, in_time) {
            ('W', false) => days = days.checked_add(n.checked_mul(7)?)?,
            ('D', false) => days = days.checked_add(n)?,
            ('H', true) => secs = secs.checked_add(n.checked_mul(3600)?)?,
            ('M', true) => secs = secs.checked_add(n.checked_mul(60)?)?,
            ('S', true) => secs = secs.checked_add(n)?,
            _ => return None,
        }
    }
    if !any || !num.is_empty() {
        return None;
    }
    Some(if neg { (-days, -secs) } else { (days, secs) })
}

/// The person's local time for display: "2026-12-03 09:30" at their UTC offset then; a floating
/// time as written; a date stays a date.
pub fn local(when: &When, offset_seconds: i32) -> String {
    if when.date_only {
        return when.wall.get(..10).unwrap_or(&when.wall).to_string();
    }
    if !when.floating
        && let Some(c) = when.utc_ms.div_euclid(1000).checked_add(i64::from(offset_seconds)).and_then(Civil::from_secs)
    {
        return format!("{:04}-{:02}-{:02} {:02}:{:02}", c.y, c.mo, c.d, c.h, c.mi);
    }
    when.wall.get(..16).unwrap_or(&when.wall).replacen('T', " ", 1)
}

// ---------------------------------------------------------------------------------------------
// Recurrence in words.

const DAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MONTH_NAMES: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn day_name(wd: u32) -> &'static str {
    usize::try_from(wd).ok().and_then(|i| DAY_NAMES.get(i)).copied().unwrap_or("day")
}

fn ordinal(n: i32) -> Option<&'static str> {
    Some(match n {
        1 => "first",
        2 => "second",
        3 => "third",
        4 => "fourth",
        5 => "fifth",
        -1 => "last",
        _ => return None,
    })
}

/// "Monday", "Monday and Wednesday", "Monday, Wednesday and Friday".
fn join_and(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Plain weekdays ("MO,WE"), sorted from Monday, each once.
fn plain_days(v: &str) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for d in v.split(',') {
        match byday(d)? {
            (None, wd) if !out.contains(&wd) => out.push(wd),
            (None, _) => {}
            _ => return None,
        }
    }
    out.sort_unstable();
    (!out.is_empty()).then_some(out)
}

fn single_int(v: Option<&str>) -> Option<Option<i32>> {
    match v {
        None => Some(None),
        Some(v) => v.trim().strip_prefix('+').unwrap_or(v.trim()).parse().ok().map(Some),
    }
}

/// Short English for common rules; None for anything else. Without a start, rules that take
/// their day from it ("FREQ=WEEKLY" alone) have no words.
fn words(rule: &str, start: Option<&Civil>) -> Option<String> {
    let (mut freq, mut interval, mut count, mut until) = (None, None, None, None);
    let (mut by_day, mut by_monthday, mut by_month, mut by_setpos) = (None, None, None, None);
    for part in rule.split(';').filter(|p| !p.trim().is_empty()) {
        let (k, v) = part.split_once('=')?;
        let v = v.trim();
        let slot = match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => &mut freq,
            "INTERVAL" => &mut interval,
            "COUNT" => &mut count,
            "UNTIL" => &mut until,
            "BYDAY" => &mut by_day,
            "BYMONTHDAY" => &mut by_monthday,
            "BYMONTH" => &mut by_month,
            "BYSETPOS" => &mut by_setpos,
            "WKST" => continue,
            _ => return None,
        };
        if slot.replace(v).is_some() {
            return None;
        }
    }
    let interval: u32 = match interval {
        None => 1,
        Some(v) => digits(v).filter(|n| *n >= 1)?,
    };
    let every = |unit: &str| {
        if interval == 1 { format!("Every {unit}") } else { format!("Every {interval} {unit}s") }
    };
    let freq = freq?.to_ascii_uppercase();
    let monthday = single_int(by_monthday)?;
    let month = single_int(by_month)?;
    let setpos = single_int(by_setpos)?;
    let base = match freq.as_str() {
        "DAILY" if monthday.is_none() && month.is_none() && setpos.is_none() => match by_day {
            None => every("day"),
            Some(d) if interval == 1 && plain_days(d)? == [0, 1, 2, 3, 4] => "Every weekday".to_string(),
            Some(_) => return None,
        },
        "WEEKLY" if monthday.is_none() && month.is_none() && setpos.is_none() => {
            let days = match by_day {
                Some(d) => plain_days(d)?,
                None => vec![start?.weekday()],
            };
            if interval == 1 && days == [0, 1, 2, 3, 4] {
                "Every weekday".to_string()
            } else {
                let names: Vec<&str> = days.iter().map(|d| day_name(*d)).collect();
                format!("{} on {}", every("week"), join_and(&names))
            }
        }
        "MONTHLY" if month.is_none() => match (by_day, monthday, setpos) {
            (None, None, None) => format!("{} on day {}", every("month"), start?.d),
            (None, Some(md), None) if (1..=31).contains(&md) => format!("{} on day {md}", every("month")),
            (None, Some(-1), None) => format!("{} on the last day", every("month")),
            (Some(d), None, pos) => {
                let (n, wd) = match (byday(d)?, pos) {
                    ((Some(n), wd), None) => (n, wd),
                    ((None, wd), Some(p)) => (p, wd),
                    _ => return None,
                };
                format!("{} on the {} {}", every("month"), ordinal(n)?, day_name(wd))
            }
            _ => return None,
        },
        "YEARLY" if setpos.is_none() => match by_day {
            None => {
                if month.is_some_and(|m| !(1..=12).contains(&m)) || monthday.is_some_and(|d| !(1..=31).contains(&d)) {
                    return None;
                }
                every("year")
            }
            Some(d) if monthday.is_none() => {
                let (Some(n), wd) = byday(d)? else { return None };
                let m = usize::try_from(month?).ok().filter(|m| (1..=12).contains(m))?;
                format!("{} on the {} {} of {}", every("year"), ordinal(n)?, day_name(wd), MONTH_NAMES.get(m - 1)?)
            }
            Some(_) => return None,
        },
        _ => return None,
    };
    let suffix = match (count, until) {
        (None, None) => String::new(),
        (Some(c), None) => match digits(c)? {
            0 => return None,
            1 => ", once".to_string(),
            n => format!(", {n} times"),
        },
        (None, Some(u)) => {
            let (c, _) = parse_civil(u.trim_end_matches(['Z', 'z']))?;
            format!(", until {}", c.wall(true))
        }
        (Some(_), Some(_)) => return None,
    };
    Some(base + &suffix)
}

// ---------------------------------------------------------------------------------------------
// The reply.

/// TEXT escaped: backslash, semicolon, comma, newline; other control characters dropped.
fn escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A quoted parameter value (RFC 6868 escapes for quotes, newlines and carets).
fn quoted(v: &str) -> String {
    let mut out = String::from("\"");
    for c in v.chars() {
        match c {
            '^' => out.push_str("^^"),
            '"' => out.push_str("^'"),
            '\n' => out.push_str("^n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// "mailto:address" (an address that is already a URI as it is).
fn cal_address(a: &str) -> Result<String, InviteError> {
    if a.is_empty() || a.chars().any(char::is_control) {
        return Err(InviteError::BadValue);
    }
    Ok(if a.contains(':') { a.to_string() } else { format!("mailto:{a}") })
}

fn compact(c: &Civil, date_only: bool) -> String {
    if date_only {
        format!("{:04}{:02}{:02}", c.y, c.mo, c.d)
    } else {
        format!("{:04}{:02}{:02}T{:02}{:02}{:02}", c.y, c.mo, c.d, c.h, c.mi, c.s)
    }
}

/// The wall time back as a Civil: "2026-12-03", "2026-12-03T09:30", "2026-12-03T09:30:15".
fn parse_wall(w: &str) -> Option<Civil> {
    let w = w.trim();
    let mut s = String::new();
    s.push_str(w.get(..4)?);
    s.push_str(w.get(5..7)?);
    s.push_str(w.get(8..10)?);
    if w.get(4..5)? != "-" || w.get(7..8)? != "-" {
        return None;
    }
    match w.len() {
        10 => {}
        16 | 19 => {
            if w.get(10..11)? != "T" || w.get(13..14)? != ":" {
                return None;
            }
            s.push('T');
            s.push_str(w.get(11..13)?);
            s.push_str(w.get(14..16)?);
            if w.len() == 19 {
                if w.get(16..17)? != ":" {
                    return None;
                }
                s.push_str(w.get(17..19)?);
            } else {
                s.push_str("00");
            }
        }
        _ => return None,
    }
    parse_civil(&s).map(|(c, _)| c)
}

/// ";TZID=…:value", ";VALUE=DATE:value", ":value" or ":valueZ", as the request wrote it.
fn time_value(w: &When) -> Result<String, InviteError> {
    let c = parse_wall(&w.wall).ok_or(InviteError::BadValue)?;
    if w.date_only {
        return Ok(format!(";VALUE=DATE:{}", compact(&c, true)));
    }
    if w.floating {
        return Ok(format!(":{}", compact(&c, false)));
    }
    match w.zone.as_deref() {
        Some(z) if !z.eq_ignore_ascii_case("UTC") && !z.is_empty() => {
            if z.chars().any(|ch| ch.is_control() || ch == '"') {
                return Err(InviteError::BadValue);
            }
            let z = if z.contains([';', ':', ',']) { format!("\"{z}\"") } else { z.to_string() };
            Ok(format!(";TZID={z}:{}", compact(&c, false)))
        }
        _ => {
            let u = Civil::from_secs(w.utc_ms.div_euclid(1000)).ok_or(InviteError::BadValue)?;
            Ok(format!(":{}Z", compact(&u, false)))
        }
    }
}

/// A content line folded at 75 octets (never inside a character), CRLF after each piece.
fn fold(line: &str, out: &mut String) {
    let mut rest = line;
    let mut first = true;
    loop {
        let limit = if first { 75 } else { 74 };
        if !first {
            out.push(' ');
        }
        if rest.len() <= limit {
            out.push_str(rest);
            out.push_str("\r\n");
            return;
        }
        let mut cut = limit;
        while cut > 0 && !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        let Some((a, b)) = rest.split_at_checked(cut).filter(|_| cut > 0) else {
            out.push_str(rest);
            out.push_str("\r\n");
            return;
        };
        out.push_str(a);
        out.push_str("\r\n");
        rest = b;
        first = false;
    }
}

/// The iMIP REPLY (RFC 5546 3.2.3) for an invitation: me (an attendee's address) answers
/// Accepted, Tentative or Declined. CRLF line ends, lines folded at 75 octets. A REQUEST always
/// has a start; an invitation without one is refused (BadValue).
pub fn reply(inv: &Invitation, me: &str, partstat: Partstat, now_ms: i64, prodid: &str) -> Result<String, InviteError> {
    if !matches!(inv.method, None | Some(Method::Request)) {
        return Err(InviteError::NotRequest);
    }
    if !matches!(partstat, Partstat::Accepted | Partstat::Tentative | Partstat::Declined) {
        return Err(InviteError::NotAnAnswer);
    }
    let organizer = inv.organizer.as_ref().filter(|o| !o.address.is_empty()).ok_or(InviteError::NoOrganizer)?;
    let me = strip_mailto(me);
    let attendee = inv
        .attendees
        .iter()
        .find(|a| !me.is_empty() && strip_mailto(&a.address).eq_ignore_ascii_case(me))
        .ok_or(InviteError::NotAttendee)?;
    if inv.uid.trim().is_empty() {
        return Err(InviteError::BadValue);
    }
    let now = Civil::from_secs(now_ms.div_euclid(1000)).ok_or(InviteError::BadValue)?;
    let named = |n: &str| if n.trim().is_empty() { String::new() } else { format!(";CN={}", quoted(n.trim())) };
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        format!("PRODID:{}", escape(prodid)),
        "VERSION:2.0".to_string(),
        "CALSCALE:GREGORIAN".to_string(),
        "METHOD:REPLY".to_string(),
    ];
    for block in &inv.vtimezones {
        if block.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            return Err(InviteError::BadValue);
        }
        lines.extend(block.split('\n').filter(|l| !l.is_empty()).map(str::to_string));
    }
    lines.push("BEGIN:VEVENT".to_string());
    lines.push(format!("UID:{}", escape(&inv.uid)));
    lines.push(format!("SEQUENCE:{}", inv.sequence.max(0)));
    if let Some(rid) = &inv.recurrence_id {
        lines.push(format!("RECURRENCE-ID{}", time_value(rid)?));
    }
    lines.push(format!("DTSTAMP:{}Z", compact(&now, false)));
    lines.push(format!("DTSTART{}", time_value(inv.start.as_ref().ok_or(InviteError::BadValue)?)?));
    lines.push(format!("SUMMARY:{}", escape(&inv.summary)));
    lines.push(format!("ORGANIZER{}:{}", named(&organizer.name), cal_address(&organizer.address)?));
    lines.push(format!(
        "ATTENDEE;PARTSTAT={}{}:{}",
        partstat.as_str(),
        named(&attendee.name),
        cal_address(&attendee.address)?
    ));
    lines.push("END:VEVENT".to_string());
    lines.push("END:VCALENDAR".to_string());
    let mut out = String::new();
    for l in &lines {
        fold(l, &mut out);
    }
    Ok(out)
}

#[cfg(test)]
mod over_tests {
    use super::*;

    const HOUR: i64 = 3_600_000;
    const CALIFORNIA: i64 = -8 * HOUR;
    const JAPAN: i64 = 9 * HOUR;

    fn utc(at: &str) -> i64 {
        at.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }
    /// When the event of these lines is over, on a clock that far ahead of UTC.
    fn over(lines: &str, offset: i64) -> Option<i64> {
        let file = format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:choir@example.org\r\n{}\r\nSUMMARY:Choir\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n", lines.replace('|', "\r\n"));
        parse(file.as_bytes()).unwrap()[0].over_ms(&|_| offset)
    }

    /// A whole day is the person's own, however its end is written: none, the day after, or the day itself.
    #[test]
    fn a_whole_day_is_over_when_the_persons_day_is() {
        for lines in ["DTSTART;VALUE=DATE:20261224", "DTSTART;VALUE=DATE:20261224|DTEND;VALUE=DATE:20261225", "DTSTART;VALUE=DATE:20261224|DTEND;VALUE=DATE:20261224"] {
            assert_eq!(over(lines, CALIFORNIA), Some(utc("2026-12-25T08:00:00Z")), "{lines}");
            assert_eq!(over(lines, JAPAN), Some(utc("2026-12-24T15:00:00Z")), "{lines}");
        }
        assert_eq!(over("DTSTART;VALUE=DATE:20261224|DTEND;VALUE=DATE:20261227", 0), Some(utc("2026-12-27T00:00:00Z")));
    }

    #[test]
    fn a_time_is_over_at_its_end_and_one_without_a_zone_on_the_persons_clock() {
        assert_eq!(over("DTSTART:20261224T170000Z|DTEND:20261224T180000Z", CALIFORNIA), Some(utc("2026-12-24T18:00:00Z")));
        assert_eq!(over("DTSTART:20261224T170000Z", CALIFORNIA), Some(utc("2026-12-24T17:00:00Z")));
        assert_eq!(over("DTSTART:20261224T170000|DTEND:20261224T180000", CALIFORNIA), Some(utc("2026-12-25T02:00:00Z")));
        // In a zone nobody here knows: not before it is over everywhere.
        assert_eq!(over("DTSTART;TZID=Mars:20261224T170000|DTEND;TZID=Mars:20261224T180000", JAPAN), Some(utc("2026-12-25T06:00:00Z")));
    }

    /// UNTIL is when the last one may begin. It lasts as long as the others.
    #[test]
    fn a_series_is_over_when_its_last_one_is() {
        let series = |rule: &str| format!("DTSTART:20260105T170000Z|DTEND:20260105T183000Z|RRULE:{rule}");
        for rule in ["FREQ=WEEKLY;UNTIL=20260126T170000Z;BYDAY=MO", "FREQ=WEEKLY;until=20260126t170000z"] {
            assert_eq!(over(&series(rule), CALIFORNIA), Some(utc("2026-01-26T18:30:00Z")), "{rule}");
        }
        // Whose day or clock isn't said: it's over there too.
        assert_eq!(over(&series("FREQ=WEEKLY;UNTIL=20260126"), CALIFORNIA), Some(utc("2026-01-27T13:30:00Z")));
        assert_eq!(over(&series("FREQ=WEEKLY;UNTIL=20260126T170000"), CALIFORNIA), Some(utc("2026-01-27T06:30:00Z")));
        // Whole days, with a date as the rule wants it, and with a moment as some write it.
        let days = |until: &str| format!("DTSTART;VALUE=DATE:20260105|RRULE:FREQ=WEEKLY;UNTIL={until}");
        assert_eq!(over(&days("20260126"), CALIFORNIA), Some(utc("2026-01-27T08:00:00Z")));
        assert_eq!(over(&days("20260126T000000Z"), CALIFORNIA), Some(utc("2026-01-27T08:00:00Z")));
        assert_eq!(over(&days("20260125T150000Z"), JAPAN), Some(utc("2026-01-26T15:00:00Z")));
        for on in ["FREQ=WEEKLY;BYDAY=MO", "FREQ=DAILY;COUNT=5", "FREQ=DAILY;UNTIL=soon", "FREQ=DAILY;UNTIL=20269999"] {
            assert_eq!(over(&series(on), 0), None, "{on}");
        }
    }
}
