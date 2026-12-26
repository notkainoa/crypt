//! Aplos reader summary mode: two-card toggle between structured Summary and Full email cards,
//! triage provenance badge, untriaged `"Sort now"` strip, key facts with 1-click copy,
//! open questions, settled items, thread-wide files strip, and `"Why it's here"` disclosure.
//!
//! Layout & Rune invariants:
//! - Both cards are always present when a thread has an eligible summary (one expanded, one slim
//!   34pt strip), switching cleanly in one frame (`tx.instant()`, zero scale / press_scale /
//!   height-clip tween) to match Crypt's native folded/open message transition in `parts/thread.rs`.
//! - Zero `backdrop_blur`, zero `.clip_rounded`, zero `depth::float` shadows.
//! - "Never Reply Blind": initially opening the inline composer (`sync_composer_open` /
//!   `ensure_full`) snaps to Full once; while the inline composer remains open, the user can still
//!   freely toggle Summary <-> Full (clicking either strip or pressing `V` outside a text field)
//!   without losing or closing the open reply draft.
//! - Late-arriving summaries never auto-flip an already-opened Full thread.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use inbox_api::{
    ActionKind, AplosJob, ContentState, DecidedBy, HeroBookingKind, HeroFact, HeroPackageStage,
    HeroTotalKind, Key, ReaderMessage, ReaderPage, SidebarBucket, SummaryEligibility, SummaryFact,
    TextState, ThreadSummary, ThreadTriage, TriageState, format_date_only_utc, format_hero_wall,
    format_hero_wall_iso, format_hero_wall_then,
};
use inbox_core::settings::ThreadReadMode;
use inbox_core::time::LocalClock;
use rune::{El, Icon, Span, Tx, col, el, icon, rich, row, text};
use rune_kit::Kit;

use super::{
    CARD_R, SPACE, bleed, card_hover, card_ink, card_pad, file_name, file_size, kind, reach_width,
    sender_name,
};
use crate::host::Host;
use crate::layout::ReaderLook;
use crate::mail::quote;
use crate::mail::smart::Act as SmartAct;
use crate::mail::{Event, Mail, files, key_str};
use crate::parts::{glance, tooltip};
use crate::theme::{self, ty, weight};

/// Calm horizontal lines icon for the collapsed summary strip (never sparkles).
pub static SUMMARY_LINES: Icon = Icon {
    name: "inbox-summary-lines",
    view: 16.0,
    body: r#"<path d="M2.5 4.25H13.5M2.5 8H10.5M2.5 11.75H12" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Quiet external link arrow for hero action chips (`Track package`, etc.).
static EXTERNAL_ARROW: Icon = Icon {
    name: "inbox-summary-external",
    view: 16.0,
    body: r#"<path d="M5.5 3.5H12.5V10.5M12.25 3.75L4 12" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Per-thread reader view choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewMode {
    Summary,
    Full,
}

const MAX_OVERRIDES: usize = 256;

/// Height of the slim collapsed Summary / "See full email" / untriaged strips.
pub const STRIP_H: f32 = 34.0;

/// Minimum cleaned plain-text word count for a single-message email without structured
/// extracted facts (deadline, unpaid invoice, calendar RSVP) to render a reader summary.
pub const READER_SUMMARY_MIN_WORDS: usize = 110;

/// Minimum cleaned plain-text character count for a single-message email without structured
/// extracted facts to render a reader summary.
pub const READER_SUMMARY_MIN_CHARS: usize = 550;

/// Minimum compression ratio (`body_chars / summary_chars`, checked as
/// `body_chars * 2 >= summary_chars * 5`) for a single-message email without structured
/// extracted facts to render a reader summary.
pub const READER_SUMMARY_MIN_COMPRESSION: f32 = 2.5;

thread_local! {
    /// Explicit user `Summary | Full` overrides for this session, keyed by `key_str(key)`.
    static OVERRIDES: RefCell<HashMap<String, ViewMode>> = RefCell::new(HashMap::new());
    /// Order of insertion for bounded eviction of `OVERRIDES`.
    static OVERRIDE_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Latched initial open mode `(key_str, setting, in_summary)` once `ReaderPage` arrives,
    /// so a summary landing a second later never jumps an already-open Full thread.
    static OPENED_AS: RefCell<Option<(String, ThreadReadMode, bool)>> = const { RefCell::new(None) };
    /// Thread key currently holding an open inline composer, so the `false -> true` edge snaps
    /// Summary -> Full once ("Never Reply Blind") while subsequent Summary <-> Full clicks or `V`
    /// toggles work freely without being forced back to Full.
    static COMPOSER_OPEN_FOR: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Monotonic revision bumped on mode changes (hashed into `messages_v`).
    static MODE_REV: Cell<u64> = const { Cell::new(1) };
    /// Pending `"see_full"` signal keys for Wave C to flush via `AiReq::Signal`.
    static SEE_FULL_SIGNALS: RefCell<Vec<Key>> = const { RefCell::new(Vec::new()) };
}

/// Revision counter for `rune::memo("messages", ...)` invalidation.
pub fn mode_rev() -> u64 {
    MODE_REV.get()
}

fn bump_rev() {
    MODE_REV.set(MODE_REV.get().wrapping_add(1));
}

/// Drains thread keys where the user explicitly flipped from Summary to Full, for Wave C to
/// report `AiReq::Signal { key, signal: "see_full".into() }`.
pub fn take_see_full_signals() -> Vec<Key> {
    SEE_FULL_SIGNALS.with_borrow_mut(std::mem::take)
}

fn push_see_full_signal(key: &Key) {
    SEE_FULL_SIGNALS.with_borrow_mut(|v| {
        if !v.contains(key) {
            if v.len() >= 64 {
                v.remove(0);
            }
            v.push(key.clone());
        }
    });
}

fn insert_override(ks: String, mode: ViewMode) -> (bool, ViewMode) {
    let prev = OVERRIDES
        .with_borrow(|map| map.get(&ks).copied())
        .or_else(|| {
            OPENED_AS.with_borrow(|o| {
                o.as_ref().and_then(|(k, _, s)| {
                    (*k == ks).then_some(if *s { ViewMode::Summary } else { ViewMode::Full })
                })
            })
        })
        .unwrap_or(if mode == ViewMode::Summary {
            ViewMode::Full
        } else {
            ViewMode::Summary
        });
    let changed = OVERRIDES.with_borrow_mut(|map| {
        if map.get(&ks).copied() == Some(mode) {
            return false;
        }
        if !map.contains_key(&ks) {
            OVERRIDE_ORDER.with_borrow_mut(|order| {
                order.push(ks.clone());
                if order.len() > MAX_OVERRIDES {
                    let drop_k = order.remove(0);
                    map.remove(&drop_k);
                }
            });
        }
        map.insert(ks, mode);
        true
    });
    (changed, prev)
}

/// Sets the explicit view mode for `key` cleanly in one frame (matching Crypt's native
/// message fold/unfold transition, with zero scale or height-clip animation).
pub fn set_mode(key: &Key, mode: ViewMode) {
    let ks = key_str(key);
    let (changed, _) = insert_override(ks, mode);
    if changed {
        if mode == ViewMode::Full {
            push_see_full_signal(key);
        }
        bump_rev();
    }
}

/// Toggles `key` between `ViewMode::Summary` and `ViewMode::Full`, returning the new mode.
/// No-op (stays `ViewMode::Full`) on Full-by-default threads where the full summary is already
/// shown statically above the email.
pub fn toggle_mode(mail: &Mail, key: &Key, show_composer: bool) -> ViewMode {
    if !can_toggle(mail, key) {
        return ViewMode::Full;
    }
    let next = if is_summary(mail, key, show_composer) {
        ViewMode::Full
    } else {
        ViewMode::Summary
    };
    set_mode(key, next);
    next
}

/// Tracks whether the inline composer is open for `key`:
/// - On the `closed -> open` edge for `key`, snaps Summary -> Full once ("Never Reply Blind").
/// - While the composer stays open for `key`, does nothing so clicking the Summary / "See full
///   email" strips (or pressing `V` outside a text field) swaps freely without closing the draft.
/// - When the composer closes (`show_composer == false`), clears the latch so re-opening Reply
///   later will snap Summary -> Full once again.
pub fn sync_composer_open(key: &Key, show_composer: bool) {
    let ks = key_str(key);
    if show_composer {
        let just_opened = COMPOSER_OPEN_FOR.with_borrow_mut(|slot| {
            if slot.as_deref() == Some(ks.as_str()) {
                false
            } else {
                *slot = Some(ks);
                true
            }
        });
        if just_opened {
            ensure_full(key);
        }
    } else {
        COMPOSER_OPEN_FOR.with_borrow_mut(|slot| {
            if slot.is_some() {
                *slot = None;
            }
        });
    }
}

/// Ensures `key` is in `Full` view immediately ("Never Reply Blind" / Find / Message step / Print).
/// Returns `true` if the thread was previously in `Summary` mode.
pub fn ensure_full(key: &Key) -> bool {
    let ks = key_str(key);
    let was_summary = OVERRIDES.with_borrow(|m| m.get(&ks).copied()) == Some(ViewMode::Summary)
        || (OVERRIDES.with_borrow(|m| !m.contains_key(&ks))
            && OPENED_AS.with_borrow(|o| o.as_ref().is_some_and(|(k, _, s)| *k == ks && *s)));
    let (changed, _) = insert_override(ks, ViewMode::Full);
    if was_summary {
        push_see_full_signal(key);
    }
    if changed {
        bump_rev();
    }
    was_summary
}

/// Returns the cleaned plain-text body (quoted history, signatures, and legal footers folded out)
/// for a single message, or `None` while the full text is still loading so a truncated ~220-char
/// preview never falsely suppresses a long email's summary.
fn cleaned_single_message_body(m: &ReaderMessage) -> Option<String> {
    if let Some(t) = m.header.text.as_deref()
        && !t.trim().is_empty()
    {
        let split = quote::split(t);
        let shown = split
            .shown
            .iter()
            .map(|b| b.text.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        return Some(if shown.is_empty() { t.trim().to_owned() } else { shown });
    }
    if m.content == ContentState::Loaded || m.text == TextState::NoText {
        return Some(m.header.preview.trim().to_owned());
    }
    None
}

/// Character count of the summary text the reader would display (`bullets` when >= 2, else `lead`).
fn rendered_summary_chars(summary: &ThreadSummary) -> usize {
    let bullets: Vec<&str> = summary
        .bullets
        .iter()
        .map(|b| b.trim())
        .filter(|b| !b.is_empty())
        .collect();
    if bullets.len() >= 2 {
        bullets.iter().map(|b| b.chars().count()).sum()
    } else {
        summary.lead.trim().chars().count()
    }
}

/// Whether `page`/`triage` carries a structured extracted fact that adds value beyond prose
/// (deadline/due date, unpaid bill/invoice extraction, or calendar RSVP card/fact).
fn has_structured_reader_value(page: &ReaderPage, triage: &ThreadTriage) -> bool {
    if triage.row.due_date_ms.is_some() {
        return true;
    }
    if triage.summary.as_ref().is_some_and(|s| {
        matches!(s.hero, Some(HeroFact::Total { kind: HeroTotalKind::Invoice, .. }))
    }) {
        return true;
    }
    if page.messages.iter().any(|m| m.header.invite.is_some()) {
        return true;
    }
    triage
        .row
        .row_actions
        .iter()
        .chain(&triage.reader_actions)
        .any(|a| {
            matches!(
                a.kind,
                ActionKind::PayInvoice
                    | ActionKind::RsvpAccept
                    | ActionKind::RsvpDecline
                    | ActionKind::RsvpMaybe
            )
        })
}

/// Whether a single-message thread is a sign-in / OTP verification code or magic sign-in link
/// where the short email itself *is* the fact (excluding genuine security breach alerts).
fn is_single_message_signin(page: &ReaderPage, summary: &ThreadSummary, cleaned_body: &str) -> bool {
    if matches!(summary.hero, Some(HeroFact::Code { .. })) {
        return true;
    }
    if inbox_core::signin::is_security_alert(&page.title, cleaned_body) {
        return false;
    }
    inbox_core::signin::intent(&page.title, cleaned_body)
        || inbox_core::signin::says_link(&page.title)
}

/// Whether the reader should show a summary (Summary Card or top summary strip) for `page` and
/// `triage`.
///
/// Hides redundant reader summaries on single-message emails with no structured extracted fact
/// (deadline/due date, unpaid invoice, calendar RSVP) when any of the following hold:
/// - Cleaned plain-text body is short (`<= 110` words OR `<= 550` chars),
/// - Compression ratio is low (`body_chars < 2.5 * summary_chars`), or
/// - Message is a sign-in / OTP / magic-link transactional alert.
///
/// Multi-message threads (`>= 2` messages), long high-compression single messages, and
/// structured-fact single messages continue to display their reader summary.
pub fn should_show_reader_summary(page: &ReaderPage, triage: &ThreadTriage) -> bool {
    if page.messages.iter().any(|m| m.impostor.is_some()) {
        return false;
    }
    if triage.prompt_injection_suspected {
        return false;
    }
    let Some(summary) = triage.summary.as_ref() else {
        return false;
    };
    if summary.lead.trim().is_empty() {
        return false;
    }

    // Multi-message threads always keep their summary to recap across folded replies.
    if page.messages.len() >= 2
        || page.total >= 2
        || page.earlier.is_some()
        || page.next.is_some()
    {
        return true;
    }

    // Structured extracted facts (deadline, unpaid invoice, calendar RSVP) add value beyond prose.
    if has_structured_reader_value(page, triage) {
        return true;
    }

    let Some(msg) = page.messages.first() else {
        return false;
    };
    let Some(cleaned) = cleaned_single_message_body(msg) else {
        return !is_single_message_signin(page, summary, &msg.header.preview);
    };

    if is_single_message_signin(page, summary, &cleaned) {
        return false;
    }

    let body_words = cleaned.split_whitespace().count();
    let body_chars = cleaned.chars().count();
    if body_words <= READER_SUMMARY_MIN_WORDS || body_chars <= READER_SUMMARY_MIN_CHARS {
        return false;
    }

    let summary_chars = rendered_summary_chars(summary);
    if summary_chars == 0 || body_chars.saturating_mul(2) < summary_chars.saturating_mul(5) {
        return false;
    }

    true
}

/// Returns the valid `ThreadTriage` for `key` if a non-empty summary adds value and is safe to
/// display in the reader.
pub fn eligible_triage<'a>(mail: &'a Mail, key: &Key) -> Option<&'a ThreadTriage> {
    let page = mail.reader().page.as_ref().filter(|p| p.key == *key)?;
    if guess_unasked(mail, page) { None } else { eligible_triage_for_page(page) }
}

/// Whether the summary of `page` is only this computer's, for a person who has AI off. It's a line of
/// the message said again over it, so the message stands alone; what was read as a fact (a parcel, a
/// code, a total) still has its card on the message (`glance::card`).
fn guess_unasked(mail: &Mail, page: &ReaderPage) -> bool {
    !mail.ai.sorts_new_mail() && page.triage.as_ref().is_some_and(|t| crate::parts::rows::guessed_here(&t.row))
}

fn eligible_triage_for_page(page: &ReaderPage) -> Option<&ThreadTriage> {
    let triage = page.triage.as_ref()?;
    should_show_reader_summary(page, triage).then_some(triage)
}

/// Whether `page` defaults to opening in Summary mode under `setting`.
///
/// Threads where this is `false` send the user straight to the full email on open (short human
/// mail, Newsletters, New people under `Smart`; any thread under `ThreadReadMode::Full`; impostor,
/// prompt-injection, or untriaged threads). Those threads render their full summary statically
/// above the email and disable Summary <-> Full toggling.
fn default_opens_in_summary_for_page(setting: ThreadReadMode, page: &ReaderPage) -> bool {
    let Some(triage) = eligible_triage_for_page(page) else {
        return false;
    };
    let has_impostor = page.messages.iter().any(|m| m.impostor.is_some());
    let human_chars = estimate_human_chars(page, triage);
    compute_default_in_summary(setting, Some(triage), has_impostor, human_chars)
}

/// Whether `key` defaults to opening in Summary mode under the user's current `ThreadReadMode`.
pub fn default_opens_in_summary(mail: &Mail, key: &Key) -> bool {
    let Some(page) = mail.reader().page.as_ref().filter(|p| p.key == *key) else {
        return false;
    };
    !guess_unasked(mail, page) && default_opens_in_summary_for_page(mail.settings().thread_read_mode, page)
}

/// Whether `key` supports toggling between the Summary Card and Full email views (clicking the
/// summary strip or pressing `V`). True only for Summary-first threads.
pub fn can_toggle(mail: &Mail, key: &Key) -> bool {
    default_opens_in_summary(mail, key)
}

/// Whether `key` has an interactive Summary <-> Full toggle (used by `V` shortcut guards).
/// To check whether a thread has any displayable summary (including static summaries on
/// Full-by-default threads), use [`eligible_triage`].
pub fn has_summary(mail: &Mail, key: &Key) -> bool {
    can_toggle(mail, key)
}

/// Pure decision helper matching `ThreadReadMode::opens_in_summary`.
pub fn compute_default_in_summary(
    mode: ThreadReadMode,
    triage: Option<&ThreadTriage>,
    has_impostor: bool,
    human_chars: Option<usize>,
) -> bool {
    if has_impostor {
        return false;
    }
    let Some(triage) = triage else {
        return false;
    };
    if triage.prompt_injection_suspected {
        return false;
    }
    let Some(summary) = triage.summary.as_ref() else {
        return false;
    };
    if summary.lead.trim().is_empty() {
        return false;
    }
    let full_first = triage.row.bucket == SidebarBucket::Newsletters
        || matches!(triage.row.job, AplosJob::NewPerson | AplosJob::Read);
    let effective_human_chars = match summary.eligibility {
        SummaryEligibility::Skip => Some(0),
        SummaryEligibility::Recommended
            if !matches!(triage.row.job, AplosJob::Ask | AplosJob::NewPerson) =>
        {
            None
        }
        _ => human_chars,
    };
    mode.opens_in_summary(true, effective_human_chars, full_first)
}

