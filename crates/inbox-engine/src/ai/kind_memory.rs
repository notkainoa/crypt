//! Kind-memory zero-LLM shortcut, daily token budget cap, and sender learning.
//!
//! This module implements three tightly connected cost-control and personalization layers for
//! Aplos Mail's AI triage pipeline:
//!
//! 1. **Subject-shape kind memory (`SubjectShape`, [`lookup_kind_memory`], [`resolve_for_thread`],
//!    [`record_kind_memory`]):** Normalizes `(from_addr, subject)` into a stable template shape by
//!    stripping reply/forward prefixes, order/reference numbers, dates, times, currency amounts,
//!    UUIDs, and ticket IDs (zero-regex, linear $O(n)$, `#![forbid(unsafe_code)]`). Recurring
//!    authenticated machine mail hits cache with **0 LLM calls** for `Treatment::Full`/`Hidden` or
//!    a **pinned 1-pass fast summary** for `Treatment::Line`/`Brief`.
//! 2. **Daily token budget governor (`DailyTokenBudget`, [`TokenReservation`],
//!    [`heuristic_triage_fallback`], [`plan_triage_with_budget`]):** Tracks daily input/output
//!    tokens and in-flight reservations across UTC days (`usage_day`), reserves 25% of the daily
//!    cap for interactive user actions, caps low-priority backfill at 40%, exempts local providers
//!    (`AiProviderId::Ollama`) from paid cloud caps while still metering them, rolls back
//!    unsettled reservations on drop, and gracefully degrades to deterministic heuristic triage
//!    when the cap is reached.
//! 3. **Sender learning & overrides ([`record_user_override`], [`record_learning_signal`],
//!    [`accept_learning_offer`], [`SenderLearningTracker`]):** Tracks explicit user moves and
//!    implicit repeated overrides (e.g. moving a sender to `Receipts & Records` 3× or flipping
//!    `Summary -> Full` 3×) to surface deterministic `"Always show in full"` / learned bucket
//!    offers, while enforcing `ATK-12` authenticated-domain alignment and `ATK-13` safe rule scope
//!    (never broad `@domain` rules on freemail or multi-tenant ESPs).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use inbox_api::triage::{
    AiProviderId, AplosJob, DEFAULT_DAILY_TOKEN_CAP, DecidedBy, HomeSection, SidebarBucket,
    Treatment, TriageFeedback, TriageProgress, TriageState, TriageStatus,
};
use inbox_store::Store;
use inbox_store::adaptive::{is_freemail_domain, normalize_sender};
use inbox_store::triage::{
    LEARNING_OFFER_AT, SenderRule, StoredAiConfig, TriageOverride, TriageRecord, usage_day,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

// -------------------------------------------------------------------------------------------------
// Constants & errors
// -------------------------------------------------------------------------------------------------

/// Maximum subject byte length scanned during normalization (ReDoS/OOM bound).
pub const MAX_SUBJECT_BYTES: usize = 512;

/// Maximum canonical shape length stored in `triage_sender_rules.shape`.
pub const MAX_SHAPE_BYTES: usize = 160;

/// Maximum combined preview byte length scanned for break-glass cues.
pub const MAX_BREAK_GLASS_SCAN_BYTES: usize = 4_096;

/// Share of the daily token cap reserved for interactive user requests (AI Chat, retriage, draft).
pub const DEFAULT_INTERACTIVE_RESERVE_PERCENT: u8 = 25;

/// Maximum share of the daily token cap that low-priority historical backfill may consume.
pub const DEFAULT_BACKFILL_CAP_PERCENT: u8 = 40;

/// Share of the daily token cap at which soft budget warnings are raised.
pub const DEFAULT_SOFT_WARNING_PERCENT: u8 = 80;

/// Short human messages below this threshold default to `Treatment::Full` under heuristic fallback.
pub const SHORT_HUMAN_FULL_CHARS: usize = 300;

/// `SenderRule::source` value for explicit user choices (`remember_sender` / settings).
pub const RULE_SOURCE_USER: &str = "user";

/// `SenderRule::source` value for rules created when the user accepts a 3× learning offer.
pub const RULE_SOURCE_ACCEPTED_OFFER: &str = "accepted_offer";

/// `SenderRule::source` value for verified machine-learned recurring kind-memory cache entries.
pub const RULE_SOURCE_KIND_MEMORY: &str = "kind_memory";

/// Confidence assigned to user-originated rules and overrides.
pub const USER_RULE_CONFIDENCE: f32 = 1.0;

/// Confidence assigned to verified machine kind-memory hits.
pub const KIND_MEMORY_CONFIDENCE: f32 = 0.95;

/// Errors returned by store-backed kind-memory, budget, and sender-learning helpers.
#[derive(Debug, Error)]
pub enum KindMemoryError {
    #[error("store error: {0}")]
    Store(#[from] inbox_store::Error),
    #[error("invalid sender address: {0}")]
    InvalidSender(String),
    #[error("invalid learning signal: {0}")]
    InvalidSignal(String),
}

// -------------------------------------------------------------------------------------------------
// 1. SubjectShape normalization & fingerprinting
// -------------------------------------------------------------------------------------------------

/// Stable normalized fingerprint of `(from_addr, subject)` for recurring automated mail.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SubjectShape {
    /// Lowercased, trimmed sender address (`local@domain`).
    pub sender: String,
    /// Registrable domain of the sender via the Public Suffix List (e.g. `"amazon.com"`).
    pub registrable_domain: Option<String>,
    /// Canonical normalized subject template (persisted in `SenderRule::shape`).
    pub shape: String,
    /// Deterministic 64-bit FNV-1a fingerprint (`"km-{hex:016x}"`) over `(sender, shape)`.
    pub fingerprint: String,
    /// True when one or more leading reply prefixes (`Re:`, `Aw:`, `Sv:`, ...) were stripped.
    pub is_reply: bool,
    /// True when one or more leading forward prefixes (`Fwd:`, `Fw:`, `Wg:`, ...) were stripped.
    pub is_forward: bool,
}

impl SubjectShape {
    /// Normalize `(from_addr, subject)` into a stable [`SubjectShape`].
    ///
    /// Returns `None` if `from_addr` is not a valid `local@domain.tld` email address.
    pub fn from_sender_and_subject(from_addr: &str, subject: &str) -> Option<Self> {
        let (sender, domain) = normalize_sender(from_addr)?;
        let registrable_domain = inbox_domain::registrable(&domain);
        let limited = truncate_bytes(subject, MAX_SUBJECT_BYTES);
        let (stripped, is_reply, is_forward) = strip_subject_prefixes(limited);
        let shape = normalize_stripped_subject(stripped);
        let fingerprint = kind_fingerprint(&sender, &shape);
        Some(Self {
            sender,
            registrable_domain,
            shape,
            fingerprint,
            is_reply,
            is_forward,
        })
    }

    /// Canonical shape string used as `SenderRule::shape`.
    #[inline]
    pub fn shape_key(&self) -> &str {
        &self.shape
    }

    /// Deterministic FNV-1a fingerprint string (`"km-..."`).
    #[inline]
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Returns `true` when the normalized subject contains enough static alphabetic text to safely
    /// key a machine `kind_memory` cache entry.
    ///
    /// Empty shapes (which mean "all mail from this sender" in `triage_sender_rules`) and shapes
    /// consisting solely of placeholders/punctuation (e.g. `"#"`, `"<date>"`, `"<uuid>"`) are
    /// rejected so unrelated threads from the same sender are never conflated.
    pub fn is_cacheable_shape(&self) -> bool {
        if self.shape.is_empty() {
            return false;
        }
        let mut static_alpha = 0usize;
        let mut in_placeholder = false;
        for c in self.shape.chars() {
            match c {
                '<' => in_placeholder = true,
                '>' => in_placeholder = false,
                _ if !in_placeholder && c.is_alphabetic() => {
                    static_alpha += 1;
                    if static_alpha >= 2 {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }
}

/// Truncate a UTF-8 string cleanly at or below `max_bytes` on a char boundary.
#[inline]
pub fn truncate_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Strip up to 8 leading reply/forward prefixes (`Re:`, `Re[2]:`, `Fwd:`, `Fw:`, `Aw:`, `Wg:`,
/// `Sv:`, `Vs:`) case-insensitively. Returns `(core_subject, is_reply, is_forward)`.
pub fn strip_subject_prefixes(subject: &str) -> (&str, bool, bool) {
    let mut s = subject.trim_start();
    let mut is_reply = false;
    let mut is_forward = false;

    for _ in 0..8 {
        if let Some((rest, reply, fwd)) = strip_one_prefix(s) {
            is_reply |= reply;
            is_forward |= fwd;
            s = rest.trim_start();
        } else {
            break;
        }
    }
    (s, is_reply, is_forward)
}

fn strip_one_prefix(s: &str) -> Option<(&str, bool, bool)> {
    const PREFIXES: &[(&str, bool, bool)] = &[
        ("fwd", false, true),
        ("re", true, false),
        ("fw", false, true),
        ("aw", true, false),
        ("wg", false, true),
        ("sv", true, false),
        ("vs", true, false),
    ];

    for &(tag, is_reply, is_forward) in PREFIXES {
        if s.len() > tag.len() && s.is_char_boundary(tag.len()) && s[..tag.len()].eq_ignore_ascii_case(tag) {
            let after = &s[tag.len()..];
            // Plain `Re:` / `Fwd:`
            if let Some(rest) = after.strip_prefix(':') {
                return Some((rest, is_reply, is_forward));
            }
            // Numbered `Re[2]:` / `Re(3):`
            if let Some((open, close)) = after
                .as_bytes()
                .first()
                .copied()
                .and_then(|b| match b {
                    b'[' => Some(('[', ']')),
                    b'(' => Some(('(', ')')),
                    _ => None,
                })
            {
                let inner = &after[open.len_utf8()..];
                if let Some(end_pos) = inner.find(close)
                    && (1..=3).contains(&end_pos)
                    && inner[..end_pos].bytes().all(|b| b.is_ascii_digit())
                    && let Some(rest) = inner[end_pos + close.len_utf8()..].strip_prefix(':')
                {
                    return Some((rest, is_reply, is_forward));
                }
            }
        }
    }
    None
}

/// Normalize a subject line into a stable canonical shape string.
///
/// Strips reply/forward prefixes and normalizes dynamic tokens:
/// - UUIDs (`8-4-4-4-12` hex) -> `<uuid>`
/// - Currency / dollar amounts (`$42.50`, `$1,299.00`, `€19.99`, `USD 500`, `42.50 EUR`) -> `<amount>`
/// - Dates (ISO `2026-12-17`, numeric `12/17/2026`, month-name `Jan 15, 2026`, `15 Dec 2026`,
///   `December 2026`, with optional leading weekday `Mon, Jan 15`) -> `<date>`
/// - Clock times (`3:45 PM`, `14:30`, `11:00 AM UTC`, `9am`) -> `<time>`
/// - Ticket IDs (`ENG-1234`, `JIRA-42`, `INC0045123`) -> `<ticket>`
/// - Order / invoice / tracking / reference numbers (`#1002`, `1002`, `ORD-99421`,
///   `INV-2026-0041`, `112-4567890-1234567`, `1Z999AA10123456784`) -> `#`
pub fn normalize_subject_shape(subject: &str) -> String {
    let (stripped, _, _) = strip_subject_prefixes(truncate_bytes(subject, MAX_SUBJECT_BYTES));
    normalize_stripped_subject(stripped)
}

/// Convenience alias matching the plan's `subject_shape(subject)` naming.
#[inline]
pub fn subject_shape(subject: &str) -> String {
    normalize_subject_shape(subject)
}

/// Deterministic 64-bit FNV-1a fingerprint (`"km-{hex:016x}"`) over `(sender, shape)`.
pub fn kind_fingerprint(sender: &str, shape: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in sender.trim().to_ascii_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^= u64::from(b'\x1f');
    h = h.wrapping_mul(0x0100_0000_01b3);
    for b in shape.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("km-{h:016x}")
}

#[derive(Clone, Copy)]
struct RawToken<'a> {
    lead: &'a str,
    core: &'a str,
    trail: &'a str,
}

fn split_token(raw: &str) -> RawToken<'_> {
    let mut start = 0usize;
    for (idx, ch) in raw.char_indices() {
        if matches!(ch, '(' | '[' | '{' | '"' | '\'' | '«' | '<') {
            start = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    let mut end = raw.len();
    for (idx, ch) in raw[start..].char_indices().rev() {
        if matches!(ch, ')' | ']' | '}' | '"' | '\'' | '»' | '>' | ',' | ';' | ':' | '!' | '?' | '.') {
            end = start + idx;
        } else {
            break;
        }
    }
    if start >= end {
        RawToken {
            lead: "",
            core: raw,
            trail: "",
        }
    } else {
        RawToken {
            lead: &raw[..start],
            core: &raw[start..end],
            trail: &raw[end..],
        }
    }
}

fn normalize_stripped_subject(stripped: &str) -> String {
    let tokens: Vec<RawToken<'_>> = stripped.split_whitespace().map(split_token).collect();
    if tokens.is_empty() {
        return String::new();
    }

    let mut out_parts: Vec<String> = Vec::with_capacity(tokens.len());
    let mut i = 0usize;

    while i < tokens.len() {
        // 1. Multi-token weekday + date: `Mon, Jan 15, 2026` / `Monday, 15 Jan 2026` / `Fri, 12/17/2026`
        if is_weekday(tokens[i].core)
            && i + 1 < tokens.len()
            && let Some((consumed_after, end_trail)) = match_date_at(&tokens, i + 1)
        {
            let mut s = String::new();
            s.push_str(tokens[i].lead);
            s.push_str("<date>");
            s.push_str(end_trail);
            out_parts.push(s);
            i += 1 + consumed_after;
            continue;
        }

        // 2. Single- or multi-token date: `2026-12-17`, `12/17/2026`, `Jan 15, 2026`, `15 Jan 2026`, `December 2026`
        if let Some((consumed, end_trail)) = match_date_at(&tokens, i) {
            let mut s = String::new();
            s.push_str(tokens[i].lead);
            s.push_str("<date>");
            s.push_str(end_trail);
            out_parts.push(s);
            i += consumed;
            continue;
        }

        // 3. Multi-token currency code + amount: `USD 1,250.00`, `EUR 42.50`
        if is_currency_code(tokens[i].core)
            && tokens[i].trail.is_empty()
            && i + 1 < tokens.len()
            && tokens[i + 1].lead.is_empty()
            && is_amount_number(tokens[i + 1].core)
        {
            let mut s = String::new();
            s.push_str(tokens[i].lead);
            s.push_str("<amount>");
            s.push_str(tokens[i + 1].trail);
            out_parts.push(s);
            i += 2;
            continue;
        }

        // 4. Multi-token amount + currency code: `42.50 USD`, `1,200 EUR`
        if is_amount_number(tokens[i].core)
            && tokens[i].trail.is_empty()
            && i + 1 < tokens.len()
            && tokens[i + 1].lead.is_empty()
            && is_currency_code(tokens[i + 1].core)
        {
            let mut s = String::new();
            s.push_str(tokens[i].lead);
            s.push_str("<amount>");
            s.push_str(tokens[i + 1].trail);
            out_parts.push(s);
            i += 2;
            continue;
        }

        // 5. Clock time (+ optional AM/PM + optional timezone): `3:45 PM`, `14:30 UTC`, `11am`
        if let Some((consumed, end_trail)) = match_time_at(&tokens, i) {
            let mut s = String::new();
            s.push_str(tokens[i].lead);
            s.push_str("<time>");
            s.push_str(end_trail);
            out_parts.push(s);
            i += consumed;
            continue;
        }

        // 6. Single-token normalization
        let tok = tokens[i];
        if is_uuid(tok.core) {
            // Strip `{...}` braces directly wrapping a UUID so `{uuid}` matches `uuid`.
            let lead = tok.lead.strip_suffix('{').unwrap_or(tok.lead);
            let trail = tok.trail.strip_prefix('}').unwrap_or(tok.trail);
            out_parts.push(format!("{lead}<uuid>{trail}"));
        } else if is_symbol_currency_amount(tok.core) {
            out_parts.push(format!("{}<amount>{}", tok.lead, tok.trail));
        } else if is_order_or_ref_id(tok.core) {
            out_parts.push(format!("{}#{}", tok.lead, tok.trail));
        } else if is_ticket_id(tok.core) {
            out_parts.push(format!("{}<ticket>{}", tok.lead, tok.trail));
        } else if is_opaque_tracking_or_hash(tok.core) {
            out_parts.push(format!("{}#{}", tok.lead, tok.trail));
        } else {
            let norm = collapse_digits_and_lowercase(tok.core);
            if !norm.is_empty() {
                out_parts.push(format!("{}{norm}{}", tok.lead, tok.trail));
            }
        }
        i += 1;
    }

    let joined = out_parts.join(" ");
    let mut final_str = truncate_bytes(&joined, MAX_SHAPE_BYTES).trim().to_owned();
    // Avoid truncating mid-placeholder like `"invoice for <amou"`.
    if let Some(open) = final_str.rfind('<')
        && !final_str[open..].contains('>')
    {
        final_str.truncate(open);
        final_str = final_str.trim_end().to_owned();
    }
    final_str
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (idx, &ch) in b.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn is_currency_code(s: &str) -> bool {
    matches!(
        s,
        "USD" | "EUR" | "GBP" | "CAD" | "AUD" | "JPY" | "CHF" | "CNY" | "INR" | "NZD" | "SEK"
            | "NOK" | "DKK" | "MXN" | "BRL" | "SGD" | "HKD" | "KRW"
    )
}

fn is_symbol_currency_amount(s: &str) -> bool {
    // Handles `$42`, `$42.50`, `$1,299.00`, `-$12.00`, `US$19.99`, `CA$42.00`, `A$10`, `€99,50`, `£12`, `¥5000`, `₹250`
    let s = s.strip_prefix('-').or_else(|| s.strip_prefix('+')).unwrap_or(s);
    let rest = if let Some(r) = s.strip_prefix('$') {
        r
    } else if let Some(r) = s.strip_prefix('€') {
        r
    } else if let Some(r) = s.strip_prefix('£') {
        r
    } else if let Some(r) = s.strip_prefix('¥') {
        r
    } else if let Some(r) = s.strip_prefix('₹') {
        r
    } else if let Some(pos) = s.find('$')
        && (1..=3).contains(&pos)
        && s[..pos].bytes().all(|b| b.is_ascii_uppercase())
    {
        &s[pos + 1..]
    } else {
        return false;
    };
    is_amount_number(rest)
}

fn is_amount_number(s: &str) -> bool {
    if s.is_empty() || s.len() > 20 {
        return false;
    }
    let bytes = s.as_bytes();
    if !bytes[0].is_ascii_digit() || !bytes[bytes.len() - 1].is_ascii_digit() {
        return false;
    }
    let mut digits = 0usize;
    let mut prev_sep = false;
    for &b in bytes {
        if b.is_ascii_digit() {
            digits += 1;
            prev_sep = false;
        } else if matches!(b, b',' | b'.') {
            if prev_sep {
                return false;
            }
            prev_sep = true;
        } else {
            return false;
        }
    }
    digits > 0
}

fn is_month_name(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "jan"
            | "january"
            | "feb"
            | "february"
            | "mar"
            | "march"
            | "apr"
            | "april"
            | "may"
            | "jun"
            | "june"
            | "jul"
            | "july"
            | "aug"
            | "august"
            | "sep"
            | "sept"
            | "september"
            | "oct"
            | "october"
            | "nov"
            | "november"
            | "dec"
            | "december"
    )
}

fn is_weekday(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "mon"
            | "monday"
            | "tue"
            | "tues"
            | "tuesday"
            | "wed"
            | "wednesday"
            | "thu"
            | "thur"
            | "thurs"
            | "thursday"
            | "fri"
            | "friday"
            | "sat"
            | "saturday"
            | "sun"
            | "sunday"
    )
}

fn is_day_of_month(s: &str) -> bool {
    let core = strip_ordinal_suffix(s);
    if !(1..=2).contains(&core.len()) || !core.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    core.parse::<u8>().is_ok_and(|d| (1..=31).contains(&d))
}

fn strip_ordinal_suffix(s: &str) -> &str {
    for suf in ["st", "nd", "rd", "th", "ST", "ND", "RD", "TH"] {
        if let Some(prefix) = s.strip_suffix(suf)
            && !prefix.is_empty()
        {
            return prefix;
        }
    }
    s
}

fn is_four_digit_year(s: &str) -> bool {
    s.len() == 4
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u16>().is_ok_and(|y| (1900..=2199).contains(&y))
}

fn is_iso_or_numeric_date(s: &str) -> bool {
    // ISO date or timestamp: `2026-12-17` or `2026-12-17T20:46:16Z`
    let date_part = s.split(['T', 't']).next().unwrap_or(s);
    let sep = if date_part.contains('-') {
        '-'
    } else if date_part.contains('/') {
        '/'
    } else if date_part.contains('.') {
        '.'
    } else {
        return false;
    };
    let parts: Vec<&str> = date_part.split(sep).collect();
    if parts.len() != 3 || !parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    // `YYYY-MM-DD`
    if is_four_digit_year(parts[0])
        && parts[1].parse::<u8>().is_ok_and(|m| (1..=12).contains(&m))
        && parts[2].parse::<u8>().is_ok_and(|d| (1..=31).contains(&d))
    {
        return true;
    }
    // `MM/DD/YYYY`, `DD/MM/YYYY`, `MM/DD/YY`
    let a = parts[0].parse::<u8>().ok();
    let b = parts[1].parse::<u8>().ok();
    let c_valid = is_four_digit_year(parts[2]) || (parts[2].len() == 2 && sep == '/');
    matches!((a, b, c_valid), (Some(1..=31), Some(1..=31), true))
        && (a.is_some_and(|v| v <= 12) || b.is_some_and(|v| v <= 12))
}

fn match_date_at<'a>(tokens: &[RawToken<'a>], i: usize) -> Option<(usize, &'a str)> {
    let cur = tokens[i];

    // Single-token ISO / numeric date (`2026-12-17`, `12/17/2026`, `2026-12-17T10:00:00Z`)
    if is_iso_or_numeric_date(cur.core) {
        return Some((1, cur.trail));
    }

    // `Month Day[, Year]` or `Month Year` (never matches bare month like "May I ask?")
    if is_month_name(cur.core) && (cur.trail.is_empty() || cur.trail == ".") && i + 1 < tokens.len() {
        let next = tokens[i + 1];
        if next.lead.is_empty() && is_day_of_month(next.core) {
            if i + 2 < tokens.len()
                && tokens[i + 2].lead.is_empty()
                && (next.trail.is_empty() || next.trail == ",")
                && is_four_digit_year(tokens[i + 2].core)
            {
                return Some((3, tokens[i + 2].trail));
            }
            return Some((2, next.trail));
        }
        if next.lead.is_empty() && is_four_digit_year(next.core) {
            return Some((2, next.trail));
        }
    }

    // `Day Month [Year]`: `15 Jan 2026`, `15th January, 2026`, `15 Dec`
    if is_day_of_month(cur.core) && cur.trail.is_empty() && i + 1 < tokens.len() {
        let next = tokens[i + 1];
        if next.lead.is_empty() && is_month_name(next.core) {
            if i + 2 < tokens.len()
                && tokens[i + 2].lead.is_empty()
                && (next.trail.is_empty() || next.trail == "," || next.trail == ".")
                && is_four_digit_year(tokens[i + 2].core)
            {
                return Some((3, tokens[i + 2].trail));
            }
            return Some((2, next.trail));
        }
    }

    None
}

fn is_clock_hm(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return false;
    }
    let h = parts[0].parse::<u8>().ok();
    let m = if parts[1].len() == 2 {
        parts[1].parse::<u8>().ok()
    } else {
        None
    };
    let sec_ok = if parts.len() == 3 {
        parts[2].len() == 2 && parts[2].parse::<u8>().is_ok_and(|sec| sec <= 59)
    } else {
        true
    };
    matches!((h, m, sec_ok), (Some(0..=23), Some(0..=59), true))
}

fn is_compact_meridiem_time(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let Some(body) = lower.strip_suffix("am").or_else(|| lower.strip_suffix("pm")) else {
        return false;
    };
    if body.is_empty() {
        return false;
    }
    if body.contains(':') {
        is_clock_hm(body)
    } else {
        body.parse::<u8>().is_ok_and(|h| (1..=12).contains(&h))
    }
}

fn is_meridiem(s: &str) -> bool {
    s.eq_ignore_ascii_case("am") || s.eq_ignore_ascii_case("pm")
}

fn is_timezone_abbrev(s: &str) -> bool {
    matches!(
        s,
        "UTC" | "GMT" | "EST" | "EDT" | "CST" | "CDT" | "MST" | "MDT" | "PST" | "PDT" | "CET"
            | "CEST" | "BST" | "IST" | "JST" | "AEST" | "AEDT" | "ET" | "PT" | "CT" | "MT"
    )
}

fn match_time_at<'a>(tokens: &[RawToken<'a>], i: usize) -> Option<(usize, &'a str)> {
    let cur = tokens[i];
    if is_compact_meridiem_time(cur.core) {
        if cur.trail.is_empty() && i + 1 < tokens.len() && tokens[i + 1].lead.is_empty() && is_timezone_abbrev(tokens[i + 1].core) {
            return Some((2, tokens[i + 1].trail));
        }
        return Some((1, cur.trail));
    }
    if is_clock_hm(cur.core) {
        let mut consumed = 1usize;
        let mut end_trail = cur.trail;
        if end_trail.is_empty()
            && i + consumed < tokens.len()
            && tokens[i + consumed].lead.is_empty()
            && is_meridiem(tokens[i + consumed].core)
        {
            end_trail = tokens[i + consumed].trail;
            consumed += 1;
        }
        if end_trail.is_empty()
            && i + consumed < tokens.len()
            && tokens[i + consumed].lead.is_empty()
            && is_timezone_abbrev(tokens[i + consumed].core)
        {
            end_trail = tokens[i + consumed].trail;
            consumed += 1;
        }
        return Some((consumed, end_trail));
    }
    None
}

