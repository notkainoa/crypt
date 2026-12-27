//! Sign-in mail: a magic link or a one-time code that just came, so the app can offer it where
//! the person is looking. Pure, no clock of its own: the engine reads a fresh row's newest
//! message with it (the link and when it stops working ride with the row), and the app reads
//! the rest from the row's subject and start (the code, by its own rule in glance.rs).
//!
//! Rare and right beats often. A link counts only behind a button or a line that says sign in,
//! log in, verify or confirm, on https to the sender's own registrable domain; a device code
//! only as four and four letters and digits in mail about a device. Mail the impostor guard
//! flags is never read for one (the callers' rule).

/// A sign-in that states no expiry counts as fresh this long after it came.
pub const FRESH_MS: i64 = 15 * 60 * 1000;
/// One that states an expiry is offered until then, never longer than this. (It may work for longer:
/// `expired`.)
pub const LONGEST_MS: i64 = 60 * 60 * 1000;
/// The longest stated time that is followed: one that says it works for longer is never expired.
pub const STATED_MAX_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// How far ahead of the clock a message's date may be and still count (a sender's clock).
pub const AHEAD_MS: i64 = 5 * 60 * 1000;

/// Words a sign-in mail's subject, or the start of its text, says.
const INTENT: &[&str] = &[
    "sign in", "sign-in", "signin", "signing in", "log in", "log-in", "login", "magic link", "verify your email", "confirm your email", "verify your account", "confirm your account", "verification code", "security code", "one-time", "passcode", "device code",
];
/// Subjects that say the mail is something else, whatever else it says.
const NOT: &[&str] = &["newsletter", "digest", "receipt", "invoice", "order", "unsubscribe", "webinar", "sale", "statement"];
/// What a sign-in button or link says, at its start.
const BUTTONS: &[&str] = &["sign in", "sign-in", "log in", "log-in", "login", "verify", "confirm", "continue to", "continue signing in", "open magic link", "magic link"];
/// Subjects that say the mail is a sign-in link on their own (the list has no HTML to look in).
const LINK_SUBJECTS: &[&str] = &["sign in to", "log in to", "login link", "sign-in link", "sign in link", "magic link", "verify your email", "confirm your email", "secure link"];
/// Words before an address in a plain-text mail that make it the sign-in link.
const LINK_LEADS: &[&str] = &["sign in", "signing in", "log in", "login", "magic link", "verify", "confirm"];
/// Phrases that identify a security alert, new-login notice, breach, or password-change email
/// rather than an ephemeral magic sign-in link.
const SECURITY_ALERTS: &[&str] = &[
    "security alert",
    "new sign-in",
    "new sign in",
    "new login",
    "new log-in",
    "unusual sign-in",
    "unusual sign in",
    "unusual login",
    "suspicious sign-in",
    "suspicious sign in",
    "suspicious login",
    "sign-in alert",
    "login alert",
    "signed in from",
    "logged in from",
    "signed in on",
    "logged in on",
    "password changed",
    "password was changed",
    "password has been changed",
    "password updated",
    "password was reset",
    "account compromised",
    "unauthorized access",
    "unauthorized sign-in",
    "unauthorized login",
    "data breach",
    "security breach",
    "recovery email changed",
    "recovery phone changed",
    "2-step verification turned",
    "two-factor authentication was disabled",
    "two-factor authentication disabled",
];
/// The most of a text, and of an HTML body, that is read.
const TEXT_MAX: usize = 16 * 1024;
const HTML_MAX: usize = 512 * 1024;

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// At most max bytes of s, cut on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Whether a lower-cased hay holds needle as a word.
fn has(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(at) = hay[from..].find(needle) {
        let at = from + at;
        let before = hay[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = hay[at + needle.len()..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric());
        if before && after {
            return true;
        }
        from = at + needle.len().max(1);
    }
    false
}

/// Whether a subject and the start of a text read like sign-in mail at all. Cheap: the engine
/// asks it of a row before it reads the message.
pub fn intent(subject: &str, text: &str) -> bool {
    let subj = lower(cut(subject, 512));
    if NOT.iter().any(|w| has(&subj, w)) {
        return false;
    }
    let start = lower(cut(text, 600));
    INTENT.iter().any(|w| has(&subj, w) || has(&start, w))
}

/// Strict security guard for sign-in URLs before opening externally:
/// - Strictly `https://` scheme (no `http:`, `javascript:`, `file:`, `data:`, custom schemes)
/// - At most 2,048 bytes and no ASCII whitespace or control characters
/// - No embedded credentials or `@` spoofing in the authority
/// - No IPv4 / IPv6 literal hosts, no `localhost` / `.local` / `.internal`
/// - Valid DNS host labels with a public-style alphabetic TLD (or punycode `xn--...`)
pub fn is_safe_url(url: &str) -> bool {
    /// The longest there is, in bytes.
    const LONGEST: usize = 2048;
    if url.is_empty() || url.len() > LONGEST || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('[') || authority.contains(']') || authority.contains('\\') {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((h, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            match port.parse::<u16>() {
                Ok(p) if p > 0 => h,
                _ => return false,
            }
        }
        None => authority,
    };
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.len() > 253 {
        return false;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return false;
    }
    let low = host.to_ascii_lowercase();
    if low == "localhost" || low.ends_with(".localhost") || low.ends_with(".local") || low.ends_with(".internal") {
        return false;
    }
    let labels: Vec<&str> = low.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
            return false;
        }
        if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-') {
            return false;
        }
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    let ascii_tld = tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic());
    let punycode_tld = tld.starts_with("xn--") && tld.len() >= 6;
    ascii_tld || punycode_tld
}

/// Whether the subject alone says the mail is a sign-in link.
pub fn says_link(subject: &str) -> bool {
    let subj = lower(cut(subject, 512));
    LINK_SUBJECTS.iter().any(|w| subj.contains(w))
}

/// What a subject calls a code. A number in a mail titled "Login problem" isn't one.
const CODES: &[&str] = &["code", "codes", "passcode", "otp", "one-time password", "one time password"];
/// Words that say a code is for signing in.
const CODE_SUBJECTS: &[&str] = &["sign in", "sign-in", "signin", "signing in", "log in", "log-in", "login", "verification", "verify", "one-time", "one time", "otp", "security code", "authentication", "two-factor", "2fa", "device code"];
/// What someone is asked to sign in for: the mail is about that.
const FOR_SOMETHING: &[&str] = &["to view", "to see", "to read", "to confirm", "to download", "to pay", "to check", "to review", "to accept", "to complete", "to update", "to reply", "to book", "to change", "to finish"];

