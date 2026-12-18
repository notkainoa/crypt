//! Aplos reader summary mode: animated two-card swap between structured Summary and Full email
//! cards, triage provenance badge, untriaged `"Triage now"` strip, key facts with 1-click copy,
//! open questions, settled items, thread-wide files strip, and `"Why it's here"` disclosure.
//!
//! Layout & Rune invariants:
//! - Both cards are always present when a thread has an eligible summary (one expanded, one slim
//!   34pt strip), swapping smoothly over `SWAP_DURATION` (240ms ease-out) driven by `Instant::now()`
//!   and `tx.wake_at(...)`.
//! - Zero `backdrop_blur`, zero `.clip_rounded` on settled cards, zero `depth::float` shadows.
//! - "Never Reply Blind": opening the inline composer (`ensure_full`) snaps immediately to Full.
//! - Late-arriving summaries never auto-flip an already-opened Full thread.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use inbox_api::{
    AplosJob, DecidedBy, Key, ReaderPage, SidebarBucket, SummaryEligibility, ThreadTriage,
    TriageState,
};
use inbox_core::settings::ThreadReadMode;
use rune::{El, Icon, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use super::{
    CARD_PAD, CARD_R, MESSAGE_PAD, SHELL, SPACE, bleed, card_hover, card_ink, card_pad, file_name,
    file_size, kind, reach_width, sender_name,
};
use crate::host::Host;
use crate::layout::ReaderLook;
use crate::mail::quote;
use crate::mail::smart::Act as SmartAct;
use crate::mail::{Event, Mail, files, key_str};
use crate::parts::{glance, tooltip};
use crate::theme::{self, reading, ty, weight};

/// Calm horizontal lines icon for the summary header (never sparkles).
pub static SUMMARY_LINES: Icon = Icon {
    name: "inbox-summary-lines",
    view: 16.0,
    body: r#"<path d="M2.5 4.25H13.5M2.5 8H10.5M2.5 11.75H12" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Per-thread reader view choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewMode {
    Summary,
    Full,
}

const MAX_OVERRIDES: usize = 256;
const MAX_WHY_OPEN: usize = 64;
const MAX_SWAPS: usize = 64;
const MAX_HEIGHTS: usize = 128;

/// Height of the slim collapsed Summary / "See full email" / untriaged strips.
pub const STRIP_H: f32 = 34.0;
/// Duration of the smooth two-card swap animation between Summary and Full.
pub const SWAP_DURATION: Duration = Duration::from_millis(240);
/// Default expanded height fallback when a card hasn't been laid out yet.
const DEFAULT_SUMMARY_H: f32 = 220.0;
const DEFAULT_FULL_H: f32 = 340.0;
const MAX_ANIMATED_FULL_H: f32 = 560.0;

/// Active animated transition between `ViewMode::Summary` and `ViewMode::Full`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapTransition {
    pub from: ViewMode,
    pub to: ViewMode,
    pub started: Instant,
}

thread_local! {
    /// Explicit user `Summary | Full` overrides for this session, keyed by `key_str(key)`.
    static OVERRIDES: RefCell<HashMap<String, ViewMode>> = RefCell::new(HashMap::new());
    /// Order of insertion for bounded eviction of `OVERRIDES`.
    static OVERRIDE_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Latched initial open mode `(key_str, setting, in_summary)` once `ReaderPage` arrives,
    /// so a summary landing a second later never jumps an already-open Full thread.
    static OPENED_AS: RefCell<Option<(String, ThreadReadMode, bool)>> = const { RefCell::new(None) };
    /// Active per-thread animated two-card swaps.
    static SWAPS: RefCell<HashMap<String, SwapTransition>> = RefCell::new(HashMap::new());
    /// Monotonic counter for unique swap-waker layout keys while a swap animates.
    static SWAP_FRAME: Cell<u64> = const { Cell::new(0) };
    /// Last measured expanded heights `(summary_h, full_h)` per thread for smooth height interpolation.
    static CARD_HEIGHTS: RefCell<HashMap<String, (Option<f32>, Option<f32>)>> = RefCell::new(HashMap::new());
    /// Threads with `"Why it's here"` disclosure expanded.
    static WHY_OPEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Monotonic revision bumped on mode/disclosure/animation changes (hashed into `messages_v`).
    static MODE_REV: Cell<u64> = const { Cell::new(1) };
    /// Pending `"see_full"` signal keys for Wave C to flush via `AiReq::Signal`.
    static SEE_FULL_SIGNALS: RefCell<Vec<Key>> = const { RefCell::new(Vec::new()) };
}