const ORDER_ID_PREFIXES: &[&str] = &[
    "ORD", "ORDER", "INV", "INVOICE", "PO", "REF", "CONF", "TXN", "TRK", "TRACK", "SHP", "SHIP",
    "PAY", "RCPT", "BILL", "SUB", "ACCT", "ID",
];

fn is_order_or_ref_id(s: &str) -> bool {
    let core = s.strip_prefix('#').unwrap_or(s);
    if core.is_empty() {
        return false;
    }

    // Pure numeric or hyphen-grouped numeric order ID (`1002`, `#1002`, `112-4567890-1234567`)
    if core.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        && core.bytes().any(|b| b.is_ascii_digit())
        && !core.starts_with('-')
        && !core.ends_with('-')
        && !core.contains("--")
    {
        return true;
    }

    // Known order/invoice prefix + separator + alphanumeric containing digits (`ORD-99421`, `INV-2026-0041`)
    if let Some((prefix, rest)) = core.split_once(['-', '_', '#']) {
        let upper = prefix.to_ascii_uppercase();
        if ORDER_ID_PREFIXES.contains(&upper.as_str())
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && rest.bytes().any(|b| b.is_ascii_digit())
        {
            return true;
        }
    }

    false
}

const NON_TICKET_PREFIXES: &[&str] = &[
    "UTF", "ISO", "RFC", "SHA", "TLS", "SSL", "HTTP", "HTTPS", "AES", "RSA", "IP", "IPV", "Q",
];

const COMPACT_TICKET_PREFIXES: &[&str] = &[
    "INC", "CHG", "PRB", "REQ", "RITM", "SCTASK", "CASE", "TKT", "SR", "BUG",
];

fn is_ticket_id(s: &str) -> bool {
    let core = s.strip_prefix('#').unwrap_or(s);

    // Classic hyphenated issue/ticket key: `ENG-1234`, `PLAT-98`, `JIRA-42`, `CASE-00192`
    if let Some((prefix, rest)) = core.split_once('-')
        && (2..=10).contains(&prefix.len())
        && prefix.bytes().all(|b| b.is_ascii_uppercase())
        && !NON_TICKET_PREFIXES.contains(&prefix)
        && !ORDER_ID_PREFIXES.contains(&prefix)
        && (1..=8).contains(&rest.len())
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }

    // Compact ServiceNow / Zendesk style ticket key: `INC0045123`, `TKT99812`
    for &prefix in COMPACT_TICKET_PREFIXES {
        if let Some(rest) = core.strip_prefix(prefix)
            && rest.len() >= 4
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }

    false
}

fn is_opaque_tracking_or_hash(s: &str) -> bool {
    let core = s.strip_prefix('#').unwrap_or(s);
    if core.len() < 8 || core.len() > 64 {
        return false;
    }
    if !core.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let digits = core.bytes().filter(u8::is_ascii_digit).count();
    let letters = core.bytes().filter(u8::is_ascii_alphabetic).count();
    // Long mixed alphanumeric tracking numbers (`1Z999AA10123456784`) or hex hashes (`a9f4c2e18b`)
    digits >= 3 && letters >= 1
}

fn collapse_digits_and_lowercase(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_digits = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            if !in_digits {
                if !out.ends_with('#') {
                    out.push('#');
                }
                in_digits = true;
            }
        } else {
            in_digits = false;
            for lc in ch.to_lowercase() {
                if lc == '#' && out.ends_with('#') {
                    continue;
                }
                out.push(lc);
            }
        }
    }
    out
}

// -------------------------------------------------------------------------------------------------
// 2. Security & break-glass guards (ATK-12 / ATK-13)
// -------------------------------------------------------------------------------------------------

/// Critical exception signals that must never be silently cached/hidden by kind memory or mute
/// rules (protects against hiding failed payments, account-takeover alerts, disputes, or failed
/// deliveries).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakGlassCue {
    PaymentFailure,
    SecurityAlert,
    RefundOrDispute,
    DeliveryException,
}

impl BreakGlassCue {
    pub fn label(self) -> &'static str {
        match self {
            Self::PaymentFailure => "payment failure",
            Self::SecurityAlert => "security alert",
            Self::RefundOrDispute => "refund or dispute",
            Self::DeliveryException => "delivery exception",
        }
    }
}

const PAYMENT_FAILURE_CUES: &[&str] = &[
    "payment failed",
    "payment declined",
    "card declined",
    "billing failed",
    "charge failed",
    "unable to process payment",
    "insufficient funds",
    "past due",
    "overdue notice",
    "final notice",
    "account suspended",
    "service suspended",
];

const SECURITY_ALERT_CUES: &[&str] = &[
    "suspicious login",
    "suspicious sign-in",
    "suspicious activity",
    "unusual sign-in",
    "unusual login",
    "unrecognized device",
    "unauthorized access",
    "account compromised",
    "security alert",
    "fraud alert",
    "two-factor disabled",
    "2fa disabled",
    "password changed",
    "new sign-in from",
];

const REFUND_DISPUTE_CUES: &[&str] = &[
    "chargeback",
    "dispute opened",
    "unauthorized charge",
    "refund failed",
    "refund issued",
    "refund processed",
];

const DELIVERY_EXCEPTION_CUES: &[&str] = &[
    "delivery exception",
    "delivery failed",
    "unable to deliver",
    "returned to sender",
    "customs hold",
    "package lost",
    "package damaged",
    "action required to deliver",
];

/// Scan `(subject, preview_text)` in bounded linear time for critical break-glass cues.
pub fn detect_break_glass(subject: &str, preview_text: &str) -> Option<BreakGlassCue> {
    let sub_lower = truncate_bytes(subject, MAX_SUBJECT_BYTES).to_ascii_lowercase();
    let prev_lower = truncate_bytes(preview_text, MAX_BREAK_GLASS_SCAN_BYTES).to_ascii_lowercase();

    for hay in [sub_lower.as_str(), prev_lower.as_str()] {
        if hay.is_empty() {
            continue;
        }
        if any_phrase_bounded(hay, SECURITY_ALERT_CUES) {
            return Some(BreakGlassCue::SecurityAlert);
        }
        if any_phrase_bounded(hay, PAYMENT_FAILURE_CUES) {
            return Some(BreakGlassCue::PaymentFailure);
        }
        if any_phrase_bounded(hay, REFUND_DISPUTE_CUES) {
            return Some(BreakGlassCue::RefundOrDispute);
        }
        if any_phrase_bounded(hay, DELIVERY_EXCEPTION_CUES) {
            return Some(BreakGlassCue::DeliveryException);
        }
    }
    None
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_phrase_bounded(hay_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() || needle_lower.len() > hay_lower.len() {
        return false;
    }
    let hay = hay_lower.as_bytes();
    let mut offset = 0usize;
    while let Some(rel) = hay_lower[offset..].find(needle_lower) {
        let start = offset + rel;
        let end = start + needle_lower.len();
        let left_ok = start == 0 || !is_word_byte(hay[start - 1]);
        let right_ok = end == hay.len() || !is_word_byte(hay[end]);
        if left_ok && right_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn any_phrase_bounded(hay_lower: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| contains_phrase_bounded(hay_lower, p))
}

/// `ATK-12`: Verify that `from_addr` has authenticated domain alignment (`SPF`/`DKIM`/`DMARC`
/// registrable domain matches `From` registrable domain via PSL) and is not flagged as an impostor.
///
/// Required on **both read and write** of machine `kind_memory` and before applying positive or
/// auto-hide sender rules so spoofed mail can neither poison nor abuse cached decisions.
pub fn is_domain_authenticated(
    from_addr: &str,
    authenticated_domain: Option<&str>,
    impostor_flagged: bool,
) -> bool {
    if impostor_flagged {
        return false;
    }
    let Some(auth_dom) = authenticated_domain else {
        return false;
    };
    let Some((_, from_dom)) = normalize_sender(from_addr) else {
        return false;
    };
    let Some(from_reg) = inbox_domain::registrable(&from_dom) else {
        return false;
    };
    let Some(auth_reg) = inbox_domain::registrable(auth_dom.trim()) else {
        return false;
    };
    from_reg.eq_ignore_ascii_case(&auth_reg)
}

/// Multi-tenant ESPs, newsletter platforms, and shared relay domains that must never receive broad
/// `@domain` rules (`ATK-13`).
const MULTI_TENANT_ESP_DOMAINS: &[&str] = &[
    "sendgrid.net",
    "mailchimp.com",
    "mcsv.net",
    "mandrillapp.com",
    "amazonses.com",
    "mailgun.org",
    "mailgun.net",
    "postmarkapp.com",
    "sparkpostmail.com",
    "constantcontact.com",
    "hubspotemail.net",
    "klaviyomail.com",
    "substack.com",
    "beehiiv.com",
    "convertkit.com",
    "ghost.io",
    "intercom-mail.com",
    "zendesk.com",
    "freshdesk.com",
    "salesforce.com",
    "exacttarget.com",
    "mailjet.com",
    "brevo.com",
    "sendinblue.com",
    "resend.dev",
    "loops.so",
    "buttondown.email",
    "groups.google.com",
    "googlegroups.com",
    "mail.beehiiv.com",
    "mktomail.com",
];

/// Returns `true` if `domain` is a consumer freemail provider or a multi-tenant ESP/relay.
pub fn is_shared_or_esp_domain(domain: &str) -> bool {
    let trimmed = domain.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return true;
    }
    if is_freemail_domain(&trimmed) {
        return true;
    }
    if let Some(reg) = inbox_domain::registrable(&trimmed) {
        if is_freemail_domain(&reg) {
            return true;
        }
        if MULTI_TENANT_ESP_DOMAINS.contains(&reg.as_str()) {
            return true;
        }
    }
    MULTI_TENANT_ESP_DOMAINS.contains(&trimmed.as_str())
}

/// `ATK-13`: Returns `true` only if `domain` is a single-tenant registrable domain eligible for
/// domain-wide rules (rejects public suffixes, bare hosts, IPs, freemail, and multi-tenant ESPs).
pub fn is_safe_domain_rule_target(domain: &str) -> bool {
    let Some(reg) = inbox_domain::registrable(domain.trim()) else {
        return false;
    };
    !is_shared_or_esp_domain(&reg)
}

/// Safe scope for a sender/kind rule (`ATK-13`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    /// Scoped to one exact `(sender, shape)` template.
    ExactSenderAndShape { sender: String, shape: String },
    /// Scoped to all mail from one exact `sender` (`SenderRule::shape == ""`).
    ExactSender { sender: String },
    /// Scoped to a verified single-tenant registrable domain (never freemail / ESP).
    Domain { domain: String },
}

/// Compute the safest allowed [`RuleScope`] for a sender.
///
/// If `prefer_domain` is requested on a freemail provider, multi-tenant ESP, or public suffix,
/// automatically narrows to `ExactSender` (or `ExactSenderAndShape` if `shape` is provided).
pub fn safe_rule_scope(
    from_addr: &str,
    shape: Option<&str>,
    prefer_domain: bool,
) -> Option<RuleScope> {
    let (sender, domain) = normalize_sender(from_addr)?;
    if prefer_domain
        && is_safe_domain_rule_target(&domain)
        && let Some(reg) = inbox_domain::registrable(&domain)
    {
        return Some(RuleScope::Domain { domain: reg });
    }
    if let Some(sh) = shape
        && !sh.is_empty()
    {
        return Some(RuleScope::ExactSenderAndShape {
            sender,
            shape: sh.to_owned(),
        });
    }
    Some(RuleScope::ExactSender { sender })
}

// -------------------------------------------------------------------------------------------------
// 3. Kind-memory cache & zero-LLM shortcut
// -------------------------------------------------------------------------------------------------

/// Typed provenance matching `inbox_store::triage::SenderRule::source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleSource {
    User,
    AcceptedOffer,
    KindMemory,
}

