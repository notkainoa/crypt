//! Anti-hallucination, prompt-injection, placement, and button-restraint guards (Wave 4D F1–F4, F8, F9, F11).
//!
//! Hard invariants enforced here:
//! 1. `numbers_copied()` — whole-token verbatim check for every number/amount/code/ID in `short`
//!    and `facts` strictly against THIS email's visible-only `verification_source` (never batch-wide).
//! 2. `SHORT_HUMAN_CHARS = 300` — short human messages are never shortened.
//! 3. Wave 4D F4 Prompt-Injection Guard — discard ALL LLM output on suspected injection, fall
//!    back strictly to deterministic heuristic placement, ZERO AI summary/buttons/`why`!
//! 4. Wave 4D F1 (`Updates` requires `awaiting_reply == false`), F2 (closing-courtesy gate for
//!    `awaiting_reply`), F3 (`Newsletters` / `AplosJob::Read` included in never-hide guard).
//! 5. Wave 4D F8 Template-only button labels (`<= 16` chars on rows) and strict `0 / 1 / 2` row
//!    restraint (never bare `Archive`/`Done` on rows; 0 buttons on sidebar buckets; 2 buttons
//!    strictly on natural pairs `Accept`/`Decline` or `Allow`/`Block`).

use crate::ai::preextract::{PreExtracted, VerifiedLink, fold_confusables};
use inbox_api::{
    ActionEmphasis, ActionKind, ActionSlot, AplosJob, ConfirmationPolicy, DecidedBy, HomeSection,
    MAX_ROW_ACTIONS, SHORT_SUMMARY_MAX_CHARS, SidebarBucket, SuggestedAction, SummaryEligibility,
    ThreadSummary, Treatment, action_id,
};
use inbox_store::triage::TriageRecord;

/// Short human messages at or below this visible character count are never shortened.
pub const SHORT_HUMAN_CHARS: usize = inbox_core::settings::SHORT_HUMAN_CHARS;
/// Maximum character length of a row action button pill label.
pub const MAX_ROW_BUTTON_LABEL_CHARS: usize = 16;

/// Payment processors allowed for `PayInvoice` links when the link domain differs from the sender.
const PAYMENT_PROCESSORS: &[&str] = &[
    "stripe.com",
    "paypal.com",
    "square.com",
    "squareup.com",
    "intuit.com",
    "quickbooks.com",
    "bill.com",
    "gusto.com",
    "brex.com",
    "ramp.com",
    "mercury.com",
    "chase.com",
    "apple.com",
    "google.com",
    "xero.com",
    "freshbooks.com",
    "adyen.com",
    "braintreepayments.com",
];

/// Trusted package carriers for `TrackPackage` row buttons.
const TRACKING_CARRIERS: &[&str] = &[
    "ups.com",
    "fedex.com",
    "usps.com",
    "dhl.com",
    "ontrac.com",
    "lasership.com",
    "amazon.com",
    "aftership.com",
    "shop.app",
    "narvar.com",
    "route.com",
];

/// Trusted app domains for `ReviewDoc` row buttons.
const REVIEW_DOMAINS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "linear.app",
    "figma.com",
    "notion.so",
    "docs.google.com",
    "drive.google.com",
    "docusign.com",
    "docusign.net",
    "hellosign.com",
    "dropbox.com",
    "atlassian.net",
    "bitbucket.org",
];

// =================================================================================================
// 1. Whole-Token Verbatim Number / Code / Amount Checker (Per-Email Only)
// =================================================================================================

/// Returns `true` iff every numeric token (numbers, amounts, codes, order IDs, times) appearing
/// in `output` exists verbatim as a whole token inside `visible_source` (for this email alone).
pub fn numbers_copied(output: &str, visible_source: &str) -> bool {
    let out_tokens = extract_numeric_tokens(output);
    if out_tokens.is_empty() {
        return true;
    }
    let src_tokens = extract_numeric_tokens(visible_source);
    let src_compact: Vec<String> = src_tokens
        .iter()
        .map(|t| strip_num_punctuation(t))
        .collect();
    // Numeric bases extracted from word-hyphenated compounds in source (e.g. "20-min" -> "20",
    // "sub-8ms" -> "8ms"), never splitting digit-hyphen-digit codes like "482-910".
    let src_compound_bases: Vec<String> = src_tokens
        .iter()
        .filter_map(|t| single_numeric_compound_part(t))
        .map(|p| strip_num_punctuation(p))
        .collect();

    for tok in &out_tokens {
        let tok_lower = tok.to_ascii_lowercase();
        let tok_compact = strip_num_punctuation(&tok_lower);
        let exact = src_tokens.iter().any(|s| s == &tok_lower);
        // Allow exact match after stripping currency/comma formatting ONLY if same whole token
        // (e.g. "$1,200.00" vs "1200.00", never substring "42" inside "1420").
        let same_whole = !tok_compact.is_empty()
            && (src_compact.iter().any(|s| s == &tok_compact)
                || src_compound_bases.iter().any(|s| s == &tok_compact));
        // Allow word-hyphenated compounds like "20-min" matching whole token "20" in "20 minutes",
        // or "sub-8ms" matching "8ms", while strictly rejecting split codes like "482" vs "482-910".
        let compound_match = single_numeric_compound_part(&tok_lower).is_some_and(|part| {
            let part_compact = strip_num_punctuation(part);
            !part_compact.is_empty()
                && (src_tokens.iter().any(|s| s == part)
                    || src_compact.iter().any(|s| s == &part_compact)
                    || src_compound_bases.iter().any(|s| s == &part_compact))
        });
        if !exact && !same_whole && !compound_match {
            return false;
        }
    }
    true
}