/// Smooth cubic ease-out curve in `0.0..=1.0`.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Revision counter for `rune::memo("messages", ...)` invalidation.
pub fn mode_rev() -> u64 {
    MODE_REV.get()
}

fn bump_rev() {
    MODE_REV.set(MODE_REV.get().wrapping_add(1));
}

/// Monotonic frame id for swap waker keys so `on_layout_tx` reliably re-arms `tx.wake_at`.
pub fn next_swap_frame() -> u64 {
    let n = SWAP_FRAME.get().wrapping_add(1);
    SWAP_FRAME.set(n);
    n
}

/// Records measured expanded heights for `key` when settled so subsequent swaps glide smoothly.
pub fn note_card_heights(key: &Key, summary_h: Option<f32>, full_h: Option<f32>) {
    let s = summary_h.filter(|h| h.is_finite() && *h > STRIP_H + 8.0);
    let f = full_h.filter(|h| h.is_finite() && *h > STRIP_H + 8.0);
    if s.is_none() && f.is_none() {
        return;
    }
    let ks = key_str(key);
    CARD_HEIGHTS.with_borrow_mut(|map| {
        if map.len() >= MAX_HEIGHTS && !map.contains_key(&ks) {
            map.clear();
        }
        let entry = map.entry(ks).or_insert((None, None));
        if let Some(h) = s {
            entry.0 = Some(h);
        }
        if let Some(h) = f {
            entry.1 = Some(h);
        }
    });
}

fn cached_card_heights(key: &Key) -> (f32, f32) {
    let ks = key_str(key);
    CARD_HEIGHTS.with_borrow(|map| {
        let (s, f) = map.get(&ks).copied().unwrap_or((None, None));
        (
            s.unwrap_or(DEFAULT_SUMMARY_H).max(STRIP_H + 40.0),
            f.unwrap_or(DEFAULT_FULL_H).clamp(STRIP_H + 60.0, MAX_ANIMATED_FULL_H),
        )
    })
}

/// Returns `(from, to, eased_progress)` while `key` is mid-swap, or `None` once settled.
pub fn swap_progress(key: &Key, now: Instant) -> Option<(ViewMode, ViewMode, f32)> {
    let ks = key_str(key);
    SWAPS.with_borrow_mut(|swaps| {
        let tr = *swaps.get(&ks)?;
        let elapsed = now.saturating_duration_since(tr.started).as_secs_f32();
        let dur = SWAP_DURATION.as_secs_f32();
        if elapsed >= dur {
            swaps.remove(&ks);
            return None;
        }
        Some((tr.from, tr.to, ease_out_cubic(elapsed / dur)))
    })
}

/// Returns `true` if `key` currently has an in-flight two-card swap animation.
pub fn is_swapping(key: &Key) -> bool {
    let ks = key_str(key);
    let now = Instant::now();
    SWAPS.with_borrow_mut(|swaps| {
        let Some(&tr) = swaps.get(&ks) else {
            return false;
        };
        if now.saturating_duration_since(tr.started) >= SWAP_DURATION {
            swaps.remove(&ks);
            return false;
        }
        true
    })
}

