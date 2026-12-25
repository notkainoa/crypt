//! Deterministic seeded mutation tests for every parser entry point in `inbox-mail`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use inbox_mail::{facts, html_body, invite, links, markup, trackers};
use std::time::{Duration, Instant};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
    fn bytes(&mut self, max_len: usize) -> Vec<u8> {
        let n = self.below(max_len + 1);
        (0..n).map(|_| self.next() as u8).collect()
    }
    fn mutate(&mut self, seed: &[u8]) -> Vec<u8> {
        let mut b = seed.to_vec();
        for _ in 0..1 + self.below(6) {
            match self.below(5) {
                0 if !b.is_empty() => {
                    let i = self.below(b.len());
                    b[i] = self.next() as u8;
                }
                1 => b.truncate(self.below(b.len() + 1)),
                2 => {
                    let i = self.below(b.len() + 1);
                    let tokens: &[&[u8]] = &[
                        b"\0", b"\r\n", b"\n", b":", b";", b"=", b"=?", b"?=", b"\"", b"\\",
                        b"<", b">", b"(", b")", b"[", b"]", b"@", b"%", b"\xC3", b"\xC3\xA9",
                        b"\xE2\x82\xAC", b"\xF0\x9F\x98\x80", b"\xFF", b"+", b"-",
                        b"-2147483648", b"-9223372036854775808", b"9223372036854775807",
                        b"99999999999999999999",
                    ];
                    let ins = tokens[self.below(tokens.len())];
                    b.splice(i..i, ins.iter().copied());
                }
                3 if b.len() > 2 => {
                    let a = self.below(b.len());
                    let z = (a + 1 + self.below(16)).min(b.len());
                    b.drain(a..z);
                }
                _ => {
                    let i = self.below(b.len() + 1);
                    let c = self.next() as u8;
                    b.insert(i, c);
                }
            }
        }
        b
    }
}

#[test]
fn seeded_mutations_never_panic_or_hang_inbox_mail_parsers() {
    let start = Instant::now();
    let mut rng = Rng(0xA105_DEAD_BEEF_1234);
    let seeds: &[&[u8]] = &[
        b"From: =?utf-8?Q?Caf=C3=A9?= <a@b.example>\r\nSubject: Re: =?utf-8?B?4o?= =?utf-8?B?KC?=\r\nDate: Mon, 1 Dec 2026 10:00:00 +0100\r\n\r\nhello <https://example.com> user@host.com",
        b"BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART:20261203T093000Z\r\nDTEND:20261203T103000Z\r\nRRULE:FREQ=MONTHLY;BYDAY=2TU\r\nORGANIZER;CN=\"A\":mailto:a@x.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        b"<html itemscope itemtype=\"http://schema.org/Event\"><img src=\"cid:abc\" width=\"1\" height=\"1\"><a href=\"https://www.google.com/url?q=https%3A%2F%2Fx.example\">x</a><script type=\"application/ld+json\">{\"a\":1}</script></html>",
    ];
    for i in 0..2_000 {
        let b = rng.mutate(seeds[i % seeds.len()]);
        let s = String::from_utf8_lossy(&b);
        let cs_end = s.floor_char_boundary(s.len().min(32));
        let _ = facts::message(&b);
        let _ = facts::calendar(&b);
        let _ = facts::decode_words(&s);
        let _ = facts::rfc5322_date(&s);
        let _ = invite::parse(&b);
        let _ = links::linkify(&s, &[]);
        let _ = links::destinations(Some(&s), &s);
        let _ = html_body::decode(&b, Some(&s[..cs_end]));
        let _ = html_body::gmail_decode(&b, Some(&s[..cs_end]));
        let _ = html_body::charset(&s);
        let _ = html_body::cid(&s);
        let _ = html_body::references(&s);
        let _ = markup::extract(&s);
        let _ = markup::unescape(&s);
        let _ = trackers::in_message(&s);
        let _ = trackers::extract_remote_images(&s);
        let _ = trackers::unwrap(&s);
        let _ = trackers::is_tracker(&s);
        let _ = trackers::registrable(&s);
        let _ = inbox_mail::join_encoded_words(&s);
        let _ = inbox_mail::email_of(&s);
        let _ = inbox_mail::actor(&s);
        let _ = inbox_mail::bare_id(&s);
        let _ = inbox_mail::thread_subject(&s);
        let _ = inbox_mail::is_reply_subject(&s);
        let _ = inbox_mail::safe_filename(&s);
        let _ = inbox_mail::smtp_bytes(&b);
        let _ = inbox_mail::gmail_snippet(&s);
    }
    for _ in 0..500 {
        let b = rng.bytes(512);
        let s = String::from_utf8_lossy(&b);
        let _ = facts::message(&b);
        let _ = facts::calendar(&b);
        let _ = invite::parse(&b);
        let _ = links::linkify(&s, &[]);
        let _ = inbox_mail::join_encoded_words(&s);
    }
    assert!(start.elapsed() < Duration::from_secs(10), "mutations took {:?}", start.elapsed());
}

#[test]
fn adversarial_charsets_nesting_and_address_lists_stay_fast() {
    let start = Instant::now();
    let latin1: Vec<u8> = (0..=255u8).collect();
    let utf7 = b"+ADw-script+AD4-alert(1)+ADw-/script+AD4- +INVALID-";
    let utf16_no_bom = b"H\x00e\x00l\x00l\x00o\x00\x00";
    let iso2022_cut = b"hello \x1b$B\x24\x22\x1b(\x1b$";
    for bytes in [latin1.as_slice(), utf7.as_slice(), utf16_no_bom.as_slice(), iso2022_cut.as_slice()] {
        for label in [None, Some("utf-8"), Some("utf-7"), Some("utf-16"), Some("utf-16le"), Some("iso-2022-jp"), Some("latin-1"), Some("bogus-charset")] {
            let _ = html_body::decode(bytes, label);
            let _ = html_body::gmail_decode(bytes, label);
        }
    }

    let deep_html = format!("{}{}", "<div>".repeat(5_000), "</div>".repeat(5_000));
    let _ = html_body::references(&deep_html);
    let _ = links::destinations(Some(&deep_html), "");
    let _ = markup::extract(&deep_html);
    let _ = trackers::in_message(&deep_html);
    let _ = trackers::extract_remote_images(&deep_html);

    let nested_comments = format!("{}a@example.com{}", "(".repeat(2_000), ")".repeat(2_000));
    let _ = inbox_mail::email_of(&nested_comments);
    let _ = inbox_mail::actor(&nested_comments);
    let unclosed_quote = format!("\"unclosed {}", "a@b.com, ".repeat(5_000));
    let _ = inbox_mail::email_of(&unclosed_quote);

    for ms in [i64::MIN, i64::MAX, 0, -1, -62_135_596_800_000, 253_402_300_799_000] {
        for off in [i32::MIN, i32::MAX, -86_400, 0, 86_400] {
            let _ = inbox_mail::rfc5322_date(ms, off);
        }
    }

    assert!(start.elapsed() < Duration::from_secs(5), "adversarial suite took {:?}", start.elapsed());
}