/// Estimates visible unquoted character length for human mail, or `None` for machine mail.
fn estimate_human_chars(page: &ReaderPage, triage: &ThreadTriage) -> Option<usize> {
    let newest = page.messages.iter().rev().find(|m| !m.from_me).or_else(|| page.messages.last())?;
    let is_human_job = matches!(triage.row.job, AplosJob::Ask | AplosJob::NewPerson);
    let looks_automated = newest.header.automated.is_some() || newest.header.unsubscribe.is_some();
    if !is_human_job && looks_automated {
        return None;
    }
    if !is_human_job && triage.summary.as_ref().is_some_and(|s| s.eligibility == SummaryEligibility::Recommended) {
        return None;
    }
    let visible = match newest.header.text.as_deref() {
        Some(t) if !t.trim().is_empty() => {
            let split = quote::split(t);
            split.shown.iter().map(|b| b.text.chars().count()).sum()
        }
        _ => newest.header.preview.chars().count(),
    };
    Some(visible)
}

/// Whether `key` should currently render in `Summary` mode.
///
/// Enforces:
/// - Full-by-default threads (`!default_opens_in_summary`) NEVER enter `Summary` mode; they
///   render their entire summary statically above the full email.
/// - On Summary-first threads, explicit user choice (`OVERRIDES`) always wins, including while
///   inline compose is active (initial composer open snaps to Full once via `sync_composer_open`
///   / `ensure_full`).
/// - No auto-flip after open: once a loaded `ReaderPage` opens without a summary, a summary
///   landing later does not auto-flip the open page out from under the user.
pub fn is_summary(mail: &Mail, key: &Key, _show_composer: bool) -> bool {
    let Some(page) = mail.reader().page.as_ref().filter(|p| p.key == *key) else {
        return false;
    };
    let setting = mail.settings().thread_read_mode;
    let ks = key_str(key);
    if guess_unasked(mail, page) || !default_opens_in_summary_for_page(setting, page) {
        // Latch `Full` once the page is loaded without a summary (or when it opens in Full by
        // default) so late-arriving triage does not cause a layout jump.
        OPENED_AS.with_borrow_mut(|o| {
            if o.as_ref().is_none_or(|(k, m, _)| *k != ks || *m != setting) {
                *o = Some((ks, setting, false));
            }
        });
        return false;
    }
    if let Some(mode) = OVERRIDES.with_borrow(|m| m.get(&ks).copied()) {
        return mode == ViewMode::Summary;
    }
    OPENED_AS.with_borrow_mut(|o| {
        if let Some((k, m, latched)) = o.as_ref()
            && *k == ks
            && *m == setting
        {
            return *latched;
        }
        *o = Some((ks, setting, true));
        true
    })
}

/// Formats a calm, understated triage provenance badge from `state`, `model`, and `decided_by`.
pub fn format_provenance(triage: &ThreadTriage) -> Option<String> {
    if triage.row.state == TriageState::Stale {
        return Some("Updating…".to_owned());
    }
    let model = triage.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    // Real mail sorted on this device is seeded too, but no model decided it.
    let by_model = matches!(triage.row.decided_by, DecidedBy::Decisions | DecidedBy::Thinking);
    if model == Some("aplos-demo-seed-v1") || (triage.row.state == TriageState::Seeded && by_model) {
        return Some("Sorted · Demo".to_owned());
    }
    match triage.row.decided_by {
        DecidedBy::Decisions | DecidedBy::Thinking => {
            let provider = match model {
                Some(m) => {
                    let lower = m.to_ascii_lowercase();
                    let base = lower.rsplit('/').next().unwrap_or(&lower);
                    if base.starts_with("gemini") || lower.starts_with("google/") {
                        "Gemini"
                    } else if base.starts_with("claude") || lower.starts_with("anthropic/") {
                        "Claude"
                    } else if base.starts_with("gpt")
                        || base.starts_with("o1")
                        || base.starts_with("o3")
                        || base.starts_with("o4")
                        || base.starts_with("chatgpt")
                        || lower.starts_with("openai/")
                    {
                        "OpenAI"
                    } else {
                        "AI"
                    }
                }
                None => "AI",
            };
            Some(format!("Sorted by {provider}"))
        }
        DecidedBy::Heuristic | DecidedBy::Facts => Some("Heuristic".to_owned()),
        DecidedBy::KindMemory => Some("Learned rule".to_owned()),
        DecidedBy::User => Some("Sorted by you".to_owned()),
        DecidedBy::Unknown => None,
    }
}

/// Formats the due-date badge value (`"Today"`, `"Tomorrow"`, `"Thu"`, or `"Jan 5"`).
/// When `due_date_only` is true, renders strictly from the UTC civil day with zero timezone shift
/// and never fabricates a synthetic clock time.
pub fn format_due_chip_value(due_ms: i64, due_date_only: bool, clock: &LocalClock) -> String {
    if due_date_only {
        const DAY_MS: i64 = 86_400_000;
        const SHORT_DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let today_days = clock.today();
        let due_days = due_ms.div_euclid(DAY_MS);
        match due_days - today_days {
            0 => "Today".to_owned(),
            1 => "Tomorrow".to_owned(),
            2..=6 => {
                // 1970-01-01 was Thursday (4).
                let dow = (due_days + 4).rem_euclid(7) as usize;
                SHORT_DAYS[dow].to_owned()
            }
            _ => format_date_only_utc(due_ms),
        }
    } else {
        clock.when(due_ms)
    }
}

/// Formats the due-date pill label (`"Due Jan 5"` when `due_date_only`, else `"Due <when>"`).
/// When `due_date_only` is true, renders the UTC civil date (`"Due Jan 5"`) with zero timezone
/// shift and no synthetic clock time.
pub fn format_due_badge(due_ms: i64, due_date_only: bool, clock: &LocalClock) -> String {
    if due_date_only {
        format!("Due {}", format_date_only_utc(due_ms))
    } else {
        format!("Due {}", clock.when(due_ms))
    }
}

/// Live freshness state for a `HeroFact::Code`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeStatus {
    pub fresh: bool,
    /// Optional countdown note such as `"expires in 12 min"` when fresh with a stated expiry.
    pub expiry_note: Option<String>,
}

/// Whether a `HeroFact::Code` may still work at `now_ms`, and how long it says it has. It's expired
/// once the time its mail says is over (`inbox_core::signin::Life`), however long that is, or an hour
/// after it came when it says none; never while what it says can't be read.
pub fn code_status(now_ms: i64, date_ms: i64, life: inbox_core::signin::Life) -> CodeStatus {
    use inbox_core::signin::{AHEAD_MS, Stops};
    let age = now_ms.saturating_sub(date_ms);
    let fresh = age >= -AHEAD_MS
        && match life.stops {
            Stops::Unsaid => age < crate::mail::smart::CODE_FRESH_MS,
            Stops::After(ms) => age < ms,
            Stops::Unclear => true,
        };
    // Told in minutes, so only in its last hour.
    let left = life.told.filter(|_| fresh).map(|ms| ms - age).filter(|left| (1..=3_600_000).contains(left));
    CodeStatus { fresh, expiry_note: left.map(|left| format!("expires in {} min", (left + 59_999) / 60_000)) }
}

/// What a code's mail says of when it stops working: its whole `text`, when that is here, and how long
/// the row says it has, which the engine may have read in its HTML. From a preview alone nothing is
/// known to be over: the rest may give it longer.
pub(crate) fn code_life(text: Option<&str>, preview: &str, row: Option<i64>) -> inbox_core::signin::Life {
    use inbox_core::signin::{Life, Stops, life};
    let read = life(text.unwrap_or(preview));
    match (text, row.filter(|ms| *ms > 0)) {
        (None, _) => Life { stops: Stops::Unclear, ..read },
        (Some(_), Some(ms)) if read.stops == Stops::Unsaid => Life { stops: Stops::After(ms), told: Some(ms) },
        _ => read,
    }
}

/// Resolves `CodeStatus` for `page`/`triage` using the provenance (or newest external) message's
/// timestamp and what the message says of when it stops working (else `Summary.signin`).
pub(crate) fn code_status_for_page(
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    triage: &ThreadTriage,
) -> CodeStatus {
    let msg = triage
        .summary
        .as_ref()
        .and_then(|s| s.provenance_msg_id.as_deref())
        .and_then(|id| page.messages.iter().find(|m| m.header.id == id))
        .or_else(|| page.messages.iter().rev().find(|m| !m.from_me))
        .or_else(|| page.messages.last());
    let Some(m) = msg else {
        return CodeStatus { fresh: true, expiry_note: None };
    };
    let date_ms = m.header.date;
    let row = mail.summary(key).and_then(|s| s.signin.as_ref()?.expires).map(|at| at - date_ms);
    let life = code_life(m.header.text.as_deref().filter(|_| !m.header.clipped), &m.header.preview, row);
    code_status(mail.clock().now_ms, date_ms, life)
}

fn hero_glyph(hero: &HeroFact) -> &'static Icon {
    match hero {
        HeroFact::Code { .. } => &glance::KEY,
        HeroFact::Package { .. } => &glance::PACKAGE,
        HeroFact::Flight { .. } => &glance::PLANE,
        HeroFact::Booking { .. } => &glance::TICKET,
        HeroFact::Total { .. } => &glance::RECEIPT,
    }
}

fn package_stage_words(stage: HeroPackageStage) -> &'static str {
    match stage {
        HeroPackageStage::Preparing => "Preparing to ship",
        HeroPackageStage::Shipped => "On its way",
        HeroPackageStage::OutForDelivery => "Out for delivery",
        HeroPackageStage::Delivered => "Delivered",
        HeroPackageStage::Problem => "Delivery problem",
    }
}

fn booking_kind_words(kind: HeroBookingKind) -> &'static str {
    match kind {
        HeroBookingKind::Event => "Event booking",
        HeroBookingKind::Restaurant => "Table booking",
        HeroBookingKind::Hotel => "Hotel booking",
    }
}

fn spaced_code(code: &str) -> String {
    code.chars().map(String::from).collect::<Vec<_>>().join(" ")
}

/// Compact 1-line hero summary prefix for `compact_strip` (Full mode's slim top Summary card).
/// Returns `None` for an expired `HeroFact::Code` so stale codes don't take over the strip.
pub fn compact_hero_label(hero: &HeroFact, clock: &LocalClock, code_fresh: bool) -> Option<String> {
    match hero {
        HeroFact::Code { code, .. } => {
            if !code_fresh || code.trim().is_empty() {
                return None;
            }
            Some(format!("Code {}", code.trim()))
        }
        HeroFact::Total { kind, amount, due, .. } => {
            let kind_word = match kind {
                HeroTotalKind::Invoice => "invoice",
                HeroTotalKind::Receipt => "receipt",
                HeroTotalKind::Refund => "refund",
            };
            match (kind, due) {
                (HeroTotalKind::Invoice, Some(d)) => {
                    Some(format!("{amount} {kind_word} · due {}", format_hero_wall(d, clock)))
                }
                (_, Some(d)) => Some(format!("{amount} {kind_word} · {}", format_hero_wall(d, clock))),
                (_, None) => Some(format!("{amount} {kind_word}")),
            }
        }
        HeroFact::Flight { number, from, to, .. } => {
            let from = from.trim();
            let to = to.trim();
            if !from.is_empty() && !to.is_empty() {
                Some(format!("{number} · {from} → {to}"))
            } else {
                Some(format!("Flight {number}"))
            }
        }
        HeroFact::Package { stage, carrier, .. } => {
            let st = package_stage_words(*stage);
            match carrier.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                Some(c) => Some(format!("{st} · {c}")),
                None => Some(st.to_owned()),
            }
        }
        HeroFact::Booking { kind, name, starts, .. } => {
            let base = if !name.trim().is_empty() {
                name.trim()
            } else {
                booking_kind_words(*kind)
            };
            match starts {
                Some(s) => Some(format!("{base} · {}", format_hero_wall(s, clock))),
                None => Some(base.to_owned()),
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct HeroButton {
    key: &'static str,
    label: String,
    spoken: String,
    act: SmartAct,
}

#[derive(Clone, Debug, PartialEq)]
struct HeroDisplay {
    title: String,
    a11y_label: String,
    lines: Vec<String>,
    quiet: Vec<String>,
    buttons: Vec<HeroButton>,
    is_code: bool,
    muted_expired: bool,
}

fn build_hero_display(
    hero: &HeroFact,
    key: &Key,
    clock: &LocalClock,
    code_st: &CodeStatus,
) -> HeroDisplay {
    match hero {
        HeroFact::Code { code, for_what, .. } => {
            let spelled = spaced_code(code);
            let service = for_what.as_deref().map(str::trim).filter(|s| !s.is_empty());
            if code_st.fresh {
                let mut meta_parts: Vec<String> = Vec::new();
                if let Some(svc) = service {
                    meta_parts.push(svc.to_owned());
                }
                meta_parts.push("Sign-in code".to_owned());
                if let Some(exp) = &code_st.expiry_note {
                    meta_parts.push(exp.clone());
                }
                HeroDisplay {
                    title: code.clone(),
                    a11y_label: format!("Sign-in code {spelled}"),
                    lines: vec![],
                    quiet: vec![meta_parts.join(" · ")],
                    buttons: vec![HeroButton {
                        key: "summary-hero-copy",
                        label: glance::COPY_CODE.to_owned(),
                        spoken: format!("Copy the code {spelled}"),
                        act: SmartAct::CopyCode(key.clone(), code.clone()),
                    }],
                    is_code: true,
                    muted_expired: false,
                }
            } else {
                let quiet = match service {
                    Some(svc) => format!("{svc} · Sign-in code · expired"),
                    None => "Sign-in code · expired".to_owned(),
                };
                HeroDisplay {
                    title: code.clone(),
                    a11y_label: format!("Expired sign-in code {spelled}"),
                    lines: vec![],
                    quiet: vec![quiet],
                    buttons: vec![],
                    is_code: true,
                    muted_expired: true,
                }
            }
        }
        HeroFact::Total { kind, amount, due, reference, .. } => {
            let kind_word = match kind {
                HeroTotalKind::Receipt => "Receipt",
                HeroTotalKind::Invoice => "Invoice",
                HeroTotalKind::Refund => "Refund",
            };
            let title = format!("{amount} · {kind_word}");
            let mut quiet_parts = Vec::new();
            if let Some(d) = due {
                let prefix = if *kind == HeroTotalKind::Invoice { "Due " } else { "" };
                quiet_parts.push(format!("{prefix}{}", format_hero_wall(d, clock)));
            }
            let ref_clean = reference.as_deref().map(str::trim).filter(|r| !r.is_empty());
            if let Some(r) = ref_clean {
                match kind {
                    HeroTotalKind::Invoice => quiet_parts.push(format!("Invoice {r}")),
                    _ => quiet_parts.push(format!("Order {r}")),
                }
            }
            let mut buttons = Vec::new();
            if let Some(r) = ref_clean {
                let (btn_lbl, notice_what) = if *kind == HeroTotalKind::Invoice {
                    ("Copy invoice #", "Invoice number")
                } else {
                    ("Copy reference", "Reference")
                };
                buttons.push(HeroButton {
                    key: "summary-hero-copy",
                    label: btn_lbl.to_owned(),
                    spoken: format!("Copy {notice_what} {r}"),
                    act: SmartAct::Copy(r.to_owned(), notice_what),
                });
            }
            HeroDisplay {
                title,
                a11y_label: format!("{kind_word}: {amount}"),
                lines: vec![],
                quiet: (!quiet_parts.is_empty())
                    .then(|| quiet_parts.join(" · "))
                    .into_iter()
                    .collect(),
                buttons,
                is_code: false,
                muted_expired: false,
            }
        }
        HeroFact::Package { stage, carrier, item, number, arrives, link } => {
            let st = package_stage_words(*stage);
            let carrier_clean = carrier.as_deref().map(str::trim).filter(|c| !c.is_empty());
            let title = match carrier_clean {
                Some(c) => format!("{st} · {c}"),
                None => st.to_owned(),
            };
            let mut lines = Vec::new();
            if *stage != HeroPackageStage::Delivered
                && let Some(a) = arrives
            {
                lines.push(format!("Arrives {}", format_hero_wall(a, clock)));
            }
            if let Some(it) = item.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                lines.push(it.to_owned());
            }
            let num_clean = number.as_deref().map(str::trim).filter(|n| !n.is_empty());
            let quiet = num_clean
                .map(|n| format!("Tracking {n}"))
                .into_iter()
                .collect();
            let mut buttons = Vec::new();
            if let Some(u) = link.as_deref().map(str::trim).filter(|u| crate::parts::chips::is_safe_https_url(u)) {
                buttons.push(HeroButton {
                    key: "summary-hero-open",
                    label: "Track package".to_owned(),
                    spoken: "Track package (opens in the browser)".to_owned(),
                    act: SmartAct::Open(u.to_owned()),
                });
            }
            if let Some(n) = num_clean {
                buttons.push(HeroButton {
                    key: "summary-hero-copy",
                    label: "Copy number".to_owned(),
                    spoken: "Copy the tracking number".to_owned(),
                    act: SmartAct::Copy(n.to_owned(), "Tracking number"),
                });
            }
            HeroDisplay {
                a11y_label: format!("Package: {title}"),
                title,
                lines,
                quiet,
                buttons,
                is_code: false,
                muted_expired: false,
            }
        }
        HeroFact::Flight { number, airline, from, to, departs, arrives, confirmation, .. } => {
            let from_c = from.trim();
            let to_c = to.trim();
            let title = if !from_c.is_empty() && !to_c.is_empty() {
                format!("{number} · {from_c} → {to_c}")
            } else {
                format!("Flight {number}")
            };
            let mut lines = Vec::new();
            match (departs, arrives) {
                (Some(d), Some(a)) => lines.push(format!(
                    "Leaves {} · arrives {}",
                    format_hero_wall(d, clock),
                    format_hero_wall_then(Some(d), a, clock)
                )),
                (Some(d), None) => lines.push(format!("Leaves {}", format_hero_wall(d, clock))),
                (None, Some(a)) => lines.push(format!("Arrives {}", format_hero_wall(a, clock))),
                (None, None) => {}
            }
            let airline_c = airline.as_deref().map(str::trim).filter(|a| !a.is_empty());
            let conf_c = confirmation.as_deref().map(str::trim).filter(|c| !c.is_empty());
            let quiet_str = match (airline_c, conf_c) {
                (Some(a), Some(c)) => format!("{a} · confirmation {c}"),
                (None, Some(c)) => format!("Confirmation {c}"),
                (Some(a), None) => a.to_owned(),
                (None, None) => String::new(),
            };
            let buttons = conf_c
                .map(|c| HeroButton {
                    key: "summary-hero-copy",
                    label: "Copy confirmation".to_owned(),
                    spoken: "Copy the confirmation".to_owned(),
                    act: SmartAct::Copy(c.to_owned(), "Confirmation"),
                })
                .into_iter()
                .collect();
            HeroDisplay {
                a11y_label: format!("Flight: {title}"),
                title,
                lines,
                quiet: (!quiet_str.is_empty()).then_some(quiet_str).into_iter().collect(),
                buttons,
                is_code: false,
                muted_expired: false,
            }
        }
        HeroFact::Booking { kind, name, starts, ends, place, confirmation, .. } => {
            let kind_word = booking_kind_words(*kind);
            let name_c = name.trim();
            let title = if !name_c.is_empty() {
                name_c.to_owned()
            } else {
                kind_word.to_owned()
            };
            let mut lines = Vec::new();
            match (starts, ends) {
                (Some(s), Some(e)) => lines.push(format!(
                    "{} to {}",
                    format_hero_wall(s, clock),
                    format_hero_wall_then(Some(s), e, clock)
                )),
                (Some(s), None) => lines.push(format_hero_wall(s, clock)),
                _ => {}
            }
            if let Some(p) = place.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
                lines.push(p.to_owned());
            }
            let conf_c = confirmation.as_deref().map(str::trim).filter(|c| !c.is_empty());
            let quiet_str = match (!name_c.is_empty(), conf_c) {
                (true, Some(c)) => format!("{kind_word} · confirmation {c}"),
                (false, Some(c)) => format!("Confirmation {c}"),
                (true, None) => kind_word.to_owned(),
                (false, None) => String::new(),
            };
            let buttons = conf_c
                .map(|c| HeroButton {
                    key: "summary-hero-copy",
                    label: "Copy confirmation".to_owned(),
                    spoken: "Copy the confirmation".to_owned(),
                    act: SmartAct::Copy(c.to_owned(), "Confirmation"),
                })
                .into_iter()
                .collect();
            HeroDisplay {
                a11y_label: format!("{kind_word}: {title}"),
                title,
                lines,
                quiet: (!quiet_str.is_empty()).then_some(quiet_str).into_iter().collect(),
                buttons,
                is_code: false,
                muted_expired: false,
            }
        }
    }
}

fn norm_fact_token(s: &str) -> String {
    s.trim()
        .trim_start_matches('#')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Returns `true` when `fact` repeats a value already surfaced in `hero`, so `summary_card`
/// doesn't echo the exact same amount, due date, code, tracking number, or confirmation right
/// underneath the hero block.
pub fn fact_duplicated_by_hero(fact: &SummaryFact, hero: &HeroFact, clock: &LocalClock) -> bool {
    let label = fact.label.trim().to_ascii_lowercase();
    let val = norm_fact_token(&fact.value);
    if val.is_empty() {
        return false;
    }
    match hero {
        HeroFact::Code { code, .. } => {
            val == norm_fact_token(code)
                || matches!(label.as_str(), "code" | "verification code" | "sign-in code" | "passcode" | "otp")
        }
        HeroFact::Total { amount, due, reference, .. } => {
            if val == norm_fact_token(amount) {
                return true;
            }
            if let Some(r) = reference
                && val == norm_fact_token(r)
            {
                return true;
            }
            if let Some(d) = due {
                if matches!(label.as_str(), "due" | "due date") {
                    return true;
                }
                if val == norm_fact_token(&format_hero_wall(d, clock))
                    || val == norm_fact_token(&format_hero_wall_iso(d))
                {
                    return true;
                }
            }
            false
        }
        HeroFact::Package { stage, carrier, item, number, arrives, .. } => {
            if val == norm_fact_token(package_stage_words(*stage)) || label == "status" {
                return true;
            }
            if let Some(n) = number
                && val == norm_fact_token(n)
            {
                return true;
            }
            if let Some(c) = carrier
                && val == norm_fact_token(c)
            {
                return true;
            }
            if let Some(it) = item
                && val == norm_fact_token(it)
            {
                return true;
            }
            if let Some(a) = arrives
                && (val == norm_fact_token(&format_hero_wall(a, clock))
                    || val == norm_fact_token(&format_hero_wall_iso(a)))
            {
                return true;
            }
            false
        }
        HeroFact::Flight { number, airline, from, to, confirmation, .. } => {
            if val == norm_fact_token(number)
                || (label == "flight" && val.contains(&norm_fact_token(number)))
            {
                return true;
            }
            if let Some(a) = airline
                && val == norm_fact_token(a)
            {
                return true;
            }
            if let Some(c) = confirmation
                && val == norm_fact_token(c)
            {
                return true;
            }
            if !from.is_empty()
                && !to.is_empty()
                && label == "route"
                && val.contains(&norm_fact_token(from))
                && val.contains(&norm_fact_token(to))
            {
                return true;
            }
            false
        }
        HeroFact::Booking { name, place, confirmation, .. } => {
            if !name.trim().is_empty() && val == norm_fact_token(name) {
                return true;
            }
            if let Some(p) = place
                && val == norm_fact_token(p)
            {
                return true;
            }
            if let Some(c) = confirmation
                && val == norm_fact_token(c)
            {
                return true;
            }
            false
        }
    }
}

fn hero_action_button<S: Host>(k: &Kit, btn: HeroButton) -> El {
    let i = theme::ink(k.dark);
    let glyph = match btn.act {
        SmartAct::Open(_) => &EXTERNAL_ARROW,
        _ => &glance::COPY,
    };
    let event = Event::Glance(btn.act);
    let chip = row()
        .key(btn.key.to_owned())
        .role("button")
        .label(btn.spoken)
        .h(26.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(theme::craft::CELL)
        .fill(i.well)
        .border(1.0, i.rule)
        .hover(card_hover(k.dark))
        .press(i.pressed)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 12.0).color(i.muted).a11y_hidden())
        .child(text(btn.label).font(weight(ty::META, 520.0)).color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx));
    k.interactive(theme::craft::press(chip))
}