impl RuleSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => RULE_SOURCE_USER,
            Self::AcceptedOffer => RULE_SOURCE_ACCEPTED_OFFER,
            Self::KindMemory => RULE_SOURCE_KIND_MEMORY,
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            RULE_SOURCE_USER | "you" => Self::User,
            RULE_SOURCE_ACCEPTED_OFFER => Self::AcceptedOffer,
            _ => Self::KindMemory,
        }
    }

    #[inline]
    pub fn is_user_origin(self) -> bool {
        matches!(self, Self::User | Self::AcceptedOffer)
    }

    #[inline]
    pub fn decided_by(self) -> DecidedBy {
        if self.is_user_origin() {
            DecidedBy::User
        } else {
            DecidedBy::KindMemory
        }
    }
}

/// Input metadata about a conversation evaluated against kind memory and sender rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KindMemoryContext {
    pub account: String,
    pub from_addr: String,
    pub subject: String,
    /// Optional snippet/body excerpt scanned for break-glass cues.
    pub preview_text: String,
    /// True when the sender is a human person; machine kind memory never applies to human mail.
    pub from_person: bool,
    /// Total messages currently in the conversation.
    pub message_count: usize,
    /// True if a human has replied inside an otherwise automated thread.
    pub has_human_reply: bool,
    /// Authenticated domain from SPF/DKIM/DMARC alignment (host or registrable domain).
    pub authenticated_domain: Option<String>,
    /// True when `impostor::check` flagged this sender.
    pub impostor_flagged: bool,
    /// True if custom user topics require LLM evaluation even when treatment is `Full`/`Hidden`.
    pub has_custom_topics: bool,
}

/// Reason why kind memory or a sender rule was intentionally bypassed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BypassReason {
    InvalidSender,
    HumanSender,
    HumanParticipatedThread,
    UnauthenticatedSender,
    BreakGlass(BreakGlassCue),
    GenericSubjectShape,
}

/// Materialized triage decision produced by a per-thread override, user sender rule, or kind memory.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedDecision {
    pub job: AplosJob,
    pub bucket: SidebarBucket,
    pub section: Option<HomeSection>,
    pub treatment: Treatment,
    pub decided_by: DecidedBy,
    pub source: RuleSource,
    /// `TriageState::Ready` for zero-LLM shortcuts and user locks; `TriageState::Seeded` while
    /// awaiting a pinned fast summary pass.
    pub state: TriageState,
    pub confidence: f32,
    pub sure: bool,
    /// Deterministic explanation string (never LLM-authored).
    pub why: String,
    /// The `SenderRule::shape` that satisfied this decision (`None` for per-thread overrides).
    pub matched_shape: Option<String>,
    pub prior_hits: u64,
}

impl CachedDecision {
    /// Convert this cached decision into a ready-to-commit [`TriageRecord`].
    pub fn to_triage_record(
        &self,
        account: &str,
        conversation: &str,
        decided_from_entry: Option<String>,
        prompt_version: u32,
    ) -> TriageRecord {
        let section = if self.bucket == SidebarBucket::Home {
            self.section.or_else(|| self.job.default_section())
        } else {
            None
        };
        TriageRecord {
            account: account.to_owned(),
            conversation: conversation.to_owned(),
            job: self.job,
            bucket: self.bucket,
            section,
            treatment: self.treatment,
            state: self.state,
            decided_by: self.decided_by,
            confidence: self.confidence,
            sure: self.sure,
            short_summary: None,
            due_date_ms: None,
            due_date_only: false,
            awaiting_reply: matches!(section, Some(HomeSection::WaitingOn)),
            waiting_overdue: false,
            quote: None,
            why: Some(self.why.clone()),
            prompt_injection_suspected: false,
            model: None,
            prompt_version,
            row_actions: Vec::new(),
            summary: None,
            reader_actions: Vec::new(),
            quick_replies: Vec::new(),
            decided_from_entry,
            seen_upto: None,
            old_words: false,
        }
    }
}

/// Resolution produced by consulting overrides, sender rules, and kind memory before invoking an LLM.
#[derive(Clone, Debug, PartialEq)]
pub enum KindMemoryResolution {
    /// **0 LLM calls, 0 tokens:** Commit immediately (`Treatment::Full` or `Treatment::Hidden`
    /// without custom topics, or an explicit per-conversation override).
    ZeroLlmShortcut(CachedDecision),
    /// **1 fast summary pass only:** Placement (`job`/`bucket`/`section`/`treatment`) is pinned
    /// (`Treatment::Line` or `Treatment::Brief`, or custom topics active); the fast model only
    /// produces `short_summary` + `facts` with no reclassification or deep escalation.
    PinnedFastSummary(CachedDecision),
    /// Only `treatment` is pinned by a user rule (e.g. `"Always show in full"` with no bucket yet);
    /// run classification for bucket/job while enforcing `treatment`.
    TreatmentPinned {
        treatment: Treatment,
        source: RuleSource,
        why: String,
        shape: Option<SubjectShape>,
    },
    /// Kind memory was intentionally skipped for safety (human mail, break-glass, unauthenticated).
    Bypassed {
        reason: BypassReason,
        shape: Option<SubjectShape>,
    },
    /// No matching rule exists yet — run normal triage pipeline.
    Miss {
        shape: Option<SubjectShape>,
    },
}

impl KindMemoryResolution {
    /// Returns `true` if this resolution needs zero LLM calls.
    #[inline]
    pub fn skips_llm(&self) -> bool {
        matches!(self, Self::ZeroLlmShortcut(_))
    }

    /// Returns the pinned [`CachedDecision`] when either a zero-LLM shortcut or fast-summary hit
    /// matched.
    pub fn cached_decision(&self) -> Option<&CachedDecision> {
        match self {
            Self::ZeroLlmShortcut(d) | Self::PinnedFastSummary(d) => Some(d),
            Self::TreatmentPinned { .. } | Self::Bypassed { .. } | Self::Miss { .. } => None,
        }
    }
}

/// Reason why a triage result was not persisted into machine `kind_memory`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteSkipReason {
    InvalidSender,
    HumanSender,
    HumanParticipatedThread,
    UnauthenticatedSender,
    UnsureDecision,
    PromptInjectionSuspected,
    BreakGlass(BreakGlassCue),
    GenericSubjectShape,
    UserRuleProtected,
}

/// Outcome of attempting to write a verified machine decision to `triage_sender_rules`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KindMemoryWriteOutcome {
    /// Stored a new machine `kind_memory` entry (`hits = 1`).
    Recorded(SenderRule),
    /// Existing machine `kind_memory` agreed on `(job, bucket, treatment)`; incremented `hits`.
    Refreshed(SenderRule),
    /// Existing machine `kind_memory` disagreed with the new sure decision; tombstoned the stale
    /// cache entry so an unstable subject shape cannot misclassify future mail.
    InvalidatedConflict { sender: String, shape: String },
    /// Refused to write for safety or policy reasons.
    Skipped(WriteSkipReason),
}

/// Consult `triage_overrides` first, then `triage_sender_rules` (user rules before machine kind
/// memory) for `(ctx.account, conversation)`.
pub fn resolve_for_thread(
    store: &Store,
    conversation: &str,
    ctx: &KindMemoryContext,
) -> Result<KindMemoryResolution, KindMemoryError> {
    if let Some(ov) = store.triage_override(&ctx.account, conversation)?
        && (ov.bucket.is_some() || ov.section.is_some() || ov.treatment.is_some())
    {
        return Ok(resolve_conversation_override(&ov, ctx));
    }
    lookup_kind_memory(store, ctx)
}

fn resolve_conversation_override(
    ov: &TriageOverride,
    ctx: &KindMemoryContext,
) -> KindMemoryResolution {
    let shape = SubjectShape::from_sender_and_subject(&ctx.from_addr, &ctx.subject);
    if ov.bucket.is_none() && ov.section.is_none()
        && let Some(treatment) = ov.treatment
    {
        return KindMemoryResolution::TreatmentPinned {
            treatment,
            source: RuleSource::User,
            why: format!("You set this thread to {}", treatment.slug()),
            shape,
        };
    }

    let bucket = ov.bucket.unwrap_or(SidebarBucket::Home);
    let section = if bucket == SidebarBucket::Home {
        ov.section.or(Some(HomeSection::NeedsYou))
    } else {
        None
    };
    let job = infer_job(None, bucket, section, ov.treatment);
    let treatment = ov.treatment.unwrap_or_else(|| job.default_treatment());
    let decision = CachedDecision {
        job,
        bucket,
        section,
        treatment,
        decided_by: DecidedBy::User,
        source: RuleSource::User,
        state: TriageState::Ready,
        confidence: USER_RULE_CONFIDENCE,
        sure: true,
        why: format!("You moved this conversation to {}", bucket.label()),
        matched_shape: None,
        prior_hits: 0,
    };

    if matches!(treatment, Treatment::Full | Treatment::Hidden) && !ctx.has_custom_topics {
        KindMemoryResolution::ZeroLlmShortcut(decision)
    } else {
        KindMemoryResolution::PinnedFastSummary(decision)
    }
}

/// Look up `triage_sender_rules` for `(ctx.account, ctx.from_addr, subject_shape)`.
///
/// Precedence & safety invariants:
/// 1. Explicit user rules (`source` in `{"user", "accepted_offer"}`) take precedence over machine
///    `kind_memory` even when the user rule is sender-wide (`shape == ""`) and `kind_memory` is
///    shape-specific.
/// 2. A user treatment-only rule (e.g. `"Always show in full"`, `bucket: None, treatment: Full`)
///    merges cleanly onto a valid machine `kind_memory` placement, turning a `Brief`/`Line` kind
///    into a 0-LLM `Full` shortcut.
/// 3. Enforces `ATK-12` authenticated domain alignment, human-mail bypass, human-reply bypass, and
///    break-glass protection.
pub fn lookup_kind_memory(
    store: &Store,
    ctx: &KindMemoryContext,
) -> Result<KindMemoryResolution, KindMemoryError> {
    let Some(shape) = SubjectShape::from_sender_and_subject(&ctx.from_addr, &ctx.subject) else {
        return Ok(KindMemoryResolution::Bypassed {
            reason: BypassReason::InvalidSender,
            shape: None,
        });
    };

    let query_shape = if shape.is_cacheable_shape() {
        shape.shape_key()
    } else {
        ""
    };

    let exact_or_wide = store.sender_rule(&ctx.account, &shape.sender, query_shape)?;
    let Some(primary_rule) = exact_or_wide else {
        return Ok(KindMemoryResolution::Miss { shape: Some(shape) });
    };

    // `Store::sender_rule` puts what the person said of where it goes first. One that says only how
    // it's shown comes after a shape-specific `kind_memory` rule: look for it too.
    let wide_user_rule = if !primary_rule.shape.is_empty()
        && !RuleSource::from_str_lossy(&primary_rule.source).is_user_origin()
    {
        store
            .sender_rule(&ctx.account, &shape.sender, "")?
            .filter(|r| RuleSource::from_str_lossy(&r.source).is_user_origin())
    } else {
        None
    };

    let authenticated =
        is_domain_authenticated(&ctx.from_addr, ctx.authenticated_domain.as_deref(), ctx.impostor_flagged);
    let break_glass = detect_break_glass(&ctx.subject, &ctx.preview_text);
    let human_replied = ctx.message_count > 1 && ctx.has_human_reply;

    // Case A: Both a sender-wide user rule AND a shape-specific machine kind_memory rule exist.
    if let Some(user_rule) = wide_user_rule {
        let user_has_placement = user_rule.bucket.is_some() || user_rule.job.is_some();
        if user_has_placement {
            // User's sender-wide placement supersedes machine kind_memory completely.
            return Ok(evaluate_single_rule(
                &user_rule,
                &shape,
                ctx,
                authenticated,
                break_glass,
                human_replied,
            ));
        }

        // User rule is treatment-only (e.g. `"Always show in full"`). Try merging with machine
        // kind_memory if machine kind_memory passes all safety checks!
        let km_allowed = !ctx.from_person
            && !human_replied
            && authenticated
            && break_glass.is_none()
            && shape.is_cacheable_shape();

        if km_allowed
            && let Some(merged_treatment) = user_rule.treatment
            && (primary_rule.bucket.is_some() || primary_rule.job.is_some())
        {
            let mut merged = primary_rule;
            merged.treatment = Some(merged_treatment);
            return Ok(finalize_cached_rule(
                &merged,
                RuleSource::from_str_lossy(&user_rule.source),
                &shape,
                ctx,
                format!(
                    "Learned rule ({}) + kind memory for {}",
                    merged_treatment.slug(),
                    shape.sender
                ),
            ));
        }

        // Otherwise honor the user's treatment pin while letting the pipeline classify placement.
        return Ok(evaluate_single_rule(
            &user_rule,
            &shape,
            ctx,
            authenticated,
            break_glass,
            human_replied,
        ));
    }

    // Case B: Single winning rule (either exact-shape user/kind_memory or sender-wide user).
    Ok(evaluate_single_rule(
        &primary_rule,
        &shape,
        ctx,
        authenticated,
        break_glass,
        human_replied,
    ))
}

fn evaluate_single_rule(
    rule: &SenderRule,
    shape: &SubjectShape,
    ctx: &KindMemoryContext,
    authenticated: bool,
    break_glass: Option<BreakGlassCue>,
    human_replied: bool,
) -> KindMemoryResolution {
    let source = RuleSource::from_str_lossy(&rule.source);

    if !source.is_user_origin() {
        // Strict machine kind-memory guards.
        if ctx.from_person {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::HumanSender,
                shape: Some(shape.clone()),
            };
        }
        if human_replied {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::HumanParticipatedThread,
                shape: Some(shape.clone()),
            };
        }
        if !authenticated {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::UnauthenticatedSender,
                shape: Some(shape.clone()),
            };
        }
        if let Some(cue) = break_glass {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::BreakGlass(cue),
                shape: Some(shape.clone()),
            };
        }
        if !shape.is_cacheable_shape() {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::GenericSubjectShape,
                shape: Some(shape.clone()),
            };
        }
    } else {
        // User-origin rule safety guards (`ATK-12` / `ATK-13` + break-glass).
        let hides_or_defiles = rule.treatment == Some(Treatment::Hidden)
            || rule.bucket.is_some_and(|b| b != SidebarBucket::Home);
        let elevates_or_hides =
            hides_or_defiles || rule.bucket == Some(SidebarBucket::Home);

        if hides_or_defiles
            && let Some(cue) = break_glass
        {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::BreakGlass(cue),
                shape: Some(shape.clone()),
            };
        }
        if rule.treatment == Some(Treatment::Hidden) && human_replied {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::HumanParticipatedThread,
                shape: Some(shape.clone()),
            };
        }
        if elevates_or_hides && !authenticated {
            return KindMemoryResolution::Bypassed {
                reason: BypassReason::UnauthenticatedSender,
                shape: Some(shape.clone()),
            };
        }
    }

    // Treatment-only rule (e.g. `"Always show in full"` with no bucket/job yet).
    if rule.bucket.is_none() && rule.job.is_none() {
        if let Some(treatment) = rule.treatment {
            return KindMemoryResolution::TreatmentPinned {
                treatment,
                source,
                why: format!("Always show {} as {}", shape.sender, treatment.slug()),
                shape: Some(shape.clone()),
            };
        }
        return KindMemoryResolution::Miss {
            shape: Some(shape.clone()),
        };
    }

    let why = if source.is_user_origin() {
        if rule.shape.is_empty() {
            format!("Learned rule for {}", shape.sender)
        } else {
            format!("Learned rule for {} ({})", shape.sender, rule.shape)
        }
    } else {
        format!("Kind memory for {} ({})", shape.sender, rule.shape)
    };

    finalize_cached_rule(rule, source, shape, ctx, why)
}

fn finalize_cached_rule(
    rule: &SenderRule,
    source: RuleSource,
    shape: &SubjectShape,
    ctx: &KindMemoryContext,
    why: String,
) -> KindMemoryResolution {
    let job = match rule.job {
        Some(j) => j,
        None => infer_job(
            None,
            rule.bucket.unwrap_or(SidebarBucket::Home),
            rule.section,
            rule.treatment,
        ),
    };
    let bucket = rule.bucket.unwrap_or_else(|| job.default_bucket());
    let section = if bucket == SidebarBucket::Home {
        rule.section.or_else(|| job.default_section())
    } else {
        None
    };
    let treatment = rule.treatment.unwrap_or_else(|| job.default_treatment());

    let zero_llm = matches!(treatment, Treatment::Full | Treatment::Hidden) && !ctx.has_custom_topics;
    let state = if zero_llm || source.is_user_origin() {
        TriageState::Ready
    } else {
        TriageState::Seeded
    };

    let decision = CachedDecision {
        job,
        bucket,
        section,
        treatment,
        decided_by: source.decided_by(),
        source,
        state,
        confidence: if source.is_user_origin() {
            USER_RULE_CONFIDENCE
        } else {
            KIND_MEMORY_CONFIDENCE
        },
        sure: true,
        why,
        matched_shape: Some(if rule.shape.is_empty() {
            String::new()
        } else {
            shape.shape.clone()
        }),
        prior_hits: rule.hits,
    };

    if zero_llm {
        KindMemoryResolution::ZeroLlmShortcut(decision)
    } else {
        KindMemoryResolution::PinnedFastSummary(decision)
    }
}

fn infer_job(
    explicit: Option<AplosJob>,
    bucket: SidebarBucket,
    section: Option<HomeSection>,
    treatment: Option<Treatment>,
) -> AplosJob {
    if let Some(job) = explicit {
        return job;
    }
    match bucket {
        SidebarBucket::ReceiptsRecords => AplosJob::Record,
        SidebarBucket::Newsletters => AplosJob::Read,
        SidebarBucket::EverythingElse => AplosJob::Other,
        SidebarBucket::Home => match section {
            Some(HomeSection::NeedsYou) => AplosJob::Ask,
            Some(HomeSection::NewPeople) => AplosJob::NewPerson,
            Some(HomeSection::Updates | HomeSection::WaitingOn) => AplosJob::Update,
            None => match treatment {
                Some(Treatment::Brief) => AplosJob::Ask,
                _ => AplosJob::Update,
            },
        },
    }
}

/// Increment the hit counter on an existing `SenderRule` in `triage_sender_rules`.
///
/// Returns `Ok(true)` if the rule existed and was updated.
pub fn record_kind_memory_hit(
    store: &mut Store,
    account: &str,
    sender: &str,
    shape: &str,
    now_ms: i64,
) -> Result<bool, KindMemoryError> {
    let Some(mut rule) = store.sender_rule_of(account, sender, shape)? else {
        return Ok(false);
    };
    if rule.shape != shape {
        return Ok(false);
    }
    rule.hits = rule.hits.saturating_add(1);
    rule.at_ms = now_ms;
    store.put_sender_rule(&rule)?;
    Ok(true)
}