/// Drains thread keys where the user explicitly flipped from Summary to Full, for Wave C to
/// report `AiReq::Signal { key, signal: "see_full".into() }`.
///
/// Also advances any active two-card swap animation by bumping `MODE_REV` during `app.rs` poll
/// ticks so `tx.wake_at(...)` frames redraw smoothly until settled.
pub fn take_see_full_signals() -> Vec<Key> {
    let had_swaps = SWAPS.with_borrow_mut(|swaps| {
        if swaps.is_empty() {
            return false;
        }
        let now = Instant::now();
        swaps.retain(|_, tr| now.saturating_duration_since(tr.started) < SWAP_DURATION);
        true
    });
    if had_swaps {
        bump_rev();
    }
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

/// Sets the explicit view mode for `key` and starts a smooth two-card swap animation.
pub fn set_mode(key: &Key, mode: ViewMode) {
    let ks = key_str(key);
    let (changed, prev) = insert_override(ks.clone(), mode);
    if changed {
        if prev != mode {
            SWAPS.with_borrow_mut(|swaps| {
                if swaps.len() >= MAX_SWAPS && !swaps.contains_key(&ks) {
                    swaps.clear();
                }
                swaps.insert(
                    ks,
                    SwapTransition {
                        from: prev,
                        to: mode,
                        started: Instant::now(),
                    },
                );
            });
        }
        if mode == ViewMode::Full {
            push_see_full_signal(key);
        }
        bump_rev();
    }
}

/// Ensures `key` is in `Full` view immediately ("Never Reply Blind" / Find / Message step / Print),
/// cancelling any in-flight swap animation so composition/find is never blocked.
/// Returns `true` if the thread was previously in `Summary` mode.
pub fn ensure_full(key: &Key) -> bool {
    let ks = key_str(key);
    let was_summary = OVERRIDES.with_borrow(|m| m.get(&ks).copied()) == Some(ViewMode::Summary)
        || OPENED_AS.with_borrow(|o| o.as_ref().is_some_and(|(k, _, s)| *k == ks && *s));
    let cleared_swap = SWAPS.with_borrow_mut(|swaps| swaps.remove(&ks).is_some());
    let (changed, _) = insert_override(ks, ViewMode::Full);
    if was_summary {
        push_see_full_signal(key);
    }
    if changed || cleared_swap {
        bump_rev();
    }
    was_summary
}

/// Returns the valid `ThreadTriage` for `key` if a non-empty summary is safe to display.
pub fn eligible_triage<'a>(mail: &'a Mail, key: &Key) -> Option<&'a ThreadTriage> {
    let page = mail.reader().page.as_ref().filter(|p| p.key == *key)?;
    eligible_triage_for_page(page)
}

fn eligible_triage_for_page(page: &ReaderPage) -> Option<&ThreadTriage> {
    if page.messages.iter().any(|m| m.impostor.is_some()) {
        return None;
    }
    let triage = page.triage.as_ref()?;
    if triage.prompt_injection_suspected {
        return None;
    }
    let summary = triage.summary.as_ref()?;
    if summary.lead.trim().is_empty() {
        return None;
    }
    Some(triage)
}