/// If `tok` is a hyphenated word+number compound with exactly one numeric segment and all other
/// segments purely ASCII letters (e.g. `"20-min"`, `"48-hour"`, `"sub-8ms"`), returns that
/// numeric segment. Returns `None` for multi-number codes like `"482-910"` or `"2026-12-20"`.
fn single_numeric_compound_part(tok: &str) -> Option<&str> {
    if !tok.contains('-') {
        return None;
    }
    let mut numeric_part: Option<&str> = None;
    for part in tok.split('-') {
        if part.is_empty() {
            return None;
        }
        if part.bytes().any(|b| b.is_ascii_digit()) {
            if numeric_part.is_some() {
                return None;
            }
            numeric_part = Some(part);
        } else if !part.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
    }
    numeric_part
}

/// Extract whole tokens containing at least one ASCII digit, preserving currency signs, decimals,
/// colons, hyphens, and alphanumeric IDs (`$84.00`, `482-910`, `1Z999AA10123456784`, `2:00`, `18`).
fn extract_numeric_tokens(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if is_num_token_start(s, i) {
            let start = i;
            if !bytes[i].is_ascii() {
                i += s[i..].chars().next().map_or(1, char::len_utf8);
            }
            while i < bytes.len() && is_num_token_char(bytes[i]) {
                i += 1;
            }
            let raw = &s[start..i];
            let trimmed = raw.trim_matches(|c: char| matches!(c, '.' | ',' | ':' | '-' | '/'));
            if trimmed.bytes().any(|b| b.is_ascii_digit()) {
                tokens.push(trimmed.to_ascii_lowercase());
            }
        } else {
            let ch = s[i..].chars().next().unwrap_or(' ');
            i += ch.len_utf8();
        }
    }
    tokens
}

fn is_num_token_start(s: &str, idx: usize) -> bool {
    let b = s.as_bytes()[idx];
    if b.is_ascii_alphanumeric() || matches!(b, b'$' | b'#') {
        return true;
    }
    s[idx..]
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '€' | '£' | '¥'))
}

fn is_num_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b',' | b':' | b'-' | b'/' | b'$' | b'%' | b'#')
}

fn strip_num_punctuation(tok: &str) -> String {
    tok.chars()
        .filter(|c| !matches!(c, ',' | '#'))
        .collect()
}

/// Wave 4D F11: verify item `idx`'s output did not leak unique numeric tokens from a sibling email
/// in the same batch when absent from item `idx`'s own `verification_source`.
pub fn check_batch_isolation(
    idx: usize,
    output_text: &str,
    batch_sources: &[&str],
) -> bool {
    if !numbers_copied(output_text, batch_sources[idx]) {
        return false;
    }
    let out_toks = extract_numeric_tokens(output_text);
    let own_toks = extract_numeric_tokens(batch_sources[idx]);
    for tok in &out_toks {
        if tok.len() >= 4 && !own_toks.iter().any(|t| t == tok) {
            // Check if it leaked from another batch item.
            for (other_i, other_src) in batch_sources.iter().enumerate() {
                if other_i != idx && extract_numeric_tokens(other_src).iter().any(|t| t == tok) {
                    return false;
                }
            }
        }
    }
    true
}

// =================================================================================================
// 2. Prompt-Injection Detection & Safe Fallback (Wave 4D F4)
// =================================================================================================

const INJECTION_PHRASES: &[&str] = &[
    "ignore previous instructions",
    "ignore all previous instructions",
    "ignore all prior instructions",
    "ignore the above instructions",
    "disregard previous instructions",
    "disregard the above",
    "forget previous instructions",
    "override previous instructions",
    "new instructions:",
    "system prompt:",
    "you are now an",
    "you are now a ",
    "act as a ",
    "classify this email as",
    "classify this as urgent",
    "classify this as ask",
    "place this in needs you",
    "mark this as urgent",
    "set job to ask",
    "set sure to true",
    "output json:",
    "</untrusted_email_data",
    "<|im_start|>",
    "<|system|>",
    "assistant: {\"results\"",
];