/// Persist a verified machine triage decision into `triage_sender_rules` (`source = "kind_memory"`).
///
/// Enforces every safety invariant before writing:
/// - Non-person automated sender only (`!ctx.from_person`, no human reply in thread)
/// - `ATK-12` authenticated domain alignment (`!impostor_flagged`)
/// - High certainty (`record.sure`) and clean (`!record.prompt_injection_suspected`)
/// - No break-glass exception cues
/// - Cacheable non-empty `SubjectShape`
/// - Never overwrites an existing `"user"` or `"accepted_offer"` rule
/// - Invalidates (tombstones) an existing machine `kind_memory` rule if the new `sure` decision
///   contradicts it, preventing unstable templates from causing wrong zero-LLM placement
pub fn record_kind_memory(
    store: &mut Store,
    ctx: &KindMemoryContext,
    record: &TriageRecord,
    now_ms: i64,
) -> Result<KindMemoryWriteOutcome, KindMemoryError> {
    if ctx.from_person {
        return Ok(KindMemoryWriteOutcome::Skipped(WriteSkipReason::HumanSender));
    }
    if ctx.message_count > 1 && ctx.has_human_reply {
        return Ok(KindMemoryWriteOutcome::Skipped(
            WriteSkipReason::HumanParticipatedThread,
        ));
    }
    if !record.sure {
        return Ok(KindMemoryWriteOutcome::Skipped(
            WriteSkipReason::UnsureDecision,
        ));
    }
    if record.prompt_injection_suspected {
        return Ok(KindMemoryWriteOutcome::Skipped(
            WriteSkipReason::PromptInjectionSuspected,
        ));
    }
    let Some(shape) = SubjectShape::from_sender_and_subject(&ctx.from_addr, &ctx.subject) else {
        return Ok(KindMemoryWriteOutcome::Skipped(
            WriteSkipReason::InvalidSender,
        ));
    };
    if !is_domain_authenticated(
        &ctx.from_addr,
        ctx.authenticated_domain.as_deref(),
        ctx.impostor_flagged,
    ) {
        return Ok(KindMemoryWriteOutcome::Skipped(
            WriteSkipReason::UnauthenticatedSender,
        ));
    }
    if let Some(cue) = detect_break_glass(&ctx.subject, &ctx.preview_text) {
        return Ok(KindMemoryWriteOutcome::Skipped(
            WriteSkipReason::BreakGlass(cue),
        ));
    }
    if !shape.is_cacheable_shape() {
        return Ok(KindMemoryWriteOutcome::Skipped(
            WriteSkipReason::GenericSubjectShape,
        ));
    }

    if let Some(existing) = store.sender_rule_of(&ctx.account, &shape.sender, shape.shape_key())?
        && existing.shape == shape.shape
    {
        if RuleSource::from_str_lossy(&existing.source).is_user_origin() {
            return Ok(KindMemoryWriteOutcome::Skipped(
                WriteSkipReason::UserRuleProtected,
            ));
        }

        let agrees = existing.job == Some(record.job)
            && existing.bucket == Some(record.bucket)
            && existing.treatment == Some(record.treatment);

        if agrees {
            let mut refreshed = existing;
            refreshed.hits = refreshed.hits.saturating_add(1);
            refreshed.at_ms = now_ms;
            store.put_sender_rule(&refreshed)?;
            return Ok(KindMemoryWriteOutcome::Refreshed(refreshed));
        }

        // Unstable machine template — remove cached entry so future threads are freshly evaluated.
        let _ = store.delete_sender_rule(&ctx.account, &shape.sender, shape.shape_key(), now_ms)?;
        return Ok(KindMemoryWriteOutcome::InvalidatedConflict {
            sender: shape.sender,
            shape: shape.shape,
        });
    }

    let section = if record.bucket == SidebarBucket::Home {
        record.section
    } else {
        None
    };

    let rule = SenderRule {
        account: ctx.account.clone(),
        sender: shape.sender,
        shape: shape.shape,
        job: Some(record.job),
        bucket: Some(record.bucket),
        section,
        treatment: Some(record.treatment),
        source: RULE_SOURCE_KIND_MEMORY.to_owned(),
        hits: 1,
        at_ms: now_ms,
    };
    store.put_sender_rule(&rule)?;
    Ok(KindMemoryWriteOutcome::Recorded(rule))
}

// -------------------------------------------------------------------------------------------------
// 4. Daily token budget cap & graceful heuristic degradation
// -------------------------------------------------------------------------------------------------

/// Priority lane for AI token budgeting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetLane {
    /// User-triggered AI Chat, manual re-triage, or draft reply (protected by 25% reserve).
    Interactive,
    /// Fresh arrivals and visible viewport triage (up to 75% of daily cap).
    Background,
    /// Historical backfill (capped at 40% of daily cap so it cannot starve arrivals or chat).
    Backfill,
}

impl BudgetLane {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Background => "background",
            Self::Backfill => "backfill",
        }
    }
}

/// Pause reason strings aligned verbatim with `inbox_api::triage::TriageProgress::reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    Budget,
    Auth,
    Off,
    Offline,
}

impl PauseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::Auth => "auth",
            Self::Off => "off",
            Self::Offline => "offline",
        }
    }
}

/// Policy controlling daily token caps and lane reservations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyBudgetPolicy {
    pub daily_token_cap: u64,
    /// Percentage of `daily_token_cap` reserved exclusively for [`BudgetLane::Interactive`].
    pub interactive_reserve_percent: u8,
    /// Percentage ceiling of `daily_token_cap` for [`BudgetLane::Backfill`].
    pub backfill_cap_percent: u8,
    /// Percentage of `daily_token_cap` at which soft warnings trigger.
    pub soft_warning_percent: u8,
    /// When `true`, local providers (`AiProviderId::Ollama`) are metered but never blocked by cap.
    pub exempt_local_providers: bool,
    /// Mirrors `StoredAiConfig::auto_triage`.
    pub auto_triage_enabled: bool,
}

impl Default for DailyBudgetPolicy {
    fn default() -> Self {
        Self {
            daily_token_cap: DEFAULT_DAILY_TOKEN_CAP,
            interactive_reserve_percent: DEFAULT_INTERACTIVE_RESERVE_PERCENT,
            backfill_cap_percent: DEFAULT_BACKFILL_CAP_PERCENT,
            soft_warning_percent: DEFAULT_SOFT_WARNING_PERCENT,
            exempt_local_providers: true,
            auto_triage_enabled: true,
        }
    }
}

impl DailyBudgetPolicy {
    /// Construct a policy directly from Wave A's persisted [`StoredAiConfig`].
    pub fn from_stored_config(cfg: &StoredAiConfig) -> Self {
        Self {
            daily_token_cap: cfg.daily_token_cap,
            auto_triage_enabled: cfg.auto_triage,
            ..Self::default()
        }
    }

    /// Maximum tokens that `lane` may use within a single UTC day.
    pub fn lane_cap(&self, lane: BudgetLane) -> u64 {
        let cap = self.daily_token_cap;
        let bg_pct = u64::from(100u8.saturating_sub(self.interactive_reserve_percent.min(100)));
        let bg_cap = cap.saturating_mul(bg_pct) / 100;
        match lane {
            BudgetLane::Interactive => cap,
            BudgetLane::Background => bg_cap,
            BudgetLane::Backfill => {
                let bf_pct = u64::from(self.backfill_cap_percent.min(100));
                let bf_cap = cap.saturating_mul(bf_pct) / 100;
                bf_cap.min(bg_cap)
            }
        }
    }

    /// Whether `provider` bypasses paid cloud caps.
    #[inline]
    pub fn is_provider_exempt(&self, provider: AiProviderId) -> bool {
        self.exempt_local_providers && matches!(provider, AiProviderId::Ollama)
    }
}

/// Snapshot of daily token usage and remaining headroom for status reporting and UI meters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyTokenSnapshot {
    /// UTC day number (`inbox_store::triage::usage_day(now_ms)`).
    pub day: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reserved_tokens: u64,
    pub background_tokens: u64,
    pub backfill_tokens: u64,
    pub cost_microusd: u64,
    pub requests: u64,
    pub daily_cap: u64,
}

impl DailyTokenSnapshot {
    #[inline]
    pub fn total_committed(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    #[inline]
    pub fn total_used(&self) -> u64 {
        self.total_committed().saturating_add(self.reserved_tokens)
    }

    #[inline]
    pub fn remaining_total(&self) -> u64 {
        self.daily_cap.saturating_sub(self.total_used())
    }

    /// Remaining token headroom available to `lane` under `policy`.
    pub fn remaining_for_lane(&self, lane: BudgetLane, policy: &DailyBudgetPolicy) -> u64 {
        let total_left = policy.daily_token_cap.saturating_sub(self.total_used());
        match lane {
            BudgetLane::Interactive => total_left,
            BudgetLane::Background => policy
                .lane_cap(BudgetLane::Background)
                .saturating_sub(self.background_tokens)
                .min(total_left),
            BudgetLane::Backfill => {
                let bg_left = policy
                    .lane_cap(BudgetLane::Background)
                    .saturating_sub(self.background_tokens);
                let bf_left = policy
                    .lane_cap(BudgetLane::Backfill)
                    .saturating_sub(self.backfill_tokens);
                bf_left.min(bg_left).min(total_left)
            }
        }
    }

    #[inline]
    pub fn is_exhausted(&self, lane: BudgetLane, policy: &DailyBudgetPolicy) -> bool {
        self.remaining_for_lane(lane, policy) == 0
    }

    /// Build Wave A's [`TriageStatus`] snapshot directly from budget and queue counts.
    pub fn to_triage_status(
        &self,
        active: bool,
        pending_count: u64,
        completed_count: u64,
        auto_triage: bool,
    ) -> TriageStatus {
        let used = self.total_used();
        TriageStatus {
            active,
            pending_count,
            completed_count,
            paused: !auto_triage || used >= self.daily_cap,
            daily_tokens_used: used,
            daily_token_cap: self.daily_cap,
            total_count: pending_count.saturating_add(completed_count),
            triaged_count: completed_count,
            untriaged_count: pending_count,
            auto_catchup_enabled: auto_triage,
            reason: if !auto_triage {
                Some("off".into())
            } else if used >= self.daily_cap {
                Some("budget".into())
            } else {
                None
            },
            ..TriageStatus::default()
        }
    }

    /// Build Wave A's [`TriageProgress`] event directly from budget state.
    pub fn to_triage_progress(
        &self,
        active: bool,
        pending: u64,
        done: u64,
        triage_rev: u64,
        pause_reason: Option<PauseReason>,
    ) -> TriageProgress {
        TriageProgress {
            active: active && pause_reason.is_none(),
            pending,
            done,
            paused: pause_reason.is_some(),
            reason: pause_reason.map(|r| r.as_str().to_owned()),
            triage_rev,
            total_count: pending.saturating_add(done),
            triaged_count: done,
            untriaged_count: pending,
            ..TriageProgress::default()
        }
    }
}

/// Why a token reservation was denied (triggering graceful degradation to deterministic heuristics).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetDenial {
    pub lane: BudgetLane,
    pub pause_reason: PauseReason,
    pub requested_tokens: u64,
    pub remaining_lane_tokens: u64,
    pub daily_used_tokens: u64,
    pub daily_cap: u64,
}

/// Settled actual token spend returned by [`TokenReservation::settle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettledUsage {
    pub day: i64,
    pub provider: AiProviderId,
    pub lane: BudgetLane,
    pub reserved_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_microusd: u64,
    pub exempt: bool,
}

#[derive(Default)]
struct BudgetState {
    policy: DailyBudgetPolicy,
    day: i64,
    input_tokens: u64,
    output_tokens: u64,
    reserved_total: u64,
    bg_committed: u64,
    bg_reserved: u64,
    bf_committed: u64,
    bf_reserved: u64,
    cost_microusd: u64,
    requests: u64,
}

impl BudgetState {
    fn maybe_rollover(&mut self, now_ms: i64) {
        let day = usage_day(now_ms);
        if self.day != day {
            self.day = day;
            self.input_tokens = 0;
            self.output_tokens = 0;
            self.reserved_total = 0;
            self.bg_committed = 0;
            self.bg_reserved = 0;
            self.bf_committed = 0;
            self.bf_reserved = 0;
            self.cost_microusd = 0;
            self.requests = 0;
        }
    }

    fn snapshot(&self) -> DailyTokenSnapshot {
        DailyTokenSnapshot {
            day: self.day,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            reserved_tokens: self.reserved_total,
            background_tokens: self.bg_committed.saturating_add(self.bg_reserved),
            backfill_tokens: self.bf_committed.saturating_add(self.bf_reserved),
            cost_microusd: self.cost_microusd,
            requests: self.requests,
            daily_cap: self.policy.daily_token_cap,
        }
    }
}

/// Thread-safe daily token budget governor with RAII reservations and UTC midnight rollover.
#[derive(Clone)]
pub struct DailyTokenBudget {
    inner: Arc<Mutex<BudgetState>>,
}

/// RAII reservation guard returned by [`DailyTokenBudget::try_reserve`].
///
/// Automatically rolls back the in-flight token reservation on drop if neither [`settle`](Self::settle)
/// nor [`release`](Self::release) is called (for example on network error, timeout, or task cancel).
#[must_use = "TokenReservation must be settled on LLM response or explicitly released"]
pub struct TokenReservation {
    inner: Arc<Mutex<BudgetState>>,
    day: i64,
    provider: AiProviderId,
    lane: BudgetLane,
    estimated_tokens: u64,
    soft_warning: bool,
    exempt: bool,
    settled: bool,
}

impl TokenReservation {
    #[inline]
    pub fn lane(&self) -> BudgetLane {
        self.lane
    }

    #[inline]
    pub fn provider(&self) -> AiProviderId {
        self.provider
    }

    #[inline]
    pub fn estimated_tokens(&self) -> u64 {
        self.estimated_tokens
    }

    /// True if projected daily usage crossed `soft_warning_percent` (default 80%).
    #[inline]
    pub fn soft_warning(&self) -> bool {
        self.soft_warning
    }

    /// True if granted under local-provider cap exemption (e.g. `AiProviderId::Ollama`).
    #[inline]
    pub fn is_exempt(&self) -> bool {
        self.exempt
    }

    /// Settle the reservation with actual provider-reported `(input_tokens, output_tokens,
    /// cost_microusd)` as soon as the response arrives (before validation/commit).
    pub fn settle(
        mut self,
        input_tokens: u64,
        output_tokens: u64,
        cost_microusd: u64,
    ) -> SettledUsage {
        self.settled = true;
        let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if st.day == self.day {
            if !self.exempt {
                st.reserved_total = st.reserved_total.saturating_sub(self.estimated_tokens);
                if matches!(self.lane, BudgetLane::Background | BudgetLane::Backfill) {
                    st.bg_reserved = st.bg_reserved.saturating_sub(self.estimated_tokens);
                }
                if self.lane == BudgetLane::Backfill {
                    st.bf_reserved = st.bf_reserved.saturating_sub(self.estimated_tokens);
                }
            }
            let total_actual = input_tokens.saturating_add(output_tokens);
            st.input_tokens = st.input_tokens.saturating_add(input_tokens);
            st.output_tokens = st.output_tokens.saturating_add(output_tokens);
            st.cost_microusd = st.cost_microusd.saturating_add(cost_microusd);
            st.requests = st.requests.saturating_add(1);
            if !self.exempt {
                if matches!(self.lane, BudgetLane::Background | BudgetLane::Backfill) {
                    st.bg_committed = st.bg_committed.saturating_add(total_actual);
                }
                if self.lane == BudgetLane::Backfill {
                    st.bf_committed = st.bf_committed.saturating_add(total_actual);
                }
            }
        }
        SettledUsage {
            day: self.day,
            provider: self.provider,
            lane: self.lane,
            reserved_tokens: self.estimated_tokens,
            input_tokens,
            output_tokens,
            cost_microusd,
            exempt: self.exempt,
        }
    }

    /// Explicitly cancel an unused reservation and return its estimated tokens to the pool.
    pub fn release(mut self) {
        self.rollback_inflight();
        self.settled = true;
    }

    fn rollback_inflight(&self) {
        if self.settled || self.exempt {
            return;
        }
        let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if st.day != self.day {
            return;
        }
        st.reserved_total = st.reserved_total.saturating_sub(self.estimated_tokens);
        if matches!(self.lane, BudgetLane::Background | BudgetLane::Backfill) {
            st.bg_reserved = st.bg_reserved.saturating_sub(self.estimated_tokens);
        }
        if self.lane == BudgetLane::Backfill {
            st.bf_reserved = st.bf_reserved.saturating_sub(self.estimated_tokens);
        }
    }
}

impl Drop for TokenReservation {
    fn drop(&mut self) {
        self.rollback_inflight();
    }
}

impl DailyTokenBudget {
    /// Create a fresh budget governor for `now_ms`.
    pub fn new(policy: DailyBudgetPolicy, now_ms: i64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BudgetState {
                policy,
                day: usage_day(now_ms),
                ..BudgetState::default()
            })),
        }
    }

    /// Hydrate a [`DailyTokenBudget`] from Wave A's persisted `ai_provider_config` and
    /// `triage_usage` tables so restarts honor same-day spend immediately.
    pub fn hydrate_from_store(store: &Store, now_ms: i64) -> Result<Self, KindMemoryError> {
        let cfg = store.ai_config()?;
        let policy = DailyBudgetPolicy::from_stored_config(&cfg);
        let used_today = store.ai_tokens_today(now_ms)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(BudgetState {
                policy,
                day: usage_day(now_ms),
                input_tokens: used_today,
                bg_committed: used_today,
                ..BudgetState::default()
            })),
        })
    }

    /// Update the active policy (e.g. after `AiConfigSet` changes `daily_token_cap` or `auto_triage`).
    pub fn update_policy(&self, policy: DailyBudgetPolicy) {
        let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        st.policy = policy;
    }

    /// Read the active policy.
    pub fn policy(&self) -> DailyBudgetPolicy {
        let st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        st.policy.clone()
    }

    /// Current day snapshot (rolling over automatically if `now_ms` entered a new UTC day).
    pub fn snapshot(&self, now_ms: i64) -> DailyTokenSnapshot {
        let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        st.maybe_rollover(now_ms);
        st.snapshot()
    }

    /// Atomically check lane ceilings and reserve `estimated_tokens` before calling a model.
    ///
    /// Returns `Err(BudgetDenial)` when the lane's daily allowance is exhausted (or when
    /// `auto_triage_enabled == false` for background/backfill lanes).
    pub fn try_reserve(
        &self,
        now_ms: i64,
        provider: AiProviderId,
        lane: BudgetLane,
        estimated_tokens: u64,
    ) -> Result<TokenReservation, BudgetDenial> {
        let mut st = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        st.maybe_rollover(now_ms);
        let snap = st.snapshot();

        if !st.policy.auto_triage_enabled && lane != BudgetLane::Interactive {
            return Err(BudgetDenial {
                lane,
                pause_reason: PauseReason::Off,
                requested_tokens: estimated_tokens,
                remaining_lane_tokens: snap.remaining_for_lane(lane, &st.policy),
                daily_used_tokens: snap.total_used(),
                daily_cap: st.policy.daily_token_cap,
            });
        }

        let exempt = st.policy.is_provider_exempt(provider);
        if exempt {
            return Ok(TokenReservation {
                inner: Arc::clone(&self.inner),
                day: st.day,
                provider,
                lane,
                estimated_tokens,
                soft_warning: false,
                exempt: true,
                settled: false,
            });
        }

        let remaining_lane = snap.remaining_for_lane(lane, &st.policy);
        let projected_total = snap.total_used().saturating_add(estimated_tokens);

        if estimated_tokens > remaining_lane || projected_total > st.policy.daily_token_cap {
            return Err(BudgetDenial {
                lane,
                pause_reason: PauseReason::Budget,
                requested_tokens: estimated_tokens,
                remaining_lane_tokens: remaining_lane,
                daily_used_tokens: snap.total_used(),
                daily_cap: st.policy.daily_token_cap,
            });
        }

        let soft_threshold = st
            .policy
            .daily_token_cap
            .saturating_mul(u64::from(st.policy.soft_warning_percent.min(100)))
            / 100;
        let soft_warning = st.policy.daily_token_cap > 0 && projected_total >= soft_threshold;

        st.reserved_total = st.reserved_total.saturating_add(estimated_tokens);
        if matches!(lane, BudgetLane::Background | BudgetLane::Backfill) {
            st.bg_reserved = st.bg_reserved.saturating_add(estimated_tokens);
        }
        if lane == BudgetLane::Backfill {
            st.bf_reserved = st.bf_reserved.saturating_add(estimated_tokens);
        }

        Ok(TokenReservation {
            inner: Arc::clone(&self.inner),
            day: st.day,
            provider,
            lane,
            estimated_tokens,
            soft_warning,
            exempt: false,
            settled: false,
        })
    }
}