/// Whether the thread currently has a safe, displayable reader summary.
pub fn has_summary(mail: &Mail, key: &Key) -> bool {
    eligible_triage(mail, key).is_some()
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
/// - "Never Reply Blind" guard: returns `false` whenever `show_composer` is `true` (and latches
///   `Full` so closing the composer with Escape never jumps back to Summary).
/// - No auto-flip after open: once a loaded `ReaderPage` opens without a summary, a summary
///   landing later does not auto-flip the open page out from under the user.
pub fn is_summary(mail: &Mail, key: &Key, show_composer: bool) -> bool {
    let Some(page) = mail.reader().page.as_ref().filter(|p| p.key == *key) else {
        return false;
    };
    let triage = eligible_triage_for_page(page);
    if triage.is_none() {
        // Latch `Full` once the page is loaded without a summary so late-arriving triage
        // does not cause a layout jump.
        let ks = key_str(key);
        let setting = mail.settings().thread_read_mode;
        OPENED_AS.with_borrow_mut(|o| {
            if o.as_ref().is_none_or(|(k, m, _)| *k != ks || *m != setting) {
                *o = Some((ks, setting, false));
            }
        });
        return false;
    }
    if show_composer {
        ensure_full(key);
        return false;
    }
    let ks = key_str(key);
    if let Some(mode) = OVERRIDES.with_borrow(|m| m.get(&ks).copied()) {
        return mode == ViewMode::Summary;
    }
    let setting = mail.settings().thread_read_mode;
    OPENED_AS.with_borrow_mut(|o| {
        if let Some((k, m, latched)) = o.as_ref()
            && *k == ks
            && *m == setting
        {
            return *latched;
        }
        let triage_ref = triage;
        let has_impostor = page.messages.iter().any(|m| m.impostor.is_some());
        let human_chars = triage_ref.and_then(|t| estimate_human_chars(page, t));
        let opens = compute_default_in_summary(setting, triage_ref, has_impostor, human_chars);
        *o = Some((ks, setting, opens));
        opens
    })
}

fn is_why_open(key: &Key) -> bool {
    let ks = key_str(key);
    WHY_OPEN.with_borrow(|s| s.contains(&ks))
}

fn toggle_why(key: &Key) {
    let ks = key_str(key);
    WHY_OPEN.with_borrow_mut(|s| {
        if !s.remove(&ks) {
            if s.len() >= MAX_WHY_OPEN {
                s.clear();
            }
            s.insert(ks);
        }
    });
    bump_rev();
}

/// Formats a calm, understated triage provenance badge from `state`, `model`, and `decided_by`.
pub fn format_provenance(triage: &ThreadTriage) -> Option<String> {
    if triage.row.state == TriageState::Stale {
        return Some("Updating…".to_owned());
    }
    let model = triage.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    if model == Some("aplos-demo-seed-v1") || triage.row.state == TriageState::Seeded {
        return Some("Triaged · Demo".to_owned());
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
            Some(format!("Triaged · {provider}"))
        }
        DecidedBy::Heuristic | DecidedBy::Facts => Some("Heuristic".to_owned()),
        DecidedBy::KindMemory => Some("Learned rule".to_owned()),
        DecidedBy::User => Some("Sorted by you".to_owned()),
        DecidedBy::Unknown => None,
    }
}

/// Inner content of the slim 1-line Summary strip (shared between steady `compact_strip` and the
/// animated two-card swap).
fn compact_strip_content(k: &Kit, triage: &ThreadTriage, lead: &str) -> El {
    let i = theme::ink(k.dark);
    let tail = if triage.row.state == TriageState::Stale {
        "Updating…".to_owned()
    } else {
        format_provenance(triage).unwrap_or_else(|| "Summary".to_owned())
    };
    row()
        .w_full()
        .h(STRIP_H)
        .gap(8.0)
        .center_y()
        .child(icon(&SUMMARY_LINES, 13.0).color(i.muted).group_color(i.text).a11y_hidden())
        .child(
            text(lead.to_owned())
                .font(ty::UI)
                .color(i.muted)
                .group_color(i.text)
                .truncate_fade()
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

/// Quiet 1-line summary lead strip rendered above messages when reading in `Full` mode and a
/// summary exists. Clicking smoothly animates into `Summary` mode.
pub fn compact_strip<S: Host>(k: &Kit, key: &Key, triage: &ThreadTriage, look: ReaderLook) -> Option<El> {
    let summary = triage.summary.as_ref()?;
    let lead = summary.lead.trim();
    if lead.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let reach = bleed(look, 0.0);
    let key_clone = key.clone();
    let strip = row()
        .key("summary-compact-strip")
        .role("button")
        .label(format!("Summary: {lead}. Open summary view"))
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
        .child(compact_strip_content(k, triage, lead))
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            set_mode(&key_clone, ViewMode::Summary);
            tx.scroll_to(super::KEY, 0.0, 0.0);
            tx.wake_at(tx.clock() + 1.0 / 120.0);
        });
    Some(k.interactive(theme::craft::press(strip)))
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
                .truncate_fade()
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
/// matching `compact_strip`'s exact geometry and quiet style. Clicking smoothly animates to Full.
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
            set_mode(&key_clone, ViewMode::Full);
            tx.wake_at(tx.clock() + 1.0 / 120.0);
        });
    k.interactive(theme::craft::press(strip))
}