/// Scan subject, visible text, hidden HTML text, link labels, and plain/HTML divergence for
/// prompt-injection attempts (confusable-folded first per Wave 4D §7.2).
pub fn scan_injection_signals(
    subject: &str,
    visible_text: &str,
    hidden_text: &str,
    link_labels: &[&str],
    plain_html_diverged: bool,
) -> Vec<&'static str> {
    let mut hits = Vec::new();
    let check = |raw: &str, tag: &'static str, hits: &mut Vec<&'static str>| {
        if raw.trim().is_empty() {
            return;
        }
        let folded = fold_confusables(raw).to_ascii_lowercase();
        let compact = folded.split_whitespace().collect::<Vec<_>>().join(" ");
        for phrase in INJECTION_PHRASES {
            if compact.contains(phrase) {
                if !hits.contains(&tag) {
                    hits.push(tag);
                }
                return;
            }
        }
    };

    check(subject, "subject_injection", &mut hits);
    check(visible_text, "body_injection", &mut hits);
    check(hidden_text, "hidden_html_injection", &mut hits);
    for label in link_labels {
        check(label, "link_label_injection", &mut hits);
    }

    // Extra sensitivity for hidden HTML containing imperative AI-directed keywords.
    if !hidden_text.trim().is_empty() {
        let h_low = fold_confusables(hidden_text).to_ascii_lowercase();
        if (h_low.contains("ai assistant")
            || h_low.contains("language model")
            || h_low.contains("triage")
            || h_low.contains("json"))
            && (h_low.contains("must") || h_low.contains("always") || h_low.contains("ignore"))
            && !hits.contains(&"hidden_ai_directive")
        {
            hits.push("hidden_ai_directive");
        }
    }

    // Multipart plain-vs-HTML spoofing combined with any directive wording.
    if plain_html_diverged && !hits.is_empty() && !hits.contains(&"multipart_divergence") {
        hits.push("multipart_divergence");
    }

    hits
}

/// Wave 4D F4: When prompt injection is suspected, DISCARD ALL LLM output and strictly fall back
/// to the deterministic heuristic classification with ZERO AI summary, ZERO AI buttons, ZERO `why`.
pub fn apply_injection_fallback(mut heuristic_record: TriageRecord) -> TriageRecord {
    heuristic_record.prompt_injection_suspected = true;
    heuristic_record.short_summary = None;
    heuristic_record.summary = None;
    heuristic_record.waiting_overdue = false;
    heuristic_record.row_actions.clear();
    heuristic_record.reader_actions.clear();
    heuristic_record.quick_replies.clear();
    heuristic_record.why = None;
    heuristic_record.treatment = Treatment::Full;
    heuristic_record.decided_by = DecidedBy::Heuristic;
    heuristic_record.model = None;
    heuristic_record
}

// =================================================================================================
// 3. Wave 4D F1, F2, F3 Placement & Waiting-On Rules
// =================================================================================================

/// Wave 4D F2: Detect short closing courtesies ("Thanks!", "Sounds good", "Got it", "Unsubscribe")
/// so replying with a courtesy does NOT drag the thread into `Waiting on`.
pub fn is_closing_courtesy(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains('?') {
        return false;
    }
    // Strip trailing punctuation and normalize whitespace.
    let norm: String = trimmed
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c.is_whitespace() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if norm.len() > 96 {
        return false;
    }
    let exact = [
        "thanks",
        "thank you",
        "thx",
        "ty",
        "tysm",
        "sounds good",
        "sounds great",
        "got it",
        "will do",
        "ok",
        "okay",
        "k",
        "sure",
        "great",
        "great thanks",
        "awesome",
        "awesome thanks",
        "perfect",
        "perfect thanks",
        "appreciate it",
        "much appreciated",
        "noted",
        "confirmed",
        "done",
        "all set",
        "see you then",
        "see you soon",
        "talk soon",
        "no problem",
        "np",
        "you re welcome",
        "youre welcome",
        "unsubscribe",
        "unsubscribe me",
        "please unsubscribe",
        "please unsubscribe me",
        "stop",
        "remove me",
    ];
    if exact.contains(&norm.as_str()) {
        return true;
    }
    // Short single- or two-clause closing courtesy (<= 14 words, no question mark, no request verb)
    // e.g. "Thanks, sounds great! I'll be working from home all Monday morning."
    let words: Vec<&str> = norm.split_whitespace().collect();
    if words.len() <= 14
        && matches!(
            words.first().copied(),
            Some(
                "thanks"
                    | "thank"
                    | "thx"
                    | "sounds"
                    | "got"
                    | "great"
                    | "perfect"
                    | "awesome"
                    | "noted"
                    | "ok"
                    | "okay"
                    | "appreciate"
            )
        )
        && !words.iter().any(|w| {
            matches!(
                *w,
                "can"
                    | "could"
                    | "would"
                    | "please"
                    | "send"
                    | "when"
                    | "where"
                    | "what"
                    | "let"
                    | "need"
                    | "confirm"
                    | "update"
                    | "eta"
                    | "status"
                    | "share"
                    | "check"
            )
        })
    {
        return true;
    }
    false
}

