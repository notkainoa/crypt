//! Facts from attachment files the reader shows without parsing files itself: a calendar
//! file's event (.ics) and a forwarded message's headers (.eml). Read from at most the first
//! megabyte; anything unreadable is simply absent.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarFacts {
    /// REQUEST (an invitation), CANCEL, REPLY, PUBLISH… as the file says; empty when absent.
    pub method: String,
    pub title: String,
    /// As written, readable: "2026-12-01 15:00" with " UTC" or " (Europe/Berlin)", or a date.
    pub start: String,
    pub end: String,
    /// UTC milliseconds when the time is in UTC or a whole day; None for zone-named times.
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub all_day: bool,
    pub location: String,
    /// The organiser's name, else address.
    pub organizer: String,
    pub organizer_address: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageFacts {
    pub subject: String,
    /// "Name <address>" decoded, as the message gives it.
    pub from: String,
    /// The Date header as written, and in UTC milliseconds when it parses.
    pub date: String,
    pub date_ms: Option<i64>,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if (line.starts_with(' ') || line.starts_with('\t')) && !out.is_empty() {
            if let Some(l) = out.last_mut() {
                l.push_str(&line[1..]);
            }
        } else {
            out.push(line.to_string());
        }
    }
    out
}
fn ics_time(value: &str, params: &str) -> (String, Option<i64>, bool) {
    let v = value.trim();
    let num = |a: usize, b: usize| v.get(a..b).and_then(|s| s.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d)) = (num(0, 4), num(4, 6), num(6, 8)) else {
        return (v.to_string(), None, false);
    };
    if v.len() == 8 || params.to_ascii_uppercase().contains("VALUE=DATE") && !v.contains('T') {
        return (format!("{y:04}-{mo:02}-{d:02}"), Some(days_from_civil(y, mo, d) * 86_400_000), true);
    }
    let (Some(h), Some(mi)) = (num(9, 11), num(11, 13)) else {
        return (v.to_string(), None, false);
    };
    let s = num(13, 15).unwrap_or(0);
    let shown = format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}");
    if v.ends_with('Z') {
        let ms = ((days_from_civil(y, mo, d) * 86_400) + h * 3600 + mi * 60 + s) * 1000;
        return (format!("{shown} UTC"), Some(ms), false);
    }
    let zone = params.split(';').find_map(|p| p.strip_prefix("TZID=").or_else(|| p.strip_prefix("tzid="))).map(|z| z.trim_matches('"'));
    (zone.map_or(shown.clone(), |z| format!("{shown} ({z})")), None, false)
}
fn ics_text(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(x) => out.push(x),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}
/// The first event of a calendar file.
pub fn calendar(bytes: &[u8]) -> Option<CalendarFacts> {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(1 << 20)]);
    if !text.contains("BEGIN:VCALENDAR") {
        return None;
    }
    let mut f = CalendarFacts::default();
    let mut in_event = false;
    let mut seen_event = false;
    for line in unfold(&text) {
        let Some((head, value)) = line.split_once(':') else { continue };
        let (name, params) = head.split_once(';').unwrap_or((head, ""));
        let name = name.to_ascii_uppercase();
        match name.as_str() {
            "BEGIN" if value.eq_ignore_ascii_case("VEVENT") && !seen_event => in_event = true,
            "END" if value.eq_ignore_ascii_case("VEVENT") && in_event => {
                in_event = false;
                seen_event = true;
            }
            "METHOD" if !in_event => f.method = value.trim().to_ascii_uppercase(),
            "SUMMARY" if in_event => f.title = ics_text(value),
            "LOCATION" if in_event => f.location = ics_text(value),
            "DTSTART" if in_event => (f.start, f.start_ms, f.all_day) = ics_time(value, params),
            "DTEND" if in_event => (f.end, f.end_ms, _) = ics_time(value, params),
            "ORGANIZER" if in_event => {
                f.organizer_address = value.trim().trim_start_matches("mailto:").trim_start_matches("MAILTO:").to_string();
                f.organizer = params
                    .split(';')
                    .find_map(|p| p.strip_prefix("CN=").or_else(|| p.strip_prefix("cn=")))
                    .map(|c| c.trim_matches('"').to_string())
                    .unwrap_or_else(|| f.organizer_address.clone());
            }
            _ => {}
        }
    }
    (seen_event || in_event).then_some(f)
}
/// Encoded words decoded ("=?utf-8?Q?caf=C3=A9?=" is "café"), adjacent ones joined first.
pub fn decode_words(s: &str) -> String {
    use base64::Engine;
    let joined = crate::join_encoded_words(s).unwrap_or_else(|| s.to_string());
    let mut out = String::new();
    let mut rest = joined.as_str();
    let mut last_word = false;
    while let Some(at) = rest.find("=?") {
        let before = &rest[..at];
        let tail = &rest[at + 2..];
        let parsed = (|| {
            let (charset, t) = tail.split_once('?')?;
            let (enc, t) = t.split_once('?')?;
            let end = crate::encoded_end(t)?;
            let payload = &t[..end];
            let bytes = match enc {
                "B" | "b" => base64::engine::general_purpose::STANDARD_NO_PAD.decode(payload.trim_end_matches('=')).ok()?,
                "Q" | "q" => {
                    let p = payload.as_bytes();
                    let mut v = vec![];
                    let mut i = 0;
                    while i < p.len() {
                        match p[i] {
                            b'_' => v.push(b' '),
                            b'=' if i + 2 < p.len() => {
                                v.push(u8::from_str_radix(std::str::from_utf8(&p[i + 1..i + 3]).ok()?, 16).ok()?);
                                i += 2;
                            }
                            c => v.push(c),
                        }
                        i += 1;
                    }
                    v
                }
                _ => return None,
            };
            Some((crate::html_body::decode(&bytes, Some(charset.split('*').next().unwrap_or(charset))), at + 2 + charset.len() + 1 + enc.len() + 1 + end + 2))
        })();
        match parsed {
            Some((text, used)) => {
                if !(last_word && before.trim().is_empty()) {
                    out.push_str(before);
                }
                out.push_str(&text);
                rest = &rest[used..];
                last_word = true;
            }
            None => {
                out.push_str(&rest[..at + 2]);
                rest = &rest[at + 2..];
                last_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}
fn month(m: &str) -> Option<i64> {
    let i = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|x| m.to_ascii_lowercase().starts_with(x))?;
    Some(i as i64 + 1)
}
/// An RFC 5322 date ("Mon, 1 Dec 2026 10:00:00 +0100") in UTC milliseconds.
pub fn rfc5322_date(v: &str) -> Option<i64> {
    let v = v.split_once(',').map_or(v, |(_, r)| r);
    let t: Vec<&str> = v.split_whitespace().collect();
    let (d, m, y, time) = (t.first()?.parse::<i64>().ok()?, month(t.get(1)?)?, t.get(2)?.parse::<i64>().ok()?, t.get(3)?);
    let hms: Vec<i64> = time.split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let (h, mi, s) = (*hms.first()?, *hms.get(1)?, hms.get(2).copied().unwrap_or(0));
    // Numbers no clock or calendar has (their sums overflow): no date.
    if !(0..=9999).contains(&y) || !(1..=31).contains(&d) || !(0..=24).contains(&h) || !(0..=60).contains(&mi) || !(0..=60).contains(&s) {
        return None;
    }
    let y = if y < 50 { y + 2000 } else if y < 100 { y + 1900 } else { y };
    let zone = t.get(4).copied().unwrap_or("+0000");
    let off = match zone.as_bytes().first() {
        // Four digits after the sign. Fewer ("+01"), or none there ("+é"), is as good as no zone.
        Some(b'+' | b'-') if zone.len() >= 5 => {
            let n: i64 = zone.get(1..5).map_or(Some(0), |n| n.parse().ok())?;
            let m = (n / 100) * 60 + n % 100;
            if zone.starts_with('-') { -m } else { m }
        }
        _ => 0,
    };
    Some(((days_from_civil(y, m, d) * 86_400) + h * 3600 + mi * 60 + s - off * 60) * 1000)
}
/// Subject, From and Date of a message file.
pub fn message(bytes: &[u8]) -> Option<MessageFacts> {
    let head = &bytes[..bytes.len().min(1 << 20)];
    let end = head.windows(4).position(|w| w == b"\r\n\r\n").or_else(|| head.windows(2).position(|w| w == b"\n\n"))?;
    let text = String::from_utf8_lossy(&head[..end]);
    let mut f = MessageFacts::default();
    let mut any = false;
    for line in unfold(&text) {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "subject" => (f.subject, any) = (decode_words(value), true),
            "from" => (f.from, any) = (decode_words(value), true),
            "date" => {
                f.date = value.to_string();
                f.date_ms = rfc5322_date(value);
                any = true;
            }
            _ => {}
        }
    }
    any.then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_with_a_broken_zone_is_still_read() {
        let noon = Some(1_796_119_200_000);
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 +0000"), noon);
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 +0100"), Some(1_796_115_600_000));
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 -0500"), Some(1_796_137_200_000));
        // Cut inside a character, this closed the reader of an attached message.
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 +123\u{00e9}"), noon);
        // As before: a short zone, or none, is UTC.
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 +01"), noon);
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 GMT"), noon);
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00"), noon);
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 +abcd"), None);
        assert_eq!(rfc5322_date("Mon, 1 Dec 2026 10:00:00 -\u{00e9}\u{00e9}"), None);
    }

    #[test]
    fn a_date_no_calendar_has_is_no_date() {
        for bad in [
            "1 Jan 99999 00:00:00 +0000",
            "1 Jan 99999999999999999 00:00:00 +0000",
            "1 Jan -9223372036854775808 00:00:00 +0000",
            "9223372036854775807 Jan 2026 00:00:00 +0000",
            "1 Jan 2026 9999999999999999:00:00 +0000",
        ] {
            assert_eq!(rfc5322_date(bad), None, "{bad}");
        }
        assert_eq!(rfc5322_date("31 Dec 1969 23:59:59 +0000"), Some(-1_000));
        assert_eq!(rfc5322_date("19 Jan 2038 03:14:07 +0000"), Some(2_147_483_647_000));
        assert_eq!(rfc5322_date("1 Jan 26 00:00:00 +0000"), Some(1_767_225_600_000));
        assert_eq!(rfc5322_date("1 Jan 1999 00:00:00 +0000"), rfc5322_date("1 Jan 99 00:00:00 +0000"));
    }

    #[test]
    fn a_header_of_unfinished_words_is_read_once() {
        // Not by the book, but written: spaces and question marks left as they are.
        assert_eq!(decode_words("=?utf-8?Q?Hello world?="), "Hello world");
        assert_eq!(decode_words("=?utf-8?Q?How are you??="), "How are you?");
        assert_eq!(decode_words("=?utf-8?Q?caf=C3=A9?= at =?utf-8?Q?no=6Fn?="), "caf\u{e9} at noon");
        assert_eq!(decode_words("=?utf-8?B?4oI=?= =?utf-8?B?rA==?="), "\u{20ac}");
        assert_eq!(decode_words("=?utf-8?Q?cut off"), "=?utf-8?Q?cut off");
        for bomb in [format!("{}?=", "=?a?B?x".repeat(60_000)), "=?a?Q?x".repeat(60_000)] {
            let t = std::time::Instant::now();
            assert!(decode_words(&bomb).starts_with("=?a?"));
            assert!(t.elapsed() < std::time::Duration::from_secs(1), "took {:?}", t.elapsed());
        }
    }
}