/// Whether a mail is there for its sign-in code (`code`) or link and nothing else, so that it can be
/// put away once that is over. Its subject has to say so. "Your results are ready" with "log in to
/// view them" is about the results, and a colleague's "I can't log in" about the colleague. One kept
/// too long costs nothing; one put away unread does.
pub fn only_signs_in(subject: &str, text: &str, code: bool, stops: Stops) -> bool {
    let subj = lower(cut(subject, 512));
    if subj.contains('?') || FOR_SOMETHING.iter().any(|w| has(&subj, w)) || is_security_alert(subject, text) {
        return false;
    }
    if code {
        let start = lower(cut(text, 600));
        return CODES.iter().any(|w| has(&subj, w)) && CODE_SUBJECTS.iter().any(|w| has(&subj, w) || has(&start, w));
    }
    // One to verify an address mostly works for days, so it has to say when it stops.
    let verifies = ["verify", "confirm", "secure link"].iter().any(|w| has(&subj, w));
    says_link(subject) && (matches!(stops, Stops::After(_)) || !verifies)
}

/// Whether a sign-in that came at date_ms and stops at expires (when it says) still counts at
/// now_ms: before its expiry and at most an hour old, or under 15 minutes old when it says none.
pub fn fresh(date_ms: i64, expires: Option<i64>, now_ms: i64) -> bool {
    let age = now_ms - date_ms;
    if age < -AHEAD_MS {
        return false;
    }
    match expires {
        Some(at) => now_ms < at && age < LONGEST_MS,
        None => age < FRESH_MS,
    }
}

/// When it stops being offered: its expiry, or 15 minutes after it came; never past an hour.
pub fn ends(date_ms: i64, expires: Option<i64>) -> i64 {
    expires.unwrap_or(date_ms + FRESH_MS).min(date_ms + LONGEST_MS)
}

/// Whether a sign-in that came at `date_ms` has surely stopped working by `now_ms`: the time it says
/// has passed, or 15 minutes when it says none. Never while what it says can't be read for certain,
/// nor when that is over a week: one that is kept too long costs nothing, one put away while it
/// works does.
pub fn expired(date_ms: i64, stops: Stops, now_ms: i64) -> bool {
    expires_at(date_ms, stops).is_some_and(|at| now_ms >= at)
}

/// When `expired` starts being true; None: never.
pub fn expires_at(date_ms: i64, stops: Stops) -> Option<i64> {
    match stops {
        Stops::Unsaid => Some(date_ms.saturating_add(FRESH_MS)),
        Stops::After(ms) => (ms <= STATED_MAX_MS).then(|| date_ms.saturating_add(ms)),
        Stops::Unclear => None,
    }
}

/// Whether the subject or start of text reads like a security alert, password-change notice, or
/// new-device login notification (never to be treated as an ephemeral magic sign-in link).
pub fn is_security_alert(subject: &str, text: &str) -> bool {
    let fold = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let subj = fold(&lower(cut(subject, 512)));
    let start = fold(&lower(cut(text, TEXT_MAX)));
    SECURITY_ALERTS.iter().any(|p| has(&subj, p) || has(&start, p))
}