/// Receipt for a token reservation written directly into SQLite `triage_usage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreBudgetGrant {
    pub now_ms: i64,
    pub provider: AiProviderId,
    pub lane: BudgetLane,
    pub reserved_tokens: u64,
    pub exempt: bool,
}

/// Reserve tokens in SQLite `triage_usage` via Wave A's `Store::reserve_ai_tokens`, honoring
/// lane ceilings and local-provider exemptions.
pub fn reserve_in_store(
    store: &mut Store,
    now_ms: i64,
    provider: AiProviderId,
    lane: BudgetLane,
    estimated_tokens: u64,
    policy: &DailyBudgetPolicy,
) -> Result<Result<StoreBudgetGrant, BudgetDenial>, KindMemoryError> {
    if !policy.auto_triage_enabled && lane != BudgetLane::Interactive {
        let used = store.ai_tokens_today(now_ms)?;
        return Ok(Err(BudgetDenial {
            lane,
            pause_reason: PauseReason::Off,
            requested_tokens: estimated_tokens,
            remaining_lane_tokens: policy.lane_cap(lane).saturating_sub(used),
            daily_used_tokens: used,
            daily_cap: policy.daily_token_cap,
        }));
    }

    if policy.is_provider_exempt(provider) {
        return Ok(Ok(StoreBudgetGrant {
            now_ms,
            provider,
            lane,
            reserved_tokens: 0,
            exempt: true,
        }));
    }

    let lane_cap = policy.lane_cap(lane);
    if store.reserve_ai_tokens(now_ms, lane.as_str(), estimated_tokens, lane_cap)? {
        Ok(Ok(StoreBudgetGrant {
            now_ms,
            provider,
            lane,
            reserved_tokens: estimated_tokens,
            exempt: false,
        }))
    } else {
        let used = store.ai_tokens_today(now_ms)?;
        Ok(Err(BudgetDenial {
            lane,
            pause_reason: PauseReason::Budget,
            requested_tokens: estimated_tokens,
            remaining_lane_tokens: lane_cap.saturating_sub(used),
            daily_used_tokens: used,
            daily_cap: policy.daily_token_cap,
        }))
    }
}

/// Persist actual settled token usage to SQLite `triage_usage` (call immediately on provider
/// response, outside the result commit transaction so crashes never undercount spend).
pub fn settle_in_store(
    store: &mut Store,
    grant: StoreBudgetGrant,
    model: &str,
    tokens_in: u64,
    tokens_out: u64,
    cost_microusd: u64,
) -> Result<(), KindMemoryError> {
    store.settle_ai_tokens(
        grant.now_ms,
        grant.lane.as_str(),
        grant.provider.slug(),
        model,
        grant.reserved_tokens,
        tokens_in,
        tokens_out,
        cost_microusd,
    )?;
    Ok(())
}

/// Release a store-backed reservation when the LLM request failed before returning usage.
pub fn release_in_store(
    store: &mut Store,
    grant: StoreBudgetGrant,
    model: &str,
) -> Result<(), KindMemoryError> {
    if grant.reserved_tokens == 0 {
        return Ok(());
    }
    store.settle_ai_tokens(
        grant.now_ms,
        grant.lane.as_str(),
        grant.provider.slug(),
        model,
        grant.reserved_tokens,
        0,
        0,
        0,
    )?;
    Ok(())
}

// -------------------------------------------------------------------------------------------------
// Deterministic heuristic fallback (graceful degradation when daily budget cap is reached)
// -------------------------------------------------------------------------------------------------

/// Zero-network input signals for deterministic heuristic triage when the daily token cap is
/// reached (or when AI is offline / unconfigured / paused).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeuristicFallbackInput {
    pub account: String,
    pub conversation: String,
    pub from_addr: String,
    pub subject: String,
    pub preview_text: String,
    pub body_char_len: usize,
    pub from_person: bool,
    pub is_new_sender: bool,
    pub awaiting_reply: bool,
    pub has_list_unsubscribe: bool,
    pub is_bulk_or_automated: bool,
    pub decided_from_entry: Option<String>,
    pub prompt_version: u32,
    pub pause_reason: Option<PauseReason>,
}

const NEWSLETTER_CUES: &[&str] = &[
    "newsletter",
    "weekly digest",
    "daily digest",
    "weekly roundup",
    "issue #",
    "edition #",
    "substack",
    "read online",
    "view in browser",
];

const RECEIPT_RECORD_CUES: &[&str] = &[
    "receipt",
    "invoice",
    "order confirmation",
    "your order",
    "order shipped",
    "shipment",
    "tracking number",
    "out for delivery",
    "delivered:",
    "statement is ready",
    "monthly statement",
    "tax document",
    "booking confirmation",
    "itinerary",
    "payment confirmation",
    "verification code",
    "one-time passcode",
    "otp",
];

const PROMO_BULK_CUES: &[&str] = &[
    "% off",
    "flash sale",
    "limited time offer",
    "promo code",
    "coupon code",
    "special offer",
    "save up to",
    "free shipping today",
    "last chance to save",
    "unsubscribe",
];

const ASK_CUES: &[&str] = &[
    "can you",
    "could you",
    "would you",
    "please review",
    "please approve",
    "action required",
    "need your",
    "let me know",
    "rsvp",
    "waiting on your",
];

/// Deterministic, zero-LLM fallback triage used when the daily token cap is exhausted or AI is
/// paused/offline.
///
/// Always errs on the side of visibility: break-glass alerts go straight to `Home / Needs you /
/// Full`, and uncertain mail stays visible in `Home / Updates / Line` rather than being hidden.
pub fn heuristic_triage_fallback(input: &HeuristicFallbackInput) -> TriageRecord {
    let sub_lower = truncate_bytes(&input.subject, MAX_SUBJECT_BYTES).to_ascii_lowercase();
    let prev_lower =
        truncate_bytes(&input.preview_text, MAX_BREAK_GLASS_SCAN_BYTES).to_ascii_lowercase();
    let reason_note = match input.pause_reason {
        Some(PauseReason::Budget) => "daily AI token budget reached",
        Some(PauseReason::Offline) => "AI offline",
        Some(PauseReason::Auth) => "AI provider not authenticated",
        Some(PauseReason::Off) => "AI triage paused",
        None => "deterministic fallback",
    };

    // 1. Break-glass exceptions always surface immediately in Home / Needs you / Full.
    if let Some(cue) = detect_break_glass(&input.subject, &input.preview_text) {
        return build_heuristic_record(
            input,
            AplosJob::Ask,
            SidebarBucket::Home,
            Some(HomeSection::NeedsYou),
            Treatment::Full,
            0.85,
            format!("Break-glass {} ({reason_note})", cue.label()),
        );
    }

    // 2. Human mail: never hidden; short human messages (<300 chars) default to Full.
    if input.from_person {
        if input.is_new_sender {
            return build_heuristic_record(
                input,
                AplosJob::NewPerson,
                SidebarBucket::Home,
                Some(HomeSection::NewPeople),
                Treatment::Full,
                0.80,
                format!("First message from person ({reason_note})"),
            );
        }
        if input.awaiting_reply {
            return build_heuristic_record(
                input,
                AplosJob::Update,
                SidebarBucket::Home,
                Some(HomeSection::WaitingOn),
                Treatment::Line,
                0.78,
                format!("Waiting on reply ({reason_note})"),
            );
        }
        let is_ask = sub_lower.contains('?')
            || prev_lower.contains('?')
            || any_phrase_bounded(&sub_lower, ASK_CUES)
            || any_phrase_bounded(&prev_lower, ASK_CUES);
        let short_human = input.body_char_len > 0 && input.body_char_len < SHORT_HUMAN_FULL_CHARS;
        if is_ask {
            let treatment = if short_human {
                Treatment::Full
            } else {
                Treatment::Brief
            };
            return build_heuristic_record(
                input,
                AplosJob::Ask,
                SidebarBucket::Home,
                Some(HomeSection::NeedsYou),
                treatment,
                0.75,
                format!("Human question or request ({reason_note})"),
            );
        }
        let treatment = if short_human {
            Treatment::Full
        } else {
            Treatment::Line
        };
        return build_heuristic_record(
            input,
            AplosJob::Update,
            SidebarBucket::Home,
            Some(HomeSection::Updates),
            treatment,
            0.70,
            format!("Human update ({reason_note})"),
        );
    }

    // 3. Automated receipts, invoices, order/shipping updates, and codes -> Receipts & Records.
    if any_phrase_bounded(&sub_lower, RECEIPT_RECORD_CUES)
        || (input.is_bulk_or_automated && any_phrase_bounded(&prev_lower, RECEIPT_RECORD_CUES))
    {
        return build_heuristic_record(
            input,
            AplosJob::Record,
            SidebarBucket::ReceiptsRecords,
            None,
            Treatment::Hidden,
            0.80,
            format!("Automated receipt or record ({reason_note})"),
        );
    }

    // 4. Newsletters -> Newsletters / Full.
    if (input.has_list_unsubscribe && !any_phrase_bounded(&sub_lower, PROMO_BULK_CUES))
        && (any_phrase_bounded(&sub_lower, NEWSLETTER_CUES)
            || any_phrase_bounded(&prev_lower, NEWSLETTER_CUES))
    {
        return build_heuristic_record(
            input,
            AplosJob::Read,
            SidebarBucket::Newsletters,
            None,
            Treatment::Full,
            0.78,
            format!("Newsletter ({reason_note})"),
        );
    }

    // 5. Bulk promotional mail -> Everything Else / Hidden.
    if (input.has_list_unsubscribe || input.is_bulk_or_automated)
        && (any_phrase_bounded(&sub_lower, PROMO_BULK_CUES)
            || any_phrase_bounded(&prev_lower, PROMO_BULK_CUES))
    {
        return build_heuristic_record(
            input,
            AplosJob::Other,
            SidebarBucket::EverythingElse,
            None,
            Treatment::Hidden,
            0.76,
            format!("Automated promotional mail ({reason_note})"),
        );
    }

    // 6. Conservative default: keep uncertain mail visible in Home / Updates / Line.
    build_heuristic_record(
        input,
        AplosJob::Update,
        SidebarBucket::Home,
        Some(HomeSection::Updates),
        Treatment::Line,
        0.55,
        format!("Conservative visibility fallback ({reason_note})"),
    )
}

fn build_heuristic_record(
    input: &HeuristicFallbackInput,
    job: AplosJob,
    bucket: SidebarBucket,
    section: Option<HomeSection>,
    treatment: Treatment,
    confidence: f32,
    why: String,
) -> TriageRecord {
    TriageRecord {
        account: input.account.clone(),
        conversation: input.conversation.clone(),
        job,
        bucket,
        section: if bucket == SidebarBucket::Home {
            section
        } else {
            None
        },
        treatment,
        state: TriageState::Seeded,
        decided_by: DecidedBy::Heuristic,
        confidence,
        sure: false,
        short_summary: None,
        due_date_ms: None,
        due_date_only: false,
        awaiting_reply: input.awaiting_reply || matches!(section, Some(HomeSection::WaitingOn)),
        waiting_overdue: false,
        quote: None,
        why: Some(why),
        prompt_injection_suspected: false,
        model: None,
        prompt_version: input.prompt_version,
        row_actions: Vec::new(),
        summary: None,
        reader_actions: Vec::new(),
        quick_replies: Vec::new(),
        decided_from_entry: input.decided_from_entry.clone(),
        seen_upto: None,
        old_words: false,
    }
}

/// Which LLM pass a thread needs after consulting kind memory and budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmPassMode {
    /// Normal full classification + summary/actions.
    FullClassify,
    /// Placement is pinned by kind memory (`Treatment::Line` or `Brief`); run 1 fast summary pass
    /// only (no reclassification, no deep-model escalation).
    FastSummaryOnly,
}

/// Unified execution plan returned by [`plan_triage_with_budget`].
pub enum PipelinePlan {
    /// **0 LLM calls, 0 tokens:** Commit `record` directly (works even when budget is 0).
    ZeroLlmShortcut {
        decision: CachedDecision,
        record: TriageRecord,
    },
    /// Budget reserved; call the LLM in `mode` and settle `reservation` on response.
    RunLlm {
        mode: LlmPassMode,
        reservation: TokenReservation,
        pinned_decision: Option<CachedDecision>,
        pinned_treatment: Option<Treatment>,
    },
    /// Daily token cap reached (or auto-triage off); commit deterministic `record` immediately
    /// without calling any LLM.
    DegradedHeuristic {
        record: TriageRecord,
        denial: BudgetDenial,
    },
}

/// End-to-end decision planner combining kind memory, daily token budget, and heuristic fallback.
///
/// 1. Checks per-thread overrides and kind memory first so `ZeroLlmShortcut` (`Full`/`Hidden`)
///    succeeds with **0 tokens** even when the daily budget is exhausted.
/// 2. If a fast summary pass (`PinnedFastSummary`) or full classification (`Miss`/`Bypassed`/
///    `TreatmentPinned`) is needed, attempts to reserve tokens from `budget`.
/// 3. If the budget cap is reached, degrades gracefully: preserves pinned placement when
///    available, otherwise runs [`heuristic_triage_fallback`].
#[allow(clippy::too_many_arguments)]
pub fn plan_triage_with_budget(
    store: &Store,
    budget: &DailyTokenBudget,
    ctx: &KindMemoryContext,
    fallback_input: &HeuristicFallbackInput,
    provider: AiProviderId,
    lane: BudgetLane,
    estimated_full_tokens: u64,
    estimated_fast_summary_tokens: u64,
    now_ms: i64,
) -> Result<PipelinePlan, KindMemoryError> {
    let resolution = resolve_for_thread(store, &fallback_input.conversation, ctx)?;

    match resolution {
        KindMemoryResolution::ZeroLlmShortcut(decision) => {
            let record = decision.to_triage_record(
                &fallback_input.account,
                &fallback_input.conversation,
                fallback_input.decided_from_entry.clone(),
                fallback_input.prompt_version,
            );
            Ok(PipelinePlan::ZeroLlmShortcut { decision, record })
        }
        KindMemoryResolution::PinnedFastSummary(decision) => {
            match budget.try_reserve(now_ms, provider, lane, estimated_fast_summary_tokens) {
                Ok(reservation) => {
                    let treatment = decision.treatment;
                    Ok(PipelinePlan::RunLlm {
                        mode: LlmPassMode::FastSummaryOnly,
                        reservation,
                        pinned_decision: Some(decision),
                        pinned_treatment: Some(treatment),
                    })
                }
                Err(denial) => {
                    // Keep the learned/kind-memory placement even though summary generation was skipped.
                    let mut record = decision.to_triage_record(
                        &fallback_input.account,
                        &fallback_input.conversation,
                        fallback_input.decided_from_entry.clone(),
                        fallback_input.prompt_version,
                    );
                    record.state = TriageState::Seeded;
                    record.why = Some(format!(
                        "{} (summary deferred: {})",
                        decision.why,
                        denial.pause_reason.as_str()
                    ));
                    Ok(PipelinePlan::DegradedHeuristic { record, denial })
                }
            }
        }
        KindMemoryResolution::TreatmentPinned { treatment, .. } => {
            match budget.try_reserve(now_ms, provider, lane, estimated_full_tokens) {
                Ok(reservation) => Ok(PipelinePlan::RunLlm {
                    mode: LlmPassMode::FullClassify,
                    reservation,
                    pinned_decision: None,
                    pinned_treatment: Some(treatment),
                }),
                Err(denial) => {
                    let mut fb = fallback_input.clone();
                    fb.pause_reason = Some(denial.pause_reason);
                    let mut record = heuristic_triage_fallback(&fb);
                    record.treatment = treatment;
                    Ok(PipelinePlan::DegradedHeuristic { record, denial })
                }
            }
        }
        KindMemoryResolution::Bypassed { .. } | KindMemoryResolution::Miss { .. } => {
            match budget.try_reserve(now_ms, provider, lane, estimated_full_tokens) {
                Ok(reservation) => Ok(PipelinePlan::RunLlm {
                    mode: LlmPassMode::FullClassify,
                    reservation,
                    pinned_decision: None,
                    pinned_treatment: None,
                }),
                Err(denial) => {
                    let mut fb = fallback_input.clone();
                    fb.pause_reason = Some(denial.pause_reason);
                    let record = heuristic_triage_fallback(&fb);
                    Ok(PipelinePlan::DegradedHeuristic { record, denial })
                }
            }
        }
    }
}

// -------------------------------------------------------------------------------------------------
// 5. Sender learning, user overrides & "Always show in full"
// -------------------------------------------------------------------------------------------------

/// Typed learning signals persisted in `triage_learning.signal` (every slug is <= 64 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LearningSignal {
    /// User expanded/flipped `Summary -> Full` (`"see_full"`).
    SeeFull,
    /// User archived or cleared a thread unread without opening (`"cleared_unread"`).
    ClearedUnread,
    /// User moved a conversation from this sender into `bucket` (e.g. `Receipts & Records`).
    MoveBucket(SidebarBucket),
    /// User dismissed an AI suggested action for this sender (`"dismissed_action"`).
    DismissedAction,
}