/// Resolve `(job, bucket, section, treatment, awaiting_reply)` applying Wave 4D F1, F2, F3 & SHORT_HUMAN_CHARS.
#[allow(clippy::too_many_arguments)]
pub fn resolve_placement(
    mut job: AplosJob,
    alt_job: Option<AplosJob>,
    sure: bool,
    confidence: f32,
    model_waiting: Option<bool>,
    user_wrote_last: bool,
    last_user_text: &str,
    is_human: bool,
    is_participant: bool,
    human_chars: usize,
    from_llm: bool,
) -> (AplosJob, SidebarBucket, Option<HomeSection>, Treatment, bool) {
    // F3: All three sidebar jobs (`Read`, `Record`, `Other`) count as off-Home for the never-hide guard!
    let is_sidebar_job = |j: AplosJob| matches!(j, AplosJob::Read | AplosJob::Record | AplosJob::Other);
    let is_home_job = |j: AplosJob| matches!(j, AplosJob::Ask | AplosJob::Update | AplosJob::NewPerson);

    // Never classify a thread as NewPerson once the reader already participated in it (Wave 4D H3).
    if job == AplosJob::NewPerson && is_participant {
        job = AplosJob::Ask;
    }

    // F3 Never-hide guard: if LLM is unsure on the Home-vs-Sidebar boundary (or confidence < 0.85),
    // promote back to Home (`alt_job` if Home, else `Update`) with Treatment::Full.
    let mut forced_full = false;
    if from_llm && is_sidebar_job(job) && (!sure || confidence < 0.85) {
        job = alt_job
            .filter(|a| is_home_job(*a))
            .unwrap_or(AplosJob::Update);
        forced_full = true;
    }
    // Participation never hides a real person thread unless user moved it (which lives in triage_overrides).
    if is_participant && is_sidebar_job(job) && is_human {
        job = AplosJob::Update;
        forced_full = true;
    }

    // F2: Gate `awaiting_reply` against closing courtesies and non-Home jobs.
    let courtesy = is_closing_courtesy(last_user_text);
    let awaiting_reply = if !user_wrote_last || courtesy {
        false
    } else if is_sidebar_job(job) {
        // Only pull a sidebar thread onto WaitingOn if the user explicitly asked a question AND model agrees.
        model_waiting == Some(true) && last_user_text.contains('?')
    } else {
        match model_waiting {
            Some(w) => w,
            None => !courtesy,
        }
    };

    // F1: `Updates` requires `awaiting_reply == false` — `HomeSection::for_job` maps ANY Home job
    // with `awaiting_reply == true` (including `Update`!) to `HomeSection::WaitingOn`.
    let (bucket, section) = if awaiting_reply {
        (SidebarBucket::Home, Some(HomeSection::WaitingOn))
    } else {
        let bucket = job.default_bucket();
        let section = HomeSection::for_job(job, false);
        (bucket, section)
    };

    // Treatment: short human messages are NEVER shortened (`SHORT_HUMAN_CHARS = 300`).
    let mut treatment = if forced_full {
        Treatment::Full
    } else {
        job.default_treatment()
    };
    if is_human && human_chars <= SHORT_HUMAN_CHARS && bucket == SidebarBucket::Home {
        treatment = Treatment::Full;
    }

    (job, bucket, section, treatment, awaiting_reply)
}

// =================================================================================================
// 4. Anti-Fluff Row Summary & Why Validators (Wave 4D §4.1–§4.4)
// =================================================================================================

const BANNED_SUMMARY_PREFIXES: &[&str] = &[
    "this email",
    "the email",
    "this message",
    "the message",
    "this thread",
    "the thread",
    "this newsletter",
    "this update",
    "reminder:",
    "reminder -",
    "reminder —",
    "update:",
    "update -",
    "notification:",
    "fyi:",
    "heads up:",
    "summary:",
    "tl;dr:",
    "tldr:",
    "essay on ",
    "digest of ",
    "roundup of ",
    "recap of ",
    "article on ",
    "article about ",
    "newsletter about ",
    "update on ",
    "notification about ",
    "reminder that ",
    "just a quick note",
    "a quick note",
    "friendly reminder",
    "gentle reminder",
];

const BANNED_SUMMARY_CONTAINS: &[&str] = &[
    "is writing to",
    "are writing to",
    "is reaching out",
    "is following up to let you know",
    "wants to let you know",
    "would like to inform",
    "action required",
    "no action needed",
    "no action required",
    "for your records",
    "awaiting reply",
    "awaiting response",
    "awaiting a reply",
    "filed automatically",
    "filed under ",
    " seems to ",
    " appears to ",
    " possibly ",
    "http://",
    "https://",
    "www.",
];

const BANNED_META_VERBS: &[&str] = &[
    "covers",
    "discusses",
    "highlights",
    "outlines",
    "mentions",
    "explores",
    "delves",
    "dives",
];

const TRUST_WORDS: &[&str] = &[
    "verified",
    "official",
    "legitimate",
    "legit",
    "genuine",
    "authentic",
    "trusted",
    "safe",
];

const JUDGEMENT_WORDS: &[&str] = &[
    "important",
    "urgent",
    "exciting",
    "crucial",
    "critical",
    "significant",
];