fn due_well_chip(k: &Kit, label: Option<&str>, value: String) -> El {
    let i = theme::ink(k.dark);
    let mut chip = row()
        .key("summary-due")
        .h(22.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .shrink()
        .radius(6.0)
        .fill(i.well)
        .border(1.0, i.rule);
    if let Some(lbl) = label {
        chip = chip.child(text(lbl).font(ty::META).color(i.faint));
    }
    chip.child(text(value).font(weight(ty::META, 520.0)).color(i.text))
}

#[allow(clippy::too_many_arguments)]
fn hero_fact_block<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    triage: &ThreadTriage,
    hero: &HeroFact,
    look: ReaderLook,
    due_chip: Option<El>,
    file_chips: Vec<El>,
) -> El {
    let i = theme::ink(k.dark);
    let code_st = if matches!(hero, HeroFact::Code { .. }) {
        code_status_for_page(mail, key, page, triage)
    } else {
        CodeStatus { fresh: true, expiry_note: None }
    };
    let mut hd = build_hero_display(hero, key, mail.clock(), &code_st);
    // Avoid duplicating "Due ..." in the quiet metadata line when the top-right Due chip shows it.
    if due_chip.is_some()
        && let HeroFact::Total { kind: HeroTotalKind::Invoice, reference, .. } = hero
    {
        hd.quiet = reference
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(|r| format!("Invoice {r}"))
            .into_iter()
            .collect();
    }
    let title_font = weight(look.body, 600.0);
    let title_font = if hd.is_code {
        title_font.features("'tnum' 1")
    } else {
        title_font
    };

    let mut chip_items: Vec<El> = hd
        .buttons
        .into_iter()
        .take(2)
        .map(|b| hero_action_button::<S>(k, b))
        .collect();
    chip_items.extend(file_chips);
    let chips_row = (!chip_items.is_empty()).then(|| {
        row()
            .key("summary-hero-buttons")
            .w_full()
            .gap(6.0)
            .pt(8.0)
            .center_y()
            .flex_wrap()
            .children(chip_items)
    });

    let title_row = row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(
            text(hd.title)
                .key("summary-hero-title")
                .font(title_font)
                .color(if hd.muted_expired { i.faint } else { i.text })
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .selectable(true)
                .selection_color(k.selection()),
        )
        .children(due_chip);

    row()
        .key("summary-hero")
        .role("group")
        .label(hd.a11y_label)
        .w_full()
        .gap(12.0)
        .items_start()
        .child(
            row()
                .h(look.body.line_height)
                .center_y()
                .child(
                    icon(hero_glyph(hero), 15.0)
                        .color(if hd.muted_expired { i.faint } else { i.muted })
                        .a11y_hidden(),
                ),
        )
        .child(
            col()
                .gap(3.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(title_row)
                .children(hd.lines.into_iter().enumerate().map(|(n, l)| {
                    text(l)
                        .key(format!("summary-hero-line-{n}"))
                        .font(look.body)
                        .color(i.body)
                        .wrap()
                        .w_full()
                }))
                .children(hd.quiet.into_iter().enumerate().map(|(n, l)| {
                    text(l)
                        .key(format!("summary-hero-quiet-{n}"))
                        .font(ty::UI)
                        .color(if hd.muted_expired { i.faint } else { i.muted })
                        .wrap()
                        .w_full()
                }))
                .children(chips_row),
        )
}

/// Inner content of the interactive 1-line Summary strip shown on Summary-first threads when
/// reading in `Full` mode. Uses a concise `"Summary ⌄"` cue instead of debug provenance.
fn compact_strip_content(
    k: &Kit,
    clock: &LocalClock,
    triage: &ThreadTriage,
    lead: &str,
    code_fresh: bool,
) -> El {
    let i = theme::ink(k.dark);
    let tail = if triage.row.state == TriageState::Stale {
        "Updating…"
    } else {
        "Summary"
    };
    let hero_prefix = triage
        .summary
        .as_ref()
        .and_then(|s| s.hero.as_ref())
        .and_then(|h| compact_hero_label(h, clock, code_fresh).map(|lbl| (hero_glyph(h), lbl)));
    let glyph = hero_prefix.as_ref().map(|(g, _)| *g).unwrap_or(&SUMMARY_LINES);

    let mut content = row()
        .w_full()
        .h(STRIP_H)
        .gap(8.0)
        .center_y()
        .child(icon(glyph, 13.0).color(i.muted).group_color(i.text).a11y_hidden());

    if let Some((_, badge)) = hero_prefix {
        content = content
            .child(
                text(badge)
                    .key("compact-strip-hero")
                    .font(weight(ty::UI, 600.0))
                    .color(i.text)
                    .max_w(190.0)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .child(text("·").font(ty::UI).color(i.faint).a11y_hidden());
    }

    content
        .child(
            text(lead.to_owned())
                .font(ty::UI)
                .color(i.muted)
                .group_color(i.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(text(tail).font(ty::META).color(i.faint).group_color(i.muted).a11y_hidden())
        .child(
            icon(&crate::icons::CHEVRON_DOWN, 11.0)
                .color(i.faint)
                .group_color(i.muted)
                .a11y_hidden(),
        )
}

/// Static, non-expandable full summary rendered above messages on Full-by-default threads
/// (short human mail, Newsletters, New people under `Smart`, or any thread under
/// `ThreadReadMode::Full`). Never truncates summary text or bullets, and omits provenance text,
/// expand chevron, hover/press/focus states, and click handlers.
pub fn static_summary_strip(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    triage: &ThreadTriage,
    look: ReaderLook,
) -> Option<El> {
    if !should_show_reader_summary(page, triage) {
        return None;
    }
    let summary = triage.summary.as_ref()?;
    let lead = summary.lead.trim();
    let bullets: Vec<&str> = summary
        .bullets
        .iter()
        .map(|b| b.trim())
        .filter(|b| !b.is_empty())
        .collect();
    if lead.is_empty() && bullets.is_empty() {
        return None;
    }

    let i = theme::ink(k.dark);
    let clock = mail.clock();
    let code_fresh = summary
        .hero
        .as_ref()
        .is_none_or(|h| !matches!(h, HeroFact::Code { .. }) || code_status_for_page(mail, key, page, triage).fresh);
    let hero_prefix = summary
        .hero
        .as_ref()
        .and_then(|h| compact_hero_label(h, clock, code_fresh).map(|lbl| (hero_glyph(h), lbl)));
    let glyph = hero_prefix.as_ref().map(|(g, _)| *g).unwrap_or(&SUMMARY_LINES);
    let has_hero_prefix = hero_prefix.is_some();

    let hero_includes_due = matches!(
        summary.hero.as_ref(),
        Some(HeroFact::Total { kind: HeroTotalKind::Invoice, due: Some(_), .. })
    );
    let due_chip = (!hero_includes_due)
        .then_some(triage.row.due_date_ms)
        .flatten()
        .map(|ms| due_well_chip(k, Some("Due"), format_due_chip_value(ms, triage.row.due_date_only, clock)));

    let has_bullets = bullets.len() >= 2;
    let body = if has_bullets {
        let mut list = col()
            .key("static-summary-bullets")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(5.0);
        if let Some((_, badge)) = hero_prefix {
            list = list.child(
                text(badge)
                    .key("static-summary-hero")
                    .font(weight(ty::UI, 600.0))
                    .color(i.text)
                    .wrap()
                    .w_full()
                    .selectable(true)
                    .selection_color(k.selection()),
            );
        }
        for (idx, item) in bullets.into_iter().enumerate() {
            list = list.child(
                row()
                    .key(format!("static-summary-bullet-{idx}"))
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(text("•").font(ty::UI).color(i.faint).a11y_hidden())
                    .child(
                        text(item.to_owned())
                            .font(ty::UI)
                            .color(i.muted)
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .selectable(true)
                            .selection_color(k.selection()),
                    ),
            );
        }
        list
    } else if let Some((_, badge)) = hero_prefix {
        if lead.is_empty() {
            text(badge)
                .key("static-summary-lead")
                .font(weight(ty::UI, 600.0))
                .color(i.text)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .selectable(true)
                .selection_color(k.selection())
        } else {
            let shown = format!("{badge} · {lead}");
            let sep_start = badge.len();
            let sep_end = sep_start + " · ".len();
            let spans = vec![
                Span::new(0, sep_start).color(i.text).weight(600.0),
                Span::new(sep_start, sep_end).color(i.faint),
                Span::new(sep_end, shown.len()).color(i.muted),
            ];
            rich(shown, spans)
                .key("static-summary-lead")
                .font(ty::UI)
                .color(i.muted)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .selectable(true)
                .selection_color(k.selection())
        }
    } else {
        text(lead.to_owned())
            .key("static-summary-lead")
            .font(ty::UI)
            .color(i.muted)
            .wrap()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .selectable(true)
            .selection_color(k.selection())
    };

    let reach = bleed(look, 0.0);
    // Avoid a redundant `≡ •` double-marker on multi-bullet summaries unless a hero glyph heads it.
    let leading_icon = (!has_bullets || has_hero_prefix).then(|| {
        row()
            .h(ty::UI.line_height)
            .center_y()
            .shrink()
            .child(icon(glyph, 13.0).color(i.muted).a11y_hidden())
    });
    Some(
        row()
            .key("summary-static-strip")
            .role("region")
            .label("Summary")
            .w(reach_width(look, reach))
            .ml(-reach)
            .px(card_pad(look, reach))
            .py(if has_bullets { 10.0 } else { 7.5 })
            .min_h(STRIP_H)
            .mb(SPACE)
            .gap(8.0)
            .items_start()
            .radius(CARD_R)
            .fill(card_ink(k.dark))
            .children(leading_icon)
            .child(body)
            .children(due_chip),
    )
}

/// Summary strip rendered above messages when reading in `Full` mode and a summary exists:
/// - For **Full-by-default** threads (`!can_toggle`): renders [`static_summary_strip`] with the
///   full, unwrapped summary text / bullets and zero expand chrome or click handler.
/// - For **Summary-first** threads (`can_toggle`): renders a quiet 1-line clickable strip that
///   switches cleanly in one frame back into `Summary` mode (matching Crypt's native
///   folded-message card: no press scale, no height-clip tween).
pub fn compact_strip<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    triage: &ThreadTriage,
    look: ReaderLook,
) -> Option<El> {
    if !should_show_reader_summary(page, triage) {
        return None;
    }
    if !can_toggle(mail, key) {
        return static_summary_strip(k, mail, key, page, triage, look);
    }
    let summary = triage.summary.as_ref()?;
    let lead = summary.lead.trim();
    if lead.is_empty() {
        return None;
    }
    let code_fresh = summary
        .hero
        .as_ref()
        .is_none_or(|h| !matches!(h, HeroFact::Code { .. }) || code_status_for_page(mail, key, page, triage).fresh);
    let hero_spoken = summary
        .hero
        .as_ref()
        .and_then(|h| compact_hero_label(h, mail.clock(), code_fresh));
    let spoken = match hero_spoken {
        Some(h) => format!("Summary: {h}, {lead}. Open summary view"),
        None => format!("Summary: {lead}. Open summary view"),
    };
    let i = theme::ink(k.dark);
    let reach = bleed(look, 0.0);
    let key_clone = key.clone();
    let strip = row()
        .key("summary-compact-strip")
        .role("button")
        .label(spoken)
        .expanded(false)
        .help(tooltip::unless_touch(tooltip::with_keys("Expand summary", ["V"])))
        .shortcut_hint("V")
        .w(reach_width(look, reach))
        .ml(-reach)
        .px(card_pad(look, reach))
        .h(STRIP_H)
        .mb(SPACE)
        .center_y()
        .radius(CARD_R)
        .fill(card_ink(k.dark))
        .hover(card_hover(k.dark))
        .press(i.pressed)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(compact_strip_content(k, mail.clock(), triage, lead, code_fresh))
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            tx.instant();
            set_mode(&key_clone, ViewMode::Summary);
            tx.scroll_to(super::KEY, 0.0, 0.0);
            tx.focus(super::KEY, false);
            tx.wake_at(tx.clock());
        });
    Some(k.interactive(strip))
}

/// Subtle metadata string for the slim `"See full email"` card (sender name + message count).
fn full_strip_meta(mail: &Mail, key: &Key, page: &ReaderPage) -> String {
    let latest = page
        .messages
        .iter()
        .rev()
        .find(|m| !m.from_me)
        .or_else(|| page.messages.last());
    let who = latest
        .map(|m| sender_name(mail, &key.account, m))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let count = page.messages.len();
    match (who, count) {
        (Some(w), n) if n > 1 => format!("{w} · {n} messages"),
        (Some(w), _) => w,
        (None, n) if n > 1 => format!("{n} messages"),
        (None, _) => String::new(),
    }
}

/// Inner content of the slim `"See full email"` strip (shared between steady `compact_full_strip`
/// and the animated two-card swap).
fn compact_full_strip_content(k: &Kit, meta: &str) -> El {
    let i = theme::ink(k.dark);
    let mut inner = row()
        .w_full()
        .h(STRIP_H)
        .gap(8.0)
        .center_y()
        .child(
            icon(&crate::icons::ENVELOPE, 13.0)
                .color(i.muted)
                .group_color(i.text)
                .a11y_hidden(),
        )
        .child(
            text("See full email")
                .font(ty::UI)
                .color(i.muted)
                .group_color(i.text)
                .a11y_hidden(),
        );
    if !meta.is_empty() {
        inner = inner.child(
            text(meta.to_owned())
                .font(ty::META)
                .color(i.faint)
                .group_color(i.muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        );
    } else {
        inner = inner.child(el().grow(1.0).a11y_hidden());
    }
    inner.child(
        icon(&crate::icons::CHEVRON_DOWN, 11.0)
            .color(i.faint)
            .group_color(i.muted)
            .a11y_hidden(),
    )
}

/// Slim clickable `"See full email"` card rendered directly beneath `summary_card` in Summary mode,
/// matching `compact_strip`'s exact geometry and Crypt's native folded-message card style (no press
/// scale, no height-clip tween). Clicking switches cleanly in one frame to Full.
pub fn compact_full_strip<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    look: ReaderLook,
) -> El {
    let i = theme::ink(k.dark);
    let reach = bleed(look, 0.0);
    let meta = full_strip_meta(mail, key, page);
    let spoken = if meta.is_empty() {
        "See full email".to_owned()
    } else {
        format!("See full email, {meta}")
    };
    let key_clone = key.clone();
    let strip = row()
        .key("summary-full-strip")
        .role("button")
        .label(spoken)
        .expanded(false)
        .help(tooltip::unless_touch(tooltip::with_keys("See full email", ["V"])))
        .shortcut_hint("V")
        .w(reach_width(look, reach))
        .ml(-reach)
        .px(card_pad(look, reach))
        .h(STRIP_H)
        .center_y()
        .radius(CARD_R)
        .fill(card_ink(k.dark))
        .hover(card_hover(k.dark))
        .press(i.pressed)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(compact_full_strip_content(k, &meta))
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            tx.instant();
            set_mode(&key_clone, ViewMode::Full);
            tx.focus(super::KEY, false);
            tx.wake_at(tx.clock());
        });
    k.interactive(strip)
}