/// Whether a lower-cased hay holds `needle` as a word and the following word is not in `blocked`.
fn has_not_before(hay: &str, needle: &str, blocked: &[&str]) -> bool {
    let mut from = 0;
    while let Some(at) = hay[from..].find(needle) {
        let at = from + at;
        let end = at + needle.len();
        let before = hay[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = hay[end..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric());
        if before && after {
            let next_word = hay[end..]
                .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
                .split(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or("");
            if !blocked.contains(&next_word) {
                return true;
            }
        }
        from = end.max(at + 1);
    }
    false
}

/// Whether a lower-cased hay holds `needle` as a word and the preceding word is not in `blocked`.
fn has_not_after(hay: &str, needle: &str, blocked: &[&str]) -> bool {
    let mut from = 0;
    while let Some(at) = hay[from..].find(needle) {
        let at = from + at;
        let end = at + needle.len();
        let before = hay[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
        let after = hay[end..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric());
        if before && after {
            let prev_word = hay[..at]
                .trim_end_matches(|c: char| !c.is_ascii_alphanumeric())
                .rsplit(|c: char| !c.is_ascii_alphanumeric())
                .next()
                .unwrap_or("");
            if !blocked.contains(&prev_word) {
                return true;
            }
        }
        from = end.max(at + 1);
    }
    false
}

/// Phrases describing a sign-in or login that might also name a requested link ("new login link").
const NEW_SIGNIN_PHRASES: &[&str] = &["new sign-in", "new sign in", "new login", "new log-in"];
/// Words after "new sign-in / new login" that mean the person asked for a link or code, not a warning.
const REQUEST_AFTER_NEW: &[&str] = &[
    "link", "email", "code", "page", "request", "magic", "verification", "passcode", "otp", "token", "url", "button", "one",
];
/// Past-tense location phrases that also appear in "stay signed in on this device".
const SIGNED_IN_AT: &[&str] = &["signed in from", "logged in from", "signed in on", "logged in on"];
/// Words before "signed in on/from" that describe staying signed in rather than a login event.
const STAY_BEFORE_SIGNED: &[&str] = &["stay", "be", "remain", "keep", "get"];
/// Concrete security-event phrases that describe something that already happened.
const HAPPENED_WARNINGS: &[&str] = &[
    "unusual sign-in",
    "unusual sign in",
    "unusual login",
    "suspicious sign-in",
    "suspicious sign in",
    "suspicious login",
    "unrecognized sign-in",
    "unrecognized sign in",
    "unrecognized login",
    "failed sign-in",
    "failed login",
    "blocked login",
    "expired verification code",
    "using expired code",
    "sign-in alert",
    "login alert",
    "confirms a sign-in",
    "confirms a login",
    "was used to sign in",
    "were used to sign in",
    "was trusted and used to sign in",
    "we recorded a sign-in",
    "we recorded a login",
    "we blocked",
    "password changed",
    "password was changed",
    "password has been changed",
    "password updated",
    "password was reset",
    "account compromised",
    "unauthorized sign-in",
    "unauthorized login",
    "data breach",
    "security breach",
    "recovery email changed",
    "recovery phone changed",
    "2-step verification turned",
    "two-factor authentication was disabled",
    "two-factor authentication disabled",
];
/// Markers of conditional, future, or disclaimer sentences that never describe a past security event.
const NON_EVENT_SENTENCE: &[&str] = &[
    "we'll ",
    "we\u{2019}ll ",
    "we will ",
    "will email ",
    "will notify ",
    "will alert ",
    "whenever ",
    "if you did not",
    "if you didn't",
    "if you didn\u{2019}t",
    "if you don't",
    "if you don\u{2019}t",
    "if this wasn't",
    "if this wasn\u{2019}t",
    "if you believe",
    "if you suspect",
    "never share",
    "do not share",
    "don't share",
    "don\u{2019}t share",
    "request a ",
    "get a ",
];

/// Whether the subject itself reads as a security warning (excluding requested-link subjects like
/// "Your new login link"). Used to keep warning emails out of quiet-hours sign-in notifications.
pub fn is_security_warning_subject(subject: &str) -> bool {
    let subj = lower(cut(subject, 512)).split_whitespace().collect::<Vec<_>>().join(" ");
    if has(&subj, "security alert") || has(&subj, "unauthorized access") {
        return true;
    }
    if NEW_SIGNIN_PHRASES.iter().any(|p| has_not_before(&subj, p, REQUEST_AFTER_NEW)) {
        return true;
    }
    if SIGNED_IN_AT.iter().any(|p| has_not_after(&subj, p, STAY_BEFORE_SIGNED)) {
        return true;
    }
    HAPPENED_WARNINGS.iter().any(|p| has(&subj, p))
}

/// Narrower check for holding back a fresh sign-in link: matches only when the subject or a
/// non-conditional, non-future sentence in the body reports a security event that has already
/// happened (or a leading "Security alert" heading at the top of the email). In doubt, returns
/// `false` so legitimate sign-in links are never lost.
pub fn is_security_warning(subject: &str, text: &str) -> bool {
    if is_security_warning_subject(subject) {
        return true;
    }
    let body = cut(text, TEXT_MAX);
    // Leading heading in the first non-empty block only (e.g. `<h2>Security<br>Alert</h2>` or
    // `SERVICE — SECURITY ALERT`, handling both LF and CRLF and leading blank lines), never
    // pulling a second paragraph like "If you didn't sign in..." into the heading check, and
    // never matching a footer disclaimer ("Security alert: Never share...").
    let head_lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .skip_while(|l| l.is_empty())
        .take_while(|l| !l.is_empty())
        .take(2)
        .collect();
    let head = lower(&head_lines.join(" ")).split_whitespace().collect::<Vec<_>>().join(" ");
    if has(&head, "security alert") && !NON_EVENT_SENTENCE.iter().any(|m| head.contains(m)) {
        return true;
    }
    // Split on paragraph breaks and sentence endings so a disclaimer sentence cannot taint a real
    // warning sentence, and a future/conditional sentence ("We'll email you about any new sign-in")
    // is skipped cleanly.
    let mut paragraphs = body.split("\n\n");
    paragraphs.any(|para| {
        let folded = lower(para).split_whitespace().collect::<Vec<_>>().join(" ");
        folded.split(['.', '!', '?', ';']).any(|raw_sent| {
            let sent = raw_sent.trim();
            if sent.is_empty() || NON_EVENT_SENTENCE.iter().any(|m| sent.contains(m)) {
                return false;
            }
            if NEW_SIGNIN_PHRASES.iter().any(|p| has_not_before(sent, p, REQUEST_AFTER_NEW) && has_not_after(sent, p, &["any", "a"])) {
                // Allow "we noticed a new sign-in" / "detected a new sign-in" while still skipping
                // "request a new sign-in" (already skipped above) and "any new sign-in".
                return true;
            }
            if NEW_SIGNIN_PHRASES.iter().any(|p| {
                has_not_before(sent, p, REQUEST_AFTER_NEW)
                    && (sent.contains("noticed a ") || sent.contains("detected a ") || sent.contains("recorded a ") || sent.contains("saw a "))
            }) {
                return true;
            }
            if SIGNED_IN_AT.iter().any(|p| has_not_after(sent, p, STAY_BEFORE_SIGNED)) {
                return true;
            }
            HAPPENED_WARNINGS.iter().any(|p| has(sent, p))
        })
    })
}

/// What a sign-in mail says of when it stops working.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stops {
    /// Nothing.
    Unsaid,
    /// This long after it came, in ms: the longest, where it says more than one (a code for 10
    /// minutes, a link for a day).
    After(i64),
    /// Something that can't be read for certain ("expires tomorrow at 9 AM"), or there is more of the
    /// mail than was read.
    Unclear,
}

impl Stops {
    /// What two parts of one mail say (its text and its HTML): the longer.
    pub fn or_longer(self, other: Stops) -> Stops {
        match (self, other) {
            (Stops::Unclear, _) | (_, Stops::Unclear) => Stops::Unclear,
            (Stops::After(a), Stops::After(b)) => Stops::After(a.max(b)),
            (Stops::Unsaid, x) | (x, Stops::Unsaid) => x,
        }
    }
}

/// The times a mail says, read once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Life {
    pub stops: Stops,
    /// The one time it says, in ms, which may be told as its expiry; None when it says none, more
    /// than one, or one that can't be read.
    pub told: Option<i64>,
}

/// How long "expires in 15 minutes", "valid for 10 min" or "good for 3 days" says, in ms: the one
/// time it says. None when it says none, more than one, or one that can't be read.
pub fn lasts(text: &str) -> Option<i64> {
    life(text).told
}

/// A word of a text, lower case, and the sentence it's in.
type Word<'a> = (&'a str, usize);

/// The words of `low`: letters and digits, with the number and the unit of "24h" or "24小时" apart. A sentence
/// ends at its mark or an empty line (a line can end in the middle of one).
fn words(low: &str) -> Vec<Word<'_>> {
    let mut out: Vec<Word<'_>> = Vec::new();
    let mut sentence = 0;
    let mut start = None;
    let mut chars = low.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|&(_, c)| c);
        if c.is_alphanumeric() {
            let from = *start.get_or_insert(i);
            let end = i + c.len_utf8();
            let digits = low[from..end].bytes().all(|b| b.is_ascii_digit());
            if next.is_none_or(|n| !n.is_alphanumeric() || (digits && n.is_alphabetic()) || (!c.is_ascii() && n.is_ascii_digit())) {
                out.push((&low[from..end], sentence));
                start = None;
            }
        } else if (matches!(c, '.' | '!' | '?') && next.is_none_or(char::is_whitespace)) || (c == '\n' && next == Some('\n')) {
            sentence += 1;
        }
    }
    out
}

/// A number written out, below twenty or a ten.
fn number(word: &str) -> Option<i64> {
    const SMALL: [&str; 20] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
    ];
    if matches!(word, "a" | "an" | "ein" | "eine" | "einen" | "einer" | "un" | "une" | "una" | "uma" | "een" | "en" | "ett") {
        return Some(1);
    }
    word.parse().ok().or_else(|| SMALL.iter().position(|w| *w == word).map(|n| n as i64)).or_else(|| ten(word)).filter(|n| (1..=10_000).contains(n))
}

fn ten(word: &str) -> Option<i64> {
    ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"].iter().position(|w| *w == word).map(|n| (n as i64 + 2) * 10)
}

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// A unit of time, in ms.
fn unit(word: &str) -> Option<i64> {
    Some(match word {
        "s" | "sec" | "secs" | "second" | "seconds" => 1_000,
        "min" | "mins" | "minute" | "minutes" => MINUTE,
        "h" | "hr" | "hrs" | "hour" | "hours" => HOUR,
        "day" | "days" => DAY,
        "week" | "weeks" => 7 * DAY,
        "month" | "months" => 28 * DAY,
        "year" | "years" => 365 * DAY,
        _ => return None,
    })
}