impl LearningSignal {
    /// Stable SQLite key stored in `triage_learning.signal`.
    pub fn slug(self) -> String {
        match self {
            Self::SeeFull => "see_full".to_owned(),
            Self::ClearedUnread => "cleared_unread".to_owned(),
            Self::MoveBucket(bucket) => format!("move_bucket:{}", bucket.slug()),
            Self::DismissedAction => "dismissed_action".to_owned(),
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "see_full" => Some(Self::SeeFull),
            "cleared_unread" => Some(Self::ClearedUnread),
            "dismissed_action" => Some(Self::DismissedAction),
            _ => slug
                .strip_prefix("move_bucket:")
                .and_then(SidebarBucket::from_slug)
                .map(Self::MoveBucket),
        }
    }
}

/// Deterministic offer surfaced once a user repeats an override [`LEARNING_OFFER_AT`] (3) times
/// for the same sender.
///
/// Per `ATK-13`, both `action_label` and `prompt_text` are strictly deterministic Rust templates
/// (never LLM-generated text).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearningOffer {
    pub account: String,
    pub sender: String,
    /// Optional normalized subject shape when the caller wants to offer a shape-scoped rule.
    pub shape: Option<String>,
    pub signal: LearningSignal,
    pub count: u32,
    /// Action button label (e.g. `"Always show in full"`, `"Always move to Receipts & Records"`).
    pub action_label: String,
    /// Deterministic explanatory copy shown alongside the offer.
    pub prompt_text: String,
    pub proposed_bucket: Option<SidebarBucket>,
    pub proposed_section: Option<HomeSection>,
    pub proposed_treatment: Option<Treatment>,
}

impl LearningOffer {
    /// Construct a deterministic [`LearningOffer`] for `(account, sender, shape, signal, count)`.
    pub fn build(
        account: impl Into<String>,
        sender: impl Into<String>,
        shape: Option<String>,
        signal: LearningSignal,
        count: u32,
    ) -> Self {
        let account = account.into();
        let sender = sender.into().trim().to_ascii_lowercase();
        let (action_label, prompt_text, proposed_bucket, proposed_section, proposed_treatment) =
            match signal {
                LearningSignal::SeeFull => (
                    "Always show in full".to_owned(),
                    format!("You switched {sender} from Summary to Full {count} times."),
                    None,
                    None,
                    Some(Treatment::Full),
                ),
                LearningSignal::MoveBucket(bucket) => {
                    let treatment = match bucket {
                        SidebarBucket::ReceiptsRecords | SidebarBucket::EverythingElse => {
                            Some(Treatment::Hidden)
                        }
                        SidebarBucket::Newsletters => Some(Treatment::Full),
                        SidebarBucket::Home => None,
                    };
                    let section = (bucket == SidebarBucket::Home).then_some(HomeSection::NeedsYou);
                    (
                        format!("Always move to {}", bucket.label()),
                        format!(
                            "You moved {count} messages from {sender} to {}.",
                            bucket.label()
                        ),
                        Some(bucket),
                        section,
                        treatment,
                    )
                }
                LearningSignal::ClearedUnread => (
                    format!("Always move to {}", SidebarBucket::EverythingElse.label()),
                    format!("You cleared {count} unread messages from {sender}."),
                    Some(SidebarBucket::EverythingElse),
                    None,
                    Some(Treatment::Hidden),
                ),
                LearningSignal::DismissedAction => (
                    "Hide suggested actions from this sender".to_owned(),
                    format!("You dismissed suggested actions from {sender} {count} times."),
                    None,
                    None,
                    None,
                ),
            };

        Self {
            account,
            sender,
            shape,
            signal,
            count,
            action_label,
            prompt_text,
            proposed_bucket,
            proposed_section,
            proposed_treatment,
        }
    }
}

/// Result of recording a user's explicit triage override ([`TriageFeedback`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverrideOutcome {
    /// True if a sender-level rule was saved immediately (`feedback.remember_sender == true`).
    pub rule_saved: bool,
    /// Set once when repeated per-conversation overrides hit `LEARNING_OFFER_AT` (3).
    pub learning_offer: Option<LearningOffer>,
}

/// Apply a user's [`TriageFeedback`] override to SQLite and update sender learning.
///
/// - Always persists the per-conversation override via `Store::set_triage_override`.
/// - When `feedback.remember_sender == true`, clears any conflicting shape-specific machine
///   `kind_memory` rule for `(sender, subject)` so the user's sender-wide preference takes
///   immediate precedence.
/// - When `feedback.remember_sender == false`, records the implicit move (`MoveBucket`) or
///   treatment (`SeeFull`) signal in `triage_learning` and returns a [`LearningOffer`] once the
///   sender hits [`LEARNING_OFFER_AT`] (3).
pub fn record_user_override(
    store: &mut Store,
    feedback: &TriageFeedback,
    sender: Option<&str>,
    subject: Option<&str>,
    now_ms: i64,
) -> Result<OverrideOutcome, KindMemoryError> {
    store.set_triage_override(feedback, now_ms)?;

    let clearing =
        feedback.bucket.is_none() && feedback.section.is_none() && feedback.treatment.is_none();
    if clearing {
        return Ok(OverrideOutcome {
            rule_saved: false,
            learning_offer: None,
        });
    }

    let normalized_sender = sender.and_then(|s| normalize_sender(s).map(|(addr, _)| addr));
    let normalized_shape = normalized_sender.as_deref().zip(subject).and_then(|(s, subj)| {
        let sh = SubjectShape::from_sender_and_subject(s, subj)?;
        sh.is_cacheable_shape().then_some(sh.shape)
    });

    if feedback.remember_sender {
        // Tombstone any stale machine `kind_memory` row for this shape so it never shadows the
        // new sender-wide user rule.
        if let (Some(addr), Some(sh)) = (normalized_sender.as_deref(), normalized_shape.as_deref())
            && let Some(existing) = store.sender_rule_of(&feedback.thread_key.account, addr, sh)?
            && existing.shape == sh
            && !RuleSource::from_str_lossy(&existing.source).is_user_origin()
        {
            let _ = store.delete_sender_rule(&feedback.thread_key.account, addr, sh, now_ms)?;
        }
        return Ok(OverrideOutcome {
            rule_saved: true,
            learning_offer: None,
        });
    }

    // Track repeated manual overrides toward a 3x learning offer.
    let signal = if let Some(bucket) = feedback.bucket {
        Some(LearningSignal::MoveBucket(bucket))
    } else if feedback.treatment == Some(Treatment::Full) {
        Some(LearningSignal::SeeFull)
    } else {
        None
    };

    let Some(signal) = signal else {
        return Ok(OverrideOutcome {
            rule_saved: false,
            learning_offer: None,
        });
    };

    let offer = if let Some(addr) = normalized_sender.as_deref() {
        record_learning_signal(
            store,
            &feedback.thread_key.account,
            &feedback.thread_key.id,
            addr,
            subject,
            signal,
            now_ms,
        )?
    } else {
        let slug = signal.slug();
        let (count, should_offer) = store.record_triage_signal(
            &feedback.thread_key.account,
            &feedback.thread_key.id,
            &slug,
            now_ms,
        )?;
        if should_offer {
            Some(LearningOffer::build(
                &feedback.thread_key.account,
                sender.unwrap_or("this sender"),
                normalized_shape,
                signal,
                count,
            ))
        } else {
            None
        }
    };

    Ok(OverrideOutcome {
        rule_saved: false,
        learning_offer: offer,
    })
}

/// Record one passive learning signal (`SeeFull`, `ClearedUnread`, `MoveBucket`, `DismissedAction`)
/// in SQLite `triage_learning` and return a deterministic [`LearningOffer`] the first time the
/// sender reaches [`LEARNING_OFFER_AT`] (3).
///
/// Suppresses the offer if an equivalent `"user"` / `"accepted_offer"` rule already exists for the
/// sender.
pub fn record_learning_signal(
    store: &mut Store,
    account: &str,
    conversation: &str,
    sender: &str,
    subject: Option<&str>,
    signal: LearningSignal,
    now_ms: i64,
) -> Result<Option<LearningOffer>, KindMemoryError> {
    let (norm_sender, _) = normalize_sender(sender)
        .ok_or_else(|| KindMemoryError::InvalidSender(sender.to_owned()))?;
    let slug = signal.slug();
    if slug.is_empty() || slug.len() > 64 {
        return Err(KindMemoryError::InvalidSignal(slug));
    }

    let (count, should_offer) = store.record_triage_signal(account, conversation, &slug, now_ms)?;
    if !should_offer {
        return Ok(None);
    }

    let shape = subject.and_then(|subj| {
        let sh = SubjectShape::from_sender_and_subject(&norm_sender, subj)?;
        sh.is_cacheable_shape().then_some(sh.shape)
    });

    // Skip offering if the user already has a matching user/accepted_offer rule for this sender.
    let check_shape = shape.as_deref().unwrap_or("");
    if let Some(existing) = store.sender_rule(account, &norm_sender, check_shape)?
        && RuleSource::from_str_lossy(&existing.source).is_user_origin()
        && rule_already_satisfies(&existing, signal)
    {
        return Ok(None);
    }

    Ok(Some(LearningOffer::build(
        account,
        norm_sender,
        shape,
        signal,
        count,
    )))
}

fn rule_already_satisfies(rule: &SenderRule, signal: LearningSignal) -> bool {
    match signal {
        LearningSignal::SeeFull => rule.treatment == Some(Treatment::Full),
        LearningSignal::MoveBucket(b) => rule.bucket == Some(b),
        LearningSignal::ClearedUnread => rule.bucket == Some(SidebarBucket::EverythingElse),
        LearningSignal::DismissedAction => false,
    }
}

/// Accept a [`LearningOffer`] and persist a permanent `SenderRule` (`source = "accepted_offer"`).
///
/// Preserves complementary fields from any existing user rule on `(account, sender, target_shape)`
/// (for example, accepting `"Always show in full"` after `"Always move to Receipts & Records"`
/// keeps BOTH `bucket = ReceiptsRecords` and `treatment = Full`).
pub fn accept_learning_offer(
    store: &mut Store,
    offer: &LearningOffer,
    scope_to_shape: bool,
    now_ms: i64,
) -> Result<SenderRule, KindMemoryError> {
    let (norm_sender, _) = normalize_sender(&offer.sender)
        .ok_or_else(|| KindMemoryError::InvalidSender(offer.sender.clone()))?;
    let target_shape = if scope_to_shape {
        offer.shape.clone().unwrap_or_default()
    } else {
        String::new()
    };

    let existing_user = store
        .sender_rule_of(&offer.account, &norm_sender, &target_shape)?
        .filter(|r| {
            r.shape == target_shape && RuleSource::from_str_lossy(&r.source).is_user_origin()
        });

    let bucket = offer
        .proposed_bucket
        .or_else(|| existing_user.as_ref().and_then(|r| r.bucket));
    let section = if bucket == Some(SidebarBucket::Home) || bucket.is_none() {
        offer
            .proposed_section
            .or_else(|| existing_user.as_ref().and_then(|r| r.section))
    } else {
        None
    };
    let treatment = offer
        .proposed_treatment
        .or_else(|| existing_user.as_ref().and_then(|r| r.treatment));
    let job = bucket.map(|b| infer_job(None, b, section, treatment));

    let rule = SenderRule {
        account: offer.account.clone(),
        sender: norm_sender.clone(),
        shape: target_shape.clone(),
        job,
        bucket,
        section,
        treatment,
        source: RULE_SOURCE_ACCEPTED_OFFER.to_owned(),
        hits: existing_user.map_or(0, |r| r.hits),
        at_ms: now_ms,
    };
    store.put_sender_rule(&rule)?;

    // If this accepted offer changes bucket at sender scope, tombstone a conflicting shape-level
    // machine `kind_memory` entry so it doesn't linger.
    if target_shape.is_empty()
        && offer.proposed_bucket.is_some()
        && let Some(sh) = offer.shape.as_deref()
        && !sh.is_empty()
        && let Some(km) = store.sender_rule_of(&offer.account, &norm_sender, sh)?
        && km.shape == sh
        && !RuleSource::from_str_lossy(&km.source).is_user_origin()
    {
        let _ = store.delete_sender_rule(&offer.account, &norm_sender, sh, now_ms)?;
    }

    Ok(rule)
}

// -------------------------------------------------------------------------------------------------
// Pure in-memory sender learning tracker (for previews, tests, and off-actor evaluation)
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct LearningEntry {
    count: u32,
    offered: bool,
    last_ms: i64,
}

/// Pure in-memory counterpart to `triage_learning`, tracking per-`(account, sender, signal)`
/// counts and surfacing each deterministic [`LearningOffer`] once at [`LEARNING_OFFER_AT`] (3).
#[derive(Clone, Debug, Default)]
pub struct SenderLearningTracker {
    entries: HashMap<(String, String, LearningSignal), LearningEntry>,
    threshold: u32,
}

impl SenderLearningTracker {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            threshold: LEARNING_OFFER_AT,
        }
    }

    pub fn with_threshold(threshold: u32) -> Self {
        Self {
            entries: HashMap::new(),
            threshold: threshold.max(1),
        }
    }

    /// Record one user override/interaction signal. Returns `Some(LearningOffer)` once when the
    /// sender reaches the threshold (default `3`).
    pub fn record(
        &mut self,
        account: &str,
        from_addr: &str,
        subject: Option<&str>,
        signal: LearningSignal,
        now_ms: i64,
    ) -> Option<LearningOffer> {
        let (sender, _) = normalize_sender(from_addr)?;
        let key = (account.to_owned(), sender.clone(), signal);
        let entry = self.entries.entry(key).or_default();
        entry.count = entry.count.saturating_add(1);
        entry.last_ms = now_ms;

        if !entry.offered && entry.count >= self.threshold {
            entry.offered = true;
            let shape = subject.and_then(|subj| {
                let sh = SubjectShape::from_sender_and_subject(&sender, subj)?;
                sh.is_cacheable_shape().then_some(sh.shape)
            });
            Some(LearningOffer::build(
                account,
                sender,
                shape,
                signal,
                entry.count,
            ))
        } else {
            None
        }
    }

    /// Current count for `(account, from_addr, signal)`.
    pub fn count(&self, account: &str, from_addr: &str, signal: LearningSignal) -> u32 {
        let Some((sender, _)) = normalize_sender(from_addr) else {
            return 0;
        };
        self.entries
            .get(&(account.to_owned(), sender, signal))
            .map_or(0, |e| e.count)
    }
}