/// Quiet slim bar shown above untriaged (`page.triage.is_none()` or `Pending` / `Failed`) emails
/// with a 1-click `"Sort now"` action guarded against concurrent triage runs.
pub fn untriaged_strip<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    look: ReaderLook,
) -> Option<El> {
    let state = page.triage.as_ref().map(|t| t.row.state);
    if matches!(state, Some(TriageState::Ready | TriageState::Seeded | TriageState::Stale)) {
        return None;
    }
    // With AI off a message it never saw is only a message.
    if state.is_none() && !mail.ai.sorts_new_mail() {
        return None;
    }
    let i = theme::ink(k.dark);
    let reach = bleed(look, 0.0);
    let is_pending = state == Some(TriageState::Pending);
    let is_failed = state == Some(TriageState::Failed);
    let busy = is_pending || mail.ai.retriage_in_flight.is_some();

    let status_text = if is_pending {
        "Triaging…"
    } else if is_failed && !busy {
        "The AI couldn't sort this"
    } else {
        "Not sorted yet"
    };

    let key_clone = key.clone();
    let action_btn = if busy {
        row()
            .key("triage-now-btn")
            .role("button")
            .label("Triaging conversation")
            .disabled(true)
            .h(22.0)
            .px(8.0)
            .center_y()
            .radius(theme::craft::KEYCAP)
            .fill(i.well)
            .border(1.0, i.rule)
            .opacity(0.55)
            .child(text("Triaging…").font(ty::META).color(i.faint).a11y_hidden())
    } else {
        let btn = row()
            .key("triage-now-btn")
            .role("button")
            .label("Sort now")
            .h(22.0)
            .px(8.0)
            .center_y()
            .radius(theme::craft::KEYCAP)
            .fill(i.well)
            .border(1.0, i.rule)
            .hover(card_hover(k.dark))
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(
                text("Sort now")
                    .font(ty::META)
                    .color(i.muted)
                    .group_color(i.text)
                    .a11y_hidden(),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                s.send(Event::RetriageThread(key_clone.clone()), tx);
            });
        k.interactive(theme::craft::press(btn))
    };

    Some(
        row()
            .key("untriaged-strip")
            .role("region")
            .label(status_text)
            .w(reach_width(look, reach))
            .ml(-reach)
            .px(card_pad(look, reach))
            .h(STRIP_H)
            .mb(SPACE)
            .gap(8.0)
            .center_y()
            .radius(CARD_R)
            .fill(card_ink(k.dark))
            .child(icon(&SUMMARY_LINES, 13.0).color(i.faint).a11y_hidden())
            .child(
                text(status_text)
                    .role(if is_failed && !busy { "alert" } else { "status" })
                    .font(ty::META)
                    .color(i.faint)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(action_btn),
    )
}

/// Non-inline, non-signature attachments collected across all messages of `page` (newest first,
/// part order within each message) so attachments are never hidden in Summary mode.
pub fn collect_thread_files<'a>(page: &'a ReaderPage) -> Vec<(&'a str, &'a inbox_api::mail::FileInfo)> {
    let mut out = Vec::new();
    for m in page.messages.iter().rev() {
        let mut msg_files: Vec<_> = m
            .header
            .attachments
            .iter()
            .filter(|a| !a.inline && files::signature_part(&a.name, &a.mime).is_none())
            .collect();
        msg_files.sort_by_cached_key(|a| files::part_order(&a.id));
        for a in msg_files {
            out.push((m.header.id.as_str(), a));
        }
    }
    out
}

/// Real attachment filename chips in Concept D's dark well-chip style (merged directly into the
/// card's bottom chip row with no extra "Files in thread" heading label).
fn file_well_chips<S: Host>(k: &Kit, page: &ReaderPage) -> Vec<El> {
    let thread_files = collect_thread_files(page);
    if thread_files.is_empty() {
        return Vec::new();
    }
    let i = theme::ink(k.dark);
    let total = thread_files.len();
    let shown = total.min(6);
    let mut chips = Vec::with_capacity(shown + 1);
    for (msg_id, a) in thread_files.into_iter().take(shown) {
        let name = file_name(&a.name, a.original_name.as_deref());
        let (_, glyph) = kind(&a.mime, &a.name);
        let size = if a.size == 0 {
            "Empty".to_owned()
        } else {
            file_size(a.size)
        };
        let mid = msg_id.to_owned();
        let pid = a.id.clone();
        let pill = row()
            .key(format!("summary-file-{msg_id}-{}", a.id))
            .role("button")
            .label(format!("Open {name}, {size}"))
            .help(tooltip::unless_touch(format!("{name} · {size}")))
            .h(26.0)
            .px(9.0)
            .gap(6.0)
            .center_y()
            .max_w(250.0)
            .radius(theme::craft::CELL)
            .fill(i.well)
            .border(1.0, i.rule)
            .hover(card_hover(k.dark))
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(glyph, 12.0).color(i.muted).a11y_hidden())
            .child(
                text(name)
                    .font(weight(ty::META, 520.0))
                    .color(i.text)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .child(text(size).font(ty::META).color(i.faint).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                s.send(Event::OpenFile(mid.clone(), pid.clone()), tx);
            });
        chips.push(k.interactive(theme::craft::press(pill)));
    }
    if total > shown {
        chips.push(
            text(format!("+{} more", total - shown))
                .font(ty::META)
                .color(i.faint),
        );
    }
    chips
}

/// Human-friendly explanation for `"Why it's here"`.
pub fn format_why_explanation(triage: &ThreadTriage) -> String {
    let place = match (triage.row.bucket, triage.row.section) {
        (SidebarBucket::Home, Some(sec)) => format!("{} · {}", SidebarBucket::Home.label(), sec.label()),
        (bucket, _) => bucket.label().to_owned(),
    };
    let source = match triage.row.decided_by {
        DecidedBy::Unknown => None,
        DecidedBy::Facts => Some("from message facts"),
        DecidedBy::Heuristic => Some("by inbox rules"),
        DecidedBy::Decisions | DecidedBy::Thinking => Some("by AI"),
        DecidedBy::KindMemory => Some("from earlier mail from this sender"),
        DecidedBy::User => Some("chosen by you"),
    };
    let mut parts = vec![place];
    if let Some(src) = source {
        parts.push(src.to_owned());
    }
    if let Some(why) = triage.row.why.as_deref().map(str::trim).filter(|w| !w.is_empty()).and_then(crate::parts::why::may_say) {
        parts.push(why.to_owned());
    }
    parts.join("  ·  ")
}

/// Builds the inner body of `summary_card`:
/// - Zero noisy chrome (no "Summary" header, no "Sorted · Demo" badge, no "Why it's here",
///   no separate "Open questions" or redundant human "Facts" table).
/// - Consistent top-right dark well-chip for due dates across every card shape.
/// - Structured Hero layout (Concept A) with dark well-chips & real attachment filenames (Concept D).
/// - Adaptive monochrome bullets (V2) for multi-ask human mail, clean 1-sentence prose for single asks.
fn summary_card_body<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    triage: &ThreadTriage,
    look: ReaderLook,
) -> El {
    let i = theme::ink(k.dark);
    let summary = triage.summary.as_ref();
    let clock = mail.clock();

    // Consistent top-right Due well-chip: prefers `triage.row.due_date_ms`, falling back to
    // `HeroFact::Total` invoice due date when absent.
    let due_chip = triage
        .row
        .due_date_ms
        .map(|ms| format_due_chip_value(ms, triage.row.due_date_only, clock))
        .or_else(|| {
            summary.and_then(|s| match s.hero.as_ref() {
                Some(HeroFact::Total { kind: HeroTotalKind::Invoice, due: Some(w), .. }) => {
                    Some(format_due_chip_value(w.ms, true, clock))
                }
                _ => None,
            })
        })
        .map(|val| due_well_chip(k, Some("Due"), val));

    let file_chips = file_well_chips::<S>(k, page);

    // 1. Structured Hero card (Invoice, 2FA Code, Flight, Package, Booking): Concept A layout
    //    with Concept D well-chips (copy/track + real attachment filenames merged in one row).
    if let Some(s) = summary
        && let Some(hero) = s.hero.as_ref()
    {
        return col()
            .key("summary-card-body")
            .w_full()
            .child(hero_fact_block::<S>(
                k, mail, key, page, triage, hero, look, due_chip, file_chips,
            ));
    }

    let mut body = col().key("summary-card-body").w_full().gap(10.0);

    // 2. Human email: adaptive monochrome bullets (when >= 2 distinct asks) or crisp prose lead,
    //    with the consistent top-right Due well-chip anchored to the first line.
    if let Some(s) = summary {
        let primary = if s.bullets.len() >= 2 {
            let mut list = col().key("summary-bullets").grow(1.0).shrink().min_w(0.0).gap(8.0);
            for (idx, item) in s.bullets.iter().enumerate().take(4) {
                list = list.child(
                    row()
                        .key(format!("summary-bullet-{idx}"))
                        .w_full()
                        .gap(9.0)
                        .items_start()
                        .child(text("•").font(look.body).color(i.faint).a11y_hidden())
                        .child(
                            text(item.clone())
                                .font(look.body)
                                .color(i.text)
                                .wrap()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .selectable(true)
                                .selection_color(k.selection()),
                        ),
                );
            }
            Some(list)
        } else {
            let lead = s.lead.trim().to_owned();
            (!lead.is_empty()).then(|| {
                text(lead.clone())
                    .key("summary-lead")
                    .font(look.body)
                    .color(i.text)
                    .wrap()
                    .max_lines(6)
                    .help_when_truncated(lead)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .selectable(true)
                    .selection_color(k.selection())
            })
        };

        if let Some(content) = primary {
            body = body.child(
                row()
                    .key("summary-primary")
                    .w_full()
                    .gap(12.0)
                    .items_start()
                    .child(content)
                    .children(due_chip),
            );
        }
    }

    // 3. Real attachment filename chips directly underneath (no divider bar, no extra heading).
    if !file_chips.is_empty() {
        body = body.child(
            row()
                .key("summary-files-row")
                .w_full()
                .gap(6.0)
                .flex_wrap()
                .center_y()
                .children(file_chips),
        );
    }

    body
}