/// Quiet slim bar shown above untriaged (`page.triage.is_none()` or `Pending` / `Failed`) emails
/// with a 1-click `"Triage now"` action guarded against concurrent triage runs.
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
    let i = theme::ink(k.dark);
    let reach = bleed(look, 0.0);
    let is_pending = state == Some(TriageState::Pending);
    let is_failed = state == Some(TriageState::Failed);
    let busy = is_pending || mail.ai.retriage_in_flight.is_some();

    let status_text = if is_pending {
        "Triaging…"
    } else if is_failed && !busy {
        "Triage failed"
    } else {
        "Not triaged yet"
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
            .label("Triage now")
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
                text("Triage now")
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
                    .font(ty::META)
                    .color(i.faint)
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

/// Compact `.flex_wrap()` attachment strip for Summary mode.
fn files_in_thread_strip<S: Host>(k: &Kit, page: &ReaderPage) -> Option<El> {
    let thread_files = collect_thread_files(page);
    if thread_files.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let total = thread_files.len();
    let shown = total.min(8);
    let mut pills = row()
        .key("summary-files-row")
        .w_full()
        .gap(6.0)
        .flex_wrap()
        .center_y();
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
            .h(28.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .max_w(240.0)
            .radius(theme::craft::CELL)
            .fill(i.well)
            .border(1.0, i.rule)
            .hover(card_hover(k.dark))
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(glyph, 13.0).color(i.muted).a11y_hidden())
            .child(
                text(name)
                    .font(ty::META)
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
        pills = pills.child(k.interactive(theme::craft::press(pill)));
    }
    if total > shown {
        pills = pills.child(
            text(format!("+{} more", total - shown))
                .font(ty::META)
                .color(i.faint),
        );
    }
    Some(
        col()
            .key("summary-files")
            .w_full()
            .gap(6.0)
            .child(text("Files in thread").font(ty::META).color(i.faint))
            .child(pills),
    )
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
        DecidedBy::Decisions | DecidedBy::Thinking => Some("by AI triage"),
        DecidedBy::KindMemory => Some("from earlier mail from this sender"),
        DecidedBy::User => Some("chosen by you"),
    };
    let mut parts = vec![place];
    if let Some(src) = source {
        parts.push(src.to_owned());
    }
    if let Some(why) = triage.row.why.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
        parts.push(why.to_owned());
    }
    parts.join("  ·  ")
}