/// The same in other languages, for knowing that a mail says a time, not which: "à 21 heures" is nine
/// in the evening.
fn foreign_unit(word: &str) -> Option<i64> {
    const UNITS: &[(i64, &[&str])] = &[
        (MINUTE, &["minuten", "minuto", "minutos", "minuti", "minuter", "minutter", "minut", "minuty", "минут", "минуты", "dakika"]),
        (
            HOUR,
            &[
                "stunde", "stunden", "std", "uhr", "hora", "horas", "heure", "heures", "ora", "ore", "uur", "uren", "timme", "timmar", "timer", "timen", "godzina", "godziny", "godzin", "час", "часа", "часов", "saat",
            ],
        ),
        (
            DAY,
            &["tag", "tage", "tagen", "día", "días", "dia", "dias", "jour", "jours", "giorno", "giorni", "dag", "dagen", "dagar", "dage", "dager", "dzień", "dni", "день", "дня", "дней", "gün"],
        ),
        (7 * DAY, &["weken", "woche", "wochen", "semana", "semanas", "semaine", "semaines", "settimana", "settimane", "vecka", "veckor", "uge", "uger"]),
    ];
    // Written without a space after them.
    const STARTS: &[(i64, &[&str])] = &[(MINUTE, &["分", "분"]), (HOUR, &["小时", "小時", "時間", "시간"]), (DAY, &["天", "日", "일"])];
    let of = |units: &[(i64, &[&str])], is: &dyn Fn(&str) -> bool| units.iter().find(|(_, names)| names.iter().any(|n| is(n))).map(|(ms, _)| *ms);
    of(UNITS, &|n| n == word).or_else(|| of(STARTS, &|n| word.starts_with(n)))
}

