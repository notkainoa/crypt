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
/// One that states an expiry counts until then, never longer than this.
pub const LONGEST_MS: i64 = 60 * 60 * 1000;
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

/// Whether the subject alone says the mail is a sign-in link.
pub fn says_link(subject: &str) -> bool {
    let subj = lower(cut(subject, 512));
    LINK_SUBJECTS.iter().any(|w| subj.contains(w))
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

/// When it stops counting: its expiry, or 15 minutes after it came; never past an hour.
pub fn ends(date_ms: i64, expires: Option<i64>) -> i64 {
    expires.unwrap_or(date_ms + FRESH_MS).min(date_ms + LONGEST_MS)
}

/// Whether a sign-in that came at `date_ms` (and stops at `expires`, if stated) has expired by
/// `now_ms`. Future-dated messages (ahead of `now_ms`) are never considered expired.
pub fn expired(date_ms: i64, expires: Option<i64>, now_ms: i64) -> bool {
    now_ms >= ends(date_ms, expires) && !fresh(date_ms, expires, now_ms)
}

/// Whether the subject or start of text reads like a security alert, password-change notice, or
/// new-device login notification (never to be treated as an ephemeral magic sign-in link).
pub fn is_security_alert(subject: &str, text: &str) -> bool {
    let subj = lower(cut(subject, 512));
    let start = lower(cut(text, 2048));
    SECURITY_ALERTS.iter().any(|p| has(&subj, p) || has(&start, p))
}

/// How long "expires in 15 minutes", "valid for 10 min" or "expires in an hour" says, in ms.
pub fn lasts(text: &str) -> Option<i64> {
    let low = lower(cut(text, TEXT_MAX));
    for lead in ["expire", "valid for", "good for", "only work for", "works for"] {
        let mut from = 0;
        while let Some(at) = low[from..].find(lead) {
            let at = from + at;
            if let Some(ms) = duration(cut(&low[at..], 48)) {
                return Some(ms);
            }
            from = at + lead.len();
        }
    }
    None
}

fn duration(w: &str) -> Option<i64> {
    let words: Vec<&str> = w.split(|c: char| c.is_whitespace() || c == ',' || c == '.').filter(|s| !s.is_empty()).collect();
    for (i, word) in words.iter().enumerate() {
        let n: Option<i64> = match *word {
            "an" | "one" | "a" => Some(1),
            "two" => Some(2),
            "five" => Some(5),
            "ten" => Some(10),
            "fifteen" => Some(15),
            "twenty" => Some(20),
            "thirty" => Some(30),
            other => other.parse().ok().filter(|n: &i64| (1..=1440).contains(n)),
        };
        let Some(n) = n else { continue };
        let unit = words.get(i + 1).copied().unwrap_or("");
        if unit.starts_with("min") {
            return Some(n * 60_000);
        }
        if unit.starts_with("hour") || unit == "hr" || unit == "hrs" {
            return Some(n * 3_600_000);
        }
    }
    None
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
    let html = cut(html, HTML_MAX);
    let low = lower(html);
    let mut from_at = 0;
    while let Some(at) = low[from_at..].find("<a") {
        let at = from_at + at;
        from_at = at + 2;
        let Some(close) = low[at..].find('>') else { break };
        let tag = &html[at..at + close];
        let Some(h) = low[at..at + close].find("href=") else { continue };
        let rest = &tag[h + 5..];
        let quote = rest.chars().next().unwrap_or(' ');
        let href = if quote == '"' || quote == '\'' { rest[1..].split(quote).next().unwrap_or("") } else { rest.split([' ', '>']).next().unwrap_or("") };
        let href = decode(href.trim());
        let Some(end) = low[at + close..].find("</a") else { continue };
        let inner = &html[at + close + 1..at + close + end];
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
    let text = cut(text, TEXT_MAX);
    if !(has(&lower(cut(subject, 512)), "device") || has(&lower(cut(text, 2048)), "device")) {
        return None;
    }
    for raw in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ':' | ';' | '(' | ')' | '"')) {
        let mut parts = raw.split('-');
        let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) else { continue };
        let ok = |p: &str| p.len() == 4 && p.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        if ok(a) && ok(b) && raw.bytes().any(|c| c.is_ascii_digit()) {
            return Some(raw.to_owned());
        }
    }
    None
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
    fn detects_signin_codes_and_ignores_ordinary_mail() {
        assert!(looks_like_signin_code("Your verification code is 482910", "Use this code to sign in."));
        assert!(looks_like_signin_code("Sign in to Harbor", "Your one-time code: 123-456"));
        assert!(looks_like_signin_code("Magic link for Crypt", "Click here to log in."));
        assert!(!looks_like_signin_code("Your order receipt #482910", "Thanks for your purchase."));
        assert!(!looks_like_signin_code("Meeting notes 2026", "Let's chat at 3pm."));
    }

    #[test]
    fn expired_respects_default_stated_and_cap_and_ignores_future() {
        let t0 = 1_700_000_000_000_i64;
        // Default 15m expiry when none stated
        assert!(!expired(t0, None, t0 - 10 * 60_000), "future-dated mail is never expired");
        assert!(!expired(t0, None, t0 + FRESH_MS - 1));
        assert!(expired(t0, None, t0 + FRESH_MS));

        // Shorter stated expiry (10m)
        let exp10 = Some(t0 + 10 * 60_000);
        assert_eq!(ends(t0, exp10), t0 + 10 * 60_000);
        assert!(!expired(t0, exp10, t0 + 9 * 60_000));
        assert!(expired(t0, exp10, t0 + 10 * 60_000));

        // Longer stated expiry (30m, below 60m cap)
        let exp30 = Some(t0 + 30 * 60_000);
        assert_eq!(ends(t0, exp30), t0 + 30 * 60_000);
        assert!(!expired(t0, exp30, t0 + 20 * 60_000));
        assert!(expired(t0, exp30, t0 + 30 * 60_000));

        // Very long stated expiry (2h) is capped at LONGEST_MS (60m)
        let exp2h = Some(t0 + 120 * 60_000);
        assert_eq!(ends(t0, exp2h), t0 + LONGEST_MS);
        assert!(!expired(t0, exp2h, t0 + 59 * 60_000));
        assert!(expired(t0, exp2h, t0 + LONGEST_MS));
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