/// Builds the inner body of `summary_card` (shared by steady-state `summary_card` and
/// `animated_summary_slot`).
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
    let narrow = look.measure < reading::NARROW;

    // 1. Header row: quiet lines glyph + "Summary" + optional due-date badge + provenance badge.
    let mut head = row()
        .key("summary-head")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(&SUMMARY_LINES, 14.0).color(i.muted).a11y_hidden())
        .child(text("Summary").font(weight(ty::META, 600.0)).color(i.muted));
    if let Some(due_ms) = triage.row.due_date_ms {
        let due_words = format!("Due {}", mail.clock().when(due_ms));
        head = head.child(
            row()
                .key("summary-due")
                .h(20.0)
                .px(8.0)
                .center_y()
                .radius(theme::craft::KEYCAP)
                .fill(i.well)
                .border(1.0, i.rule)
                .child(text(due_words).font(ty::META).color(i.text)),
        );
    }
    head = head.child(el().grow(1.0).a11y_hidden());
    if let Some(prov) = format_provenance(triage) {
        let mut badge = row()
            .key("summary-provenance")
            .h(20.0)
            .px(7.0)
            .center_y()
            .radius(theme::craft::KEYCAP)
            .fill(i.well)
            .border(1.0, i.rule)
            .child(text(prov).font(ty::META).color(i.faint));
        if let Some(model) = triage.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            badge = badge.help(tooltip::unless_touch(format!("Model: {model}")));
        }
        head = head.child(badge);
    }

    let mut body = col().key("summary-card-body").w_full().gap(14.0).child(head);

    // 2. Lead takeaway prose.
    if let Some(s) = summary {
        let lead = s.lead.trim().to_owned();
        if !lead.is_empty() {
            body = body.child(
                text(lead.clone())
                    .key("summary-lead")
                    .font(look.body)
                    .color(i.text)
                    .wrap()
                    .max_lines(6)
                    .help_when_truncated(lead)
                    .selectable(true)
                    .selection_color(k.selection())
                    .w_full(),
            );
        }

        // 3. Key Facts grid (`SummaryFact`).
        if !s.facts.is_empty() {
            let label_w = if narrow { 96.0 } else { 120.0 };
            let mut facts_col = col().key("summary-facts").w_full().gap(6.0);
            for (idx, fact) in s.facts.iter().enumerate().take(8) {
                let val = fact.value.clone();
                let copy_btn = fact.copyable.then(|| {
                    let v = val.clone();
                    let btn = row()
                        .key(format!("summary-fact-copy-{idx}"))
                        .role("button")
                        .label(format!("Copy {}", fact.label))
                        .help(tooltip::unless_touch(format!("Copy {}", fact.label)))
                        .h(22.0)
                        .px(7.0)
                        .gap(4.0)
                        .center_y()
                        .radius(theme::craft::KEYCAP)
                        .fill(i.well)
                        .border(1.0, i.rule)
                        .hover(card_hover(k.dark))
                        .press(i.pressed)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(icon(&glance::COPY, 11.0).color(i.muted).a11y_hidden())
                        .child(text("Copy").font(ty::META).color(i.muted).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                            s.send(Event::Glance(SmartAct::Copy(v.clone(), "Value")), tx);
                        });
                    k.interactive(theme::craft::press(btn))
                });
                let fact_row = row()
                    .key(format!("summary-fact-{idx}"))
                    .w_full()
                    .gap(10.0)
                    .items_start()
                    .child(
                        text(fact.label.clone())
                            .font(ty::META)
                            .color(i.faint)
                            .w(label_w)
                            .shrink()
                            .truncate()
                            .help_when_truncated(fact.label.clone()),
                    )
                    .child(
                        text(val)
                            .font(look.body)
                            .color(i.text)
                            .wrap()
                            .max_lines(3)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .selectable(true)
                            .selection_color(k.selection()),
                    )
                    .children(copy_btn);
                facts_col = facts_col.child(fact_row);
            }
            body = body.child(facts_col);
        }

        // 4. Open Questions list (when non-empty).
        if !s.open_questions.is_empty() {
            let mut q_col = col()
                .key("summary-questions")
                .w_full()
                .gap(5.0)
                .child(text("Open questions").font(ty::META).color(i.faint));
            for (idx, q) in s.open_questions.iter().enumerate().take(6) {
                q_col = q_col.child(
                    row()
                        .key(format!("summary-question-{idx}"))
                        .w_full()
                        .gap(8.0)
                        .items_start()
                        .child(text("•").font(ty::UI).color(i.muted).a11y_hidden())
                        .child(
                            text(q.clone())
                                .font(ty::UI)
                                .color(i.body)
                                .wrap()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .selectable(true)
                                .selection_color(k.selection()),
                        ),
                );
            }
            body = body.child(q_col);
        }

        // 5. Settled list (when non-empty).
        if !s.settled.is_empty() {
            let mut s_col = col()
                .key("summary-settled")
                .w_full()
                .gap(5.0)
                .child(text("Settled").font(ty::META).color(i.faint));
            for (idx, item) in s.settled.iter().enumerate().take(6) {
                s_col = s_col.child(
                    row()
                        .key(format!("summary-settled-{idx}"))
                        .w_full()
                        .gap(8.0)
                        .items_start()
                        .child(text("✓").font(ty::META).color(i.muted).a11y_hidden())
                        .child(
                            text(item.clone())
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
            body = body.child(s_col);
        }
    }

    // 6. Files in thread strip (attachments are never hidden in Summary mode).
    body = body.children(files_in_thread_strip::<S>(k, page));

    // 7. Footer: "Why it's here" disclosure (the slim "See full email" card sits directly below).
    let why_open = is_why_open(key);
    let key_for_why = key.clone();
    let why_btn = k.interactive(
        row()
            .key("summary-why-toggle")
            .role("button")
            .label("Why it's here")
            .expanded(why_open)
            .h(26.0)
            .px(6.0)
            .ml(-6.0)
            .gap(4.0)
            .center_y()
            .radius(theme::craft::CELL)
            .hover(card_hover(k.dark))
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text("Why it's here").font(ty::META).color(i.faint).group_color(i.muted).a11y_hidden())
            .child(
                icon(
                    if why_open {
                        &rune_kit::glyphs::CHEVRON_UP
                    } else {
                        &crate::icons::CHEVRON_DOWN
                    },
                    11.0,
                )
                .color(i.faint)
                .group_color(i.muted)
                .a11y_hidden(),
            )
            .on_press_tx(move |_s: &mut S, _tx: &mut Tx| {
                toggle_why(&key_for_why);
            }),
    );

    let foot_row = row()
        .key("summary-foot")
        .w_full()
        .pt(4.0)
        .gap(8.0)
        .center_y()
        .child(why_btn);
    body = body.child(foot_row);

    if why_open {
        let why_line = format_why_explanation(triage);
        body = body.child(
            text(why_line)
                .key("summary-why-body")
                .font(ty::META)
                .color(i.muted)
                .wrap()
                .w_full(),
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
        .pt(MESSAGE_PAD)
        .pb(CARD_PAD)
        .mb(SPACE)
        .radius(CARD_R)
        .fill(card_ink(k.dark))
        .child(body)
}

/// Animated top Summary slot interpolating smoothly between slim `compact_strip` (`expand = 0.0`)
/// and expanded `summary_card` (`expand = 1.0`).
#[allow(clippy::too_many_arguments)]
pub fn animated_summary_slot<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    triage: &ThreadTriage,
    look: ReaderLook,
    expand: f32,
) -> El {
    let reach = bleed(look, 0.0);
    let pad = card_pad(look, reach);
    let (summary_h, _) = cached_card_heights(key);
    let s = expand.clamp(0.0, 1.0);
    let h = (STRIP_H + (summary_h - STRIP_H) * s).round();
    let strip_alpha = (1.0 - s * 2.5).clamp(0.0, 1.0);
    let full_alpha = ((s - 0.15) / 0.85).clamp(0.0, 1.0);
    let lead = triage.summary.as_ref().map(|su| su.lead.trim()).unwrap_or("");

    let mut slot = col()
        .key("summary-swap-top")
        .w(reach_width(look, reach))
        .ml(-reach)
        .h(h)
        .mb(SPACE)
        .radius(CARD_R)
        .fill(card_ink(k.dark))
        .clip_rounded(CARD_R);

    if strip_alpha > 0.01 {
        slot = slot.child(
            row()
                .key("summary-swap-strip")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .px(pad)
                .h(STRIP_H)
                .center_y()
                .opacity(strip_alpha)
                .a11y_hidden()
                .child(compact_strip_content(k, triage, lead)),
        );
    }
    if full_alpha > 0.01 {
        slot = slot.child(
            col()
                .key("summary-swap-body")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .px(pad)
                .pt(MESSAGE_PAD)
                .pb(CARD_PAD)
                .opacity(full_alpha)
                .child(summary_card_body::<S>(k, mail, key, page, triage, look)),
        );
    }
    slot
}

/// Animated bottom Full-email slot interpolating smoothly between slim `"See full email"` strip
/// (`expand = 0.0`) and expanded `full_email` (`expand = 1.0`).
#[allow(clippy::too_many_arguments)]
pub fn animated_full_slot<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: &Key,
    page: &ReaderPage,
    look: ReaderLook,
    expand: f32,
    full_email: El,
) -> El {
    let reach = bleed(look, 0.0);
    let pad = card_pad(look, reach);
    let (_, full_h) = cached_card_heights(key);
    let f = expand.clamp(0.0, 1.0);
    let h = (STRIP_H + (full_h - STRIP_H) * f).round();
    let strip_alpha = (1.0 - f * 2.5).clamp(0.0, 1.0);
    let body_alpha = ((f - 0.12) / 0.88).clamp(0.0, 1.0);
    let meta = full_strip_meta(mail, key, page);

    // Preserve full horizontal bleed (including stacked unread card `SHELL`) while clipping vertically.
    let bleed_pad = reach + SHELL;
    let mut slot = col()
        .key("summary-swap-bottom")
        .w(reach_width(look, reach) + 2.0 * SHELL)
        .ml(-bleed_pad)
        .px(bleed_pad)
        .h(h)
        .clip_rounded(0.0);

    if body_alpha > 0.01 {
        slot = slot.child(
            col()
                .key("summary-swap-full-body")
                .w_full()
                .opacity(body_alpha)
                .child(full_email),
        );
    }
    if strip_alpha > 0.01 {
        slot = slot.child(
            row()
                .key("summary-swap-full-strip")
                .pin(Some(SHELL), Some(0.0), Some(SHELL), None)
                .px(pad)
                .h(STRIP_H)
                .center_y()
                .radius(CARD_R)
                .fill(card_ink(k.dark))
                .opacity(strip_alpha)
                .a11y_hidden()
                .child(compact_full_strip_content(k, &meta)),
        );
    }
    slot
}