/// The length of time that starts at word `i` ("10 minutes", "an hour", "twenty four hours", "1 hour
/// and 30 minutes") and how many words it takes; None for the length when one is there but may mean
/// another ("2 1/2 hours").
fn length(w: &[Word<'_>], i: usize) -> Option<(Option<i64>, usize)> {
    let one = |i: usize| -> Option<(i64, usize)> {
        let at = |i: usize| w.get(i).map(|w| w.0);
        let n = number(at(i)?)?;
        // "Twenty four", "forty-eight".
        if let Some(more) = ten(at(i)?).and_then(|_| number(at(i + 1)?)).filter(|m| *m < 10)
            && let Some(u) = at(i + 2).and_then(unit)
        {
            return Some(((n + more) * u, 3));
        }
        Some((n * unit(at(i + 1)?)?, 2))
    };
    let (mut ms, mut used) = one(i)?;
    let and = usize::from(w.get(i + used).is_some_and(|w| w.0 == "and"));
    let rest = i + used + and;
    if w.get(rest).is_some_and(|w| w.0 == "a") && w.get(rest + 1).is_some_and(|w| w.0 == "half") {
        return Some((None, used));
    }
    if let Some((more, n)) = one(rest).filter(|(more, _)| *more < ms) {
        ms += more;
        used += and + n;
    }
    // "2 1/2 hours", "1.5 hours": what comes before is part of the number.
    let part = i > 0 && w[i - 1].1 == w[i].1 && w[i - 1].0.len() <= 2 && w[i - 1].0.bytes().all(|b| b.is_ascii_digit());
    Some((Some(ms).filter(|_| !part), used))
}

/// Whether word `i` starts a mail's saying how long it works.
fn says_how_long(w: &[Word<'_>], i: usize) -> bool {
    let word = w[i].0;
    if word.starts_with("expir") {
        // "If it has expired, ask for another" says nothing of when.
        return word != "expired";
    }
    let soon = |of: &[&str]| w[i + 1..].iter().take(4).any(|x| x.1 == w[i].1 && of.contains(&x.0));
    match word {
        "valid" | "good" | "active" | "usable" | "work" | "works" | "last" | "lasts" => soon(&["for", "until", "till", "through", "within"]),
        "use" | "used" | "enter" | "click" => soon(&["within"]),
        _ => false,
    }
}

/// Whether word `i` puts a time where only a calendar could read it; `lead`: where the sentence
/// starts saying how long ("Hi April, your code expires in 10 minutes" says a name).
fn on_a_calendar(w: &[Word<'_>], i: usize, lead: usize) -> bool {
    const NAMES: &[&str] = &["jan", "april", "june", "august"];
    const WORDS: &[&str] = &[
        "today", "tonight", "tomorrow", "midnight", "noon", "morning", "afternoon", "evening", "utc", "gmt", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january", "february",
        "march", "july", "september", "october", "november", "december", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
    ];
    let word = w[i].0;
    // (Not the "am" of "I am".)
    let hour = matches!(word, "am" | "pm") && i > 0 && w[i - 1].0.bytes().all(|b| b.is_ascii_digit());
    hour || WORDS.contains(&word) || (i > lead && NAMES.contains(&word))
}

/// Whether a text (lower case) says that what it brings goes on working, or is to be kept.
fn says_it_lasts(low: &str) -> bool {
    const LASTS: &[&str] = &[
        "never expire", "not expire", "n't expire", "n\u{2019}t expire", "no expir", "without expir", "keep this email", "keep this e-mail", "keep this mail", "keep this message", "every time you", "each time you",
        "whenever you sign", "whenever you log",
    ];
    // (A plain mail breaks its lines anywhere: "it will not\nexpire".)
    let low = low.split_whitespace().collect::<Vec<_>>().join(" ");
    LASTS.iter().any(|w| low.contains(w))
}

/// What a sign-in mail's text says of when it stops working. A time said anywhere counts: one that
/// goes past the expiry it states may be another way in ("the link below works for 24 hours").
pub fn life(text: &str) -> Life {
    let low = cut(text, TEXT_MAX).to_lowercase();
    let w = words(&low);
    let mut said: Vec<i64> = Vec::new();
    let mut loose = 0;
    let mut unclear = says_it_lasts(&low);
    let mut from = 0;
    while from < w.len() {
        let end = w[from..].iter().position(|x| x.1 != w[from].1).map_or(w.len(), |n| from + n);
        let lead = (from..end).find(|&i| says_how_long(&w, i));
        let mut read = false;
        let mut i = from;
        while i < end {
            let other = || Some(number(w[i].0)? * foreign_unit(w.get(i + 1)?.0)?);
            let Some((ms, used)) = length(&w, i) else {
                loose = loose.max(other().unwrap_or(0));
                i += 1;
                continue;
            };
            match (ms, lead) {
                (Some(ms), Some(_)) => said.push(ms),
                (Some(ms), None) => loose = loose.max(ms),
                (None, _) => unclear = true,
            }
            read = true;
            i += used;
        }
        if let Some(lead) = lead {
            // "Expires 12/26", "valid until 9:00": a number that is no length of time.
            let number = |x: &Word<'_>| x.0.len() <= 4 && x.0.bytes().all(|b| b.is_ascii_digit());
            unclear |= (from..end).any(|i| on_a_calendar(&w, i, lead)) || (!read && w[lead..end].iter().any(number));
        }
        from = end;
    }
    let longest = said.iter().copied().max();
    let stops = match longest {
        // (A text that goes on past what's read may say more.)
        _ if unclear || text.len() >= TEXT_MAX => Stops::Unclear,
        Some(ms) if loose > ms => Stops::Unclear,
        Some(ms) => Stops::After(ms),
        None if loose > FRESH_MS => Stops::Unclear,
        None => Stops::Unsaid,
    };
    let told = longest.filter(|ms| !unclear && said.iter().all(|x| x == ms));
    Life { stops, told }
}

/// The part of a domain someone registers: "mail.paypal.co.uk" -> "paypal.co.uk", lower case.
fn registrable(domain: &str) -> String {
    let labels: Vec<&str> = domain.trim_end_matches('.').split('.').filter(|l| !l.is_empty()).collect();
    let n = labels.len();
    let two_level = n >= 3 && matches!(labels[n - 2], "co" | "com" | "org" | "net" | "ac" | "gov" | "ne" | "or") && labels[n - 1].len() == 2;
    let keep = if two_level { 3 } else { 2 };
    labels[n.saturating_sub(keep)..].join(".").to_ascii_lowercase()
}

/// A link's host: "harbor.example" of "https://harbor.example/auth?t=1". https only.
pub fn host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty() && host.contains('.')).then_some(host)
}

/// Whether a link goes to the sender's own registrable domain.
fn own(url: &str, from: Option<&str>) -> bool {
    let (Some(host), Some(from)) = (host(url), from.and_then(|f| f.rsplit_once('@')).map(|(_, d)| d)) else { return false };
    registrable(host) == registrable(from)
}

fn decode(s: &str) -> String {
    s.replace("&amp;", "&").replace("&#38;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ")
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in s.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

/// The sign-in link of a message from from (its address): the first anchor in its HTML whose
/// words start like a sign-in button, else in its text an address just after words that say
/// sign in; https, on the sender's own registrable domain, at most 2,048 bytes.
pub fn link(html: Option<&str>, text: &str, from: Option<&str>) -> Option<String> {
    html.and_then(|h| html_link(h, from)).or_else(|| text_link(text, from)).filter(|l| l.len() <= 2048)
}

fn html_link(html: &str, from: Option<&str>) -> Option<String> {
    const MAX_ANCHOR_INNER: usize = 4096;
    const MAX_ANCHORS: usize = 512;
    let html = cut(html, HTML_MAX);
    let low = lower(html);
    let last_close = low.rfind("</a")?;
    let bytes = low.as_bytes();
    let mut from_at = 0;
    let mut seen = 0;
    while let Some(at) = low[from_at..].find("<a") {
        let at = from_at + at;
        if at >= last_close || seen >= MAX_ANCHORS {
            break;
        }
        // Only count real anchor tags (`<a ...>` / `<a>`), not `<article>`, `<aside>`, or `<abbr>`.
        let next = bytes.get(at + 2).copied();
        if !next.is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/')) {
            from_at = at + 2;
            continue;
        }
        seen += 1;
        let Some(close) = low[at..].find('>') else { break };
        from_at = at + close + 1;
        let tag = &html[at..at + close];
        let Some(h) = low[at..at + close].find("href=") else { continue };
        let rest = &tag[h + 5..];
        let quote = rest.chars().next().unwrap_or(' ');
        let href = if quote == '"' || quote == '\'' { rest[1..].split(quote).next().unwrap_or("") } else { rest.split([' ', '>']).next().unwrap_or("") };
        let href = decode(href.trim());
        let tail = cut(&low[at + close + 1..], MAX_ANCHOR_INNER);
        let Some(end) = tail.find("</a") else { continue };
        let inner = &html[at + close + 1..at + close + 1 + end];
        if !tail[..end].contains("<a") {
            from_at = at + close + 1 + end + 3;
        }
        let words = lower(&decode(&strip_tags(inner)));
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        if BUTTONS.iter().any(|b| words.starts_with(b)) && own(&href, from) {
            return Some(href);
        }
    }
    None
}

fn text_link(text: &str, from: Option<&str>) -> Option<String> {
    let text = cut(text, TEXT_MAX);
    let low = lower(text);
    let mut at = 0;
    while let Some(i) = low[at..].find("https://") {
        let i = at + i;
        at = i + 8;
        let url: String = text[i..].chars().take_while(|c| !c.is_whitespace() && !matches!(c, '<' | '>' | ')' | '"' | '\'')).collect();
        let url = url.trim_end_matches([':', '.', ',', ';']).to_owned();
        let mut b = i.saturating_sub(160);
        while b > 0 && !low.is_char_boundary(b) {
            b -= 1;
        }
        if LINK_LEADS.iter().any(|w| low[b..i].contains(w)) && own(&url, from) {
            return Some(url);
        }
    }
    None
}

/// A device code ("W3K9-QT2F": four and four upper-case letters or digits, some of them digits)
/// in mail whose subject or start talks about a device.
pub fn device_code(subject: &str, text: &str) -> Option<String> {
    if !says(subject, text, "device") {
        return None;
    }
    four_and_four(text).find(|raw| raw.bytes().any(|c| c.is_ascii_digit())).map(str::to_owned)
}

/// Whether mail asks for a device code: by name, or because the code it gives is four and four. It
/// gets no Copy and no place of its own: whoever types one signs in the device of whoever asked for
/// it, so a stranger who mails theirs needs nothing more. A real one stands on the device's own screen.
pub fn asks_for_device_code(subject: &str, text: &str) -> bool {
    let both = [cut(subject, 512), cut(text, TEXT_MAX)];
    let says = |words: &str| both.iter().any(|t| has(&lower(t), words));
    if says("device code") {
        return true;
    }
    let given: Vec<Given> = both.iter().flat_map(|t| pairs_given(t)).collect();
    // With letters in it, right where a sign-in's code stands, it's one whatever the mail calls it.
    (!given.is_empty() && says("device")) || (given.contains(&Given::Lettered) && intent(subject, text))
}

/// A "W3K9-QT2F" that is itself the code a text gives.
#[derive(PartialEq)]
enum Given {
    /// Right after the words for a code, or on the line under them, with a letter in it.
    Lettered,
    /// Of digits alone, or on a line of its own.
    Other,
}

/// The dashes a code is written with.
pub fn is_dash(c: char) -> bool {
    matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}')
}

/// Every four and four of a text that is the code it gives: right after the words for a code, or alone
/// on its line. A reference on the way ("Request 4F2A-9B1C"), a pair of years or READ-ONLY isn't.
fn pairs_given(text: &str) -> Vec<Given> {
    let four = |p: Option<&str>| p.filter(|p| p.len() == 4 && p.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())).map(str::to_owned);
    let year = |p: &str| p.parse::<u16>().is_ok_and(|y| (1900..=2099).contains(&y));
    let blank = |s: &str| !s.contains(char::is_alphanumeric);
    let mut out = Vec::new();
    for (at, dash) in text.char_indices().filter(|(_, c)| is_dash(*c)) {
        let (Some(start), second) = (at.checked_sub(4), at + dash.len_utf8()) else { continue };
        let (Some(a), Some(b)) = (four(text.get(start..at)), four(text.get(second..second + 4))) else { continue };
        let (before, after) = (&text[..start], &text[second + 4..]);
        let runs_on = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || is_dash(c));
        if runs_on(before.chars().next_back()) || runs_on(after.chars().next()) || (year(&a) && year(&b)) {
            continue;
        }
        let digits = [&a, &b].iter().any(|p| p.contains(|c: char| c.is_ascii_digit()));
        let letters = [&a, &b].iter().any(|p| p.contains(|c: char| c.is_ascii_alphabetic()));
        let (over, line) = before.rsplit_once('\n').unwrap_or(("", before));
        // (Of a line as long as the mail only what's near: every pair in it is looked at.)
        let left = cut(after.lines().next().unwrap_or_default(), 300);
        if follows_code_words(tail(line, 300)) || lower(left).trim_start().strip_prefix("is ").is_some_and(|r| names_code(sentence(r))) {
            out.push(if letters { Given::Lettered } else { Given::Other });
        } else if blank(line) && blank(left) {
            let led = over.lines().rev().find(|l| !blank(l)).is_some_and(leads_down);
            if led || digits {
                out.push(if led && letters { Given::Lettered } else { Given::Other });
            }
        }
    }
    out
}