/// Structured Summary Card rendered inside Crypt's reading measure when `Summary` mode is active.
/// Uses `card_ink`, no `.clip_rounded`, no `backdrop_blur`, and no `depth::float` shadows.
pub fn summary_card<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    triage: &ThreadTriage,
    look: ReaderLook,
) -> El {
    let reach = bleed(look, 0.0);
    let body = summary_card_body::<S>(k, mail, key, page, triage, look);

    // No `.clip_rounded`, no `backdrop_blur`, no `depth::float` shadow.
    col()
        .key("summary-card")
        .role("region")
        .label("Conversation summary")
        .w(reach_width(look, reach))
        .ml(-reach)
        .px(card_pad(look, reach))
        .py(16.0)
        .mb(SPACE)
        .radius(CARD_R)
        .fill(card_ink(k.dark))
        .child(body)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use inbox_api::{SummaryFact, ThreadSummary, ThreadTriageRow};

    fn make_triage(
        job: AplosJob,
        bucket: SidebarBucket,
        eligibility: SummaryEligibility,
        lead: &str,
    ) -> ThreadTriage {
        ThreadTriage {
            row: ThreadTriageRow {
                job,
                bucket,
                section: job.default_section(),
                decided_by: DecidedBy::Decisions,
                why: Some("Direct question about Friday's launch".into()),
                ..ThreadTriageRow::default()
            },
            summary: Some(ThreadSummary {
                lead: lead.into(),
                eligibility,
                facts: vec![SummaryFact {
                    label: "Amount".into(),
                    value: "$42.10".into(),
                    copyable: true,
                }],
                ..ThreadSummary::default()
            }),
            ..ThreadTriage::default()
        }
    }

    #[test]
    fn smart_mode_respects_short_human_newsletters_and_impostors() {
        let ask = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Optional,
            "Alex asks if 3pm works.",
        );
        // Short human mail (< 300 chars) opens in Full under Smart.
        assert!(!compute_default_in_summary(ThreadReadMode::Smart, Some(&ask), false, Some(120)));
        // Long human mail (>= 300 chars) opens in Summary under Smart.
        assert!(compute_default_in_summary(ThreadReadMode::Smart, Some(&ask), false, Some(450)));
        // Impostor always opens in Full even under ThreadReadMode::Summary.
        assert!(!compute_default_in_summary(ThreadReadMode::Summary, Some(&ask), true, Some(500)));

        // Newsletters and NewPeople always open in Full under Smart.
        let newsletter = make_triage(
            AplosJob::Read,
            SidebarBucket::Newsletters,
            SummaryEligibility::Recommended,
            "Weekly digest.",
        );
        assert!(!compute_default_in_summary(ThreadReadMode::Smart, Some(&newsletter), false, None));
        let new_person = make_triage(
            AplosJob::NewPerson,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Intro from Maya.",
        );
        assert!(!compute_default_in_summary(ThreadReadMode::Smart, Some(&new_person), false, Some(600)));

        // Structured machine updates open in Summary under Smart.
        let update = make_triage(
            AplosJob::Update,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Package shipped via UPS.",
        );
        assert!(compute_default_in_summary(ThreadReadMode::Smart, Some(&update), false, None));

        // Prompt injection suppresses summary view completely.
        let mut injected = update.clone();
        injected.prompt_injection_suspected = true;
        assert!(!compute_default_in_summary(ThreadReadMode::Summary, Some(&injected), false, None));
    }

    #[test]
    fn overrides_and_ensure_full_bump_revision() {
        let k = Key::new("acct-1", "conv-summary-test");
        let rev0 = mode_rev();
        set_mode(&k, ViewMode::Summary);
        assert!(mode_rev() > rev0);
        assert!(ensure_full(&k));
        assert!(!ensure_full(&k));
    }

    #[test]
    fn why_explanation_includes_bucket_section_and_reason() {
        let triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Lead",
        );
        let text = format_why_explanation(&triage);
        assert!(text.contains("Inbox · Needs you"));
        assert!(text.contains("by AI"));
        assert!(text.contains("Direct question about Friday's launch"));
    }

    #[test]
    fn provenance_formats_demo_providers_rules_user_and_stale() {
        let mut t = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Lead",
        );

        // Stale always reads "Updating…"
        t.row.state = TriageState::Stale;
        t.model = Some("gemini-2.5-flash".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Updating…"));

        // Demo seed model or a seeded model decision -> "Sorted · Demo"
        t.row.state = TriageState::Ready;
        t.model = Some("aplos-demo-seed-v1".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted · Demo"));

        t.row.state = TriageState::Seeded;
        t.row.decided_by = DecidedBy::Decisions;
        t.model = None;
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted · Demo"));

        // Real mail sorted on this device while AI is off never reads as demo.
        t.row.decided_by = DecidedBy::Heuristic;
        assert_eq!(format_provenance(&t).as_deref(), Some("Heuristic"));

        // AI model providers under Ready + Decisions / Thinking
        t.row.state = TriageState::Ready;
        t.row.decided_by = DecidedBy::Decisions;
        t.model = Some("gemini-2.5-flash".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by Gemini"));

        t.model = Some("google/gemini-2.5-pro".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by Gemini"));

        t.row.decided_by = DecidedBy::Thinking;
        t.model = Some("claude-sonnet-4-5".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by Claude"));

        t.model = Some("gpt-4o-mini".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by OpenAI"));

        t.model = Some("o3-mini".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by OpenAI"));

        t.model = Some("o4-mini".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by OpenAI"));

        t.model = Some("o1".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by OpenAI"));

        t.model = Some("llama-3.3-70b".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by AI"));

        t.model = None;
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by AI"));

        // Deterministic / learned / user sources
        t.row.decided_by = DecidedBy::Heuristic;
        assert_eq!(format_provenance(&t).as_deref(), Some("Heuristic"));

        t.row.decided_by = DecidedBy::Facts;
        assert_eq!(format_provenance(&t).as_deref(), Some("Heuristic"));

        t.row.decided_by = DecidedBy::KindMemory;
        assert_eq!(format_provenance(&t).as_deref(), Some("Learned rule"));

        t.row.decided_by = DecidedBy::User;
        assert_eq!(format_provenance(&t).as_deref(), Some("Sorted by you"));

        t.row.decided_by = DecidedBy::Unknown;
        assert_eq!(format_provenance(&t), None);
    }

    fn make_reader_page(key: &Key, triage: ThreadTriage) -> ReaderPage {
        let header = inbox_api::Header {
            automated: None,
            images_allowed: false,
            unsubscribe: None,
            problem: None,
            arrived_at: None,
            starred: false,
            size_estimate: None,
            unread: false,
            parts: Vec::new(),
            mailboxes: Vec::new(),
            id: "m-1".into(),
            date: 1_700_000_000_000,
            from: inbox_api::mail::Person {
                name: "Alex Chen".into(),
                address: Some("alex@example.com".into()),
            },
            to: Vec::new(),
            cc: Vec::new(),
            preview: "Hi team, before Thursday's launch review at 3pm could we align on the rollout checklist, offline sync metrics, and migration guardrails?".into(),
            quoted: None,
            invite: None,
            attachments: Vec::new(),
            mime: None,
            fetchable: true,
            text: Some(
                "Hi team,\n\nBefore Thursday's launch review at 3pm, could we align on the rollout checklist, offline sync telemetry, and database migration guardrails? \
                 We saw three edge cases during yesterday's staging rehearsal across slow mobile connections, and I want to make sure everyone has reviewed the recovery steps before we freeze the release branch.\n\n\
                 First, please confirm whether the batching change reduces median sync latency enough to hold our 1.5s target on accounts with fifty thousand messages. \
                 Second, check that the SQLite WAL checkpoint loop never stalls scrolling on older laptops when attachments finish hydrating in the background. \
                 Third, let me know if you want to keep the feature flag defaulted on for internal testers over the weekend.\n\n\
                 Thanks,\nAlex"
                    .into(),
            ),
            clipped: false,
        };
        ReaderPage {
            earlier: None,
            failure: None,
            failed: 0,
            ready: 1,
            start: None,
            focus: None,
            key: key.clone(),
            title: "Thursday sync".into(),
            revision: 1,
            total: 1,
            messages: vec![inbox_api::ReaderMessage {
                text_cut: None, code_to_copy: None,
                from_raw: "Alex Chen <alex@example.com>".into(),
                headers: inbox_api::MessageHeaders::default(),
                text: inbox_api::TextState::Here,
                from_me: false,
                header,
                content: inbox_api::ContentState::Loaded,
                markup: Vec::new(),
                authenticated_domain: None,
                impostor: None,
            }],
            next: None,
            triage: Some(triage),
        }
    }

    #[test]
    fn summary_and_full_toggle_while_inline_compose_is_active_preserves_draft() {
        let mut settings = inbox_core::Settings::default();
        settings.thread_read_mode = ThreadReadMode::Summary;
        let mut mail = Mail::new(
            settings,
            LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        let key = Key::new("acct-1", "conv-compose-summary-toggle");
        let triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Alex asks if Thursday at 3pm works.",
        );
        let page = make_reader_page(&key, triage);
        let _ = mail.step(crate::mail::Event::Activate(crate::mail::Item::Thread(key.clone())), 0.0);
        let _ = mail.answer(
            crate::mail::Req::Reader { key: key.clone(), after: None },
            Ok(inbox_api::Answer::Reader(page)),
            1.0,
        );

        // Opens in Summary mode before inline compose starts.
        sync_composer_open(&key, false);
        assert!(is_summary(&mail, &key, false));

        // Simulate an active inline composer holding an unsent reply draft.
        let mut composer = crate::compose::Composer::new(None);
        let mut fields = crate::compose::Fields::default();
        fields.from = "me@example.com".into();
        fields.body = "Sounds good, let's do Thursday at 3pm!".into();
        let draft = crate::compose::Draft {
            went: false,
            id: "draft-1".into(),
            account: "acct-1".into(),
            server: inbox_api::DraftServer::Local,
            other: None,
            account_words: None,
            mode: crate::compose::Mode::Reply,
            thread: Some((key.account.clone(), key.id.clone())),
            revision: 1,
            fields,
            engine: false,
            parent: Some("m-1".into()),
            begun_in: None,
            answers: None,
        };
        composer.load(draft);
        assert_eq!(
            composer.edit(crate::compose::Field::Body).text,
            "Sounds good, let's do Thursday at 3pm!"
        );

        // Opening inline compose snaps Summary -> Full ONCE ("Never Reply Blind").
        sync_composer_open(&key, true);
        assert!(!is_summary(&mail, &key, true));
        assert!(composer.draft.is_some());

        // Clicking the compact Summary strip while composing switches back to Summary cleanly
        // and stays in Summary across subsequent frames while `show_composer == true`.
        let rev_before = mode_rev();
        set_mode(&key, ViewMode::Summary);
        assert!(mode_rev() > rev_before);
        sync_composer_open(&key, true);
        assert!(is_summary(&mail, &key, true));
        assert_eq!(composer.draft.as_ref().and_then(|d| d.thread_key()), Some(key.clone()));
        assert_eq!(
            composer.edit(crate::compose::Field::Body).text,
            "Sounds good, let's do Thursday at 3pm!"
        );

        // Clicking "See full email" (or pressing V outside a text field) flips back to Full
        // while preserving the open reply draft.
        let next = toggle_mode(&mail, &key, true);
        assert_eq!(next, ViewMode::Full);
        sync_composer_open(&key, true);
        assert!(!is_summary(&mail, &key, true));
        assert_eq!(
            composer.edit(crate::compose::Field::Body).text,
            "Sounds good, let's do Thursday at 3pm!"
        );

        // Pressing V / clicking Summary strip again flips right back to Summary.
        let next = toggle_mode(&mail, &key, true);
        assert_eq!(next, ViewMode::Summary);
        sync_composer_open(&key, true);
        assert!(is_summary(&mail, &key, true));
        assert_eq!(
            composer.edit(crate::compose::Field::Body).text,
            "Sounds good, let's do Thursday at 3pm!"
        );

        // Closing the inline composer keeps the user's chosen view mode without jumping.
        sync_composer_open(&key, false);
        assert!(is_summary(&mail, &key, false));

        // Re-opening inline compose later snaps Summary -> Full once again.
        sync_composer_open(&key, true);
        assert!(!is_summary(&mail, &key, true));
        sync_composer_open(&key, false);
    }

    #[test]
    fn compact_strips_use_zero_scale_transform_matching_native_fold() {
        struct StripHost {
            mail: Mail,
            accounts: crate::accounts::Accounts,
            key: Key,
            page: ReaderPage,
            triage: ThreadTriage,
        }
        impl Host for StripHost {
            fn mail(&self) -> &Mail { &self.mail }
            fn send(&mut self, event: Event, _tx: &mut Tx) { let _ = self.mail.step(event, 0.0); }
            fn send_quiet(&mut self, event: Event) { let _ = self.mail.step(event, 0.0); }
            fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
            fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
            fn accounts(&self) -> &crate::accounts::Accounts { &self.accounts }
            fn mac(&self) -> crate::native::MacState { unreachable!() }
            fn send_when_read(&mut self, _: Key, _: Event, _: &mut Tx) {}
            fn set_mac(&mut self, _: crate::native::MacChange, _: &mut Tx) {}
            fn remote_act(&mut self, _: crate::remote::Act, _: &mut Tx) {}
            fn remote_back(&mut self) -> bool { false }
            fn servers_act(&mut self, _: crate::servers::Act, _: &mut Tx) {}
            fn invite_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn mac_name_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn form_edit(&mut self, _: crate::accounts::Field) -> &mut rune::TextEdit { unreachable!() }
            fn rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn client_rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn account(&mut self, _: crate::accounts::Action, _: &mut Tx) {}
            fn html(&self) -> &crate::html::Html { unreachable!() }
            fn html_mut(&mut self) -> &mut crate::html::Html { unreachable!() }
            fn html_event(&mut self, _: inbox_html_rune::HtmlViewEvent, _: &mut Tx) {}
            fn composer(&self) -> &crate::compose::Composer { unreachable!() }
            fn compose_mut(&mut self) -> &mut crate::compose::Composer { unreachable!() }
            fn compose_edit(&mut self, _: crate::compose::Field) -> &mut rune::TextEdit { unreachable!() }
            fn compose_edited(&mut self, _: crate::compose::Field, _: &mut Tx) {}
            fn compose_enter(&mut self, _: crate::compose::Field) {}
            fn compose_suggest(&mut self, _: crate::compose::Field, _: i32) -> bool { false }
            fn compose_accept(&mut self, _: crate::compose::Field) -> bool { false }
            fn compose_hide_people(&mut self) {}
            fn compose_pick(&mut self, _: crate::compose::Field, _: String) {}
            fn compose_remove(&mut self, _: crate::compose::Field, _: usize) {}
            fn compose_toggle(&mut self, _: bool) {}
            fn compose_show_bcc(&mut self) {}
            fn compose_keep_this(&mut self) {}
            fn compose_open_other(&mut self, _: &mut Tx) {}
            fn compose_paste(&mut self, _: crate::compose::Field, _: &str) {}
            fn compose_line(&mut self, _: &str) {}
            fn compose_attach(&mut self, _: &[std::path::PathBuf], _: &mut Tx) {}
            fn compose_attach_picture(&mut self, _: &[u8], _: &mut Tx) {}
            fn compose_unattach(&mut self, _: usize, _: &mut Tx) {}
            fn compose_all_files(&mut self) {}
            fn opener_blocks(&mut self, _: &rune::KeyEvent, _: &Tx) -> bool { false }
            fn cancel_remove(&mut self) -> bool { false }
            fn signature_edit(&mut self, _: &str) -> &mut rune::TextEdit { unreachable!() }
            fn signature_changed(&mut self, _: &str, _: &mut Tx) {}
            fn signature_open(&mut self, _: Option<String>, _: &mut Tx) {}
            fn set_default_from(&mut self, _: &str, _: &str, _: &mut Tx) {}
            fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState { unreachable!() }
            fn compose_moving(&mut self, _: f64) {}
            fn compose_from_open(&mut self) {}
            fn compose_from_typed(&mut self, _: &str) -> String { String::new() }
            fn compose_later_open(&mut self, _: bool) {}
            fn compose_later(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn compose_later_unread(&mut self) {}
            fn compose_from(&mut self, _: String, _: String) {}
            fn writer_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn snippet_edit(&mut self, _: bool) -> &mut rune::TextEdit { unreachable!() }
            fn rule_edit(&mut self, _: crate::mail::rules::Field) -> &mut rune::TextEdit { unreachable!() }
            fn agents_act(&mut self, _: crate::agents::Act, _: &mut Tx) {}
            fn settings_section(&self) -> crate::parts::settings::Section { unreachable!() }
            fn set_settings_section(&mut self, _: crate::parts::settings::Section) {}
            fn settings_search(&self) -> &rune::TextEdit { unreachable!() }
            fn settings_search_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        }

        fn strip_view(s: &StripHost, cx: &mut rune::Cx<StripHost>) -> El {
            let settings = s.mail.settings();
            let theme_look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(theme_look);
            let look = ReaderLook {
                title: theme::reading::TITLE_NARROW,
                body: theme::reading::BODY,
                sender: theme::reading::SENDER,
                measure: theme::reading::MEASURE,
                top: 24.0,
                title_in_band: false,
            };
            super::super::set_pane_now(Some(800.0));
            let inner = if is_summary(&s.mail, &s.key, true) {
                col()
                    .w_full()
                    .child(summary_card::<StripHost>(&k, &s.mail, &s.key, &s.page, &s.triage, look))
                    .child(compact_full_strip::<StripHost>(&k, &s.mail, &s.key, &s.page, look))
            } else {
                col()
                    .w_full()
                    .children(compact_strip::<StripHost>(&k, &s.mail, &s.key, &s.page, &s.triage, look))
            };
            col()
                .key(super::super::KEY)
                .w(800.0)
                .h(600.0)
                .pl(80.0)
                .pr(80.0)
                .pt(24.0)
                .transition(rune::Transition::none())
                .instant_changes()
                .child(inner)
        }

        let mut settings = inbox_core::Settings::default();
        settings.thread_read_mode = ThreadReadMode::Summary;
        let mut mail = Mail::new(
            settings,
            LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        let key = Key::new("acct-1", "conv-zero-scale-runtime");
        let triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Alex asks if Thursday at 3pm works.",
        );
        let page = make_reader_page(&key, triage.clone());
        let _ = mail.step(crate::mail::Event::Activate(crate::mail::Item::Thread(key.clone())), 0.0);
        let _ = mail.answer(
            crate::mail::Req::Reader { key: key.clone(), after: None },
            Ok(inbox_api::Answer::Reader(page.clone())),
            1.0,
        );
        sync_composer_open(&key, false);
        set_mode(&key, ViewMode::Full);
        sync_composer_open(&key, true);

        let host = StripHost { mail, accounts: crate::accounts::Accounts::default(), key: key.clone(), page, triage };
        let mut rt = rune::Runtime::new(host, strip_view, (800.0, 600.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);

        // Press and hold compact Summary strip: must keep scale == 1.0 (zero press_scale shrink).
        let compact = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("summary-compact-strip"))
            .expect("summary-compact-strip must render in Full mode");
        assert_eq!(compact.scale, 1.0);
        let cx = compact.rect[0] + compact.rect[2] * 0.5;
        let cy = compact.rect[1] + compact.rect[3] * 0.5;
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        for _ in 0..20 {
            rt.frame(1.0 / 120.0);
        }
        let held = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("summary-compact-strip"))
            .expect("summary-compact-strip while held");
        assert_eq!(held.scale, 1.0, "compact summary strip must not scale down on press");
        rt.pointer_up(cx, cy);
        rt.frame(0.0);

        // Clicking switched cleanly to Summary in one frame while composing, with scale == 1.0.
        assert!(is_summary(&rt.state.mail, &key, true));
        let card = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("summary-card"))
            .expect("summary-card must appear immediately in one frame");
        assert_eq!(card.scale, 1.0);
        let full_strip = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("summary-full-strip"))
            .expect("summary-full-strip must appear immediately in one frame");
        assert_eq!(full_strip.scale, 1.0);

        // Press and hold "See full email" strip: must keep scale == 1.0 and swap back to Full.
        let fx = full_strip.rect[0] + full_strip.rect[2] * 0.5;
        let fy = full_strip.rect[1] + full_strip.rect[3] * 0.5;
        rt.pointer_move(fx, fy);
        rt.pointer_down(fx, fy);
        for _ in 0..20 {
            rt.frame(1.0 / 120.0);
        }
        let held_full = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("summary-full-strip"))
            .expect("summary-full-strip while held");
        assert_eq!(held_full.scale, 1.0, "See full email strip must not scale down on press");
        rt.pointer_up(fx, fy);
        rt.frame(0.0);

        assert!(!is_summary(&rt.state.mail, &key, true));
        assert!(
            rt.elements().into_iter().any(|e| e.key.as_deref() == Some("summary-compact-strip")),
            "clicking See full email must swap back to Full in one frame"
        );
        sync_composer_open(&key, false);
    }

    #[test]
    fn format_due_badge_respects_date_only_across_timezones() {
        // 2027-01-05 00:00:00 UTC = 1_799_107_200_000 ms
        let jan5_utc = 1_799_107_200_000_i64;
        // 2027-01-05 17:00:00 UTC (even if stored mid-day UTC, UTC civil date is still Jan 5)
        let jan5_17_utc = jan5_utc + 17 * 3_600_000;

        let pacific = LocalClock::new(jan5_utc, -8 * 3600); // UTC-8
        let utc = LocalClock::new(jan5_utc, 0);
        let tokyo = LocalClock::new(jan5_utc, 9 * 3600); // UTC+9

        for clock in [&pacific, &utc, &tokyo] {
            assert_eq!(format_due_badge(jan5_utc, true, clock), "Due Jan 5");
            assert_eq!(format_due_badge(jan5_17_utc, true, clock), "Due Jan 5");
        }

        // Non-date-only delegates to `clock.when(...)`.
        let dated = format_due_badge(jan5_17_utc, false, &pacific);
        assert!(dated.starts_with("Due "));
        assert_ne!(dated, "Due Jan 5");
    }

    #[test]
    fn hero_total_and_compact_label_never_shift_date_only_timezone() {
        // 2027-01-05 00:00:00 UTC
        let jan5_utc = 1_799_107_200_000_i64;
        let hero = HeroFact::Total {
            kind: HeroTotalKind::Invoice,
            amount: "$3,420".into(),
            due: Some(inbox_api::HeroWall { ms: jan5_utc, date_only: true }),
            reference: Some("INV-2026-0941".into()),
            link: Some("https://pay.stratuscloud.example/inv/2026-0941".into()),
        };
        let key = Key::new("acct-1", "inv-1");
        let fresh = CodeStatus { fresh: true, expiry_note: None };

        for offset_s in [-8 * 3600, 0, 9 * 3600] {
            let clock = LocalClock::new(jan5_utc, offset_s);
            assert_eq!(
                compact_hero_label(&hero, &clock, true).as_deref(),
                Some("$3,420 invoice · due Jan 5")
            );
            let disp = build_hero_display(&hero, &key, &clock, &fresh);
            assert_eq!(disp.title, "$3,420 · Invoice");
            assert_eq!(disp.quiet, vec!["Due Jan 5 · Invoice INV-2026-0941"]);
            assert_eq!(disp.buttons.len(), 1);
            assert_eq!(
                disp.buttons[0].act,
                SmartAct::Copy("INV-2026-0941".into(), "Invoice number")
            );
        }
    }

    #[test]
    fn hero_flight_package_booking_format_cleanly() {
        // 2027-03-10 09:30 UTC (wall clock 9:30 AM) and 17:45 UTC (wall clock 5:45 PM)
        let mar10_0930 = 1_804_671_000_000_i64;
        let mar10_1745 = mar10_0930 + (8 * 60 + 15) * 60_000;
        let mut clock = LocalClock::new(mar10_0930, -8 * 3600);
        clock.hour12 = true;
        let key = Key::new("acct-1", "trip-1");
        let fresh = CodeStatus { fresh: true, expiry_note: None };

        let flight = HeroFact::Flight {
            number: "UA 418".into(),
            airline: Some("United Airlines".into()),
            from: "SFO".into(),
            to: "JFK".into(),
            departs: Some(inbox_api::HeroWall { ms: mar10_0930, date_only: false }),
            arrives: Some(inbox_api::HeroWall { ms: mar10_1745, date_only: false }),
            confirmation: Some("K9M2LP".into()),
            link: None,
        };
        assert_eq!(
            compact_hero_label(&flight, &clock, true).as_deref(),
            Some("UA 418 · SFO → JFK")
        );
        let fd = build_hero_display(&flight, &key, &clock, &fresh);
        assert_eq!(fd.title, "UA 418 · SFO → JFK");
        assert_eq!(fd.lines.len(), 1);
        assert!(fd.lines[0].contains("9:30"));
        assert!(fd.lines[0].contains("5:45"));
        assert_eq!(fd.quiet, vec!["United Airlines · confirmation K9M2LP"]);
        assert_eq!(fd.buttons.len(), 1);
        assert_eq!(fd.buttons[0].act, SmartAct::Copy("K9M2LP".into(), "Confirmation"));

        let pkg = HeroFact::Package {
            stage: HeroPackageStage::OutForDelivery,
            carrier: Some("UPS".into()),
            item: Some("Fellow Stagg EKG Pro".into()),
            number: Some("1Z999AA10123456784".into()),
            arrives: Some(inbox_api::HeroWall { ms: 1_799_107_200_000, date_only: true }),
            link: Some("https://www.ups.com/track?tracknum=1Z999AA10123456784".into()),
        };
        assert_eq!(
            compact_hero_label(&pkg, &clock, true).as_deref(),
            Some("Out for delivery · UPS")
        );
        let pd = build_hero_display(&pkg, &key, &clock, &fresh);
        assert_eq!(pd.title, "Out for delivery · UPS");
        assert_eq!(pd.lines, vec!["Arrives Jan 5", "Fellow Stagg EKG Pro"]);
        assert_eq!(pd.quiet, vec!["Tracking 1Z999AA10123456784"]);
        assert_eq!(pd.buttons.len(), 2);
        assert!(matches!(pd.buttons[0].act, SmartAct::Open(_)));
        assert_eq!(
            pd.buttons[1].act,
            SmartAct::Copy("1Z999AA10123456784".into(), "Tracking number")
        );

        let booking = HeroFact::Booking {
            kind: HeroBookingKind::Hotel,
            name: "The Ace Hotel".into(),
            starts: Some(inbox_api::HeroWall { ms: 1_799_107_200_000, date_only: true }),
            ends: Some(inbox_api::HeroWall { ms: 1_799_107_200_000 + 2 * 86_400_000, date_only: true }),
            place: Some("Brooklyn, NY".into()),
            confirmation: Some("ACE-8841".into()),
            link: None,
        };
        assert_eq!(
            compact_hero_label(&booking, &clock, true).as_deref(),
            Some("The Ace Hotel · Jan 5")
        );
        let bd = build_hero_display(&booking, &key, &clock, &fresh);
        assert_eq!(bd.title, "The Ace Hotel");
        assert_eq!(bd.lines, vec!["Jan 5 to Jan 7", "Brooklyn, NY"]);
        assert_eq!(bd.quiet, vec!["Hotel booking · confirmation ACE-8841"]);
        assert_eq!(bd.buttons.len(), 1);
    }

    #[test]
    fn hero_code_fresh_vs_expired_routes_copy_code_and_hides_when_expired() {
        let says = inbox_core::signin::life;
        let base_ms = 1_800_000_000_000_i64;
        let clock = LocalClock::new(base_ms + 5 * 60_000, 0);
        let key = Key::new("acct-1", "otp-1");
        let hero = HeroFact::Code {
            code: "482913".into(),
            for_what: Some("Harbor".into()),
            link: None,
        };

        // 5 min after arrival with 15 min expiry -> fresh, "expires in 10 min".
        let st_fresh = code_status(base_ms + 5 * 60_000, base_ms, says("It expires in 15 minutes."));
        assert!(st_fresh.fresh);
        assert_eq!(st_fresh.expiry_note.as_deref(), Some("expires in 10 min"));
        assert_eq!(compact_hero_label(&hero, &clock, true).as_deref(), Some("Code 482913"));

        let d_fresh = build_hero_display(&hero, &key, &clock, &st_fresh);
        assert_eq!(d_fresh.title, "482913");
        assert_eq!(d_fresh.a11y_label, "Sign-in code 4 8 2 9 1 3");
        assert!(!d_fresh.muted_expired);
        assert_eq!(d_fresh.quiet, vec!["Harbor · Sign-in code · expires in 10 min"]);
        assert_eq!(d_fresh.buttons.len(), 1);
        assert_eq!(d_fresh.buttons[0].label, glance::COPY_CODE);
        assert_eq!(
            d_fresh.buttons[0].act,
            SmartAct::CopyCode(key.clone(), "482913".into())
        );

        // Past stated expiry (16 min later) -> expired, muted, no Copy button, hidden from compact strip.
        let st_expired = code_status(base_ms + 16 * 60_000, base_ms, says("It expires in 15 minutes."));
        assert!(!st_expired.fresh);
        assert_eq!(compact_hero_label(&hero, &clock, false), None);

        let d_expired = build_hero_display(&hero, &key, &clock, &st_expired);
        assert!(d_expired.muted_expired);
        assert_eq!(d_expired.quiet, vec!["Harbor · Sign-in code · expired"]);
        assert!(d_expired.buttons.is_empty());

        // One that says it works for longer isn't expired, and can be copied, until that is over.
        let (hour, day) = (3_600_000, 24 * 3_600_000);
        for (text, age, fresh, note) in [
            ("Valid for 24 hours.", hour / 12, true, None),
            ("Valid for 24 hours.", 5 * hour, true, None),
            ("Valid for 24 hours.", day - hour / 3, true, Some("expires in 20 min")),
            ("Valid for 24 hours.", day, false, None),
            ("Good for 3 days.", 2 * day, true, None),
            ("Good for 3 days.", 3 * day, false, None),
            // When it can't be read, it isn't said.
            ("It expires tomorrow at 9 AM.", 5 * hour, true, None),
            // Two times: which one is the code's isn't known, so none is told, and it goes by the later.
            ("The code expires in 10 minutes. The link is valid for 24 hours.", hour / 12, true, None),
            ("The code expires in 10 minutes. The link is valid for 24 hours.", 5 * hour, true, None),
            ("The code expires in 10 minutes. The link is valid for 24 hours.", day, false, None),
        ] {
            let st = code_status(base_ms + age, base_ms, says(text));
            assert_eq!((st.fresh, st.expiry_note.as_deref()), (fresh, note), "{text:?} after {} min", age / 60_000);
            let shown = build_hero_display(&hero, &key, &LocalClock::new(base_ms + age, 0), &st);
            assert_eq!((shown.muted_expired, shown.buttons.is_empty()), (!fresh, !fresh), "{text:?}: Copy stays while it may work");
        }

        // Only its start is here: not said to be expired, whatever that says. The row's time is its
        // HTML's, for a text that says none.
        let start = "Your code is 482913. It expires in 10 minutes.";
        assert!(code_status(base_ms + hour, base_ms, code_life(None, start, None)).fresh);
        assert!(code_status(base_ms + 2 * hour, base_ms, code_life(None, "", None)).fresh);
        assert!(!code_status(base_ms + hour, base_ms, code_life(Some(start), start, Some(day))).fresh);
        assert!(code_status(base_ms + 2 * hour, base_ms, code_life(Some("Your code is 482913."), "", Some(day))).fresh);
        assert!(!code_status(base_ms + day, base_ms, code_life(Some("Your code is 482913."), "", Some(day))).fresh);

        // No stated expiry, > 60 min old -> expired.
        let st_old = code_status(base_ms + 65 * 60_000, base_ms, says("Enter it to sign in."));
        assert!(!st_old.fresh);
    }

    #[test]
    fn fact_dedup_suppresses_hero_duplicates_and_keeps_distinct_facts() {
        let jan5_utc = 1_799_107_200_000_i64;
        let clock = LocalClock::new(jan5_utc, 0);
        let hero = HeroFact::Total {
            kind: HeroTotalKind::Invoice,
            amount: "$3,420.00".into(),
            due: Some(inbox_api::HeroWall { ms: jan5_utc, date_only: true }),
            reference: Some("INV-2026-0941".into()),
            link: None,
        };
        let amount_fact = SummaryFact { label: "Amount due".into(), value: "$3,420.00".into(), copyable: true };
        let inv_fact = SummaryFact { label: "Invoice".into(), value: "#INV-2026-0941".into(), copyable: true };
        let due_fact = SummaryFact { label: "Due".into(), value: "In 3 days".into(), copyable: false };
        let vendor_fact = SummaryFact { label: "Who to pay".into(), value: "Stratus Cloud".into(), copyable: false };

        assert!(fact_duplicated_by_hero(&amount_fact, &hero, &clock));
        assert!(fact_duplicated_by_hero(&inv_fact, &hero, &clock));
        assert!(fact_duplicated_by_hero(&due_fact, &hero, &clock));
        assert!(!fact_duplicated_by_hero(&vendor_fact, &hero, &clock));
    }

    #[test]
    fn format_due_chip_value_renders_concise_civil_dates_without_synthetic_times() {
        // 2027-01-05 is a Tuesday: 2027-01-05 00:00:00 UTC = 1_799_107_200_000 ms.
        const DAY_MS: i64 = 86_400_000;
        let tue_utc = 1_799_107_200_000_i64;
        // Local noon on Tuesday in Pacific (UTC-8), UTC, and Tokyo (UTC+9).
        let clocks = [
            LocalClock::new(tue_utc + 20 * 3_600_000, -8 * 3600), // Tue 12:00 PST
            LocalClock::new(tue_utc + 12 * 3_600_000, 0),         // Tue 12:00 UTC
            LocalClock::new(tue_utc + 3 * 3_600_000, 9 * 3600),   // Tue 12:00 JST
        ];
        for clock in &clocks {
            assert_eq!(format_due_chip_value(tue_utc, true, clock), "Today");
            assert_eq!(format_due_chip_value(tue_utc + DAY_MS, true, clock), "Tomorrow");
            assert_eq!(format_due_chip_value(tue_utc + 2 * DAY_MS, true, clock), "Thu");
            assert_eq!(format_due_chip_value(tue_utc + 4 * DAY_MS, true, clock), "Sat");
            assert_eq!(format_due_chip_value(tue_utc + 10 * DAY_MS, true, clock), "Jan 15");
        }
    }

    pub(crate) struct ReaderTestHost {
        pub(crate) mail: Mail,
        accounts: crate::accounts::Accounts,
        html: crate::html::Html,
        pub(crate) composer: crate::compose::Composer,
        key: Key,
        pub(crate) pane_w: f32,
        pane_h: f32,
        /// How many times something asked for a rewrite from the notes.
        pub(crate) rewrites: usize,
    }

    impl ReaderTestHost {
        /// A host with `composer` open over an empty mailbox.
        pub(crate) fn writing(composer: crate::compose::Composer) -> ReaderTestHost {
            ReaderTestHost {
                mail: Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(0, 0), &std::collections::HashMap::new()),
                accounts: crate::accounts::Accounts::default(),
                html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
                composer,
                key: Key::new("a1", "c1"),
                pane_w: 840.0,
                pane_h: 560.0,
                rewrites: 0,
            }
        }
    }

    impl Host for ReaderTestHost {
        fn mail(&self) -> &Mail { &self.mail }
        fn send(&mut self, event: Event, _tx: &mut Tx) {
            if matches!(event, Event::ComposeFromNotes { .. }) {
                // Counted, not run: nothing here reaches a provider.
                self.rewrites += 1;
                return;
            }
            let _ = self.mail.step(event, 0.0);
        }
        fn send_quiet(&mut self, event: Event) { let _ = self.mail.step(event, 0.0); }
        fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
        fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
        fn accounts(&self) -> &crate::accounts::Accounts { &self.accounts }
        fn mac(&self) -> crate::native::MacState { unreachable!() }
        fn send_when_read(&mut self, _: Key, _: Event, _: &mut Tx) {}
        fn set_mac(&mut self, _: crate::native::MacChange, _: &mut Tx) {}
        fn remote_act(&mut self, _: crate::remote::Act, _: &mut Tx) {}
        fn remote_back(&mut self) -> bool { false }
        fn servers_act(&mut self, _: crate::servers::Act, _: &mut Tx) {}
        fn invite_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn mac_name_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn form_edit(&mut self, _: crate::accounts::Field) -> &mut rune::TextEdit { unreachable!() }
        fn rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn client_rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn account(&mut self, _: crate::accounts::Action, _: &mut Tx) {}
        fn html(&self) -> &crate::html::Html { &self.html }
        fn html_mut(&mut self) -> &mut crate::html::Html { &mut self.html }
        fn html_event(&mut self, _: inbox_html_rune::HtmlViewEvent, _: &mut Tx) {}
        fn composer(&self) -> &crate::compose::Composer { &self.composer }
        fn compose_mut(&mut self) -> &mut crate::compose::Composer { &mut self.composer }
        fn compose_edit(&mut self, field: crate::compose::Field) -> &mut rune::TextEdit { self.composer.edit(field) }
        fn compose_edited(&mut self, _: crate::compose::Field, _: &mut Tx) {}
        fn compose_enter(&mut self, _: crate::compose::Field) {}
        fn compose_suggest(&mut self, _: crate::compose::Field, _: i32) -> bool { false }
        fn compose_accept(&mut self, _: crate::compose::Field) -> bool { false }
        fn compose_hide_people(&mut self) {}
        fn compose_pick(&mut self, _: crate::compose::Field, _: String) {}
        fn compose_remove(&mut self, _: crate::compose::Field, _: usize) {}
        fn compose_toggle(&mut self, _: bool) {}
        fn compose_show_bcc(&mut self) {}
        fn compose_keep_this(&mut self) {}
        fn compose_open_other(&mut self, _: &mut Tx) {}
        fn compose_paste(&mut self, _: crate::compose::Field, _: &str) {}
        fn compose_line(&mut self, _: &str) {}
        fn compose_attach(&mut self, _: &[std::path::PathBuf], _: &mut Tx) {}
        fn compose_attach_picture(&mut self, _: &[u8], _: &mut Tx) {}
        fn compose_unattach(&mut self, _: usize, _: &mut Tx) {}
        fn compose_all_files(&mut self) {}
        fn opener_blocks(&mut self, _: &rune::KeyEvent, _: &Tx) -> bool { false }
        fn cancel_remove(&mut self) -> bool { false }
        fn signature_edit(&mut self, _: &str) -> &mut rune::TextEdit { unreachable!() }
        fn signature_changed(&mut self, _: &str, _: &mut Tx) {}
        fn signature_open(&mut self, _: Option<String>, _: &mut Tx) {}
        fn set_default_from(&mut self, _: &str, _: &str, _: &mut Tx) {}
        fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState { unreachable!() }
        fn compose_moving(&mut self, _: f64) {}
        fn compose_from_open(&mut self) {}
        fn compose_from_typed(&mut self, _: &str) -> String { String::new() }
        fn compose_later_open(&mut self, _: bool) {}
        fn compose_later(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn compose_later_unread(&mut self) {}
        fn compose_from(&mut self, _: String, _: String) {}
        fn writer_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn snippet_edit(&mut self, _: bool) -> &mut rune::TextEdit { unreachable!() }
        fn rule_edit(&mut self, _: crate::mail::rules::Field) -> &mut rune::TextEdit { unreachable!() }
        fn agents_act(&mut self, _: crate::agents::Act, _: &mut Tx) {}
        fn settings_section(&self) -> crate::parts::settings::Section { unreachable!() }
        fn set_settings_section(&mut self, _: crate::parts::settings::Section) {}
        fn settings_search(&self) -> &rune::TextEdit { unreachable!() }
        fn settings_search_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
    }

    fn reader_test_view(s: &ReaderTestHost, cx: &mut rune::Cx<ReaderTestHost>) -> El {
        let settings = s.mail.settings();
        let theme_look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
        let k = theme::kit(theme_look);
        let i = theme::ink(k.dark);
        let look = ReaderLook {
            title: theme::reading::TITLE_NARROW,
            body: theme::reading::BODY,
            sender: theme::reading::SENDER,
            measure: theme::reading::MEASURE,
            top: 26.0,
            title_in_band: false,
        };
        super::super::set_pane_now(Some(s.pane_w));
        col()
            .w(s.pane_w)
            .h(s.pane_h)
            .fill(i.page)
            .transition(rune::Transition::none())
            .instant_changes()
            .child(super::super::thread_view::<ReaderTestHost>(
                &k,
                &s.mail,
                &s.html,
                &s.composer,
                &s.key,
                look,
            ))
    }

    fn make_mail_with_page(
        read_mode: ThreadReadMode,
        now_ms: i64,
        key: &Key,
        page: ReaderPage,
    ) -> Mail {
        let mut settings = inbox_core::Settings::default();
        settings.thread_read_mode = read_mode;
        let mut mail = Mail::new(
            settings,
            LocalClock::new(now_ms, -8 * 3600),
            &std::collections::HashMap::new(),
        );
        let dir = inbox_api::DirectoryPage {
            network: inbox_api::NetworkPath::default(),
            download_anyway: false, leaves_replies: true,
            disk_full: false,
            damaged: false,
            repairing: false,
            repaired: None,
            failed_sign_in: None,
            revision: 1,
            accounts: vec![inbox_api::Account {
                step_check: None,
                send_limit: None,
                trouble: None,
                google_client: None,
                google_built_in: false,
                microsoft_registration: None,
                server: None,
                client_adoption: None,
                old_grant: None,
                inventory: inbox_api::Inventory::default(),
                repair: inbox_api::RepairStatus::default(),
                identities: Vec::new(),
                identity_facts: Vec::new(),
                write_rights: inbox_api::WriteRights::default(),
                backfill: inbox_api::BackfillState::Complete,
                last_checked_ms: None,
                info: inbox_api::AccountInfo {
                    id: key.account.clone(),
                    name: "Personal".into(),
                    kind: "google".into(),
                    owner: "Me".into(),
                    address: Some("me@example.com".into()),
                    hue: 0.0,
                    filing: "label".into(),
                },
                rights: inbox_api::Capabilities {
                    can_send: true,
                    open: true,
                    mark: inbox_api::Authority::Remote,
                    star: inbox_api::Authority::Remote,
                    archive: inbox_api::Authority::Remote,
                    trash: inbox_api::Authority::Remote,
                    remote_writes: true,
                    server: Vec::new(),
                },
                sync: inbox_api::SyncState::Idle,
                last_synced_ms: None,
                prefetch: inbox_api::PrefetchStatus::default(),
                pending_changes: 0,
            }],
            boxes: Vec::new(),
            unified: Vec::new(),
            inbox: inbox_api::Count { total: 1, unread: 1 },
            provider_inbox: None, needs_you: vec![],
            provider_starred: None,
            starred: inbox_api::Count::default(),
        };
        mail.engine_ready();
        let _ = mail.answer(crate::mail::Req::Directory, Ok(inbox_api::Answer::Directory(dir)), 0.0);
        let _ = mail.step(crate::mail::Event::Activate(crate::mail::Item::Thread(key.clone())), 0.0);
        let _ = mail.answer(
            crate::mail::Req::Reader { key: key.clone(), after: None },
            Ok(inbox_api::Answer::Reader(page)),
            1.0,
        );
        mail
    }

    fn make_custom_page(
        key: &Key,
        title: &str,
        sender_name: &str,
        sender_addr: &str,
        body: &str,
        date_ms: i64,
        triage: Option<ThreadTriage>,
    ) -> ReaderPage {
        let header = inbox_api::Header {
            automated: None,
            images_allowed: false,
            unsubscribe: None,
            problem: None,
            arrived_at: None,
            starred: false,
            size_estimate: None,
            unread: false,
            parts: Vec::new(),
            mailboxes: Vec::new(),
            id: format!("m-{}", key.id),
            date: date_ms,
            from: inbox_api::mail::Person {
                name: sender_name.into(),
                address: Some(sender_addr.into()),
            },
            to: vec![inbox_api::mail::Person {
                name: "Me".into(),
                address: Some("me@example.com".into()),
            }],
            cc: Vec::new(),
            preview: body.chars().take(120).collect(),
            quoted: None,
            invite: None,
            attachments: Vec::new(),
            mime: None,
            fetchable: true,
            text: Some(body.into()),
            clipped: false,
        };
        ReaderPage {
            earlier: None,
            failure: None,
            failed: 0,
            ready: 1,
            start: None,
            focus: None,
            key: key.clone(),
            title: title.into(),
            revision: 1,
            total: 1,
            messages: vec![inbox_api::ReaderMessage {
                text_cut: None, code_to_copy: None,
                from_raw: format!("{sender_name} <{sender_addr}>"),
                headers: inbox_api::MessageHeaders::default(),
                text: inbox_api::TextState::Here,
                from_me: false,
                header,
                content: inbox_api::ContentState::Loaded,
                markup: Vec::new(),
                authenticated_domain: None,
                impostor: None,
            }],
            next: None,
            triage,
        }
    }

    #[test]
    fn short_single_human_hides_reader_summary_completely_and_blocks_v() {
        let now_ms = 1_797_625_200_000_i64; // 2026-12-18 12:20 PST

        // 1. Sasha Ellis's 31-word "Sunday afternoon" -> reader hides summary strip completely.
        let key = Key::new("acct-1", "conv-sunday-afternoon-hidden");
        let mut triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Skip,
            "Sasha says Mum can take Pip Sunday afternoon — cinema or long lunch?",
        );
        triage.row.state = TriageState::Seeded;
        triage.row.short_summary = Some("Sasha says Mum can take Pip Sunday afternoon — cinema or long lunch?".into());
        triage.model = Some("aplos-demo-seed-v1".into());
        let page = make_custom_page(
            &key,
            "Sunday afternoon",
            "Sasha Ellis",
            "sasha@example.com",
            "Mum says she can take Pip on Sunday afternoon if we want to go to the cinema. Anything you want to see?\n\nIf not, we could just go for a long lunch instead.",
            now_ms,
            Some(triage.clone()),
        );
        let mail = make_mail_with_page(ThreadReadMode::Smart, now_ms, &key, page);

        // Suppressed in reader: no eligible triage, non-expandable, V disabled, set_mode cannot force Summary.
        assert!(eligible_triage(&mail, &key).is_none());
        assert!(!default_opens_in_summary(&mail, &key));
        assert!(!can_toggle(&mail, &key));
        assert!(!has_summary(&mail, &key));
        assert!(!is_summary(&mail, &key, false));
        assert_eq!(toggle_mode(&mail, &key, false), ViewMode::Full);
        set_mode(&key, ViewMode::Summary);
        assert!(!is_summary(&mail, &key, false));

        // Inbox list row summary still renders cleanly for 31-word emails.
        let list_row = inbox_api::Summary {
            key: key.clone(),
            facts: inbox_api::Card {
                account: key.account.clone(),
                id: key.id.clone(),
                subject: "Sunday afternoon".into(),
                sender: "Sasha Ellis".into(),
                sender_address: Some("sasha@example.com".into()),
                preview: "Mum says she can take Pip on Sunday afternoon...".into(),
                date: now_ms,
                unread: true,
                unread_count: 1,
                messages: 1,
                starred: false,
                attachment: false,
                draft: false,
                invite: false,
                team: false,
                category: "People".into(),
                basis: String::new(),
                arrived_at: None,
            },
            participants: "Sasha Ellis".into(),
            people: Vec::new(),
            lead: "Mum says she can take Pip on Sunday afternoon...".into(),
            mailboxes: vec!["inbox".into()],
            fresh: false,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: Some(triage.row.clone()),
        };
        assert_eq!(
            crate::parts::rows::lead_of(&mail, &list_row, false),
            crate::parts::rows::Lead::Summary(
                "Sasha says Mum can take Pip Sunday afternoon — cinema or long lunch?"
            )
        );

        let host = ReaderTestHost {
            mail,
            html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
            accounts: crate::accounts::Accounts::default(),
            composer: crate::compose::Composer::new(None),
            key: key.clone(),
            pane_w: 840.0,
            pane_h: 560.0,
            rewrites: 0,
        };
        let mut rt = rune::Runtime::new(host, reader_test_view, (840.0, 560.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);

        let elems = rt.elements();
        assert!(
            !elems.iter().any(|e| e.key.as_deref() == Some("summary-static-strip")),
            "short single-message email must NOT render summary-static-strip"
        );
        assert!(
            !elems.iter().any(|e| e.key.as_deref() == Some("summary-compact-strip")),
            "short single-message email must NOT render summary-compact-strip"
        );
        assert!(
            !elems.iter().any(|e| e.key.as_deref() == Some("summary-card")),
            "short single-message email must NOT render summary-card"
        );
        assert!(
            !elems.iter().any(|e| e.key.as_deref() == Some("untriaged-strip")),
            "triaged short single-message email must NOT render untriaged-strip"
        );

        // Focusing reader and pressing `V` must NOT switch to Summary.
        let rx = 420.0;
        let ry = 300.0;
        rt.pointer_down(rx, ry);
        rt.pointer_up(rx, ry);
        rt.frame(0.0);
        rt.key(rune::KeyEvent {
            key: rune::Key::Text("v".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(!is_summary(&rt.state.mail, &key, false));
        assert!(!rt.elements().into_iter().any(|e| e.key.as_deref() == Some("summary-card")));

        // 2. Marcus Bell's 1-line "Lunch?" -> hidden even under ThreadReadMode::Summary!
        let m_key = Key::new("acct-1", "conv-marcus-lunch-hidden");
        let mut m_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Skip,
            "Marcus asks: Thai place or new ramen counter at 12:30?",
        );
        m_triage.row.state = TriageState::Seeded;
        let m_page = make_custom_page(
            &m_key,
            "Lunch?",
            "Marcus Bell",
            "marcus@fieldnote.example",
            "Thai place or the new ramen counter? I can do 12:30.",
            now_ms,
            Some(m_triage),
        );
        let m_mail = make_mail_with_page(ThreadReadMode::Summary, now_ms, &m_key, m_page);
        assert!(eligible_triage(&m_mail, &m_key).is_none());
        assert!(!can_toggle(&m_mail, &m_key));
        assert!(!is_summary(&m_mail, &m_key, false));
    }

    #[test]
    fn full_by_default_multiline_bullets_newsletter_and_always_full_never_truncate() {
        let now_ms = 1_797_625_200_000_i64;

        // 1. Newsletter under Smart in a narrow Split-view pane (460pt): wraps onto multiple lines
        //    with zero truncation and cannot expand.
        let nl_key = Key::new("acct-1", "conv-newsletter-narrow");
        let nl_triage = make_triage(
            AplosJob::Read,
            SidebarBucket::Newsletters,
            SummaryEligibility::Recommended,
            "Issue #48 covers why local-first sync engines avoid central locks, benchmarks SQLite WAL throughput on M4 Macs, and shares three field notes on offline conflict resolution.",
        );
        let nl_body = "Welcome back to Systems Weekly Issue #48. This week we dive deep into three production stories from teams building local-first software that stays fast even when laptops spend hours offline.\n\n\
            1. Local-first sync without central locks: A small engineering team replaced their pessimistic row-locking API with an append-only operation log backed by deterministic merge rules. Across forty thousand active desktop clients, tail sync latency dropped by sixty percent and support tickets about lost edits vanished completely.\n\n\
            2. SQLite WAL throughput benchmarks on Apple Silicon: We measured sustained concurrent readers alongside batched background writers on M4 hardware with sixty-four kilobyte pages and memory-mapped I/O enabled, comparing checkpoint intervals under realistic mailbox hydration bursts.\n\n\
            3. Three field notes on offline conflict resolution: Why showing per-paragraph diffs beats last-write-wins, how to design non-color conflict cues for accessibility, and why pinning test clocks catches flaky merge regressions before release.";
        let nl_page = make_custom_page(
            &nl_key,
            "Systems Weekly #48: Local-first sync at scale",
            "Systems Weekly",
            "digest@systemsweekly.example",
            nl_body,
            now_ms,
            Some(nl_triage),
        );
        let nl_mail = make_mail_with_page(ThreadReadMode::Smart, now_ms, &nl_key, nl_page);
        assert!(!default_opens_in_summary(&nl_mail, &nl_key));
        assert!(!can_toggle(&nl_mail, &nl_key));
        let nl_host = ReaderTestHost {
            mail: nl_mail,
            html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
            accounts: crate::accounts::Accounts::default(),
            composer: crate::compose::Composer::new(None),
            key: nl_key.clone(),
            pane_w: 460.0,
            pane_h: 560.0,
            rewrites: 0,
        };
        let mut nl_rt = rune::Runtime::new(nl_host, reader_test_view, (460.0, 560.0), rune::Env::new(true, 1.0));
        nl_rt.frame(0.0);
        let nl_elems = nl_rt.elements();
        let nl_strip = nl_elems
            .iter()
            .find(|e| e.key.as_deref() == Some("summary-static-strip"))
            .expect("Newsletter under Smart must render static summary");
        let nl_lead = nl_elems
            .iter()
            .find(|e| e.key.as_deref() == Some("static-summary-lead"))
            .expect("Newsletter static lead must render");
        assert!(
            nl_lead.rect[3] > ty::UI.line_height * 1.5,
            "long newsletter summary in 460pt split pane must wrap across multiple lines, got height {}",
            nl_lead.rect[3]
        );
        assert!(
            nl_strip.rect[3] > STRIP_H + 10.0,
            "static strip must grow vertically to show full wrapped summary, got height {}",
            nl_strip.rect[3]
        );

        // 2. Complex multi-bullet thread + Due chip under ThreadReadMode::Full ("Always Full"):
        //    shows all bullets + Due chip statically, non-expandable.
        let full_key = Key::new("acct-1", "conv-wren-fox-always-full");
        let mut full_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Juliet wants larger prices and a sourdough drawing swap by the 5th.",
        );
        full_triage.row.due_date_ms = Some(1_797_897_600_000); // +3 days UTC civil
        full_triage.row.due_date_only = true;
        full_triage.summary.as_mut().unwrap().bullets = vec![
            "Make menu prices slightly larger and swap cinnamon bun for a sourdough drawing".into(),
            "Deliver print-ready files by the 5th ahead of printing on the 8th".into(),
        ];
        let full_page = make_custom_page(
            &full_key,
            "Wren & Fox menu boards",
            "Juliet Hart",
            "juliet@wrenandfox.example",
            "Hi! We love the new menu boards. Two small tweaks before we go to print on the 8th: could you bump the price type size slightly and swap the cinnamon bun illustration for a sourdough loaf? If you can send print-ready PDFs by the 5th that gives our printer plenty of room.",
            now_ms,
            Some(full_triage),
        );
        let full_mail = make_mail_with_page(ThreadReadMode::Full, now_ms, &full_key, full_page);
        assert!(!default_opens_in_summary(&full_mail, &full_key));
        assert!(!can_toggle(&full_mail, &full_key));
        assert!(!is_summary(&full_mail, &full_key, false));
        let full_host = ReaderTestHost {
            mail: full_mail,
            html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
            accounts: crate::accounts::Accounts::default(),
            composer: crate::compose::Composer::new(None),
            key: full_key.clone(),
            pane_w: 840.0,
            pane_h: 560.0,
            rewrites: 0,
        };
        let mut full_rt = rune::Runtime::new(full_host, reader_test_view, (840.0, 560.0), rune::Env::new(true, 1.0));
        full_rt.frame(0.0);
        let full_elems = full_rt.elements();
        assert!(full_elems.iter().any(|e| e.key.as_deref() == Some("summary-static-strip")));
        assert!(full_elems.iter().any(|e| e.key.as_deref() == Some("static-summary-bullets")));
        assert!(full_elems.iter().any(|e| e.key.as_deref() == Some("static-summary-bullet-0")));
        assert!(full_elems.iter().any(|e| e.key.as_deref() == Some("static-summary-bullet-1")));
        assert!(full_elems.iter().any(|e| e.key.as_deref() == Some("summary-due")));
        assert!(!full_elems.iter().any(|e| e.key.as_deref() == Some("summary-compact-strip")));

        // 3. Invoice hero under ThreadReadMode::Full: renders hero prefix + lead without duplicating Due chip.
        let inv_key = Key::new("acct-1", "conv-invoice-always-full");
        let mut inv_triage = make_triage(
            AplosJob::Update,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Stratus Cloud sent December invoice INV-2026-0941 for production compute.",
        );
        inv_triage.row.due_date_ms = Some(1_799_107_200_000);
        inv_triage.row.due_date_only = true;
        inv_triage.summary.as_mut().unwrap().hero = Some(HeroFact::Total {
            kind: HeroTotalKind::Invoice,
            amount: "$3,420".into(),
            due: Some(inbox_api::HeroWall { ms: 1_799_107_200_000, date_only: true }),
            reference: Some("INV-2026-0941".into()),
            link: None,
        });
        let inv_page = make_custom_page(
            &inv_key,
            "Stratus Cloud invoice INV-2026-0941",
            "Stratus Cloud Billing",
            "billing@stratuscloud.example",
            "Your December invoice INV-2026-0941 for $3,420.00 is ready and due Jan 5.",
            now_ms,
            Some(inv_triage),
        );
        let inv_mail = make_mail_with_page(ThreadReadMode::Full, now_ms, &inv_key, inv_page);
        assert!(!can_toggle(&inv_mail, &inv_key));
        let inv_host = ReaderTestHost {
            mail: inv_mail,
            html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
            accounts: crate::accounts::Accounts::default(),
            composer: crate::compose::Composer::new(None),
            key: inv_key.clone(),
            pane_w: 840.0,
            pane_h: 560.0,
            rewrites: 0,
        };
        let mut inv_rt = rune::Runtime::new(inv_host, reader_test_view, (840.0, 560.0), rune::Env::new(true, 1.0));
        inv_rt.frame(0.0);
        let inv_elems = inv_rt.elements();
        assert!(inv_elems.iter().any(|e| e.key.as_deref() == Some("summary-static-strip")));
        assert!(inv_elems.iter().any(|e| e.key.as_deref() == Some("static-summary-lead")));
        assert!(
            !inv_elems.iter().any(|e| e.key.as_deref() == Some("summary-due")),
            "invoice hero prefix already contains due date so summary-due chip must not duplicate it"
        );

        // 4. New person under Smart (even with long body): Full-by-default -> static summary.
        let np_key = Key::new("acct-1", "conv-new-person-smart");
        let np_triage = make_triage(
            AplosJob::NewPerson,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Maya introduces herself from Northwind Design and asks for a 20-minute intro call next week.",
        );
        let long_body = "Hi there, ".to_owned() + &"I noticed your work on Aplos Mail and wanted to introduce myself. ".repeat(10);
        let np_page = make_custom_page(
            &np_key,
            "Quick intro from Northwind",
            "Maya Patel",
            "maya@northwind.example",
            &long_body,
            now_ms,
            Some(np_triage),
        );
        let np_mail = make_mail_with_page(ThreadReadMode::Smart, now_ms, &np_key, np_page);
        assert!(!default_opens_in_summary(&np_mail, &np_key));
        assert!(!can_toggle(&np_mail, &np_key));
    }

    #[test]
    fn untriaged_empty_and_impostor_threads_render_no_static_summary_box() {
        let now_ms = 1_797_625_200_000_i64;

        // 1. Triaged with empty lead -> zero summary box, zero untriaged strip.
        let empty_key = Key::new("acct-1", "conv-empty-lead");
        let mut empty_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Skip,
            "   ",
        );
        empty_triage.row.state = TriageState::Ready;
        let empty_page = make_custom_page(
            &empty_key,
            "Quick note",
            "Sam",
            "sam@example.com",
            "Thanks!",
            now_ms,
            Some(empty_triage),
        );
        let empty_mail = make_mail_with_page(ThreadReadMode::Smart, now_ms, &empty_key, empty_page);
        assert!(eligible_triage(&empty_mail, &empty_key).is_none());
        assert!(!can_toggle(&empty_mail, &empty_key));
        let empty_host = ReaderTestHost {
            mail: empty_mail,
            html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
            accounts: crate::accounts::Accounts::default(),
            composer: crate::compose::Composer::new(None),
            key: empty_key.clone(),
            pane_w: 840.0,
            pane_h: 560.0,
            rewrites: 0,
        };
        let mut empty_rt = rune::Runtime::new(empty_host, reader_test_view, (840.0, 560.0), rune::Env::new(true, 1.0));
        empty_rt.frame(0.0);
        let empty_elems = empty_rt.elements();
        assert!(!empty_elems.iter().any(|e| e.key.as_deref() == Some("summary-static-strip")));
        assert!(!empty_elems.iter().any(|e| e.key.as_deref() == Some("summary-compact-strip")));
        assert!(!empty_elems.iter().any(|e| e.key.as_deref() == Some("untriaged-strip")));

        // Never triaged: the strip offers it only where AI sorts new mail by itself.
        for auto_triage in [false, true] {
            let key = Key::new("acct-1", "conv-untriaged");
            let page = make_custom_page(&key, "Lunch?", "Sam", "sam@example.com", "Thai place at 12:30?", now_ms, None);
            let mut mail = make_mail_with_page(ThreadReadMode::Smart, now_ms, &key, page);
            mail.ai.config = Some(inbox_api::AiConfigView { auto_triage, ..Default::default() });
            let host = ReaderTestHost {
                mail,
                accounts: crate::accounts::Accounts::default(),
                html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
                composer: crate::compose::Composer::new(None),
                key,
                pane_w: 840.0,
                pane_h: 560.0,
                rewrites: 0,
            };
            let mut rt = rune::Runtime::new(host, reader_test_view, (840.0, 560.0), rune::Env::new(true, 1.0));
            rt.frame(0.0);
            assert_eq!(rt.elements().iter().any(|e| e.key.as_deref() == Some("untriaged-strip")), auto_triage);
        }

        // 2. Impostor-flagged message with Ready triage -> zero summary box, zero untriaged strip.
        let imp_key = Key::new("acct-1", "conv-impostor-no-summary");
        let mut imp_triage = make_triage(
            AplosJob::Update,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Suspicious billing update",
        );
        imp_triage.row.state = TriageState::Ready;
        let mut imp_page = make_custom_page(
            &imp_key,
            "Urgent wire transfer",
            "CEO",
            "ceo@evil.example",
            "Please wire funds immediately.",
            now_ms,
            Some(imp_triage),
        );
        imp_page.messages[0].impostor = Some(inbox_api::Impostor::Lookalike {
            domain: "evil.example".into(),
            like: "company.example".into(),
        });
        let imp_mail = make_mail_with_page(ThreadReadMode::Summary, now_ms, &imp_key, imp_page);
        assert!(eligible_triage(&imp_mail, &imp_key).is_none());
        assert!(!can_toggle(&imp_mail, &imp_key));
        assert!(!is_summary(&imp_mail, &imp_key, false));
        let imp_host = ReaderTestHost {
            mail: imp_mail,
            html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
            accounts: crate::accounts::Accounts::default(),
            composer: crate::compose::Composer::new(None),
            key: imp_key.clone(),
            pane_w: 840.0,
            pane_h: 560.0,
            rewrites: 0,
        };
        let mut imp_rt = rune::Runtime::new(imp_host, reader_test_view, (840.0, 560.0), rune::Env::new(true, 1.0));
        imp_rt.frame(0.0);
        let imp_elems = imp_rt.elements();
        assert!(!imp_elems.iter().any(|e| e.key.as_deref() == Some("summary-static-strip")));
        assert!(!imp_elems.iter().any(|e| e.key.as_deref() == Some("summary-compact-strip")));
        assert!(!imp_elems.iter().any(|e| e.key.as_deref() == Some("summary-card")));
        assert!(!imp_elems.iter().any(|e| e.key.as_deref() == Some("untriaged-strip")));
    }

    #[test]
    fn summary_first_thread_still_opens_in_summary_card_and_swaps_cleanly() {
        let now_ms = 1_797_625_200_000_i64;
        let key = Key::new("acct-1", "conv-summary-first-regression");
        let mut triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Larkspur plans 140 field devices in March and asks whether concurrent offline edits and change attribution work.",
        );
        triage.row.state = TriageState::Seeded;
        triage.model = Some("aplos-demo-seed-v1".into());
        triage.row.due_date_ms = Some(1_797_811_200_000);
        triage.row.due_date_only = true;
        triage.summary.as_mut().unwrap().bullets = vec![
            "Confirm whether a notebook can be edited on two offline devices at once".into(),
            "Confirm whether users can see who changed what after reconnecting (140-device March rollout)".into(),
        ];
        let long_body = "Hi team,\n\nWe're planning a March rollout across 140 field tablets that spend most of each shift offline. Before we finalize the pilot, could you confirm two things for our security & field ops review?\n\n1. Can two field techs edit the same inspection notebook while both devices are offline, without losing entries when they reconnect?\n2. After sync completes, can supervisors see who changed what field and when?\n\nThanks so much — hoping to sign off by Thursday.\n\nBest,\nKemi";
        let page = make_custom_page(
            &key,
            "Larkspur rollout: field teams in March",
            "Kemi Okafor",
            "kemi@larkspur.example",
            long_body,
            now_ms,
            Some(triage),
        );
        let mail = make_mail_with_page(ThreadReadMode::Smart, now_ms, &key, page);

        assert!(default_opens_in_summary(&mail, &key));
        assert!(can_toggle(&mail, &key));
        assert!(has_summary(&mail, &key));
        assert!(is_summary(&mail, &key, false));

        let host = ReaderTestHost {
            mail,
            html: crate::html::Html::new(std::sync::Arc::new(|| {}), std::path::Path::new("/tmp"), false, None),
            accounts: crate::accounts::Accounts::default(),
            composer: crate::compose::Composer::new(None),
            key: key.clone(),
            pane_w: 840.0,
            pane_h: 560.0,
            rewrites: 0,
        };
        let mut rt = rune::Runtime::new(host, reader_test_view, (840.0, 560.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);

        // Opens in Summary Card with clickable "See full email" strip.
        let elems = rt.elements();
        assert!(elems.iter().any(|e| e.key.as_deref() == Some("summary-card")));
        let full_strip = elems
            .iter()
            .find(|e| e.key.as_deref() == Some("summary-full-strip"))
            .expect("Summary-first thread must render See full email strip");

        // Clicking "See full email" switches to Full with interactive summary-compact-strip.
        let fx = full_strip.rect[0] + full_strip.rect[2] * 0.5;
        let fy = full_strip.rect[1] + full_strip.rect[3] * 0.5;
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);
        assert!(!is_summary(&rt.state.mail, &key, false));

        let elems_full = rt.elements();
        let compact = elems_full
            .iter()
            .find(|e| e.key.as_deref() == Some("summary-compact-strip"))
            .expect("Summary-first thread in Full must render interactive summary-compact-strip");
        assert_eq!(compact.role, "button");
        assert!(!elems_full.iter().any(|e| e.key.as_deref() == Some("summary-static-strip")));

        // Clicking summary-compact-strip swaps right back to Summary Card.
        let cx = compact.rect[0] + compact.rect[2] * 0.5;
        let cy = compact.rect[1] + compact.rect[3] * 0.5;
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(is_summary(&rt.state.mail, &key, false));
        assert!(rt.elements().into_iter().any(|e| e.key.as_deref() == Some("summary-card")));

        // Pressing V via toggle_mode swaps cleanly both ways.
        assert_eq!(toggle_mode(&rt.state.mail, &key, false), ViewMode::Full);
        assert!(!is_summary(&rt.state.mail, &key, false));
        assert_eq!(toggle_mode(&rt.state.mail, &key, false), ViewMode::Summary);
        assert!(is_summary(&rt.state.mail, &key, false));
    }

    #[test]
    fn reader_summary_suppression_rules_cover_signin_compression_long_multi_and_structured() {
        let now_ms = 1_797_625_200_000_i64;

        // 1. Sign-in / OTP single short message (Kestrel Bank code) -> hidden.
        let otp_key = Key::new("acct-1", "conv-kestrel-otp");
        let mut otp_triage = make_triage(
            AplosJob::Update,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Single-use Kestrel Bank verification code 705218, expires in 10 minutes.",
        );
        otp_triage.summary.as_mut().unwrap().hero = Some(HeroFact::Code {
            code: "705218".into(),
            for_what: Some("Kestrel Bank".into()),
            link: None,
        });
        let otp_page = make_custom_page(
            &otp_key,
            "Your Kestrel Bank verification code",
            "Kestrel Bank",
            "security@kestrelbank.example",
            "Your Kestrel Bank verification code is 705218.\n\nIt expires in 10 minutes. Kestrel Bank will never call, text or email to ask you for this code.",
            now_ms,
            Some(otp_triage.clone()),
        );
        assert!(!should_show_reader_summary(&otp_page, &otp_triage));
        let otp_mail = make_mail_with_page(ThreadReadMode::Smart, now_ms, &otp_key, otp_page);
        assert!(eligible_triage(&otp_mail, &otp_key).is_none());
        assert!(!can_toggle(&otp_mail, &otp_key));
        assert!(!is_summary(&otp_mail, &otp_key, false));

        // Magic sign-in link (even with long security boilerplate) -> hidden.
        let magic_key = Key::new("acct-1", "conv-harbor-magic");
        let magic_triage = make_triage(
            AplosJob::Update,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Single-use sign-in link for Harbor, valid for 15 minutes.",
        );
        let verbose_magic_body = "Sign in to Harbor using the one-time magic link below. It expires in 15 minutes. ".to_owned()
            + &"If you did not request this sign-in link you can safely ignore this automated message from our security team. ".repeat(10);
        let magic_page = make_custom_page(
            &magic_key,
            "Sign in to Harbor",
            "Harbor",
            "no-reply@harbor.example",
            &verbose_magic_body,
            now_ms,
            Some(magic_triage.clone()),
        );
        assert!(!should_show_reader_summary(&magic_page, &magic_triage));

        // 2. Low-compression single message (> 110 words & > 550 chars, but verbose summary < 2.5x) -> hidden.
        let low_key = Key::new("acct-1", "conv-low-compression");
        let body_620 = "Our quarterly infrastructure retrospective highlighted five concrete lessons from moving search indexing to a local SQLite FTS5 worker pool. \
            First, batching writes in groups of fifty reduced disk fsync stalls by more than half across older spinning and SATA drives. \
            Second, keeping attachment hydration completely separate from header sync prevented large PDF downloads from starving inbox list updates. \
            Third, pinning virtual clocks inside integration fixtures eliminated every intermittent failure we saw on CI runners last month. \
            Fourth, bounding per-frame text shaping caches cut memory usage in split view. \
            Finally, exposing plain metrics in debug logs made regressions easy to diagnose quickly.";
        assert!(body_620.split_whitespace().count() > READER_SUMMARY_MIN_WORDS - 10);
        let body_long = format!("{body_620} Next week we will publish the updated benchmark script and share memory profiles from all three desktop platforms.");
        assert!(body_long.split_whitespace().count() > READER_SUMMARY_MIN_WORDS);
        assert!(body_long.chars().count() > READER_SUMMARY_MIN_CHARS);

        // Verbose summary (~350 chars for ~780-char body -> 2.2x < 2.5x) -> suppressed!
        let verbose_lead = "The quarterly infrastructure retrospective covered five lessons from moving search indexing to a local SQLite FTS5 worker pool: batching writes cut fsync stalls in half, separating attachment hydration unblocked inbox list updates, pinning clocks fixed flaky CI tests, bounding shaping caches cut memory usage, and debug metrics eased diagnosis.";
        assert!(body_long.chars().count() * 2 < verbose_lead.chars().count() * 5);
        let low_triage = make_triage(
            AplosJob::Update,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            verbose_lead,
        );
        let low_page = make_custom_page(
            &low_key,
            "Q4 Infrastructure Retrospective",
            "Priya Raman",
            "priya@fieldnote.example",
            &body_long,
            now_ms,
            Some(low_triage.clone()),
        );
        assert!(!should_show_reader_summary(&low_page, &low_triage));

        // 3. Same long single message with concise high-compression summary (~110 chars -> > 6x) -> shown!
        let concise_lead = "Q4 infra retro: SQLite FTS5 batching halved fsync stalls, isolated attachment hydration, and pinned CI clocks.";
        assert!(body_long.chars().count() * 2 >= concise_lead.chars().count() * 5);
        let high_triage = make_triage(
            AplosJob::Update,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            concise_lead,
        );
        let high_page = make_custom_page(
            &low_key,
            "Q4 Infrastructure Retrospective",
            "Priya Raman",
            "priya@fieldnote.example",
            &body_long,
            now_ms,
            Some(high_triage.clone()),
        );
        assert!(should_show_reader_summary(&high_page, &high_triage));

        // 4. Multi-message thread (even when each message is short) -> shown!
        let multi_key = Key::new("acct-1", "conv-multi-short");
        let multi_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Priya needs final sign-off on Option B ($4,800/mo cap) by 5 PM today.",
        );
        let mut multi_page = make_custom_page(
            &multi_key,
            "Q3 Cloud & AI Budget",
            "David Park",
            "david@fieldnote.example",
            "Option B caps monthly spend at $4,800/mo.",
            now_ms - 3_600_000,
            Some(multi_triage.clone()),
        );
        let mut msg2 = multi_page.messages[0].clone();
        msg2.header.id = "m-2".into();
        msg2.header.from.name = "Priya Raman".into();
        msg2.header.text = Some("Can you sign off on Option B before 5 PM?".into());
        multi_page.messages.push(msg2);
        multi_page.total = 2;
        assert!(should_show_reader_summary(&multi_page, &multi_triage));

        // 5. Short single message WITH structured extracted facts -> shown!
        // 5a. Unpaid invoice hero (Stratus Cloud style, 46 words)
        let inv_key = Key::new("acct-1", "conv-stratus-structured");
        let mut inv_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Unpaid December cloud bill #INV-2026-0941 from Stratus Cloud ($2,480 compute + $940 S3).",
        );
        inv_triage.row.due_date_ms = Some(now_ms + 3 * 86_400_000);
        inv_triage.row.due_date_only = true;
        inv_triage.summary.as_mut().unwrap().hero = Some(HeroFact::Total {
            kind: HeroTotalKind::Invoice,
            amount: "$3,420.00".into(),
            due: Some(inbox_api::HeroWall { ms: now_ms + 3 * 86_400_000, date_only: true }),
            reference: Some("INV-2026-0941".into()),
            link: Some("https://pay.stratuscloud.example/inv/2026-0941".into()),
        });
        let inv_page = make_custom_page(
            &inv_key,
            "Unpaid invoice #INV-2026-0941 from Stratus Cloud ($3,420.00)",
            "Stratus Cloud Billing",
            "billing@stratuscloud.example",
            "Hi Jordan,\n\nInvoice #INV-2026-0941 from Stratus Cloud is ready for payment.\n\nAmount due: $3,420.00\nDue date: Dec 21, 2026",
            now_ms,
            Some(inv_triage.clone()),
        );
        assert!(should_show_reader_summary(&inv_page, &inv_triage));

        // 5b. Explicit deadline (`due_date_ms`) without hero
        let due_key = Key::new("acct-1", "conv-due-deadline");
        let mut due_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Priya asks for Q1 sync goals by Thursday.",
        );
        due_triage.row.due_date_ms = Some(now_ms + 2 * 86_400_000);
        let due_page = make_custom_page(
            &due_key,
            "Q1 planning doc",
            "Priya Raman",
            "priya@fieldnote.example",
            "Could you fill in the sync goals by Thursday?",
            now_ms,
            Some(due_triage.clone()),
        );
        assert!(should_show_reader_summary(&due_page, &due_triage));

        // 5c. Calendar RSVP invite
        let rsvp_key = Key::new("acct-1", "conv-calendar-rsvp");
        let rsvp_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Recommended,
            "Priya scheduled Conflict viewer design review in Room 2.",
        );
        let mut rsvp_page = make_custom_page(
            &rsvp_key,
            "Conflict viewer design review",
            "Priya Raman",
            "priya@fieldnote.example",
            "Booking an hour to review the three conflict viewer options.",
            now_ms,
            Some(rsvp_triage.clone()),
        );
        rsvp_page.messages[0].header.invite = Some(inbox_api::mail::Invitation {
            title: "Conflict viewer design review".into(),
            start: now_ms + 86_400_000,
            end: now_ms + 86_400_000 + 3_600_000,
            location: "Room 2".into(),
        });
        assert!(should_show_reader_summary(&rsvp_page, &rsvp_triage));

        // 5d. Impostor warning ALWAYS suppresses AI summary (security guard: dedicated impostor banner leads).
        let mut imp_page = inv_page.clone();
        imp_page.messages[0].impostor = Some(inbox_api::Impostor::Lookalike {
            domain: "p0stbox.example".into(),
            like: "postbox.example".into(),
        });
        assert!(!should_show_reader_summary(&imp_page, &inv_triage));

        // 6. Short reply carrying huge quoted history is measured on cleaned (unquoted) text -> hidden!
        let quoted_key = Key::new("acct-1", "conv-short-reply-with-quote");
        let quoted_triage = make_triage(
            AplosJob::Ask,
            SidebarBucket::Home,
            SummaryEligibility::Optional,
            "Sam says sounds good for 3pm.",
        );
        let quoted_body = format!(
            "Sounds good for 3pm!\n\nOn Tue, 15 Dec 2026 at 10:00, Jordan wrote:\n{}",
            "> This is a long quoted message line from earlier in the chain.\n".repeat(20)
        );
        let quoted_page = make_custom_page(
            &quoted_key,
            "Re: Sync",
            "Sam",
            "sam@example.com",
            &quoted_body,
            now_ms,
            Some(quoted_triage.clone()),
        );
        assert!(!should_show_reader_summary(&quoted_page, &quoted_triage));
    }
}