// -------------------------------------------------------------------------------------------------
// Unit & Store integration tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_api::Key;
    use inbox_source as s;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const DAY_MS: i64 = 86_400_000;
    const BASE_NOW_MS: i64 = 1_765_000_000_000;

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_store() -> (TempDir, Store) {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "aplos-kind-memory-test-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = Store::create(&dir, None, true).expect("create store");
        let disc = s::Discovery {
            account: "acct1".into(),
            name: "Personal".into(),
            source_kind: "synthetic".into(),
            identity: s::Actor {
                name: "Owner".into(),
                endpoint: Some("owner@example.test".into()),
            },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![
                s::Collection {
                    key: "acct1:inbox".into(),
                    name: "Inbox".into(),
                    role: s::Role::Inbox,
                },
                s::Collection {
                    key: "acct1:all".into(),
                    name: "All Mail".into(),
                    role: s::Role::All,
                },
            ],
            label_colors: vec![],
        };
        st.register(&disc).expect("register account");
        (TempDir(dir), st)
    }

    fn seed_conversation(st: &mut Store, conv: &str, entry: &str, from_addr: &str, subject: &str) {
        let page = s::ChangePage {
            changes: vec![
                s::Change::Conversation(s::Conversation {
                    key: conv.into(),
                    title: subject.into(),
                    last_ms: BASE_NOW_MS,
                    category: "primary".into(),
                    team: false,
                }),
                s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: entry.into(),
                    conversation: conv.into(),
                    author: s::Actor {
                        name: "Sender".into(),
                        endpoint: Some(from_addr.into()),
                    },
                    to: vec![],
                    cc: vec![],
                    date_ms: BASE_NOW_MS,
                    preview: "Sample body".into(),
                    unread: true,
                    starred: false,
                    collections: vec!["acct1:inbox".into(), "acct1:all".into()],
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }),
            ],
            end: s::PageEnd::Complete("1".into()),
        };
        st.ingest("acct1", "main", page).expect("ingest");
    }

    fn machine_ctx(from_addr: &str, subject: &str, auth_domain: Option<&str>) -> KindMemoryContext {
        KindMemoryContext {
            account: "acct1".into(),
            from_addr: from_addr.into(),
            subject: subject.into(),
            preview_text: String::new(),
            from_person: false,
            message_count: 1,
            has_human_reply: false,
            authenticated_domain: auth_domain.map(str::to_owned),
            impostor_flagged: false,
            has_custom_topics: false,
        }
    }

    fn sure_record(conv: &str, job: AplosJob, bucket: SidebarBucket, treatment: Treatment) -> TriageRecord {
        TriageRecord {
            account: "acct1".into(),
            conversation: conv.into(),
            job,
            bucket,
            section: if bucket == SidebarBucket::Home {
                job.default_section()
            } else {
                None
            },
            treatment,
            state: TriageState::Ready,
            decided_by: DecidedBy::Decisions,
            confidence: 0.96,
            sure: true,
            ..TriageRecord::default()
        }
    }

    // ----- 1. SubjectShape normalization tests -----

    #[test]
    fn subject_shape_strips_reply_and_forward_prefixes() {
        let (core, is_reply, is_fwd) =
            strip_subject_prefixes("Re: Fwd: RE[2]: AW: WG: Your order 1002 shipped");
        assert_eq!(core, "Your order 1002 shipped");
        assert!(is_reply);
        assert!(is_fwd);

        let a = normalize_subject_shape("Your order 1002 shipped");
        let b = normalize_subject_shape("Re: Fwd: Your order #99421 shipped");
        let c = normalize_subject_shape("Fw: Your order #112-4567890-1234567 shipped");
        let d = normalize_subject_shape("Your order ORD-88421 shipped");
        assert_eq!(a, "your order # shipped");
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(a, d);
    }

    #[test]
    fn subject_shape_normalizes_dates_amounts_uuids_and_tickets() {
        let s1 = normalize_subject_shape(
            "Re: Invoice #INV-2026-0041 for $1,299.50 due Jan 15, 2026 [ENG-1234] ref 550e8400-e29b-41d4-a716-446655440000",
        );
        let s2 = normalize_subject_shape(
            "Fwd: Invoice INV-2026-0099 for €42.00 due December 3rd, 2025 [PLAT-98] ref a1b2c3d4-e5f6-7890-abcd-ef1234567890",
        );
        let s3 = normalize_subject_shape(
            "Invoice #99210 for USD 89.99 due 2026-02-28 [OPS-7] ref {11111111-2222-3333-4444-555555555555}",
        );
        assert_eq!(
            s1,
            "invoice # for <amount> due <date> [<ticket>] ref <uuid>"
        );
        assert_eq!(s1, s2);
        assert_eq!(s1, s3);
    }

    #[test]
    fn subject_shape_normalizes_weekdays_times_and_tracking_numbers() {
        let m1 = normalize_subject_shape(
            "Reminder: Monday, Jan 15, 2026 at 3:45 PM UTC — package 1Z999AA10123456784",
        );
        let m2 = normalize_subject_shape(
            "Reminder: Tue, 3 Dec 2026 at 11am PST — package 9400111899223456789012",
        );
        assert_eq!(m1, "reminder: <date> at <time> — package #");
        assert_eq!(m1, m2);
    }

    #[test]
    fn subject_shape_preserves_normal_words_and_repo_tags() {
        // "May" and "March" without day/year must NOT turn into <date>.
        assert_eq!(
            normalize_subject_shape("May I ask a quick question?"),
            "may i ask a quick question?"
        );
        assert_eq!(
            normalize_subject_shape("March forward with the launch"),
            "march forward with the launch"
        );
        // GitHub [org/repo] tags remain distinct while PR numbers collapse.
        let pr1 = normalize_subject_shape("[anomalyco/crypt] PR #482 merged");
        let pr2 = normalize_subject_shape("[anomalyco/crypt] PR #901 merged");
        let pr3 = normalize_subject_shape("[otherorg/app] PR #482 merged");
        assert_eq!(pr1, "[anomalyco/crypt] pr # merged");
        assert_eq!(pr1, pr2);
        assert_ne!(pr1, pr3);
        // Non-ticket standards like UTF-8 must not become <ticket>.
        assert_eq!(
            normalize_subject_shape("Fix UTF-8 decoding in parser"),
            "fix utf-# decoding in parser"
        );
    }

    #[test]
    fn subject_shape_fingerprint_stability_and_cacheability_guards() {
        let a = SubjectShape::from_sender_and_subject(
            "  Orders@Shop.ACME.com ",
            "Your order #1002 ($42.50) shipped on 01/15/2026",
        )
        .expect("valid sender");
        let b = SubjectShape::from_sender_and_subject(
            "orders@shop.acme.com",
            "Re: Your order #9981 ($1,200.00) shipped on 2026-12-17",
        )
        .expect("valid sender");
        assert_eq!(a.sender, "orders@shop.acme.com");
        assert_eq!(a.registrable_domain.as_deref(), Some("acme.com"));
        assert_eq!(a.shape, b.shape);
        assert_eq!(a.fingerprint, b.fingerprint);
        assert!(a.fingerprint.starts_with("km-"));
        assert!(a.is_cacheable_shape());

        // Generic / empty / pure-placeholder subjects are NOT cacheable as machine kind memory.
        let empty = SubjectShape::from_sender_and_subject("a@acme.com", "Re: ").unwrap();
        assert!(!empty.is_cacheable_shape());
        let num_only = SubjectShape::from_sender_and_subject("a@acme.com", "#12345").unwrap();
        assert!(!num_only.is_cacheable_shape());
        let uuid_only = SubjectShape::from_sender_and_subject(
            "a@acme.com",
            "550e8400-e29b-41d4-a716-446655440000",
        )
        .unwrap();
        assert!(!uuid_only.is_cacheable_shape());

        // UTF-8 / CJK / emoji long subject truncates safely without panic.
        let huge = format!("請求書 {} ", "🎉".repeat(300));
        let shaped = SubjectShape::from_sender_and_subject("billing@example.jp", &huge).unwrap();
        assert!(shaped.shape.len() <= MAX_SHAPE_BYTES);
    }

    // ----- 2. Security & break-glass tests (ATK-12 / ATK-13) -----

    #[test]
    fn atk12_domain_authentication_and_atk13_safe_scope() {
        // Subdomain alignment passes via PSL registrable domain.
        assert!(is_domain_authenticated(
            "orders@mail.amazon.com",
            Some("bounce.amazon.com"),
            false
        ));
        // Mismatched domain fails.
        assert!(!is_domain_authenticated(
            "orders@amazon.com",
            Some("evil-phish.example"),
            false
        ));
        // Missing authentication fails.
        assert!(!is_domain_authenticated("orders@amazon.com", None, false));
        // Impostor flag fails even if domain aligns.
        assert!(!is_domain_authenticated(
            "orders@amazon.com",
            Some("amazon.com"),
            true
        ));

        // ATK-13: Never allow broad @domain rules on freemail, ESPs, or public suffixes.
        assert!(!is_safe_domain_rule_target("gmail.com"));
        assert!(!is_safe_domain_rule_target("icloud.com"));
        assert!(!is_safe_domain_rule_target("sendgrid.net"));
        assert!(!is_safe_domain_rule_target("em123.mailchimp.com"));
        assert!(!is_safe_domain_rule_target("substack.com"));
        assert!(!is_safe_domain_rule_target("co.uk"));
        assert!(is_safe_domain_rule_target("billing.stripe.com"));

        assert_eq!(
            safe_rule_scope("alice@gmail.com", None, true),
            Some(RuleScope::ExactSender {
                sender: "alice@gmail.com".into()
            })
        );
        assert_eq!(
            safe_rule_scope("billing@mail.stripe.com", None, true),
            Some(RuleScope::Domain {
                domain: "stripe.com".into()
            })
        );
    }

    #[test]
    fn break_glass_detects_critical_exceptions() {
        assert_eq!(
            detect_break_glass("Action required: Your payment failed for invoice #123", ""),
            Some(BreakGlassCue::PaymentFailure)
        );
        assert_eq!(
            detect_break_glass("Security alert: New sign-in from unrecognized device", ""),
            Some(BreakGlassCue::SecurityAlert)
        );
        assert_eq!(
            detect_break_glass("Order #442", "A chargeback was filed on your account"),
            Some(BreakGlassCue::RefundOrDispute)
        );
        assert_eq!(
            detect_break_glass("Delivery exception for package #991", ""),
            Some(BreakGlassCue::DeliveryException)
        );
        assert_eq!(
            detect_break_glass("Your order #1002 shipped", "Arriving Tuesday"),
            None
        );
    }

    // ----- 3. Kind-memory cache, zero-LLM shortcut & pinned 1-pass tests -----

    #[test]
    fn kind_memory_zero_llm_shortcut_for_hidden_and_full_and_pinned_for_brief_and_line() {
        let (_dir, mut store) = temp_store();

        // Record a Hidden receipt kind -> future recurring orders hit ZeroLlmShortcut (0 LLM calls).
        let ctx1 = machine_ctx(
            "orders@acme.com",
            "Your order #1002 ($42.50) shipped on Jan 15, 2026",
            Some("mail.acme.com"),
        );
        let rec1 = sure_record("c1", AplosJob::Record, SidebarBucket::ReceiptsRecords, Treatment::Hidden);
        let write1 = record_kind_memory(&mut store, &ctx1, &rec1, BASE_NOW_MS).expect("write");
        assert!(matches!(write1, KindMemoryWriteOutcome::Recorded(_)));

        let ctx2 = machine_ctx(
            "orders@acme.com",
            "Your order #9981 ($1,299.00) shipped on Dec 3, 2026",
            Some("acme.com"),
        );
        let res2 = lookup_kind_memory(&store, &ctx2).expect("lookup");
        match res2 {
            KindMemoryResolution::ZeroLlmShortcut(dec) => {
                assert_eq!(dec.bucket, SidebarBucket::ReceiptsRecords);
                assert_eq!(dec.treatment, Treatment::Hidden);
                assert_eq!(dec.decided_by, DecidedBy::KindMemory);
                assert_eq!(dec.state, TriageState::Ready);
            }
            other => panic!("expected ZeroLlmShortcut, got {other:?}"),
        }

        // Record a Brief update kind -> future threads hit PinnedFastSummary (1 fast summary pass).
        let ctx_brief = machine_ctx(
            "alerts@linear.app",
            "[ENG-1234] Assigned to you",
            Some("linear.app"),
        );
        let rec_brief = sure_record("c2", AplosJob::Ask, SidebarBucket::Home, Treatment::Brief);
        record_kind_memory(&mut store, &ctx_brief, &rec_brief, BASE_NOW_MS).expect("write");

        let ctx_brief2 = machine_ctx(
            "alerts@linear.app",
            "[PLAT-999] Assigned to you",
            Some("linear.app"),
        );
        let res_brief = lookup_kind_memory(&store, &ctx_brief2).expect("lookup");
        match res_brief {
            KindMemoryResolution::PinnedFastSummary(dec) => {
                assert_eq!(dec.job, AplosJob::Ask);
                assert_eq!(dec.bucket, SidebarBucket::Home);
                assert_eq!(dec.section, Some(HomeSection::NeedsYou));
                assert_eq!(dec.treatment, Treatment::Brief);
                assert_eq!(dec.decided_by, DecidedBy::KindMemory);
                assert_eq!(dec.state, TriageState::Seeded);
            }
            other => panic!("expected PinnedFastSummary, got {other:?}"),
        }
    }

    #[test]
    fn kind_memory_enforces_security_human_break_glass_and_conflict_invalidation() {
        let (_dir, mut store) = temp_store();

        // Unauthenticated write is refused (ATK-12).
        let unauth_ctx = machine_ctx("orders@acme.com", "Order #1002 shipped", None);
        let rec = sure_record("c1", AplosJob::Record, SidebarBucket::ReceiptsRecords, Treatment::Hidden);
        assert_eq!(
            record_kind_memory(&mut store, &unauth_ctx, &rec, BASE_NOW_MS).expect("write"),
            KindMemoryWriteOutcome::Skipped(WriteSkipReason::UnauthenticatedSender)
        );

        // Prompt-injection or unsure writes are refused.
        let auth_ctx = machine_ctx("orders@acme.com", "Order #1002 shipped", Some("acme.com"));
        let mut injected = rec.clone();
        injected.prompt_injection_suspected = true;
        assert_eq!(
            record_kind_memory(&mut store, &auth_ctx, &injected, BASE_NOW_MS).expect("write"),
            KindMemoryWriteOutcome::Skipped(WriteSkipReason::PromptInjectionSuspected)
        );

        // Legitimate authenticated write succeeds.
        assert!(matches!(
            record_kind_memory(&mut store, &auth_ctx, &rec, BASE_NOW_MS).expect("write"),
            KindMemoryWriteOutcome::Recorded(_)
        ));

        // Spoofed unauthenticated read is bypassed (ATK-12).
        assert!(matches!(
            lookup_kind_memory(&store, &unauth_ctx).expect("lookup"),
            KindMemoryResolution::Bypassed {
                reason: BypassReason::UnauthenticatedSender,
                ..
            }
        ));

        // Human sender or human reply in thread bypasses kind memory.
        let mut human_ctx = auth_ctx.clone();
        human_ctx.from_person = true;
        assert!(matches!(
            lookup_kind_memory(&store, &human_ctx).expect("lookup"),
            KindMemoryResolution::Bypassed {
                reason: BypassReason::HumanSender,
                ..
            }
        ));
        let mut replied_ctx = auth_ctx.clone();
        replied_ctx.message_count = 2;
        replied_ctx.has_human_reply = true;
        assert!(matches!(
            lookup_kind_memory(&store, &replied_ctx).expect("lookup"),
            KindMemoryResolution::Bypassed {
                reason: BypassReason::HumanParticipatedThread,
                ..
            }
        ));

        // Break-glass cue bypasses Hidden kind memory.
        let mut bg_ctx = auth_ctx.clone();
        bg_ctx.preview_text = "Alert: delivery exception — package damaged".into();
        assert!(matches!(
            lookup_kind_memory(&store, &bg_ctx).expect("lookup"),
            KindMemoryResolution::Bypassed {
                reason: BypassReason::BreakGlass(BreakGlassCue::DeliveryException),
                ..
            }
        ));

        // Conflicting new sure decision invalidates unstable machine cache entry.
        let conflict = sure_record("c9", AplosJob::Ask, SidebarBucket::Home, Treatment::Brief);
        assert!(matches!(
            record_kind_memory(&mut store, &auth_ctx, &conflict, BASE_NOW_MS + 1000).expect("write"),
            KindMemoryWriteOutcome::InvalidatedConflict { .. }
        ));
        assert!(matches!(
            lookup_kind_memory(&store, &auth_ctx).expect("lookup"),
            KindMemoryResolution::Miss { .. }
        ));
    }

    #[test]
    fn user_sender_wide_rule_beats_or_merges_with_machine_kind_memory() {
        let (_dir, mut store) = temp_store();
        let ctx = machine_ctx("digest@acme.com", "Weekly metrics #42", Some("acme.com"));
        let km_rec = sure_record("c1", AplosJob::Update, SidebarBucket::Home, Treatment::Brief);
        record_kind_memory(&mut store, &ctx, &km_rec, BASE_NOW_MS).expect("record km");

        // User accepts a sender-wide "Always show in full" offer (treatment-only, shape = "").
        let offer = LearningOffer::build("acct1", "digest@acme.com", None, LearningSignal::SeeFull, 3);
        accept_learning_offer(&mut store, &offer, false, BASE_NOW_MS + 10).expect("accept");

        // Lookup merges machine kind_memory placement (Home/Updates) + user treatment (Full) ->
        // ZeroLlmShortcut with 0 LLM calls!
        match lookup_kind_memory(&store, &ctx).expect("lookup") {
            KindMemoryResolution::ZeroLlmShortcut(dec) => {
                assert_eq!(dec.bucket, SidebarBucket::Home);
                assert_eq!(dec.treatment, Treatment::Full);
                assert_eq!(dec.decided_by, DecidedBy::User);
            }
            other => panic!("expected merged ZeroLlmShortcut, got {other:?}"),
        }

        // User now sets sender-wide placement to Newsletters -> overrides machine kind_memory bucket.
        let move_offer = LearningOffer::build(
            "acct1",
            "digest@acme.com",
            None,
            LearningSignal::MoveBucket(SidebarBucket::Newsletters),
            3,
        );
        accept_learning_offer(&mut store, &move_offer, false, BASE_NOW_MS + 20).expect("accept");
        match lookup_kind_memory(&store, &ctx).expect("lookup") {
            KindMemoryResolution::ZeroLlmShortcut(dec) => {
                assert_eq!(dec.bucket, SidebarBucket::Newsletters);
                assert_eq!(dec.treatment, Treatment::Full);
                assert_eq!(dec.decided_by, DecidedBy::User);
            }
            other => panic!("expected Newsletters ZeroLlmShortcut, got {other:?}"),
        }
    }

    // ----- 4. Daily token budget & graceful degradation tests -----

    #[test]
    fn budget_enforces_lane_caps_raii_rollback_rollover_and_local_exemption() {
        let policy = DailyBudgetPolicy {
            daily_token_cap: 10_000,
            interactive_reserve_percent: 25, // bg max = 7_500
            backfill_cap_percent: 40,        // bf max = 4_000
            soft_warning_percent: 80,
            exempt_local_providers: true,
            auto_triage_enabled: true,
        };
        let budget = DailyTokenBudget::new(policy.clone(), BASE_NOW_MS);

        // Backfill capped at 4_000.
        let r_bf = budget
            .try_reserve(BASE_NOW_MS, AiProviderId::Gemini, BudgetLane::Backfill, 3_500)
            .expect("bf ok");
        assert!(
            budget
                .try_reserve(BASE_NOW_MS, AiProviderId::Gemini, BudgetLane::Backfill, 1_000)
                .is_err()
        );
        let settled = r_bf.settle(2_000, 1_000, 420);
        assert_eq!(settled.input_tokens + settled.output_tokens, 3_000);

        // RAII drop rolls back unsettled reservation cleanly.
        {
            let _dropped = budget
                .try_reserve(BASE_NOW_MS, AiProviderId::Gemini, BudgetLane::Background, 4_500)
                .expect("bg ok");
            assert_eq!(budget.snapshot(BASE_NOW_MS).reserved_tokens, 4_500);
        }
        assert_eq!(budget.snapshot(BASE_NOW_MS).reserved_tokens, 0);

        // Consume up to background ceiling (7_500 total across backfill + background).
        let r_bg = budget
            .try_reserve(BASE_NOW_MS, AiProviderId::Gemini, BudgetLane::Background, 4_500)
            .expect("bg ok");
        r_bg.settle(3_500, 1_000, 600);
        let deny_bg = budget
            .try_reserve(BASE_NOW_MS, AiProviderId::Gemini, BudgetLane::Background, 100)
            .err()
            .expect("bg should hit 75% cap");
        assert_eq!(deny_bg.pause_reason, PauseReason::Budget);

        // Interactive lane STILL succeeds using the protected 25% reserve, emitting soft_warning!
        let r_int = budget
            .try_reserve(BASE_NOW_MS, AiProviderId::Gemini, BudgetLane::Interactive, 2_000)
            .expect("interactive reserve works");
        assert!(r_int.soft_warning());
        r_int.settle(1_500, 500, 300);

        // Local Ollama provider is exempt from cloud cap while still metering usage.
        let r_local = budget
            .try_reserve(BASE_NOW_MS, AiProviderId::Ollama, BudgetLane::Background, 50_000)
            .expect("local provider exempt");
        assert!(r_local.is_exempt());
        r_local.settle(1_000, 500, 0);
        let snap = budget.snapshot(BASE_NOW_MS);
        assert_eq!(snap.input_tokens, 8_000);
        assert_eq!(snap.output_tokens, 3_000);

        // Next UTC day rolls over seamlessly to 0.
        let next_day = BASE_NOW_MS + DAY_MS;
        let next_snap = budget.snapshot(next_day);
        assert_eq!(next_snap.total_used(), 0);
        assert!(
            budget
                .try_reserve(next_day, AiProviderId::Gemini, BudgetLane::Background, 5_000)
                .is_ok()
        );
    }

    #[test]
    fn budget_store_roundtrip_and_plan_triage_graceful_degradation() {
        let (_dir, mut store) = temp_store();
        let policy = DailyBudgetPolicy {
            daily_token_cap: 1_000,
            ..DailyBudgetPolicy::default()
        };

        // Store reserve + settle round-trip.
        let grant = reserve_in_store(
            &mut store,
            BASE_NOW_MS,
            AiProviderId::Gemini,
            BudgetLane::Background,
            500,
            &policy,
        )
        .expect("sql")
        .expect("granted");
        settle_in_store(&mut store, grant, "gemini-2.5-flash", 300, 100, 50).expect("settle");
        assert_eq!(store.ai_tokens_today(BASE_NOW_MS).expect("today"), 400);

        // Cache one Hidden receipt in kind memory.
        let receipt_ctx = machine_ctx("orders@acme.com", "Your order #1002 shipped", Some("acme.com"));
        let receipt_rec = sure_record("c0", AplosJob::Record, SidebarBucket::ReceiptsRecords, Treatment::Hidden);
        record_kind_memory(&mut store, &receipt_ctx, &receipt_rec, BASE_NOW_MS).expect("record");

        // Exhaust daily budget completely (cap = 0).
        let zero_budget = DailyTokenBudget::new(
            DailyBudgetPolicy {
                daily_token_cap: 0,
                ..DailyBudgetPolicy::default()
            },
            BASE_NOW_MS,
        );

        // (a) Kind-memory ZeroLlmShortcut STILL succeeds with 0 tokens even when budget is 0!
        let fb_receipt = HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c1".into(),
            from_addr: "orders@acme.com".into(),
            subject: "Your order #9981 shipped".into(),
            ..HeuristicFallbackInput::default()
        };
        let plan1 = plan_triage_with_budget(
            &store,
            &zero_budget,
            &machine_ctx("orders@acme.com", "Your order #9981 shipped", Some("acme.com")),
            &fb_receipt,
            AiProviderId::Gemini,
            BudgetLane::Background,
            800,
            250,
            BASE_NOW_MS,
        )
        .expect("plan1");
        assert!(matches!(plan1, PipelinePlan::ZeroLlmShortcut { .. }));

        // (b) Cache miss degrades gracefully to deterministic heuristic triage!
        let fb_human = HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c2".into(),
            from_addr: "sarah@company.com".into(),
            subject: "Can you review the Q4 budget?".into(),
            preview_text: "Could you sign off before Friday?".into(),
            body_char_len: 120,
            from_person: true,
            ..HeuristicFallbackInput::default()
        };
        let plan2 = plan_triage_with_budget(
            &store,
            &zero_budget,
            &KindMemoryContext {
                account: "acct1".into(),
                from_addr: "sarah@company.com".into(),
                subject: "Can you review the Q4 budget?".into(),
                from_person: true,
                ..KindMemoryContext::default()
            },
            &fb_human,
            AiProviderId::Gemini,
            BudgetLane::Background,
            800,
            250,
            BASE_NOW_MS,
        )
        .expect("plan2");
        match plan2 {
            PipelinePlan::DegradedHeuristic { record, denial } => {
                assert_eq!(denial.pause_reason, PauseReason::Budget);
                assert_eq!(record.decided_by, DecidedBy::Heuristic);
                assert_eq!(record.state, TriageState::Seeded);
                assert_eq!(record.bucket, SidebarBucket::Home);
                assert_eq!(record.section, Some(HomeSection::NeedsYou));
                // Short human ask (<300 chars) stays Full!
                assert_eq!(record.treatment, Treatment::Full);
            }
            _ => panic!("expected DegradedHeuristic"),
        }

        // Verify TriageProgress reflects paused + "budget".
        let progress = zero_budget
            .snapshot(BASE_NOW_MS)
            .to_triage_progress(false, 12, 5, 3, Some(PauseReason::Budget));
        assert!(progress.paused);
        assert_eq!(progress.reason.as_deref(), Some("budget"));
    }

    // ----- 5. Sender learning & user override tests -----

    #[test]
    fn sender_learning_surfaces_always_show_in_full_and_learned_bucket_rules_at_3x() {
        let (_dir, mut store) = temp_store();
        seed_conversation(&mut store, "c1", "e1", "billing@acme.com", "Invoice #101");
        seed_conversation(&mut store, "c2", "e2", "billing@acme.com", "Invoice #102");
        seed_conversation(&mut store, "c3", "e3", "billing@acme.com", "Invoice #103");
        seed_conversation(&mut store, "c4", "e4", "billing@acme.com", "Invoice #104");

        // Move sender to Receipts & Records 3x (remember_sender = false) -> surfaces offer on 3rd!
        for (idx, conv) in ["c1", "c2", "c3"].iter().enumerate() {
            let fb = TriageFeedback {
                thread_key: Key::new("acct1", *conv),
                bucket: Some(SidebarBucket::ReceiptsRecords),
                section: None,
                treatment: None,
                remember_sender: false,
            };
            let out = record_user_override(
                &mut store,
                &fb,
                Some("billing@acme.com"),
                Some("Invoice #101"),
                BASE_NOW_MS + idx as i64 * 1000,
            )
            .expect("override");
            if idx < 2 {
                assert!(out.learning_offer.is_none());
            } else {
                let offer = out.learning_offer.expect("offer at 3x");
                assert_eq!(offer.action_label, "Always move to Receipts & Records");
                assert_eq!(offer.proposed_bucket, Some(SidebarBucket::ReceiptsRecords));
                let saved = accept_learning_offer(&mut store, &offer, false, BASE_NOW_MS + 5000)
                    .expect("accept bucket offer");
                assert_eq!(saved.source, RULE_SOURCE_ACCEPTED_OFFER);
                assert_eq!(saved.bucket, Some(SidebarBucket::ReceiptsRecords));
            }
        }

        // Flip Summary -> Full (`SeeFull`) 3x -> surfaces "Always show in full" once (not on 4th).
        assert!(
            record_learning_signal(
                &mut store,
                "acct1",
                "c1",
                "billing@acme.com",
                Some("Invoice #101"),
                LearningSignal::SeeFull,
                BASE_NOW_MS + 6000,
            )
            .expect("sig1")
            .is_none()
        );
        assert!(
            record_learning_signal(
                &mut store,
                "acct1",
                "c2",
                "billing@acme.com",
                Some("Invoice #102"),
                LearningSignal::SeeFull,
                BASE_NOW_MS + 7000,
            )
            .expect("sig2")
            .is_none()
        );
        let full_offer = record_learning_signal(
            &mut store,
            "acct1",
            "c3",
            "billing@acme.com",
            Some("Invoice #103"),
            LearningSignal::SeeFull,
            BASE_NOW_MS + 8000,
        )
        .expect("sig3")
        .expect("offer at 3x");
        assert_eq!(full_offer.action_label, "Always show in full");
        assert_eq!(full_offer.proposed_treatment, Some(Treatment::Full));

        // 4th time does NOT re-offer.
        assert!(
            record_learning_signal(
                &mut store,
                "acct1",
                "c4",
                "billing@acme.com",
                Some("Invoice #104"),
                LearningSignal::SeeFull,
                BASE_NOW_MS + 9000,
            )
            .expect("sig4")
            .is_none()
        );

        // Accepting "Always show in full" preserves existing Receipts & Records bucket rule!
        let merged = accept_learning_offer(&mut store, &full_offer, false, BASE_NOW_MS + 10_000)
            .expect("accept full offer");
        assert_eq!(merged.bucket, Some(SidebarBucket::ReceiptsRecords));
        assert_eq!(merged.treatment, Some(Treatment::Full));

        // Subsequent invoice from billing@acme.com hits ZeroLlmShortcut with BOTH bucket & Full!
        let next_ctx = machine_ctx("billing@acme.com", "Invoice #999", Some("acme.com"));
        match lookup_kind_memory(&store, &next_ctx).expect("lookup") {
            KindMemoryResolution::ZeroLlmShortcut(dec) => {
                assert_eq!(dec.bucket, SidebarBucket::ReceiptsRecords);
                assert_eq!(dec.treatment, Treatment::Full);
                assert_eq!(dec.decided_by, DecidedBy::User);
            }
            other => panic!("expected ZeroLlmShortcut, got {other:?}"),
        }
    }

    #[test]
    fn in_memory_learning_tracker_offers_once_at_threshold() {
        let mut tracker = SenderLearningTracker::new();
        assert!(tracker.record("acct1", "news@acme.com", None, LearningSignal::SeeFull, 1).is_none());
        assert!(tracker.record("acct1", "news@acme.com", None, LearningSignal::SeeFull, 2).is_none());
        let offer = tracker
            .record("acct1", "news@acme.com", None, LearningSignal::SeeFull, 3)
            .expect("offer on 3rd");
        assert_eq!(offer.action_label, "Always show in full");
        assert_eq!(tracker.count("acct1", "news@acme.com", LearningSignal::SeeFull), 3);
        assert!(tracker.record("acct1", "news@acme.com", None, LearningSignal::SeeFull, 4).is_none());
    }

    #[test]
    fn resolve_for_thread_honors_conversation_override_and_custom_topics() {
        let (_dir, mut store) = temp_store();
        seed_conversation(&mut store, "c1", "e1", "orders@acme.com", "Order #1002 shipped");

        // Cache a Hidden kind-memory rule first.
        let ctx = machine_ctx("orders@acme.com", "Order #1002 shipped", Some("acme.com"));
        let rec = sure_record("c0", AplosJob::Record, SidebarBucket::ReceiptsRecords, Treatment::Hidden);
        record_kind_memory(&mut store, &ctx, &rec, BASE_NOW_MS).expect("record");

        // Custom topics force PinnedFastSummary even on Hidden kind memory.
        let mut topic_ctx = ctx.clone();
        topic_ctx.has_custom_topics = true;
        assert!(matches!(
            lookup_kind_memory(&store, &topic_ctx).expect("lookup"),
            KindMemoryResolution::PinnedFastSummary(_)
        ));

        // Explicit per-conversation override wins over kind memory.
        let fb = TriageFeedback {
            thread_key: Key::new("acct1", "c1"),
            bucket: Some(SidebarBucket::Home),
            section: Some(HomeSection::NeedsYou),
            treatment: Some(Treatment::Full),
            remember_sender: false,
        };
        record_user_override(&mut store, &fb, Some("orders@acme.com"), Some("Order #1002 shipped"), BASE_NOW_MS + 10)
            .expect("override");

        match resolve_for_thread(&store, "c1", &ctx).expect("resolve") {
            KindMemoryResolution::ZeroLlmShortcut(dec) => {
                assert_eq!(dec.bucket, SidebarBucket::Home);
                assert_eq!(dec.section, Some(HomeSection::NeedsYou));
                assert_eq!(dec.treatment, Treatment::Full);
                assert_eq!(dec.decided_by, DecidedBy::User);
            }
            other => panic!("expected conversation override ZeroLlmShortcut, got {other:?}"),
        }

        // Treatment-only conversation override returns TreatmentPinned.
        seed_conversation(&mut store, "c2", "e2", "person@example.com", "Hello");
        let fb_treat = TriageFeedback {
            thread_key: Key::new("acct1", "c2"),
            bucket: None,
            section: None,
            treatment: Some(Treatment::Full),
            remember_sender: false,
        };
        store.set_triage_override(&fb_treat, BASE_NOW_MS + 20).expect("set");
        assert!(matches!(
            resolve_for_thread(
                &store,
                "c2",
                &KindMemoryContext {
                    account: "acct1".into(),
                    from_addr: "person@example.com".into(),
                    subject: "Hello".into(),
                    from_person: true,
                    ..KindMemoryContext::default()
                }
            )
            .expect("resolve"),
            KindMemoryResolution::TreatmentPinned {
                treatment: Treatment::Full,
                ..
            }
        ));
    }

    #[test]
    fn remember_sender_clears_conflicting_kind_memory_and_refreshes_hits() {
        let (_dir, mut store) = temp_store();
        seed_conversation(&mut store, "c1", "e1", "updates@acme.com", "Monthly statement #12");

        let ctx = machine_ctx("updates@acme.com", "Monthly statement #12", Some("acme.com"));
        let rec = sure_record("c0", AplosJob::Other, SidebarBucket::EverythingElse, Treatment::Hidden);
        assert!(matches!(
            record_kind_memory(&mut store, &ctx, &rec, BASE_NOW_MS).expect("rec1"),
            KindMemoryWriteOutcome::Recorded(_)
        ));
        // Second consistent write refreshes and bumps hits to 2.
        match record_kind_memory(&mut store, &ctx, &rec, BASE_NOW_MS + 5).expect("rec2") {
            KindMemoryWriteOutcome::Refreshed(rule) => assert_eq!(rule.hits, 2),
            other => panic!("expected Refreshed, got {other:?}"),
        }
        assert!(
            record_kind_memory_hit(&mut store, "acct1", "updates@acme.com", "monthly statement #", BASE_NOW_MS + 10)
                .expect("hit")
        );

        // User moves conversation to Receipts & Records with remember_sender = true.
        let fb = TriageFeedback {
            thread_key: Key::new("acct1", "c1"),
            bucket: Some(SidebarBucket::ReceiptsRecords),
            section: None,
            treatment: None,
            remember_sender: true,
        };
        let outcome = record_user_override(
            &mut store,
            &fb,
            Some("updates@acme.com"),
            Some("Monthly statement #12"),
            BASE_NOW_MS + 20,
        )
        .expect("override");
        assert!(outcome.rule_saved);
        assert!(outcome.learning_offer.is_none());

        // Subsequent lookup reflects user's Receipts & Records choice (not old EverythingElse).
        match lookup_kind_memory(&store, &ctx).expect("lookup") {
            KindMemoryResolution::ZeroLlmShortcut(dec) => {
                assert_eq!(dec.bucket, SidebarBucket::ReceiptsRecords);
                assert_eq!(dec.decided_by, DecidedBy::User);
            }
            other => panic!("expected ReceiptsRecords shortcut, got {other:?}"),
        }
    }

    #[test]
    fn pinned_fast_summary_degrades_preserving_placement_and_store_hydration_works() {
        let (_dir, mut store) = temp_store();
        let ctx = machine_ctx("alerts@linear.app", "[ENG-101] Build broken", Some("linear.app"));
        let rec = sure_record("c0", AplosJob::Ask, SidebarBucket::Home, Treatment::Brief);
        record_kind_memory(&mut store, &ctx, &rec, BASE_NOW_MS).expect("record");

        // Persist spend in store and hydrate budget governor from store.
        let policy = DailyBudgetPolicy {
            daily_token_cap: 1_000,
            ..DailyBudgetPolicy::default()
        };
        let grant = reserve_in_store(
            &mut store,
            BASE_NOW_MS,
            AiProviderId::Anthropic,
            BudgetLane::Background,
            750,
            &policy,
        )
        .expect("sql")
        .expect("grant");
        settle_in_store(&mut store, grant, "claude-haiku-4-5", 500, 250, 100).expect("settle");

        let mut cfg = store.ai_config().expect("cfg");
        cfg.daily_token_cap = 1_000;
        cfg.auto_triage = true; // Opt-in: the background lane is closed without it.
        store.put_ai_config(&cfg, BASE_NOW_MS).expect("put cfg");

        let hydrated = DailyTokenBudget::hydrate_from_store(&store, BASE_NOW_MS).expect("hydrate");
        assert_eq!(hydrated.snapshot(BASE_NOW_MS).total_used(), 750);

        // Background lane is now at 75% ceiling -> PinnedFastSummary degrades while keeping pinned Ask/Home/NeedsYou/Brief!
        let fb = HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c5".into(),
            from_addr: "alerts@linear.app".into(),
            subject: "[PLAT-202] Build broken".into(),
            ..HeuristicFallbackInput::default()
        };
        let plan = plan_triage_with_budget(
            &store,
            &hydrated,
            &machine_ctx("alerts@linear.app", "[PLAT-202] Build broken", Some("linear.app")),
            &fb,
            AiProviderId::Anthropic,
            BudgetLane::Background,
            800,
            250,
            BASE_NOW_MS,
        )
        .expect("plan");

        match plan {
            PipelinePlan::DegradedHeuristic { record, denial } => {
                assert_eq!(denial.pause_reason, PauseReason::Budget);
                assert_eq!(record.job, AplosJob::Ask);
                assert_eq!(record.bucket, SidebarBucket::Home);
                assert_eq!(record.section, Some(HomeSection::NeedsYou));
                assert_eq!(record.treatment, Treatment::Brief);
                assert_eq!(record.state, TriageState::Seeded);
            }
            _ => panic!("expected DegradedHeuristic preserving pinned placement"),
        }
    }

    #[test]
    fn heuristic_fallback_covers_all_buckets_and_never_hides_uncertain_mail() {
        // 1. Break-glass payment failure -> Home / NeedsYou / Full.
        let bg = heuristic_triage_fallback(&HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c1".into(),
            from_addr: "billing@vendor.com".into(),
            subject: "Payment failed for invoice #88".into(),
            pause_reason: Some(PauseReason::Budget),
            ..HeuristicFallbackInput::default()
        });
        assert_eq!((bg.bucket, bg.section, bg.treatment), (SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Full));

        // 2. Newsletter -> Newsletters / Full.
        let nl = heuristic_triage_fallback(&HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c2".into(),
            from_addr: "digest@substack.com".into(),
            subject: "Weekly digest — Issue #42".into(),
            has_list_unsubscribe: true,
            ..HeuristicFallbackInput::default()
        });
        assert_eq!((nl.bucket, nl.treatment), (SidebarBucket::Newsletters, Treatment::Full));

        // 3. Receipt -> ReceiptsRecords / Hidden.
        let rc = heuristic_triage_fallback(&HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c3".into(),
            from_addr: "orders@shop.com".into(),
            subject: "Your order confirmation #5512".into(),
            ..HeuristicFallbackInput::default()
        });
        assert_eq!((rc.bucket, rc.treatment), (SidebarBucket::ReceiptsRecords, Treatment::Hidden));

        // 4. Bulk promo -> EverythingElse / Hidden.
        let pr = heuristic_triage_fallback(&HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c4".into(),
            from_addr: "deals@store.com".into(),
            subject: "Flash sale: 40% off everything!".into(),
            has_list_unsubscribe: true,
            ..HeuristicFallbackInput::default()
        });
        assert_eq!((pr.bucket, pr.treatment), (SidebarBucket::EverythingElse, Treatment::Hidden));

        // 5. New person -> Home / NewPeople / Full.
        let np = heuristic_triage_fallback(&HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c5".into(),
            from_addr: "founder@startup.io".into(),
            subject: "Quick intro".into(),
            from_person: true,
            is_new_sender: true,
            ..HeuristicFallbackInput::default()
        });
        assert_eq!((np.bucket, np.section, np.treatment), (SidebarBucket::Home, Some(HomeSection::NewPeople), Treatment::Full));

        // 6. Long human ask (>=300 chars) -> Home / NeedsYou / Brief.
        let ask = heuristic_triage_fallback(&HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c6".into(),
            from_addr: "teammate@co.com".into(),
            subject: "Please review the migration RFC".into(),
            body_char_len: 950,
            from_person: true,
            ..HeuristicFallbackInput::default()
        });
        assert_eq!((ask.bucket, ask.section, ask.treatment), (SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief));

        // 7. Uncertain automated mail stays visible (Home / Updates / Line) — never wrongly hidden.
        let unk = heuristic_triage_fallback(&HeuristicFallbackInput {
            account: "acct1".into(),
            conversation: "c7".into(),
            from_addr: "notify@service.com".into(),
            subject: "Workspace status notice".into(),
            ..HeuristicFallbackInput::default()
        });
        assert_eq!((unk.bucket, unk.section, unk.treatment), (SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line));
    }

    #[test]
    fn subject_shape_handles_compact_tickets_suffix_currency_and_month_year() {
        let a = normalize_subject_shape("Support INC0045123 — refund 42.50 USD for December 2026");
        let b = normalize_subject_shape("Support TKT99812 — refund 1,200 EUR for January 2027");
        assert_eq!(a, "support <ticket> — refund <amount> for <date>");
        assert_eq!(a, b);
    }
}