/// The end of a text, at most `max` bytes.
fn tail(s: &str, max: usize) -> &str {
    let mut from = s.len().saturating_sub(max);
    while !s.is_char_boundary(from) {
        from += 1;
    }
    &s[from..]
}

/// The first sentence of what's left of a line.
fn sentence(s: &str) -> &str {
    s.split(['.', '!', '?', ';']).next().unwrap_or(s)
}

fn names_code(low: &str) -> bool {
    ["code", "código", "codigo", "codice", "コード", "码", "코드"].iter().any(|w| low.contains(w)) || ["pin", "otp", "password"].iter().any(|w| has(low, w))
}

fn asks_to_type(low: &str) -> bool {
    ["enter", "type", "use"].iter().any(|w| has(low, w))
}

/// Whether a line leads to the one under it: "Type this on your device:".
fn leads_down(line: &str) -> bool {
    let low = lower(line);
    follows_code_words(line) || (low.trim_end().ends_with([':', '\u{ff1a}']) && (names_code(&low) || asks_to_type(&low)))
}

/// Whether a line stops right where its code comes: "Your code is", "Code for this device:", "enter".
fn follows_code_words(line: &str) -> bool {
    let low = lower(line);
    // Of the last sentence only.
    let said = low.rsplit(". ").next().unwrap_or(&low);
    let bare = said.trim_end_matches(|c: char| !c.is_alphanumeric());
    let last = bare.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or(bare);
    if asks_to_type(last) || names_code(last) {
        return true;
    }
    let leads = matches!(last, "is" | "ist" | "lautet" | "es" | "est" | "è") || said[bare.len()..].contains([':', '\u{ff1a}']);
    leads && names_code(bare) && !["request", "reference", "ref", "order", "case", "ticket", "id", "number"].contains(&last)
}

fn says(subject: &str, text: &str, words: &str) -> bool {
    has(&lower(cut(subject, 512)), words) || has(&lower(cut(text, 2048)), words)
}

/// The words of a text that are four and four upper-case letters or digits.
fn four_and_four(text: &str) -> impl Iterator<Item = &str> {
    cut(text, TEXT_MAX).split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ':' | ';' | '(' | ')' | '"')).filter(|raw| {
        let ok = |p: &str| p.len() == 4 && p.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        raw.split_once('-').is_some_and(|(a, b)| ok(a) && ok(b))
    })
}

/// Who it signs in to: "Harbor" of "Sign in to Harbor", else the sender's name (at most 40
/// characters).
pub fn service(subject: &str, sender: &str) -> String {
    let low = lower(subject);
    for lead in ["sign in to ", "log in to ", "login to ", "signing in to "] {
        if let Some(at) = low.rfind(lead) {
            let rest = subject[at + lead.len()..].trim().trim_end_matches(['.', '!', ':']);
            let name: String = rest.chars().filter(|c| !c.is_control()).take(40).collect();
            if !name.trim().is_empty() {
                return name.trim().to_owned();
            }
        }
    }
    let name: String = sender.trim().chars().filter(|c| !c.is_control()).take(40).collect();
    if name.is_empty() { "Sign-in".to_owned() } else { name }
}

/// A code as it's easiest to read and say: "705 218", "1234 5678"; others as written.
pub fn shown(code: &str) -> String {
    let digits = code.bytes().all(|c| c.is_ascii_digit());
    match (digits, code.len()) {
        (true, 6) => format!("{} {}", &code[..3], &code[3..]),
        (true, 8) => format!("{} {}", &code[..4], &code[4..]),
        _ => code.to_owned(),
    }
}

/// Deterministic check for whether a message is a one-time sign-in code or magic-link email
/// (zero-AI): `intent(subject, text)` must hold, and either the subject says sign-in link,
/// there is a device code, or there is a standalone 4–8 digit verification code in the subject
/// or beginning of the body.
pub fn looks_like_signin_code(subject: &str, text: &str) -> bool {
    if !intent(subject, text) {
        return false;
    }
    if says_link(subject) || device_code(subject, text).is_some() {
        return true;
    }
    has_numeric_code(subject) || has_numeric_code(cut(text, 1024))
}

