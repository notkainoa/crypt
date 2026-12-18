//! Aplos reader summary mode: the `Summary | Full` segmented switcher, structured summary card
//! (lead, due-date badge, key facts with 1-click copy, open questions, settled items, thread-wide
//! files strip, "Why it's here" disclosure, and "Read full email"), and compact lead strip in Full
//! mode.
//!
//! Layout & Rune invariants (Wave 4B):
//! - Instant cut between Summary and Full inside `conversation-{key}` (no opacity crossfade).
//! - Zero `backdrop_blur`, zero `.clip_rounded` on the card, zero `depth::float` shadows.
//! - "Never Reply Blind": opening the inline composer always switches to Full.
//! - Late-arriving summaries never auto-flip an already-opened Full thread.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use inbox_api::{
    AplosJob, DecidedBy, Key, ReaderPage, SidebarBucket, SummaryEligibility, ThreadTriage, TriageState,
};
use inbox_core::settings::ThreadReadMode;
use rune::{El, Icon, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use super::{
    CARD_PAD, CARD_R, MESSAGE_PAD, bleed, card_hover, card_ink, card_pad, file_name, file_size,
    kind, reach_width,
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

thread_local! {
    /// Explicit user `Summary | Full` overrides for this session, keyed by `key_str(key)`.
    static OVERRIDES: RefCell<HashMap<String, ViewMode>> = RefCell::new(HashMap::new());
    /// Order of insertion for bounded eviction of `OVERRIDES`.
    static OVERRIDE_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Latched initial open mode `(key_str, setting, in_summary)` once `ReaderPage` arrives,
    /// so a summary landing a second later never jumps an already-open Full thread.
    static OPENED_AS: RefCell<Option<(String, ThreadReadMode, bool)>> = const { RefCell::new(None) };
    /// Threads with `"Why it's here"` disclosure expanded.
    static WHY_OPEN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Monotonic revision bumped on mode/disclosure changes (hashed into `messages_v`).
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

/// Sets the explicit view mode for `key`.
pub fn set_mode(key: &Key, mode: ViewMode) {
    let ks = key_str(key);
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
    if changed {
        if mode == ViewMode::Full {
            push_see_full_signal(key);
        }
        bump_rev();
    }
}

/// Ensures `key` is in `Full` view ("Never Reply Blind" / Find / Message step / Print).
/// Returns `true` if the thread was previously in `Summary` mode.
pub fn ensure_full(key: &Key) -> bool {
    let ks = key_str(key);
    let was_summary = OVERRIDES.with_borrow(|m| m.get(&ks).copied()) == Some(ViewMode::Summary)
        || OPENED_AS.with_borrow(|o| o.as_ref().is_some_and(|(k, _, s)| *k == ks && *s));
    set_mode(key, ViewMode::Full);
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
        set_mode(key, ViewMode::Full);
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

/// Compact `Summary | Full` segmented control mounted inside `thread::page()` beside the
/// header/byline (never in `zen::reader_top`, which unmounts in Split view).
pub fn switcher<S: Host>(k: &Kit, key: &Key, in_summary: bool) -> El {
    let key = key.clone();
    theme::Segmented::new(&["Summary", "Full"], Some(if in_summary { 0 } else { 1 }))
        .width(Some(150.0))
        .label("Thread view")
        .on_pick(move |_s: &mut S, idx: usize, tx: &mut Tx| {
            let next = if idx == 0 { ViewMode::Summary } else { ViewMode::Full };
            set_mode(&key, next);
            if next == ViewMode::Summary {
                tx.scroll_to(super::KEY, 0.0, 0.0);
            }
        })
        .build(k)
}

/// Quiet 1-line summary lead strip rendered above messages when reading in `Full` mode and a
/// summary exists. Clicking switches cleanly to `Summary` mode.
pub fn compact_strip<S: Host>(k: &Kit, key: &Key, triage: &ThreadTriage, look: ReaderLook) -> Option<El> {
    let summary = triage.summary.as_ref()?;
    if summary.lead.trim().is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let reach = bleed(look, 0.0);
    let key_clone = key.clone();
    let strip = row()
        .key("summary-compact-strip")
        .role("button")
        .label(format!("Summary: {}. Open summary view", summary.lead))
        .w(reach_width(look, reach))
        .ml(-reach)
        .px(card_pad(look, reach))
        .h(34.0)
        .mb(super::SPACE)
        .gap(8.0)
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
        .child(icon(&SUMMARY_LINES, 13.0).color(i.muted).group_color(i.text).a11y_hidden())
        .child(
            text(summary.lead.clone())
                .font(ty::UI)
                .color(i.muted)
                .group_color(i.text)
                .truncate_fade()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(text("Summary").font(ty::META).color(i.faint).group_color(i.muted).a11y_hidden())
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            set_mode(&key_clone, ViewMode::Summary);
            tx.scroll_to(super::KEY, 0.0, 0.0);
        });
    Some(k.interactive(theme::craft::press(strip)))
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
    let i = theme::ink(k.dark);
    let summary = triage.summary.as_ref();
    let reach = bleed(look, 0.0);
    let narrow = look.measure < reading::NARROW;

    // 1. Header row: quiet lines glyph + "Summary" + optional due-date badge + stale indicator.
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
    if triage.row.state == TriageState::Stale {
        head = head.child(text("Updating…").font(ty::META).color(i.faint));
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

    // 7. Footer: "Why it's here" disclosure + "Read full email" button.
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

    let key_for_full = key.clone();
    let read_full = k.interactive(theme::craft::press(
        row()
            .key("summary-read-full")
            .role("button")
            .label("Read full email")
            .help(tooltip::unless_touch(tooltip::with_keys("Read full email", ["⇧O"])))
            .shortcut_hint("⇧O")
            .h(26.0)
            .px(8.0)
            .gap(5.0)
            .center_y()
            .radius(theme::craft::CELL)
            .hover(card_hover(k.dark))
            .press(i.pressed)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text("Read full email").font(ty::META).color(i.muted).group_color(i.text).a11y_hidden())
            .child(icon(&crate::icons::CHEVRON_RIGHT, 11.0).color(i.faint).group_color(i.text).a11y_hidden())
            .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
                set_mode(&key_for_full, ViewMode::Full);
                tx.scroll_to(super::KEY, 0.0, 0.0);
            }),
    ));

    let foot_row = row()
        .key("summary-foot")
        .w_full()
        .pt(4.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(why_btn)
        .child(el().grow(1.0).min_w(8.0).a11y_hidden())
        .child(read_full);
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
        .radius(CARD_R)
        .fill(card_ink(k.dark))
        .child(body)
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
}