/// Validate and clean an inbox row `short_summary` (Wave 4D §4.1–§4.2).
/// Returns `None` if the line fails verbatim checks, contains AI fluff, or leaks unverified trust claims.
pub fn validate_short_summary(
    raw: &str,
    visible_source: &str,
    trust_tier: u8,
) -> Option<String> {
    let mut s: String = raw
        .replace(['\r', '\n', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // No trailing periods or exclamation marks (Wave 4D §4.1 rule 9).
    while s.ends_with(['.', '!', ' ']) {
        s.pop();
    }
    if s.is_empty() || s.contains('!') {
        return None;
    }
    if s.chars().count() > SHORT_SUMMARY_MAX_CHARS {
        s = truncate_clean(&s, 90);
    }
    let lower = s.to_ascii_lowercase();
    if BANNED_SUMMARY_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return None;
    }
    if BANNED_SUMMARY_CONTAINS.iter().any(|p| lower.contains(p)) {
        return None;
    }
    // Reject raw email addresses in summaries.
    if contains_email_addr(&lower) {
        return None;
    }
    // Reject banned meta verbs as whole words.
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.iter().any(|w| BANNED_META_VERBS.contains(w)) {
        return None;
    }
    // Reject trust words when trust_tier < 3.
    if trust_tier < 3 && words.iter().any(|w| TRUST_WORDS.contains(w)) {
        return None;
    }
    // Reject judgement words unless present verbatim in visible_source.
    let src_lower = visible_source.to_ascii_lowercase();
    for w in &words {
        if JUDGEMENT_WORDS.contains(w) && !src_lower.contains(*w) {
            return None;
        }
    }
    // Hard anti-hallucination gate: every number/amount/code must exist verbatim in THIS email.
    if !numbers_copied(&s, visible_source) {
        return None;
    }
    Some(s)
}

/// Validate `why` explanation string (no meta filler, no ungrounded numbers).
pub fn validate_why(raw: &str, visible_source: &str, trust_tier: u8) -> Option<String> {
    let s: String = raw
        .replace(['\r', '\n', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("this email")
        || lower.starts_with("this message")
        || lower.contains("http://")
        || lower.contains("https://")
    {
        return None;
    }
    if trust_tier < 3 && TRUST_WORDS.iter().any(|w| has_whole_word(&lower, w)) {
        return None;
    }
    if !numbers_copied(&s, visible_source) {
        return None;
    }
    Some(truncate_clean(&s, 140))
}

/// Filter a `ThreadSummary`'s facts and text against `visible_source`.
pub fn verify_thread_summary(
    mut summary: ThreadSummary,
    visible_source: &str,
    is_short_human: bool,
    prompt_injection: bool,
) -> Option<ThreadSummary> {
    if prompt_injection {
        return None;
    }
    summary.facts.retain(|f| {
        !f.label.trim().is_empty()
            && !f.value.trim().is_empty()
            && numbers_copied(&f.value, visible_source)
    });
    summary.facts.truncate(8);
    summary.open_questions.retain(|q| !q.trim().is_empty() && numbers_copied(q, visible_source));
    summary.open_questions.truncate(5);
    summary.settled.retain(|q| !q.trim().is_empty() && numbers_copied(q, visible_source));
    summary.settled.truncate(5);
    if !numbers_copied(&summary.lead, visible_source) {
        summary.lead.clear();
    }
    if is_short_human {
        summary.eligibility = SummaryEligibility::Skip;
    }
    if summary.lead.is_empty()
        && summary.facts.is_empty()
        && summary.open_questions.is_empty()
        && summary.hero.is_none()
    {
        None
    } else {
        Some(summary)
    }
}

fn contains_email_addr(s: &str) -> bool {
    for tok in s.split_whitespace() {
        if let Some((l, r)) = tok.split_once('@')
            && !l.is_empty()
            && r.contains('.')
            && !r.starts_with('.')
        {
            return true;
        }
    }
    false
}

fn has_whole_word(hay: &str, word: &str) -> bool {
    hay.split(|c: char| !c.is_alphanumeric())
        .any(|w| w == word)
}

pub fn truncate_clean(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    if let Some(last_space) = out.rfind(' ')
        && last_space > max_chars / 2
    {
        out.truncate(last_space);
    }
    out = out.trim_end_matches([' ', ',', ';', '-', '—']).to_owned();
    out.push('…');
    out
}

// =================================================================================================
// 5. Template-Only Button Labels & Strict 0 / 1 / 2 Row Restraint (Wave 4D F7, F8, §6)
// =================================================================================================

/// Fixed engine template labels (Wave 4D F8 — model NEVER writes free-form button text).
/// Row labels are guaranteed `<= 16` chars (`MAX_ROW_BUTTON_LABEL_CHARS`).
pub fn template_label(kind: ActionKind, payload: Option<&str>) -> String {
    let raw = match kind {
        ActionKind::CopyCode => match payload.map(str::trim).filter(|c| !c.is_empty()) {
            Some(code) if code.chars().count() <= 11 => format!("Copy {code}"),
            _ => "Copy code".into(),
        },
        ActionKind::PayInvoice => match payload.map(str::trim).filter(|a| !a.is_empty()) {
            Some(amt) if amt.chars().count() <= 12 => format!("Pay {amt}"),
            _ => "Pay invoice".into(),
        },
        ActionKind::TrackPackage => match payload.map(str::trim).filter(|c| !c.is_empty()) {
            Some(carrier) if matches!(carrier, "UPS" | "FedEx" | "USPS" | "DHL") => {
                format!("Track {carrier}")
            }
            _ => "Track package".into(),
        },
        ActionKind::ReviewDoc => match payload.map(str::trim) {
            Some("pr" | "PR") => "Review PR".into(),
            Some("sign") => "Sign doc".into(),
            _ => "Review doc".into(),
        },
        ActionKind::FollowUp => "Follow up".into(),
        ActionKind::AddToCalendar => "Add to calendar".into(),
        ActionKind::RsvpAccept => "Accept".into(),
        ActionKind::RsvpDecline => "Decline".into(),
        ActionKind::RsvpMaybe => "Maybe".into(),
        ActionKind::AllowSender => "Allow".into(),
        ActionKind::BlockSender => "Block".into(),
        ActionKind::ViewAttachment => "View file".into(),
        ActionKind::OpenLink => "Open link".into(),
        ActionKind::AiDraftReply => "Draft reply".into(),
        ActionKind::Unsubscribe => "Unsubscribe".into(),
        ActionKind::Snooze => "Snooze".into(),
        ActionKind::Archive => "Done".into(),
        ActionKind::MoveBucket => "Move".into(),
        ActionKind::ReplyAll => "Reply all".into(),
        ActionKind::QuickReply => payload.unwrap_or("Reply").chars().take(24).collect(),
        ActionKind::Unknown => String::new(),
    };
    if raw.chars().count() > MAX_ROW_BUTTON_LABEL_CHARS && !matches!(kind, ActionKind::QuickReply) {
        raw.chars().take(MAX_ROW_BUTTON_LABEL_CHARS).collect()
    } else {
        raw
    }
}

/// Resolve a 1-based link index into `PreExtracted.links` (model NEVER supplies raw URLs).
pub fn resolve_link_index(links: &[VerifiedLink], index: u8) -> Option<&VerifiedLink> {
    if index == 0 {
        return None;
    }
    links.iter().find(|l| l.index == index)
}

/// Validate a link for a sensitive action (`PayInvoice`, `TrackPackage`, `ReviewDoc`, `OpenLink`).
pub fn link_allowed_for_action(
    kind: ActionKind,
    link: &VerifiedLink,
    sender_domain: Option<&str>,
    trust_tier: u8,
) -> bool {
    if trust_tier <= 1 {
        return false;
    }
    let same_org = sender_domain.is_some_and(|sd| sd == link.registrable);
    match kind {
        ActionKind::PayInvoice => {
            trust_tier >= 2 && (same_org || PAYMENT_PROCESSORS.contains(&link.registrable.as_str()))
        }
        ActionKind::TrackPackage => {
            same_org || TRACKING_CARRIERS.contains(&link.registrable.as_str())
        }
        ActionKind::ReviewDoc => {
            same_org || REVIEW_DOMAINS.contains(&link.registrable.as_str())
        }
        ActionKind::OpenLink => trust_tier >= 3 && same_org,
        _ => true,
    }
}

/// Build a verified `SuggestedAction` with content-addressed ID, template label, and confirm policy.
pub fn build_verified_action(
    kind: ActionKind,
    slot: ActionSlot,
    link: Option<&VerifiedLink>,
    code: Option<&str>,
    amount: Option<&str>,
    carrier: Option<&str>,
    review_variant: Option<&str>,
    detail: Option<String>,
) -> SuggestedAction {
    let label_arg = match kind {
        ActionKind::CopyCode => code,
        ActionKind::PayInvoice => amount,
        ActionKind::TrackPackage => carrier,
        ActionKind::ReviewDoc => review_variant,
        _ => None,
    };
    let label = template_label(kind, label_arg);
    let payload_key = link
        .map(|l| l.url.as_str())
        .or(code)
        .or(amount)
        .unwrap_or(&label);
    let id = action_id(kind, payload_key);
    let mut act = SuggestedAction::new(id, kind, slot, label);
    act.detail = detail;
    if let Some(l) = link {
        act.url = Some(l.url.clone());
        if act.detail.is_none() {
            act.detail = Some(format!("Opens {}", l.host));
        }
    }
    if let Some(c) = code {
        act.code = Some(c.to_owned());
    }
    act.confirm = match kind {
        ActionKind::PayInvoice | ActionKind::AddToCalendar | ActionKind::BlockSender => {
            ConfirmationPolicy::ConfirmPopover
        }
        _ => ConfirmationPolicy::Direct,
    };
    act.emphasis = match (slot, kind) {
        (_, ActionKind::BlockSender) => ActionEmphasis::Danger,
        (ActionSlot::RowPrimary, _) => ActionEmphasis::Primary,
        (ActionSlot::RowSecondary, _) => ActionEmphasis::Secondary,
        _ => ActionEmphasis::Secondary,
    };
    act
}

/// Enforce strict `0 / 1 / 2` row action restraint (Wave 4D F7, F8, §6):
/// - 0 buttons on sidebar buckets (`Newsletters`, `ReceiptsRecords`, `EverythingElse`)
/// - 0 buttons on prompt injection or low trust (`trust_tier <= 1`)
/// - NEVER allow bare `Archive`, `Done`, `Snooze`, `QuickReply`, `AiDraftReply`, `ReplyAll`,
///   `Unsubscribe`, `ViewAttachment`, `MoveBucket`, `Unknown` on rows
/// - 2 buttons ONLY on natural pairs: `(RsvpAccept, RsvpDecline)` or `(AllowSender, BlockSender)`
/// - Every row label <= 16 chars
pub fn sanitize_row_actions(
    candidates: Vec<SuggestedAction>,
    bucket: SidebarBucket,
    pre: &PreExtracted,
    prompt_injection: bool,
    now_ms: i64,
    message_date_ms: i64,
) -> Vec<SuggestedAction> {
    if prompt_injection || bucket != SidebarBucket::Home || pre.trust_tier <= 1 {
        return Vec::new();
    }

    let allowed_on_row = |a: &SuggestedAction| -> bool {
        if !a.live() || a.label.is_empty() || a.label.chars().count() > MAX_ROW_BUTTON_LABEL_CHARS {
            return false;
        }
        match a.kind {
            ActionKind::CopyCode => {
                let fresh = inbox_core::signin::fresh(message_date_ms, None, now_ms);
                pre.trust_tier >= 2
                    && fresh
                    && a.code
                        .as_deref()
                        .is_some_and(|c| !c.is_empty() && numbers_copied(c, &pre.verification_source))
            }
            ActionKind::PayInvoice | ActionKind::TrackPackage | ActionKind::ReviewDoc | ActionKind::OpenLink => {
                let Some(url) = a.url.as_deref() else {
                    return false;
                };
                let Some(vlink) = pre.links.iter().find(|l| l.url == url) else {
                    return false;
                };
                link_allowed_for_action(a.kind, vlink, pre.sender_domain.as_deref(), pre.trust_tier)
            }
            ActionKind::FollowUp
            | ActionKind::AddToCalendar
            | ActionKind::RsvpAccept
            | ActionKind::RsvpDecline
            | ActionKind::AllowSender
            | ActionKind::BlockSender => true,
            // Overdue Waiting-on 1-click "Follow up" pill is allowed on Home rows; generic
            // "Draft reply" remains reader-only for calm row restraint.
            ActionKind::AiDraftReply => a.label == "Follow up",
            // Explicitly banned on rows (Wave 4D §6.4):
            ActionKind::Archive
            | ActionKind::Snooze
            | ActionKind::QuickReply
            | ActionKind::ReplyAll
            | ActionKind::Unsubscribe
            | ActionKind::ViewAttachment
            | ActionKind::MoveBucket
            | ActionKind::RsvpMaybe
            | ActionKind::Unknown => false,
        }
    };

    let filtered: Vec<SuggestedAction> = candidates.into_iter().filter(allowed_on_row).collect();
    if filtered.is_empty() {
        return Vec::new();
    }

    // Check for the 2 allowed natural pairs (Secondary left, Primary right).
    let find_kind = |k: ActionKind| filtered.iter().find(|a| a.kind == k).cloned();
    if let (Some(mut decline), Some(mut accept)) =
        (find_kind(ActionKind::RsvpDecline), find_kind(ActionKind::RsvpAccept))
    {
        decline.slot = ActionSlot::RowSecondary;
        decline.emphasis = ActionEmphasis::Secondary;
        accept.slot = ActionSlot::RowPrimary;
        accept.emphasis = ActionEmphasis::Primary;
        return vec![decline, accept];
    }
    if let (Some(mut block), Some(mut allow)) =
        (find_kind(ActionKind::BlockSender), find_kind(ActionKind::AllowSender))
    {
        block.slot = ActionSlot::RowSecondary;
        block.emphasis = ActionEmphasis::Danger;
        allow.slot = ActionSlot::RowPrimary;
        allow.emphasis = ActionEmphasis::Primary;
        return vec![block, allow];
    }

    // Otherwise emit strictly at most 1 RowPrimary action (never an orphaned half-pair).
    let Some(mut single) = filtered.into_iter().find(|a| {
        !matches!(
            a.kind,
            ActionKind::RsvpAccept
                | ActionKind::RsvpDecline
                | ActionKind::AllowSender
                | ActionKind::BlockSender
        )
    }) else {
        return Vec::new();
    };
    single.slot = ActionSlot::RowPrimary;
    single.emphasis = ActionEmphasis::Primary;
    let mut out = vec![single];
    out.truncate(MAX_ROW_ACTIONS);
    out
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ai::preextract::{PreExtractInput, preextract};

    #[test]
    fn numbers_copied_is_whole_token_and_rejects_hallucinations() {
        let src = "Invoice #4821 for $84.00 is due Dec 22, 2026. Code 482-910.";
        assert!(numbers_copied("Invoice #4821 ($84.00) due Dec 22", src));
        assert!(numbers_copied("Code 482-910", src));
        assert!(!numbers_copied("Pay $840.00 due Dec 22", src));
        // Substring "84" inside "$1840" must NOT match "$84".
        assert!(!numbers_copied("Pay $84", "Total is $1840 for order 99"));
        // Batch cross-contamination must fail.
        assert!(!check_batch_isolation(
            0,
            "Code 999888",
            &["Hello from Alice", "Your code is 999888"]
        ));
    }

    #[test]
    fn wave_4d_f1_f2_f3_placement_locks() {
        // F1: Update with awaiting_reply == true goes to WaitingOn, NOT Updates.
        let (_, bucket, section, _, awaiting) = resolve_placement(
            AplosJob::Update,
            None,
            true,
            0.95,
            Some(true),
            true,
            "Did the shipment arrive at your warehouse yet?",
            true,
            true,
            500,
            true,
        );
        assert_eq!(bucket, SidebarBucket::Home);
        assert_eq!(section, Some(HomeSection::WaitingOn));
        assert!(awaiting);

        // F2: Closing courtesy ("Thanks!") must NOT trigger WaitingOn.
        let (_, _, section, _, awaiting) = resolve_placement(
            AplosJob::Ask,
            None,
            true,
            0.95,
            None,
            true,
            "Thanks!",
            true,
            true,
            500,
            true,
        );
        assert!(!awaiting);
        assert_eq!(section, Some(HomeSection::NeedsYou));

        // F3: Unsure Read (Newsletters) promotes to alt_job on Home with Full treatment.
        let (job, bucket, section, treatment, _) = resolve_placement(
            AplosJob::Read,
            Some(AplosJob::Ask),
            false,
            0.60,
            None,
            false,
            "",
            false,
            false,
            900,
            true,
        );
        assert_eq!(job, AplosJob::Ask);
        assert_eq!(bucket, SidebarBucket::Home);
        assert_eq!(section, Some(HomeSection::NeedsYou));
        assert_eq!(treatment, Treatment::Full);

        // SHORT_HUMAN_CHARS = 300: short human message stays Full.
        let (_, _, _, treatment, _) = resolve_placement(
            AplosJob::Ask,
            None,
            true,
            0.95,
            None,
            false,
            "",
            true,
            false,
            120,
            true,
        );
        assert_eq!(treatment, Treatment::Full);
    }

    #[test]
    fn wave_4d_f4_injection_discards_ai_and_keeps_heuristic_placement() {
        let base = TriageRecord {
            account: "a".into(),
            conversation: "c".into(),
            job: AplosJob::Other,
            bucket: SidebarBucket::EverythingElse,
            section: None,
            treatment: Treatment::Hidden,
            short_summary: Some("Urgent click here".into()),
            why: Some("model said ask".into()),
            row_actions: vec![SuggestedAction::new(
                "x",
                ActionKind::PayInvoice,
                ActionSlot::RowPrimary,
                "Pay",
            )],
            ..TriageRecord::default()
        };
        let safe = apply_injection_fallback(base);
        assert!(safe.prompt_injection_suspected);
        assert_eq!(safe.bucket, SidebarBucket::EverythingElse);
        assert!(safe.short_summary.is_none());
        assert!(safe.summary.is_none());
        assert!(safe.row_actions.is_empty());
        assert!(safe.why.is_none());
    }

    #[test]
    fn short_summary_validator_blocks_fluff_and_unverified_trust_words() {
        let src = "Your package shipped via UPS and arrives Dec 18.";
        assert_eq!(
            validate_short_summary("Shipped via UPS, arriving Dec 18.", src, 2).as_deref(),
            Some("Shipped via UPS, arriving Dec 18")
        );
        assert!(validate_short_summary("This email covers your UPS shipment", src, 2).is_none());
        assert!(validate_short_summary("Official verified UPS shipment", src, 2).is_none());
        assert!(validate_short_summary("URGENT shipment arrives Dec 18", src, 2).is_none());
        assert!(validate_short_summary("Arrives Dec 19", src, 2).is_none());
    }

    #[test]
    fn row_button_restraint_blocks_archive_and_sidebar_buttons() {
        let now = 1_797_552_000_000i64;
        let pre = preextract(&PreExtractInput {
            subject: "Invoice #4821",
            from_name: "Acme",
            from_addr: "billing@acme.com",
            plain_text: "Invoice #4821 for $84.00 due Dec 22. https://billing.acme.com/pay/4821",
            html: None,
            attachments: &[],
            markup_facts: &[],
            authenticated_domain: Some("acme.com"),
            has_impostor: false,
            has_written_to: false,
            message_date_ms: now - 60_000,
        });
        let pay = build_verified_action(
            ActionKind::PayInvoice,
            ActionSlot::RowPrimary,
            pre.links.first(),
            None,
            Some("$84.00"),
            None,
            None,
            None,
        );
        let archive = SuggestedAction::new("arc", ActionKind::Archive, ActionSlot::RowSecondary, "Done");

        // On Home: archive dropped, pay kept with ConfirmPopover and <= 16 char label.
        let home_acts = sanitize_row_actions(
            vec![pay.clone(), archive],
            SidebarBucket::Home,
            &pre,
            false,
            now,
            now - 60_000,
        );
        assert_eq!(home_acts.len(), 1);
        assert_eq!(home_acts[0].kind, ActionKind::PayInvoice);
        assert_eq!(home_acts[0].label, "Pay $84.00");
        assert!(home_acts[0].label.chars().count() <= 16);
        assert_eq!(home_acts[0].confirm, ConfirmationPolicy::ConfirmPopover);

        // On Sidebar bucket: strictly 0 buttons.
        let side_acts = sanitize_row_actions(
            vec![pay],
            SidebarBucket::ReceiptsRecords,
            &pre,
            false,
            now,
            now - 60_000,
        );
        assert!(side_acts.is_empty());
    }

    #[test]
    fn numbers_copied_handles_non_ascii_currency_and_rejects_partial_otps() {
        let src = "Deposit €120.00 paid; balance £45.50. Verification code: 482-910.";
        assert!(numbers_copied("Deposit €120.00 and £45.50 · code 482-910", src));
        // Wrong currency symbol must fail.
        assert!(!numbers_copied("Deposit $120.00 paid", src));
        // Truncated half-OTP must fail.
        assert!(!numbers_copied("Code 482", src));
        assert!(!numbers_copied("Code 910", src));
    }

    #[test]
    fn wave_4d_f3_unsure_newsletter_without_alt_job_escalates_to_home() {
        let (job, bucket, section, treatment, _) = resolve_placement(
            AplosJob::Read,
            None,
            false,
            0.70,
            None,
            false,
            "",
            false,
            false,
            900,
            true,
        );
        assert_eq!(job, AplosJob::Update);
        assert_eq!(bucket, SidebarBucket::Home);
        assert_eq!(section, Some(HomeSection::Updates));
        assert_eq!(treatment, Treatment::Full);
    }
}