fn has_numeric_code(s: &str) -> bool {
    for raw in s.split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ':' | ';' | '(' | ')' | '"' | '\'' | '<' | '>' | '[' | ']')) {
        let stripped = raw.trim_matches(|c: char| matches!(c, '-' | '#' | '*'));
        if stripped.is_empty() {
            continue;
        }
        // Plain 4..=8 digits (excluding bare 4-digit years like 2025/2026)
        if (4..=8).contains(&stripped.len()) && stripped.bytes().all(|b| b.is_ascii_digit()) {
            if stripped.len() == 4
                && let Ok(year) = stripped.parse::<u32>()
                && (1990..=2099).contains(&year)
            {
                continue;
            }
            return true;
        }
        // Hyphenated 3-3 or 4-4 digit codes (e.g. 482-910 or 1234-5678)
        if let Some((a, b)) = stripped.split_once('-')
            && !b.contains('-')
            && ((a.len() == 3 && b.len() == 3) || (a.len() == 4 && b.len() == 4))
            && a.bytes().all(|c| c.is_ascii_digit())
            && b.bytes().all(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_code_is_known_by_name_and_by_shape() {
        for text in ["Enter device code 482913.", "On your device, enter W3K9-QT2F.", "On your device, enter WDJB-MJHT."] {
            assert!(asks_for_device_code("Sign in to Harbor", text), "{text}");
        }
        for text in ["You signed in on a new device. Your code is 482913.", "For your new device: 482-913", "Your code is 482913. Reference AB12-CD34"] {
            assert!(!asks_for_device_code("Sign in to Harbor", text), "{text}");
        }
        // In the subject, dressed up, with another dash, or without the word "device".
        for (subject, text) in [
            ("Your Harbor code is 2048-1175", "Enter it on your device to sign in."),
            ("Your code for this device: 2048-1175", "Enter this code on your device."),
            ("Sign in to Harbor", "Your code is *2048-1175*. Type it on your device."),
            ("Sign in to Harbor", "Your code is 4829\u{2013}1175. Type it on your device."),
            ("Sign in to Harbor", "Type this on your device:\n\nWDJB-MJHT"),
            ("Sign in to Harbor", "W3K9-QT2F is your code for the new device."),
            ("Sign in to Harbor", "Your code is W3K9-QT2F."),
            ("Sign in to Harbor", "Enter this code to sign in:\n\nW3K9-QT2F\n\nSign in"),
            ("Harborへのログイン sign in", "ログインコードはW3K9-QT2Fです。"),
        ] {
            assert!(asks_for_device_code(subject, text), "{subject} / {text}");
        }
        // Four and four that isn't the code.
        for rest in ["\u{a9} 2019-2026 Harbor", "\n\n2019-2026", "This mailbox is READ-ONLY.", "\n\nREAD-ONLY\n", "Request 4F2A-9B1C.", "Request: 4F2A-9B1C", "Card CKGF-88TL-QM20-4VXE."] {
            let text = format!("Verification code: 482913. You're signing in on a new device. {rest}");
            assert!(!asks_for_device_code("Please verify your device", &text), "{text}");
        }
        assert!(!asks_for_device_code("Sign in to Harbor", "Your code for request 4F2A-9B1C is 482913, for your new device."));
        assert!(!asks_for_device_code("Sign in to Harbor", "Your code is 482913.\n\nOffice hours\n\nAB12-CD34"));
        // One line as long as the mail, full of them, is read in no time.
        let (long, began) = ("W3K9-QT2F, ".repeat(2_000), std::time::Instant::now());
        assert!(!asks_for_device_code("Sign in to Harbor", &long) && began.elapsed().as_millis() < 500, "{:?}", began.elapsed());
        // A word pair is no code to be archived by.
        assert_eq!(device_code("Your device", "FREE-SHIP today"), None);
    }

    #[test]
    fn what_goes_on_working_never_runs_out() {
        for text in [
            "Your login code is 482913. It doesn't expire, so keep this email.",
            "Your login code is 482913. It doesn\u{2019}t expire.",
            "Your code is 482913. This code never expires.",
            "Your code is 482913. The code will not expire.",
            "Your code is 482913. Use it every time you sign in.",
            "Your code is 482913. This code will not\r\nexpire. Please keep this\n  email.",
        ] {
            assert_eq!(life(text).stops, Stops::Unclear, "{text}");
        }
        assert_eq!(life("Your code is 482913. It expires in 10 minutes. Do not share it.").stops, Stops::After(600_000));
        assert_eq!(life("Your code is 482913. If it has expired, ask for another.").stops, Stops::Unsaid);
    }

    #[test]
    fn only_a_subject_that_says_so_makes_it_sign_in_mail() {
        let ok = |s: &str, t: &str, code: bool, stops: Stops| only_signs_in(s, t, code, stops);
        for (s, t) in [
            ("Your verification code is 482913", "Enter 482913 to sign in."),
            ("Your Lumen sign-in code", "Your sign-in code is 482913."),
            ("482913 is your Harbor code", "Enter 482913 to log in."),
            ("Your one-time passcode", "It is 482913."),
        ] {
            assert!(ok(s, t, true, Stops::Unsaid), "{s}");
        }
        for (s, t) in [
            ("Planning on Friday", "Meeting ID: 881 2245 9012 Passcode: 482913"),
            ("Shared calendar", "The login is ana and the passcode is 482913."),
            ("Your stay from Friday", "The passcode for the front door is 482913."),
            ("Code for the front door", "It is 482913."),
            ("Security alert", "The verification code 482913 was used on a new device."),
            ("Is this verification code from you?", "482913"),
            ("Login problem", "I get \"wrong code\" when I log in, code 482913 again."),
            ("Authentication test failed in run 482913", "Run 482913 failed: login_test."),
            ("Verification of your passport on Monday", "Your number is 482913."),
            ("Two-factor authentication from January 15", "Questions? Call 482913."),
        ] {
            assert!(!ok(s, t, true, Stops::Unsaid), "{s}");
        }
        assert!(ok("Sign in to Harbor", "Use this link to sign in.", false, Stops::Unsaid));
        assert!(ok("Your magic link", "Use it to sign in.", false, Stops::Unsaid));
        assert!(ok("Verify your email", "The link works for a day.", false, Stops::After(24 * 3_600_000)));
        for s in ["Verify your email", "Log in to view your results", "Sign in to read your message", "How do I sign in to the wiki?", "Login for the choir page", "Sign-in sheet for Saturday", "New lab results are ready", "Your payslip for December", "Welcome to Harbor"] {
            assert!(!ok(s, "Log in here.", false, Stops::Unsaid), "{s}");
        }
        assert!(!ok("Your payslip for December", "Log in to download it. The link expires in 3 days.", false, Stops::After(3 * 86_400_000)));
    }

    #[test]
    fn detects_signin_codes_and_ignores_ordinary_mail() {
        assert!(looks_like_signin_code("Your verification code is 482910", "Use this code to sign in."));
        assert!(looks_like_signin_code("Sign in to Harbor", "Your one-time code: 123-456"));
        assert!(looks_like_signin_code("Magic link for Crypt", "Click here to log in."));
        assert!(!looks_like_signin_code("Your order receipt #482910", "Thanks for your purchase."));
        assert!(!looks_like_signin_code("Meeting notes 2026", "Let's chat at 3pm."));
    }

    const MIN: i64 = MINUTE;

    #[test]
    fn a_sign_in_is_expired_once_the_time_it_says_has_passed_and_not_before() {
        let t0 = 1_700_000_000_000_i64;
        let until = |stops: Stops, ms: i64| !expired(t0, stops, t0 + ms - 1) && expired(t0, stops, t0 + ms);
        assert!(until(Stops::Unsaid, FRESH_MS), "15 minutes when it says nothing");
        assert!(!expired(t0, Stops::Unsaid, t0 - 10 * MIN), "one from ahead of the clock isn't");
        for ms in [10 * MIN, 30 * MIN, 2 * HOUR, DAY, 3 * DAY, STATED_MAX_MS] {
            assert!(until(Stops::After(ms), ms), "{ms}");
        }
        for never in [Stops::After(STATED_MAX_MS + 1), Stops::Unclear] {
            assert!(!expired(t0, never, t0 + 365 * DAY), "{never:?}");
        }
        // It's offered for an hour at most, however long it works.
        assert_eq!(ends(t0, Some(t0 + 30 * MIN)), t0 + 30 * MIN);
        assert_eq!(ends(t0, Some(t0 + DAY)), t0 + LONGEST_MS);
    }

    #[test]
    fn the_time_a_mail_says_is_read_or_known_not_to_be() {
        use Stops::{After, Unclear, Unsaid};
        for (text, stops, told) in [
            // One time, which may be told.
            ("Your code is 482913. It expires in 10 minutes.", After(10 * MIN), Some(10 * MIN)),
            ("This link expires in\n15 minutes. Harbor", After(15 * MIN), Some(15 * MIN)),
            ("Valid for 24 hours.", After(DAY), Some(DAY)),
            ("Your 24-hour link: it is valid for 24 hours", After(DAY), Some(DAY)),
            ("The link stays valid for the next 48h", After(2 * DAY), Some(2 * DAY)),
            ("Good for 3 days.", After(3 * DAY), Some(3 * DAY)),
            ("It expires in an hour.", After(HOUR), Some(HOUR)),
            ("It expires in 1 hour and 30 minutes.", After(90 * MIN), Some(90 * MIN)),
            ("It is good for twenty-four hours.", After(DAY), Some(DAY)),
            ("It is good for forty eight hours.", After(2 * DAY), Some(2 * DAY)),
            ("Use this code within 30 minutes.", After(30 * MIN), Some(30 * MIN)),
            ("Expires in 60 seconds. If it has expired, ask for a new one.", After(MIN), Some(MIN)),
            ("The code 4829 expires in 10 minutes.", After(10 * MIN), Some(10 * MIN)),
            ("Good for 30 days.", After(30 * DAY), Some(30 * DAY)),
            ("Hi April, I am sending a code. April, it expires in 10 minutes.", After(10 * MIN), Some(10 * MIN)),
            // More than one: the longest, and neither is told as the expiry.
            ("The code expires in 10 minutes. The link is valid for 24 hours.", After(DAY), None),
            ("The link is good for 3 days, the code expires in 10 minutes.", After(3 * DAY), None),
            // One that only a calendar could read, or that may mean another.
            ("The link expires tomorrow at 9 AM.", Unclear, None),
            ("Tomorrow at 9am this link expires.", Unclear, None),
            ("It expires on December 26.", Unclear, None),
            ("It expires April 3.", Unclear, None),
            ("Valid until 12/26/2026", Unclear, None),
            ("This code is valid until 21:30.", Unclear, None),
            ("Expires in 24 hours (tomorrow at 9 AM).", Unclear, None),
            ("The code expires in 10 minutes. The link expires on Friday.", Unclear, None),
            ("Expires in 2 1/2 hours.", Unclear, None),
            ("Expires in an hour and a half.", Unclear, None),
            // A time past the stated one, or past the 15 minutes, may be the sign-in's own.
            ("You have 24 hours to sign in with this link.", Unclear, None),
            ("The code expires in 10 minutes. You can also open the link for 2 days.", Unclear, Some(10 * MIN)),
            // Other languages: known to say something.
            ("Ihr Login-Code: 123456. Er ist 24 Stunden gültig.", Unclear, None),
            ("Der Link ist eine Stunde gültig.", Unclear, None),
            ("Este enlace expira en 24 horas.", Unclear, None),
            ("Le lien expire à 21 heures.", Unclear, None),
            ("Ce code est valable 3 jours.", Unclear, None),
            ("Код действителен 24 ЧАСА.", Unclear, None),
            ("验证码24小时内有效", Unclear, None),
            ("このリンクは3日間有効です", Unclear, None),
            ("Der Code ist 10 Minuten gültig.", Unsaid, None),
            ("验证码10分钟内有效", Unsaid, None),
            // Nothing of when.
            ("Enter 123456 to sign in.", Unsaid, None),
            ("This code will expire soon.", Unsaid, None),
            ("If your code has expired, ask for a new one.", Unsaid, None),
            ("It takes 2 minutes. Good to see you.", Unsaid, None),
            ("Someone is signing in. Code: W3K9-QT2F.", Unsaid, None),
            ("", Unsaid, None),
        ] {
            assert_eq!(life(text), Life { stops, told }, "{text:?}");
        }
    }

    #[test]
    fn what_was_not_read_may_say_more() {
        let long = format!("Your code is 482913. It expires in 10 minutes. {}", "x ".repeat(TEXT_MAX));
        assert_eq!(life(&long), Life { stops: Stops::Unclear, told: Some(10 * MIN) });
        for (a, b, both) in [
            (Stops::Unsaid, Stops::After(DAY), Stops::After(DAY)),
            (Stops::After(10 * MIN), Stops::After(DAY), Stops::After(DAY)),
            (Stops::After(DAY), Stops::Unclear, Stops::Unclear),
            (Stops::Unsaid, Stops::Unsaid, Stops::Unsaid),
        ] {
            assert_eq!((a.or_longer(b), b.or_longer(a)), (both, both));
        }
    }

    #[test]
    fn any_text_can_be_read() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let parts = ["expires", "valid for", "24", "h", " ", "\n\n", ". ", "é", "微", "👋", "and", "a", "half", "twenty", "four", "99999999999999999999", "hours", "/", "9 am", "within", "\u{0}"];
        for _ in 0..20_000 {
            let mut text = String::new();
            for _ in 0..9 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                text.push_str(parts[(seed % parts.len() as u64) as usize]);
                text.push_str(if seed & 256 == 0 { " " } else { "" });
            }
            let l = life(&text);
            assert!(l.told.is_none_or(|ms| ms > 0 && l.stops != Stops::Unsaid), "{text:?}");
        }
        let t = std::time::Instant::now();
        let _ = life(&"expires in 9 hours and ".repeat(200));
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn html_link_handles_multibyte_utf8_at_window_edge_and_non_anchor_tags() {
        // 2-byte ('д'), 3-byte ('日'), and 4-byte ('😀') characters at every offset around 4096.
        for ch in ["д", "日", "😀"] {
            for pad in 0..8 {
                let filler = format!("{}{}", "x".repeat(4090 + pad), ch.repeat(4));
                let html = format!(
                    r#"<a href="https://harbor.example/header">{filler}</a><p>Body</p><a href="https://harbor.example/login?t=1">Sign in</a>"#
                );
                assert_eq!(
                    link(Some(&html), "", Some("auth@harbor.example")).as_deref(),
                    Some("https://harbor.example/login?t=1"),
                    "ch={ch} pad={pad}"
                );
            }
        }
        // <article>, <aside>, and <abbr> tags do not consume the anchor budget.
        let prefix = "<article><aside><abbr>note</abbr></aside></article>".repeat(250);
        let html = format!(r#"{prefix}<a href="https://harbor.example/login?t=2">Sign in</a>"#);
        assert_eq!(
            link(Some(&html), "", Some("auth@harbor.example")).as_deref(),
            Some("https://harbor.example/login?t=2")
        );
    }

    #[test]
    fn security_alert_distinguishes_alerts_from_magic_links() {
        assert!(is_security_alert("Security alert: New sign-in on Mac", "We noticed a new sign-in from Chrome."));
        assert!(is_security_alert("Your password was changed", "If you didn't change your password, secure your account."));
        assert!(is_security_alert("New sign in to Harbor from Chrome on macOS", "Review activity on your account."));
        assert!(!is_security_alert("Sign in to Harbor", "Use the button below to sign in. This link expires in 15 minutes."));
        assert!(!is_security_alert("Your Kestrel Bank verification code", "Your Kestrel Bank verification code is 705218. It expires in 10 minutes."));
    }
}