#[cfg(test)]
mod tests {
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
        assert!(text.contains("by AI triage"));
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

        // Demo seed model or Seeded state -> "Triaged · Demo"
        t.row.state = TriageState::Ready;
        t.model = Some("aplos-demo-seed-v1".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · Demo"));

        t.row.state = TriageState::Seeded;
        t.model = None;
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · Demo"));

        // AI model providers under Ready + Decisions / Thinking
        t.row.state = TriageState::Ready;
        t.row.decided_by = DecidedBy::Decisions;
        t.model = Some("gemini-2.5-flash".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · Gemini"));

        t.model = Some("google/gemini-2.5-pro".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · Gemini"));

        t.row.decided_by = DecidedBy::Thinking;
        t.model = Some("claude-sonnet-4-5".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · Claude"));

        t.model = Some("gpt-4o-mini".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · OpenAI"));

        t.model = Some("o3-mini".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · OpenAI"));

        t.model = Some("o4-mini".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · OpenAI"));

        t.model = Some("o1".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · OpenAI"));

        t.model = Some("llama-3.3-70b".into());
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · AI"));

        t.model = None;
        assert_eq!(format_provenance(&t).as_deref(), Some("Triaged · AI"));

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

    #[test]
    fn set_mode_starts_swap_and_ensure_full_snaps() {
        let k = Key::new("acct-1", "conv-swap-test");
        set_mode(&k, ViewMode::Summary);
        assert!(is_swapping(&k));
        let now = Instant::now();
        let active = swap_progress(&k, now).expect("swap should be active immediately");
        assert_eq!(active.0, ViewMode::Full);
        assert_eq!(active.1, ViewMode::Summary);
        assert!((0.0..=1.0).contains(&active.2));

        // After SWAP_DURATION elapses, swap_progress settles and clears.
        assert_eq!(swap_progress(&k, now + SWAP_DURATION + Duration::from_millis(5)), None);
        assert!(!is_swapping(&k));

        // Switching back to Full starts a Summary -> Full swap.
        set_mode(&k, ViewMode::Full);
        assert!(is_swapping(&k));
        let rev_swap = swap_progress(&k, Instant::now()).expect("reverse swap should be active");
        assert_eq!(rev_swap.0, ViewMode::Summary);
        assert_eq!(rev_swap.1, ViewMode::Full);

        // Switching to Summary and calling ensure_full snaps immediately to Full with no swap.
        set_mode(&k, ViewMode::Summary);
        assert!(is_swapping(&k));
        assert!(ensure_full(&k));
        assert!(!is_swapping(&k));
        assert_eq!(swap_progress(&k, Instant::now()), None);
    }
}
