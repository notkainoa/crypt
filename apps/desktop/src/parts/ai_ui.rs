//! Shared opaque Rune UI primitives for Aplos Mail's AI surfaces:
//!
//! 1. **Suggested action pills** ([`suggested_pill`], [`SuggestedPill`], [`SuggestedPillData`],
//!    [`suggested_pills_row`], [`estimate_pill_width`]) for compact fixed-height inbox rows,
//!    non-sticky reader suggestion rows, and AI proposal cards.
//! 2. **Segmented `Summary | Full` toggle** ([`summary_toggle`], [`SummaryToggle`], [`ReaderMode`],
//!    [`SummaryStatus`]) built on `theme::craft::well` + sliding `theme::craft::cell` on
//!    `theme::craft::DETENT` (`180 ms`, zero bounce).
//! 3. **Grounded citation chips** ([`citation_chip`], [`CitationChip`], [`CitationData`],
//!    [`CitationKind`], [`citation_strip`], [`inline_cited_prose`]) for in-thread jumps and
//!    mailbox-wide Ask AI citations.
//! 4. **Triage shimmer & settled badges** ([`triage_shimmer_badge`], [`row_triage_shimmer_badge`],
//!    [`reader_triage_shimmer_badge`], [`band_sorting_pill`], [`settled_triage_badge`],
//!    [`row_due_badge`]) with Reduce-Motion-safe flat fills.
//! 5. **Ask AI spotlight row & starter prompts** ([`ask_ai_row`], [`AskAiRow`], [`AskScope`],
//!    [`AskPhase`], [`starter_prompt_row`], [`starter_prompt_section`]).
//!
//! **Design & Rune invariants enforced here:**
//! - Strictly opaque surfaces: **never** calls `backdrop_blur` (the window's 2-blur frost budget
//!   belongs solely to the reader's reply dock and composer).
//! - Built on `theme::ink`, `theme::depth`, `theme::craft`, `theme::motion`, `theme::ty`, and
//!   `theme::reading`: flat tonal fills, concentric radii, literal `16×16` stroke glyphs (zero
//!   sparkle icons, zero bars down an edge).
//! - Multi-line pill and citation rows use `.flex_wrap()` (never `.wrap()`, which wraps text only).
//! - Shortcut tooltips pair `tooltip::unless_touch(tooltip::with_keys(...))` with `.shortcut_hint(...)`
//!   and never repeat `(Key)` inside `.help(...)`.
//! - Selected/active interactive surfaces use `k.interactive_with(...)` so hover never overwrites
//!   the active fill.

use std::ops::Range;
use std::rc::Rc;

use inbox_api::{ActionKind, AiCitation, Key as ThreadKey};
use inbox_core::Accent;
use rune::{
    Color, Cursor, Easing, El, Icon, Link, LinkPaint, LiveRegion, LoopSpec, PillStyle, Span,
    TextStyle, Tx, col, el, icon, oklcha, rich, row, text,
};
use rune_kit::{Kit, Loader, Spinner, glyphs};

use crate::host::Host;
use crate::icons;
use crate::keys;
use crate::parts::{actions, glance, keycap, thread, tooltip};
use crate::shell::turn;
use crate::theme::{self, craft, depth, frame as f, motion, reading, ty, weight};

/// Height of a reader suggestion row pill (non-sticky `chips::line` slot).
pub const SUGGEST_ROW_H: f32 = 28.0;
/// Fixed minimum height (50 pt) for [`AskAiRow`] so phase transitions never shift rows below.
pub const SPOTLIGHT_MIN_H: f32 = 50.0;
/// Stable element key for `active_descendant` and scroll-into-view in unified search.
pub const ASK_SPOTLIGHT_KEY: &str = "unified-ask-ai";

/// Sanitizes dynamic IDs for Rune `.key(...)` calls: `'/'` splits a Rune key path.
pub fn clean_key(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            other => other,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Literal 16×16 monoline icons (1.25 pt stroke, zero sparkles)
// ---------------------------------------------------------------------------------------------

/// North-east jump arrow (provenance & citation jumps).
pub static JUMP_ARROW: Icon = Icon {
    name: "inbox-ai-jump-arrow",
    view: 16.0,
    body: r#"<path d="M5.25 10.75L10.75 5.25M6.25 5.25H10.75V9.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Calendar with plus (`AddToCalendar`).
pub static CALENDAR_PLUS: Icon = Icon {
    name: "inbox-ai-calendar-plus",
    view: 16.0,
    body: r#"<path d="M2 3.5H14V13.5H2Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M2 6.5H14M5 2V4.5M11 2V4.5M8 8.25V11.75M6.25 10H9.75" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

/// Shield with check (`AllowSender` / mark safe).
pub static SHIELD_CHECK: Icon = Icon {
    name: "inbox-ai-shield-check",
    view: 16.0,
    body: r#"<path d="M8 2L13 4V8C13 11.1 10.8 13.2 8 14.25C5.2 13.2 3 11.1 3 8V4L8 2Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M5.75 8.1L7.25 9.6L10.35 6.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

/// Plain dialogue bubble with two lines for [`AskAiRow`] and [`starter_prompt_row`].
pub static ASK_PROMPT: Icon = Icon {
    name: "inbox-ai-ask-prompt",
    view: 16.0,
    body: r#"<path d="M2.5 3.75C2.5 3.06 3.06 2.5 3.75 2.5H12.25C12.94 2.5 13.5 3.06 13.5 3.75V9.75C13.5 10.44 12.94 11 12.25 11H6.5L3.25 13.5V11H3.75C3.06 11 2.5 10.44 2.5 9.75Z" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linejoin="round"/><path d="M5.5 6.25H10.5M5.5 8.5H8.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

// ---------------------------------------------------------------------------------------------
// 1. Suggested action pills
// ---------------------------------------------------------------------------------------------

/// Semantic action category mapped strictly to literal monoline glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SuggestedPillKind {
    Reply,
    ReplyAll,
    FollowUp,
    QuickReply,
    Archive,
    Snooze,
    RsvpAccept,
    RsvpMaybe,
    RsvpDecline,
    AddCalendar,
    OpenLink,
    TrackPackage,
    PayInvoice,
    CopyCode,
    ViewReceipt,
    ViewAttachment,
    ReviewDoc,
    Unsubscribe,
    MarkSafe,
    BlockSender,
    MuteThread,
    MoveBucket,
}

impl SuggestedPillKind {
    pub fn from_action_kind(kind: ActionKind) -> Option<Self> {
        Some(match kind {
            ActionKind::QuickReply => Self::QuickReply,
            ActionKind::AiDraftReply => Self::Reply,
            ActionKind::ReplyAll => Self::ReplyAll,
            ActionKind::Archive => Self::Archive,
            ActionKind::Snooze => Self::Snooze,
            ActionKind::FollowUp => Self::FollowUp,
            ActionKind::OpenLink => Self::OpenLink,
            ActionKind::TrackPackage => Self::TrackPackage,
            ActionKind::PayInvoice => Self::PayInvoice,
            ActionKind::RsvpAccept => Self::RsvpAccept,
            ActionKind::RsvpDecline => Self::RsvpDecline,
            ActionKind::RsvpMaybe => Self::RsvpMaybe,
            ActionKind::AddToCalendar => Self::AddCalendar,
            ActionKind::Unsubscribe => Self::Unsubscribe,
            ActionKind::CopyCode => Self::CopyCode,
            ActionKind::ViewAttachment => Self::ViewAttachment,
            ActionKind::ReviewDoc => Self::ReviewDoc,
            ActionKind::AllowSender => Self::MarkSafe,
            ActionKind::BlockSender => Self::BlockSender,
            ActionKind::MoveBucket => Self::MoveBucket,
            ActionKind::Unknown => return None,
        })
    }

    pub fn icon(self) -> &'static Icon {
        match self {
            Self::Reply | Self::QuickReply => &icons::REPLY,
            Self::ReplyAll => &actions::REPLY_ALL,
            Self::FollowUp => &icons::SENT,
            Self::Archive | Self::RsvpAccept => &glyphs::CHECK_SMALL,
            Self::Snooze | Self::RsvpMaybe => &icons::CLOCK,
            Self::RsvpDecline => &icons::CLOSE,
            Self::AddCalendar => &CALENDAR_PLUS,
            Self::OpenLink => &icons::EXTERNAL,
            Self::TrackPackage => &glance::PACKAGE,
            Self::PayInvoice => &icons::CREDIT_CARD,
            Self::CopyCode => &glance::COPY,
            Self::ViewReceipt => &icons::RECEIPTS,
            Self::ViewAttachment => &icons::PAPERCLIP,
            Self::ReviewDoc => &glyphs::FILE_TEXT,
            Self::Unsubscribe | Self::MuteThread => &icons::BELL_OFF,
            Self::MarkSafe => &SHIELD_CHECK,
            Self::BlockSender => &icons::SPAM,
            Self::MoveBucket => &thread::FORWARD,
        }
    }
}

/// Visual weight of a suggested pill across rows, reader suggestion lines, and proposal cards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SuggestedPillVariant {
    /// Solid `craft::primary` CTA (reserved for the single solid CTA on a proposal card).
    PrimarySolid,
    /// Quiet accent-washed pill (high-salience CTA without heavy drop shadow).
    PrimaryAccent,
    /// Machined keycap/key face (`craft::keycap` on rows, `craft::key` on reader/cards).
    #[default]
    LeadKey,
    /// Hairline secondary chip (`border(1, i.rule)` on rows, `i.chip` elsewhere).
    QuietChip,
    /// Settled confirmation state in theme-derived green ink.
    Completed,
}

/// Mounting surface controlling height, padding, focusability, and drag isolation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SuggestedPillSurface {
    /// Full-width 1-line inbox row (`24 pt` tall, `.focusable(false)`, no-op `.on_drag`).
    CompactRow,
    /// Tight 2-line Split-View or Compact row (`22 pt` tall, `.focusable(false)`, no-op `.on_drag`).
    CompactRowTight,
    /// Non-sticky reader suggestions line (`28 pt` tall, focusable, `.help_above()`).
    #[default]
    ReaderLine,
    /// Standalone AI proposal card button (`f::target()`, `px 14`).
    ProposalCard,
}

/// How an attached keyboard shortcut renders on the pill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PillShortcutStyle {
    /// Machined `19×19` keycap chip (`parts::keycap::chip`).
    #[default]
    Keycap,
    /// Quiet trailing `ty::META` words (`parts::keycap::words`).
    Words,
    /// Announced via `.shortcut_hint` and tooltip keycap only.
    TooltipOnly,
}

/// Declarative data for a suggested action pill (hashable for `rune::memo`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SuggestedPillData {
    pub id: String,
    pub kind: SuggestedPillKind,
    pub label: String,
    pub accessible_label: Option<String>,
    pub tooltip: Option<String>,
    pub variant: SuggestedPillVariant,
    pub completed: bool,
    pub loading: bool,
    pub disabled: bool,
}

impl SuggestedPillData {
    pub fn new(
        id: impl Into<String>,
        kind: SuggestedPillKind,
        label: impl Into<String>,
        variant: SuggestedPillVariant,
    ) -> Self {
        Self {
            id: id.into(),
            kind,
            label: label.into(),
            accessible_label: None,
            tooltip: None,
            variant,
            completed: false,
            loading: false,
            disabled: false,
        }
    }

    pub fn with_tooltip(mut self, tip: impl Into<String>) -> Self {
        let t = tip.into();
        self.tooltip = (!t.is_empty()).then_some(t);
        self
    }

    pub fn with_accessible_label(mut self, label: impl Into<String>) -> Self {
        let l = label.into();
        self.accessible_label = (!l.is_empty()).then_some(l);
        self
    }

    pub fn completed(mut self, done: bool) -> Self {
        self.completed = done;
        if done {
            self.variant = SuggestedPillVariant::Completed;
        }
        self
    }
}

const ROW_PILL_FONT: TextStyle = TextStyle::new(12.0, 520.0).lh(15.0).features("'tnum' 1");
const LINE_PILL_FONT: TextStyle = TextStyle::new(12.5, 500.0).lh(16.0).features("'tnum' 1");
const LINE_PILL_PRIMARY_FONT: TextStyle = TextStyle::new(12.5, 560.0).lh(16.0).features("'tnum' 1");

/// Builds a single opaque suggested action pill (`<S: Host>` convenience entrypoint).
#[allow(clippy::too_many_arguments)]
pub fn suggested_pill<S: Host>(
    k: &Kit,
    key_prefix: &str,
    data: &SuggestedPillData,
    surface: SuggestedPillSurface,
    shortcut: Option<(&str, PillShortcutStyle)>,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let mut builder = SuggestedPill::from_data(key_prefix, data)
        .surface(surface)
        .on_press_tx(on_press);
    if let Some((sc, style)) = shortcut {
        builder = builder.shortcut(sc, style);
    }
    builder.build(k)
}

/// Fluent builder for an opaque suggested action pill.
pub struct SuggestedPill<S: Host> {
    key: String,
    kind: Option<SuggestedPillKind>,
    custom_icon: Option<&'static Icon>,
    label: String,
    a11y_label: Option<String>,
    tooltip: Option<String>,
    shortcut: Option<String>,
    shortcut_style: PillShortcutStyle,
    variant: SuggestedPillVariant,
    surface: SuggestedPillSurface,
    max_width: Option<f32>,
    loading: bool,
    disabled: bool,
    on_press: Option<Box<dyn Fn(&mut S, &mut Tx)>>,
}

impl<S: Host> SuggestedPill<S> {
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            key: clean_key(&key.into()),
            kind: None,
            custom_icon: None,
            label: label.into(),
            a11y_label: None,
            tooltip: None,
            shortcut: None,
            shortcut_style: PillShortcutStyle::Keycap,
            variant: SuggestedPillVariant::LeadKey,
            surface: SuggestedPillSurface::ReaderLine,
            max_width: None,
            loading: false,
            disabled: false,
            on_press: None,
        }
    }

    pub fn from_data(key_prefix: &str, data: &SuggestedPillData) -> Self {
        let variant = if data.completed { SuggestedPillVariant::Completed } else { data.variant };
        let mut b = Self::new(format!("{key_prefix}-{}", data.id), data.label.clone())
            .kind(data.kind)
            .variant(variant)
            .loading(data.loading)
            .disabled(data.disabled);
        if data.completed {
            b = b.icon(&glyphs::CHECK);
        }
        if let Some(a11y) = &data.accessible_label {
            b = b.accessible_label(a11y.clone());
        }
        if let Some(tip) = &data.tooltip {
            b = b.tooltip(tip.clone());
        }
        b
    }

    pub fn kind(mut self, kind: SuggestedPillKind) -> Self {
        self.kind = Some(kind);
        self
    }

    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.custom_icon = Some(glyph);
        self
    }

    pub fn variant(mut self, variant: SuggestedPillVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn surface(mut self, surface: SuggestedPillSurface) -> Self {
        self.surface = surface;
        self
    }

    pub fn accessible_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Hover tooltip text (never embed `(Key)` here; use `.shortcut(...)`).
    pub fn tooltip(mut self, tip: impl Into<String>) -> Self {
        let t = tip.into();
        if !t.is_empty() {
            self.tooltip = Some(t);
        }
        self
    }

    pub fn shortcut(mut self, key: impl Into<String>, style: PillShortcutStyle) -> Self {
        let s = key.into();
        if !s.is_empty() {
            self.shortcut = Some(s);
            self.shortcut_style = style;
        }
        self
    }

    pub fn max_w(mut self, width: f32) -> Self {
        self.max_width = Some(width);
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_press_tx(mut self, f: impl Fn(&mut S, &mut Tx) + 'static) -> Self {
        self.on_press = Some(Box::new(f));
        self
    }

    pub fn build(self, k: &Kit) -> El {
        let i = theme::ink(k.dark);
        let contrast = theme::look().contrast;
        let is_row = matches!(self.surface, SuggestedPillSurface::CompactRow | SuggestedPillSurface::CompactRowTight);
        let inactive = self.disabled || self.loading;

        let (height, pad_x, gap, radius, icon_size): (f32, f32, f32, f32, f32) = match self.surface {
            SuggestedPillSurface::CompactRow => (24.0, 10.0, 4.0, craft::CELL, 12.0),
            SuggestedPillSurface::CompactRowTight => (22.0, 8.0, 4.0, craft::CELL, 12.0),
            SuggestedPillSurface::ReaderLine => (SUGGEST_ROW_H, 10.0, 6.0, craft::CELL, 13.5),
            SuggestedPillSurface::ProposalCard => (f::target(), 14.0, 7.0, craft::KEY, 14.0),
        };

        let default_max_w = match (self.surface, self.variant) {
            (SuggestedPillSurface::CompactRowTight, _) => 108.0,
            (SuggestedPillSurface::CompactRow, SuggestedPillVariant::PrimarySolid | SuggestedPillVariant::PrimaryAccent | SuggestedPillVariant::LeadKey) => 136.0,
            (SuggestedPillSurface::CompactRow, _) => 112.0,
            (SuggestedPillSurface::ReaderLine, _) => 240.0,
            (SuggestedPillSurface::ProposalCard, _) => 280.0,
        };
        let max_w = self.max_width.unwrap_or(default_max_w);

        let is_primary_weight = matches!(
            self.variant,
            SuggestedPillVariant::PrimarySolid
                | SuggestedPillVariant::PrimaryAccent
                | SuggestedPillVariant::LeadKey
                | SuggestedPillVariant::Completed
        );
        let font = match (self.surface, is_primary_weight) {
            (SuggestedPillSurface::ProposalCard, true) => ty::UI_MEDIUM,
            (SuggestedPillSurface::ProposalCard, false) => ty::UI,
            (SuggestedPillSurface::CompactRow | SuggestedPillSurface::CompactRowTight, _) => ROW_PILL_FONT,
            (SuggestedPillSurface::ReaderLine, true) => LINE_PILL_PRIMARY_FONT,
            (SuggestedPillSurface::ReaderLine, false) => LINE_PILL_FONT,
        };

        let green = theme::accent(Accent::Green, k.dark);
        let green_bg = k.alpha(green, if k.dark { 0.15 } else { 0.10 });
        let green_rim = k.alpha(green, if contrast { 0.45 } else { 0.28 });

        let (label_fg, icon_fg, hover_fg) = if self.disabled && !self.loading {
            (i.faint, i.faint, None)
        } else {
            match self.variant {
                SuggestedPillVariant::PrimarySolid => (i.on_primary, i.on_primary, None),
                SuggestedPillVariant::PrimaryAccent => (i.accent, i.accent, None),
                SuggestedPillVariant::LeadKey => (i.text, if is_row { i.muted } else { i.accent }, Some(i.text)),
                SuggestedPillVariant::QuietChip => (if is_row { i.muted } else { i.text }, i.muted, Some(i.text)),
                SuggestedPillVariant::Completed => (green, green, None),
            }
        };

        let spoken = self.a11y_label.unwrap_or_else(|| self.label.clone());
        let show_visual_key = !f::touch()
            && !is_row
            && self.shortcut.is_some()
            && self.shortcut_style != PillShortcutStyle::TooltipOnly;

        let pr = if show_visual_key && self.shortcut_style == PillShortcutStyle::Keycap {
            (pad_x - 3.0).max(5.0)
        } else {
            pad_x
        };

        let mut pill = row()
            .key(self.key)
            .role("button")
            .label(spoken)
            .h(height)
            .pl(pad_x)
            .pr(pr)
            .gap(gap)
            .max_w(max_w)
            .min_w(0.0)
            .shrink()
            .center_y()
            .radius(radius)
            .hover_group();

        if is_row {
            pill = pill.focusable(false);
        } else {
            pill = pill.focusable(!inactive).focus_ring(2.0, 1.0, i.accent);
            if self.surface == SuggestedPillSurface::ReaderLine {
                pill = pill.help_above();
            }
        }

        if self.loading {
            pill = pill.busy(true);
        }
        if inactive {
            pill = pill.disabled(true).cursor(Cursor::Default);
        } else {
            pill = pill.hover_motion(motion::HOVER_IN, motion::HOVER_OUT).cursor(Cursor::Pointer);
        }

        if let Some(sc) = &self.shortcut {
            pill = pill.shortcut_hint(sc.clone());
        }
        let help_str = match (&self.tooltip, &self.shortcut, show_visual_key) {
            (Some(tip), Some(sc), false) => tooltip::unless_touch(tooltip::with_keys(tip, [sc.as_str()])),
            (Some(tip), _, _) => tooltip::unless_touch(tip.clone()),
            (None, Some(sc), false) => tooltip::unless_touch(tooltip::keys([sc.as_str()])),
            (None, _, _) => String::new(),
        };
        if !help_str.is_empty() {
            pill = pill.help(help_str);
        }

        let resolved_icon = self.custom_icon.or_else(|| self.kind.map(SuggestedPillKind::icon));
        if self.loading {
            pill = pill.child(Loader::new().size(icon_size).color(icon_fg).build(k).a11y_hidden());
        } else if let Some(glyph) = resolved_icon {
            let mut ic = icon(glyph, icon_size).color(icon_fg).a11y_hidden();
            if !inactive && let Some(h_fg) = hover_fg {
                ic = ic.group_color(h_fg);
            }
            pill = pill.child(ic);
        }

        let mut words = text(self.label.clone()).font(font).color(label_fg).truncate().shrink().min_w(0.0).a11y_hidden();
        if self.tooltip.is_none() {
            words = words.help_when_truncated(self.label);
        }
        if !inactive && let Some(h_fg) = hover_fg && label_fg != h_fg {
            words = words.group_color(h_fg);
        }
        pill = pill.child(words);

        if let (true, Some(sc)) = (show_visual_key, &self.shortcut) {
            let cap_el = match self.shortcut_style {
                PillShortcutStyle::Keycap => keycap::chip(k, sc).ml(1.0),
                PillShortcutStyle::Words => {
                    if self.variant == SuggestedPillVariant::PrimarySolid {
                        text(sc.clone()).font(ty::META).color(i.on_primary.alpha(0.72)).ml(1.0).a11y_hidden()
                    } else {
                        keycap::words(k, sc).ml(1.0)
                    }
                }
                PillShortcutStyle::TooltipOnly => el(),
            };
            pill = pill.child(cap_el);
        }

        pill = if self.disabled && !self.loading {
            pill.fill(i.chip).border(1.0, i.rule)
        } else {
            match self.variant {
                SuggestedPillVariant::PrimarySolid => {
                    let p = craft::primary(pill, k.dark);
                    if inactive { p } else { craft::press(k.interactive_with(p, k.c.contrast_hover, k.c.contrast_pressed)) }
                }
                SuggestedPillVariant::PrimaryAccent => {
                    let bg = k.alpha(i.accent, if k.dark { 0.17 } else { 0.10 });
                    let rim_a = if contrast { 0.55 } else if k.dark { 0.34 } else { 0.24 };
                    let p = pill.fill(bg).border(if contrast { 1.5 } else { 1.0 }, k.alpha(i.accent, rim_a));
                    if inactive {
                        p
                    } else {
                        let hov = k.alpha(i.accent, if k.dark { 0.12 } else { 0.08 });
                        let prs = k.alpha(i.accent, if k.dark { 0.22 } else { 0.15 });
                        craft::press(k.interactive_with(p, hov, prs))
                    }
                }
                SuggestedPillVariant::LeadKey => {
                    // Keycap (1 pt hard shadow) on rows so shadow never bleeds past row inset;
                    // full craft::key elsewhere.
                    let p = if is_row { craft::keycap(pill, k.dark) } else { craft::key(pill, k.dark) };
                    if inactive { p } else { craft::press(k.interactive(p)) }
                }
                SuggestedPillVariant::QuietChip => {
                    let (bg, rim) = if is_row { (Color::TRANSPARENT, i.rule) } else { (i.chip, i.edge) };
                    let p = pill.fill(bg).border(if contrast { 1.5 } else { 1.0 }, rim);
                    if inactive { p } else { craft::press(k.interactive(p)) }
                }
                SuggestedPillVariant::Completed => pill.fill(green_bg).border(if contrast { 1.5 } else { 1.0 }, green_rim),
            }
        };

        if !inactive && let Some(handler) = self.on_press {
            pill = pill.on_press_tx(handler);
        }
        if is_row {
            pill = pill.on_drag(|_: &mut S, _: &mut rune::Drag, _: &mut Tx| {});
        }
        pill
    }
}

/// Estimates a pill's outer width in points via Rune's text measurement.
pub fn estimate_pill_width(
    label: &str,
    has_icon: bool,
    shortcut: Option<(&str, PillShortcutStyle)>,
    surface: SuggestedPillSurface,
    is_primary_weight: bool,
) -> f32 {
    let is_row = matches!(surface, SuggestedPillSurface::CompactRow | SuggestedPillSurface::CompactRowTight);
    let (pad_x, gap, icon_w, max_w) = match surface {
        SuggestedPillSurface::CompactRow => (10.0, 4.0, 12.0, 136.0),
        SuggestedPillSurface::CompactRowTight => (8.0, 4.0, 12.0, 108.0),
        SuggestedPillSurface::ReaderLine => (10.0, 6.0, 13.5, 240.0),
        SuggestedPillSurface::ProposalCard => (14.0, 7.0, 14.0, 280.0),
    };
    let font = match (surface, is_primary_weight) {
        (SuggestedPillSurface::ProposalCard, true) => ty::UI_MEDIUM,
        (SuggestedPillSurface::ProposalCard, false) => ty::UI,
        (SuggestedPillSurface::CompactRow | SuggestedPillSurface::CompactRowTight, _) => ROW_PILL_FONT,
        (SuggestedPillSurface::ReaderLine, true) => LINE_PILL_PRIMARY_FONT,
        (SuggestedPillSurface::ReaderLine, false) => LINE_PILL_FONT,
    };
    let text_w = rune::text::measure(label, &[], font, None).0.ceil();
    let lead_w = if has_icon { icon_w + gap } else { 0.0 };
    let key_w = match shortcut.filter(|_| !f::touch() && !is_row) {
        Some((sc, PillShortcutStyle::Keycap)) => {
            let cap_text = rune::text::measure(sc, &[], ty::KEY, None).0.ceil();
            gap + (cap_text + 10.0).max(19.0) - 2.0
        }
        Some((sc, PillShortcutStyle::Words)) => gap + rune::text::measure(sc, &[], ty::META, None).0.ceil() + 1.0,
        _ => 0.0,
    };
    (2.0 * pad_x + lead_w + text_w + key_w).min(max_w)
}

/// Container row for `1..=N` suggested action pills (`None` when `pills` is empty).
/// Uses `.flex_wrap()` (never `.wrap()`) when `allow_wrap` is true.
pub fn suggested_pills_row(
    key: impl Into<String>,
    a11y_label: impl Into<String>,
    pills: Vec<El>,
    allow_wrap: bool,
    gap: f32,
) -> Option<El> {
    if pills.is_empty() {
        return None;
    }
    let mut container = row().key(clean_key(&key.into())).role("group").label(a11y_label).center_y();
    container = if allow_wrap { container.w_full().flex_wrap().gaps(gap, gap) } else { container.gap(gap) };
    Some(container.children(pills))
}

// ---------------------------------------------------------------------------------------------
// 2. Segmented Summary | Full toggle (`craft::well` + sliding `craft::cell` on `craft::DETENT`)
// ---------------------------------------------------------------------------------------------

/// Active reading mode for an eligible conversation in the Thread Reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReaderMode {
    Summary,
    #[default]
    Full,
}

impl ReaderMode {
    pub const ALL: [ReaderMode; 2] = [Self::Summary, Self::Full];

    pub const fn index(self) -> usize {
        match self {
            Self::Summary => 0,
            Self::Full => 1,
        }
    }

    pub const fn from_index(idx: usize) -> Self {
        if idx == 0 { Self::Summary } else { Self::Full }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Summary => Self::Full,
            Self::Full => Self::Summary,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Full => "Full",
        }
    }

    pub const fn help_text(self) -> &'static str {
        match self {
            Self::Summary => "Summary view",
            Self::Full => "Full conversation",
        }
    }
}

/// Live status of the AI summary rendered quietly inside the `Summary` segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SummaryStatus {
    #[default]
    Ready,
    Streaming,
    Updating,
    NewMessages(usize),
}

impl SummaryStatus {
    pub const fn is_busy(self) -> bool {
        matches!(self, Self::Streaming | Self::Updating)
    }
}

const TOGGLE_COMPACT_H: f32 = 26.0;
const TOGGLE_COMPACT_INSET: f32 = 2.0;
const TOGGLE_COMPACT_W: f32 = 152.0;
const TOGGLE_STANDARD_H: f32 = 32.0;
const TOGGLE_STANDARD_INSET: f32 = craft::WELL_INSET;
const TOGGLE_STANDARD_W: f32 = 176.0;
const TOGGLE_FONT: TextStyle = TextStyle::new(12.5, 420.0).lh(16.0);
const TOGGLE_CHOSEN_FONT: TextStyle = TextStyle::new(12.5, 600.0).lh(16.0);

/// Builds the opaque `Summary | Full` segmented toggle (`craft::well` + `craft::cell` +
/// `craft::DETENT`). Default shortcut is `⇧O` (avoiding collision with `S` = Star).
pub fn summary_toggle<S: Host>(
    k: &Kit,
    mode: ReaderMode,
    status: SummaryStatus,
    on_change: impl Fn(&mut S, ReaderMode, &mut Tx) + 'static,
) -> El {
    SummaryToggle::new(mode).status(status).on_change(on_change).build(k)
}

/// Compact or standard `Summary | Full` segmented toggle built on `craft::well` + sliding
/// `craft::cell` animated on `craft::DETENT` (`180 ms`, zero bounce).
pub struct SummaryToggle<S: Host> {
    key: String,
    mode: ReaderMode,
    status: SummaryStatus,
    compact: bool,
    width: f32,
    shortcut: String,
    disabled: bool,
    on_change: Option<Rc<dyn Fn(&mut S, ReaderMode, &mut Tx)>>,
}

impl<S: Host> SummaryToggle<S> {
    pub fn new(mode: ReaderMode) -> Self {
        Self {
            key: "reader-mode-toggle".to_owned(),
            mode,
            status: SummaryStatus::Ready,
            compact: true,
            width: TOGGLE_COMPACT_W,
            shortcut: crate::keys::here("⇧O"),
            disabled: false,
            on_change: None,
        }
    }

    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = clean_key(&key.into());
        self
    }

    pub fn status(mut self, status: SummaryStatus) -> Self {
        self.status = status;
        self
    }

    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self.width = if compact { TOGGLE_COMPACT_W } else { TOGGLE_STANDARD_W };
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width.max(120.0);
        self
    }

    pub fn shortcut(mut self, key: impl Into<String>) -> Self {
        self.shortcut = key.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, f: impl Fn(&mut S, ReaderMode, &mut Tx) + 'static) -> Self {
        self.on_change = Some(Rc::new(f));
        self
    }

    pub fn build(self, k: &Kit) -> El {
        let i = theme::ink(k.dark);
        let (h, inset) = if self.compact {
            (TOGGLE_COMPACT_H, TOGGLE_COMPACT_INSET)
        } else {
            (TOGGLE_STANDARD_H, TOGGLE_STANDARD_INSET)
        };
        let cell_h = (h - 2.0 * inset).max(18.0);
        let cell_r = if self.compact { craft::CELL - 0.5 } else { craft::CELL };
        let well_r = cell_r + inset;
        let seg_w = (self.width - 2.0 * inset) / 2.0;
        let sel_idx = self.mode.index();

        let mut root = craft::well(
            row()
                .key(self.key)
                .role("radiogroup")
                .label_static("Conversation view")
                .focus_group()
                .busy(self.status.is_busy())
                .w(self.width)
                .h(h)
                .padding(inset)
                .center_y()
                .radius(well_r),
            k.dark,
        );

        let indicator = craft::cell(
            el().key("indicator")
                .w(seg_w)
                .h(cell_h)
                .absolute(inset + seg_w * (sel_idx as f32), inset)
                .radius(cell_r),
            k.dark,
        )
        .token_motion(craft::DETENT)
        .a11y_hidden();
        root = root.child(indicator);

        for target in ReaderMode::ALL {
            let idx = target.index();
            let on = self.mode == target;
            let (base_font, color) = if on {
                (if self.compact { TOGGLE_CHOSEN_FONT } else { weight(ty::UI, 600.0) }, i.text)
            } else {
                (if self.compact { TOGGLE_FONT } else { ty::UI }, i.muted)
            };

            let status_dot = (target == ReaderMode::Summary).then(|| summary_status_dot(self.status, i.accent)).flatten();

            let a11y_name = match (target, self.status) {
                (ReaderMode::Summary, SummaryStatus::Streaming) => "Summary, generating".to_owned(),
                (ReaderMode::Summary, SummaryStatus::Updating) => "Summary, updating".to_owned(),
                (ReaderMode::Summary, SummaryStatus::NewMessages(1)) => "Summary, 1 new message".to_owned(),
                (ReaderMode::Summary, SummaryStatus::NewMessages(n)) if n > 1 => format!("Summary, {n} new messages"),
                _ => target.label().to_owned(),
            };

            let tip_words = match (target, self.status) {
                (ReaderMode::Summary, SummaryStatus::Streaming | SummaryStatus::Updating) => "Summary view, updating",
                _ => target.help_text(),
            };
            let help = if self.shortcut.is_empty() {
                tooltip::unless_touch(tip_words.to_owned())
            } else {
                tooltip::unless_touch(tooltip::with_keys(tip_words, [self.shortcut.as_str()]))
            };

            let mut word = text(target.label()).key("label").font(base_font).color(color).truncate().a11y_hidden();
            if !on && !self.disabled {
                word = word.group_color(i.text);
            }

            let mut seg = row()
                .key(format!("segment{idx}"))
                .role("radio")
                .label(a11y_name)
                .help(help)
                .checked(on)
                .position_in_set(idx + 1, 2)
                .focusable(!self.disabled)
                .focus_selected(on)
                .focus_ring(2.0, 1.0, i.accent)
                .disabled(self.disabled)
                .hover_group()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(cell_h)
                .px(8.0)
                .gap(5.0)
                .center()
                .radius(cell_r)
                .cursor(if self.disabled { Cursor::Default } else { Cursor::Pointer })
                .children(status_dot)
                .child(word);

            if !self.shortcut.is_empty() {
                seg = seg.shortcut_hint(self.shortcut.clone());
            }
            if !on && !self.disabled {
                seg = k.interactive(seg.hover_motion(motion::HOVER_IN, motion::HOVER_OUT));
            }
            if !self.disabled && let Some(cb) = &self.on_change {
                let cb = Rc::clone(cb);
                seg = seg.on_press_tx(move |s: &mut S, tx: &mut Tx| cb(s, target, tx));
            }

            root = root.child(seg);
        }

        if self.disabled { root.layer_opacity(0.45) } else { root }
    }
}

fn summary_status_dot(status: SummaryStatus, accent: Color) -> Option<El> {
    let reduced = turn::reduced();
    match status {
        SummaryStatus::Ready | SummaryStatus::NewMessages(0) => None,
        SummaryStatus::Streaming | SummaryStatus::Updating => {
            let dot = el().key("summary-status-dot").size(5.5, 5.5).radius(999.0).fill(accent).a11y_hidden();
            Some(if reduced { dot.opacity(0.85) } else { dot.looping(LoopSpec::opacity(1.6, 0.0, 1.0, 0.35)) })
        }
        SummaryStatus::NewMessages(_) => Some(el().key("summary-delta-dot").size(5.0, 5.0).radius(999.0).fill(accent).a11y_hidden()),
    }
}

// ---------------------------------------------------------------------------------------------
// 3. Thread citation chips
// ---------------------------------------------------------------------------------------------

/// Target scope of a grounded AI citation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CitationKind {
    MessageTurn { thread: ThreadKey, message_id: String, turn_number: usize },
    Thread { thread: ThreadKey, message_id: Option<String> },
}

impl CitationKind {
    pub fn key_slug(&self) -> String {
        match self {
            Self::MessageTurn { thread, message_id, turn_number } => {
                clean_key(&format!("turn-{}-{}-{turn_number}-{message_id}", thread.account, thread.id))
            }
            Self::Thread { thread, message_id } => match message_id {
                Some(mid) => clean_key(&format!("thread-{}-{}-{mid}", thread.account, thread.id)),
                None => clean_key(&format!("thread-{}-{}", thread.account, thread.id)),
            },
        }
    }
}

/// Visual density of a [`CitationChip`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CitationLayout {
    CompactBadge,
    #[default]
    InlinePill,
    StripChip,
}

/// Verified metadata for one grounded citation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CitationData {
    pub index: usize,
    pub kind: CitationKind,
    pub sender: String,
    pub subject: Option<String>,
    pub date: Option<String>,
    pub account_label: Option<String>,
    pub quote: Option<String>,
}

impl CitationData {
    /// Adapts a wire [`inbox_api::AiCitation`] directly into UI citation metadata.
    pub fn from_api(c: &AiCitation) -> Self {
        let mut out = Self::thread(c.index as usize, c.thread_key.clone(), c.sender.clone())
            .with_subject(c.subject.clone())
            .with_date(c.date_label.clone())
            .with_quote(c.quote.clone());
        if let Some(mid) = &c.message_id {
            out = out.with_message_id(mid.clone());
        }
        out
    }

    pub fn message_turn(
        index: usize,
        thread: ThreadKey,
        message_id: impl Into<String>,
        turn_number: usize,
        sender: impl Into<String>,
    ) -> Self {
        Self {
            index,
            kind: CitationKind::MessageTurn { thread, message_id: message_id.into(), turn_number },
            sender: sender.into(),
            subject: None,
            date: None,
            account_label: None,
            quote: None,
        }
    }

    pub fn thread(index: usize, thread: ThreadKey, sender: impl Into<String>) -> Self {
        Self {
            index,
            kind: CitationKind::Thread { thread, message_id: None },
            sender: sender.into(),
            subject: None,
            date: None,
            account_label: None,
            quote: None,
        }
    }

    pub fn with_message_id(mut self, id: impl Into<String>) -> Self {
        if let CitationKind::Thread { message_id, .. } = &mut self.kind {
            *message_id = Some(id.into());
        }
        self
    }

    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        let s = subject.into();
        self.subject = (!s.trim().is_empty()).then_some(s);
        self
    }

    pub fn with_date(mut self, date: impl Into<String>) -> Self {
        let d = date.into();
        self.date = (!d.trim().is_empty()).then_some(d);
        self
    }

    pub fn with_account_label(mut self, account: impl Into<String>) -> Self {
        let a = account.into();
        self.account_label = (!a.trim().is_empty()).then_some(a);
        self
    }

    pub fn with_quote(mut self, quote: impl Into<String>) -> Self {
        let q = quote.into();
        self.quote = (!q.trim().is_empty()).then_some(q);
        self
    }

    pub fn badge_text(&self) -> String {
        match &self.kind {
            CitationKind::MessageTurn { turn_number, .. } => format!("#{}", (*turn_number).max(1)),
            CitationKind::Thread { .. } => format!("[{}]", self.index.max(1)),
        }
    }

    pub fn display_label(&self, layout: CitationLayout) -> Option<String> {
        let sender = self.sender.trim();
        match layout {
            CitationLayout::CompactBadge => None,
            CitationLayout::InlinePill => match (&self.kind, self.date.as_deref()) {
                (CitationKind::MessageTurn { .. }, _) if !sender.is_empty() => Some(sender.to_owned()),
                (_, Some(date)) if !sender.is_empty() => Some(format!("{sender} · {date}")),
                (_, None) if !sender.is_empty() => Some(sender.to_owned()),
                _ => self.subject.clone(),
            },
            CitationLayout::StripChip => {
                let mut parts: Vec<&str> = Vec::with_capacity(3);
                if !sender.is_empty() {
                    parts.push(sender);
                }
                if let Some(subj) = self.subject.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    parts.push(subj);
                }
                if let Some(date) = self.date.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
                    parts.push(date);
                }
                (!parts.is_empty()).then(|| parts.join(" · "))
            }
        }
    }

    pub fn a11y_label(&self) -> String {
        let mut out = match &self.kind {
            CitationKind::MessageTurn { turn_number, .. } => {
                format!("Source {}, message {} from {}", self.index.max(1), (*turn_number).max(1), self.sender)
            }
            CitationKind::Thread { .. } => format!("Source {}: {}", self.index.max(1), self.sender),
        };
        if let Some(subj) = self.subject.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(", ");
            out.push_str(subj);
        }
        if let Some(date) = self.date.as_deref().filter(|d| !d.is_empty()) {
            out.push_str(", ");
            out.push_str(date);
        }
        out
    }

    pub fn tooltip_text(&self, shortcut_key: Option<&str>) -> String {
        let mut head = self.sender.trim().to_owned();
        if let Some(date) = self.date.as_deref().filter(|d| !d.is_empty()) {
            if !head.is_empty() {
                head.push_str(" · ");
            }
            head.push_str(date);
        }
        if let Some(acct) = self.account_label.as_deref().filter(|a| !a.is_empty()) {
            if !head.is_empty() {
                head.push_str(" · ");
            }
            head.push_str(acct);
        }
        let row1 = match shortcut_key.filter(|k| !k.is_empty()) {
            Some(cap) => tooltip::with_keys(&head, [cap]),
            None => head,
        };
        let row2 = self.subject.clone().unwrap_or_default();
        let row3 = self
            .quote
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(|q| format!("“{}”", q.trim_matches(['"', '“', '”'])))
            .unwrap_or_default();
        tooltip::unless_touch(tooltip::rows([row1, row2, row3]))
    }
}

/// Builds a single opaque grounded citation chip (`<S: Host>` convenience entrypoint).
pub fn citation_chip<S: Host>(
    k: &Kit,
    data: CitationData,
    layout: CitationLayout,
    active: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    CitationChip::new(data).layout(layout).active(active).on_press(on_press).build(k)
}

/// Interactive grounded citation chip (`[1]`, `[1] Maya · Nov 14`, or `#3 · Maya ↗`).
pub struct CitationChip<S: Host> {
    key: Option<String>,
    data: CitationData,
    layout: CitationLayout,
    active: bool,
    disabled: bool,
    shortcut: Option<String>,
    max_w: f32,
    on_press: Option<Box<dyn Fn(&mut S, &mut Tx)>>,
}

impl<S: Host> CitationChip<S> {
    pub fn new(data: CitationData) -> Self {
        let default_layout = match data.kind {
            CitationKind::MessageTurn { .. } => CitationLayout::InlinePill,
            CitationKind::Thread { .. } => CitationLayout::StripChip,
        };
        Self {
            key: None,
            data,
            layout: default_layout,
            active: false,
            disabled: false,
            shortcut: None,
            max_w: 260.0,
            on_press: None,
        }
    }

    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(clean_key(&key.into()));
        self
    }

    pub fn layout(mut self, layout: CitationLayout) -> Self {
        self.layout = layout;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn shortcut(mut self, key: impl Into<String>) -> Self {
        let s = key.into();
        self.shortcut = (!s.is_empty()).then_some(s);
        self
    }

    pub fn max_width(mut self, max_w: f32) -> Self {
        self.max_w = max_w.max(40.0);
        self
    }

    pub fn on_press(mut self, f: impl Fn(&mut S, &mut Tx) + 'static) -> Self {
        self.on_press = Some(Box::new(f));
        self
    }

    pub fn build(self, k: &Kit) -> El {
        let i = theme::ink(k.dark);
        let contrast = theme::look().contrast;
        let is_turn = matches!(self.data.kind, CitationKind::MessageTurn { .. });

        let (height, px, radius, gap) = match self.layout {
            CitationLayout::CompactBadge => (18.0, 4.5, craft::KEYCAP, 0.0),
            CitationLayout::InlinePill => (20.0, 6.5, craft::KEYCAP, 4.0),
            CitationLayout::StripChip => (24.0, 8.0, 6.0, 5.0),
        };

        let wash = k.alpha(i.accent, if k.dark { 0.14 } else { 0.09 });
        let wash_hover = k.alpha(i.accent, if k.dark { 0.22 } else { 0.15 });
        let accent_rim = k.alpha(i.accent, if contrast { 0.48 } else if k.dark { 0.28 } else { 0.22 });

        let (bg, border, badge_color, label_color) = if self.active {
            (wash, accent_rim, i.accent, i.accent)
        } else {
            (i.chip, i.rule, i.muted, i.muted)
        };

        let el_key = self
            .key
            .unwrap_or_else(|| format!("cite-{}-{}", self.data.index, self.data.kind.key_slug()));

        let badge_font = ty::KEY.mono().features("'tnum' 1");
        let label_font = match self.layout {
            CitationLayout::StripChip => weight(ty::META, 520.0),
            CitationLayout::CompactBadge | CitationLayout::InlinePill => weight(ty::KEY, 520.0),
        };

        let mut badge = text(self.data.badge_text()).key("cite-num").font(badge_font).color(badge_color).a11y_hidden();
        if !self.active && !self.disabled {
            badge = badge.group_color(i.accent);
        }

        let trailing = self.data.display_label(self.layout).map(|words| {
            let mut t = text(words)
                .key("cite-label")
                .font(label_font)
                .color(label_color)
                .truncate()
                .shrink()
                .min_w(0.0)
                .a11y_hidden();
            if !self.active && !self.disabled {
                t = t.group_color(i.text);
            }
            t
        });

        let jump_glyph = (is_turn && self.layout != CitationLayout::CompactBadge)
            .then(|| icon(&JUMP_ARROW, 10.5).color(i.faint).group_color(i.accent).a11y_hidden());

        let tip = self.data.tooltip_text(self.shortcut.as_deref());

        let mut chip = row()
            .key(el_key)
            .role("link")
            .label(self.data.a11y_label())
            .help(tip)
            .help_above()
            .h(height)
            .px(px)
            .gap(gap)
            .max_w(self.max_w)
            .center_y()
            .radius(radius)
            .fill(bg)
            .border(if contrast { 1.5 } else { 1.0 }, border)
            .focusable(!self.disabled)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(motion::HOVER_IN, motion::HOVER_OUT)
            .child(badge)
            .children(trailing)
            .children(jump_glyph);

        if self.active {
            chip = chip.checked(true);
        }
        if let Some(sc) = &self.shortcut {
            chip = chip.shortcut_hint(sc.clone());
        }
        if self.disabled {
            return chip.disabled(true).layer_opacity(0.45);
        }

        chip = chip.cursor(Cursor::Pointer);
        chip = if self.active {
            k.interactive_with(chip, wash_hover, i.pressed)
        } else {
            k.interactive(chip)
        };
        chip = craft::press(chip);

        if let Some(handler) = self.on_press {
            chip = chip.on_press_tx(handler);
        }
        chip
    }
}

/// Wrapped footer strip of grounded citations under an AI answer turn or summary card.
pub fn citation_strip<S: Host>(
    k: &Kit,
    strip_key: &str,
    citations: &[CitationData],
    active: Option<&CitationKind>,
    top_divider: bool,
    assign_number_shortcuts: bool,
    on_pick: impl Fn(&mut S, CitationData, &mut Tx) + Clone + 'static,
) -> Option<El> {
    if citations.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let safe_prefix = clean_key(strip_key);
    let total = citations.len();

    let mut chips_row = row()
        .key(format!("{safe_prefix}-items"))
        .role("group")
        .label(format!("{total} cited {}", if total == 1 { "source" } else { "sources" }))
        .w_full()
        .gaps(6.0, 6.0)
        .center_y()
        .flex_wrap();

    for (pos, item) in citations.iter().enumerate() {
        let is_active = active.is_some_and(|a| a == &item.kind);
        let item_for_cb = item.clone();
        let cb = on_pick.clone();

        let mut builder = CitationChip::new(item.clone())
            .key(format!("{safe_prefix}-chip-{pos}-{}", item.kind.key_slug()))
            .layout(CitationLayout::StripChip)
            .active(is_active)
            .on_press(move |s: &mut S, tx: &mut Tx| cb(s, item_for_cb.clone(), tx));

        if assign_number_shortcuts && pos < 9 {
            builder = builder.shortcut((pos + 1).to_string());
        }

        chips_row = chips_row.child(builder.build(k).position_in_set(pos + 1, total));
    }

    if !top_divider {
        return Some(chips_row);
    }

    Some(
        col()
            .key(safe_prefix)
            .w_full()
            .gap(8.0)
            .pt(4.0)
            .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
            .child(chips_row),
    )
}

/// Inline prose citation renderer using Rune's native `rich` + `El::pills` + `Link`.
pub fn inline_cited_prose<S: Host>(
    k: &Kit,
    prose_key: &str,
    prose: String,
    anchors: Vec<(Range<usize>, CitationData)>,
    on_pick: impl Fn(&mut S, CitationData, &mut Tx) + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let pill_bg = i.chip;
    let pill_hover = k.alpha(i.accent, if k.dark { 0.20 } else { 0.12 });
    let pill_ring = k.alpha(i.accent, if k.dark { 0.34 } else { 0.26 });

    let pills = anchors.iter().map(|(range, _)| (range.clone(), PillStyle::new().bg(pill_bg).fg(i.muted)));

    let mut body = rich(prose, Vec::<Span>::new())
        .key(clean_key(prose_key))
        .font(reading::BODY)
        .color(i.body)
        .w_full()
        .min_w(0.0)
        .wrap()
        .pills(pills);

    for (idx, (range, cite)) in anchors.iter().enumerate() {
        let link = Link::new(range.clone(), idx.to_string())
            .role("link")
            .label(cite.a11y_label())
            .help(cite.tooltip_text(None))
            .hover(LinkPaint::new().bg(pill_hover).color(i.accent).ring(pill_ring, 1.0))
            .pressed(LinkPaint::new().bg(i.pressed).color(i.accent))
            .focused(LinkPaint::new().bg(pill_hover).color(i.accent).ring(i.accent, 1.5));
        body = body.link(link);
    }

    body.on_link(move |s: &mut S, id: &str, tx: &mut Tx| {
        if let Ok(idx) = id.parse::<usize>()
            && let Some((_, cite)) = anchors.get(idx)
        {
            on_pick(s, cite.clone(), tx);
        }
    })
}

// ---------------------------------------------------------------------------------------------
// 4. Triage shimmer & settled badges
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriageBadgeTarget {
    NeedsYou,
    Updates,
    NewPeople,
    WaitingOn,
    ReceiptsRecords,
    Newsletters,
    EverythingElse,
}

impl TriageBadgeTarget {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Updates => "Updates",
            Self::NewPeople => "New people",
            Self::WaitingOn => "Waiting on",
            Self::ReceiptsRecords => "Receipts & Records",
            Self::Newsletters => "Newsletters",
            Self::EverythingElse => "Other",
        }
    }

    fn dot_color(self, k: &Kit) -> Color {
        let i = theme::ink(k.dark);
        match self {
            Self::NeedsYou => i.accent,
            Self::Updates => theme::accent(Accent::Teal, k.dark),
            Self::NewPeople => theme::accent(Accent::Indigo, k.dark),
            Self::WaitingOn => theme::accent(Accent::Amber, k.dark),
            Self::ReceiptsRecords => theme::accent(Accent::Green, k.dark),
            Self::Newsletters | Self::EverythingElse => i.faint,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TriageUrgency {
    Critical,
    High,
    #[default]
    Normal,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriageInFlightWord {
    Triaging,
    Sorting,
    UpdatingSummary,
}

impl TriageInFlightWord {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Triaging => "Triaging…",
            Self::Sorting => "Sorting…",
            Self::UpdatingSummary => "Updating summary…",
        }
    }
}

/// Top-band background triage queue banner data.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TriageQueueBanner {
    pub pending: usize,
    pub stalled: bool,
    pub paused_until_label: Option<String>,
    pub hiding_unsorted: bool,
}

/// Opaque in-flight triage badge safe for both list and reader surfaces (omits `clip_rounded` so
/// it never introduces an `alpha = 0` offscreen isolation layer under frosted docks).
pub fn triage_shimmer_badge(k: &Kit, word: TriageInFlightWord) -> El {
    reader_triage_shimmer_badge(k, word)
}

/// Compact `20 pt` shimmer badge for explicit row re-triage (`focusable(false)`, `a11y_hidden`).
pub fn row_triage_shimmer_badge(k: &Kit, word: TriageInFlightWord) -> El {
    let i = theme::ink(k.dark);
    let contrast = theme::look().contrast;
    let reduced = turn::reduced();

    let dot = {
        let d = el().key("triage-dot").size(5.5, 5.5).radius(2.75).fill(i.accent);
        if reduced { d.opacity(0.85) } else { d.looping(LoopSpec::opacity(1.6, 0.0, 1.0, 0.35)) }
    };

    let sweep = (!reduced).then(|| {
        let sheen = if k.dark { oklcha(1.0, 0.0, 0.0, 0.065) } else { oklcha(1.0, 0.0, 0.0, 0.55) };
        el().key("triage-shimmer-sweep")
            .pin(Some(0.0), Some(0.0), None, Some(0.0))
            .w(26.0)
            .radius(craft::KEYCAP)
            .fill(sheen)
            .looping(LoopSpec::slide(1.5, [-1.2, 0.0], [3.8, 0.0]).easing(Easing::LINEAR))
    });

    let font = TextStyle::new(11.5, 520.0).lh(14.0);
    let mut pill = row()
        .key("row-triage-shimmer")
        .focusable(false)
        .h(20.0)
        .px(6.5)
        .gap(5.0)
        .center_y()
        .radius(craft::KEYCAP)
        .fill(i.chip)
        .border(if contrast { 1.5 } else { 1.0 }, i.rule)
        .a11y_hidden();

    if !reduced {
        pill = pill.clip_rounded(craft::KEYCAP);
    }

    pill.children(sweep).child(dot).child(text(word.as_str()).font(font).color(i.muted))
}

/// `22 pt` in-flight triage/summary status badge for the reader header byline (no `clip_rounded`).
pub fn reader_triage_shimmer_badge(k: &Kit, word: TriageInFlightWord) -> El {
    let i = theme::ink(k.dark);
    let contrast = theme::look().contrast;
    let reduced = turn::reduced();

    let dot = {
        let d = el().key("reader-triage-dot").size(6.0, 6.0).radius(3.0).fill(i.accent).a11y_hidden();
        if reduced { d.opacity(0.85) } else { d.looping(LoopSpec::opacity(1.6, 0.0, 1.0, 0.36)) }
    };

    let label = word.as_str();
    let label_el = {
        let t = text(label).font(weight(ty::META, 520.0)).color(i.muted).a11y_hidden();
        if reduced { t } else { t.looping(LoopSpec::opacity(1.6, 0.15, 1.0, 0.72)) }
    };

    row()
        .key("reader-triage-shimmer")
        .role("status")
        .live_region(LiveRegion::Polite)
        .busy(true)
        .label(label)
        .h(22.0)
        .px(8.0)
        .gap(5.5)
        .center_y()
        .radius(6.0)
        .fill(i.chip)
        .border(if contrast { 1.5 } else { 1.0 }, i.rule)
        .child(dot)
        .child(label_el)
}

/// Quiet top-band triage backfill & rate-limit status pill (`band-end`).
pub fn band_sorting_pill<S: Host, F>(
    k: &Kit,
    banner: &TriageQueueBanner,
    compact_width: bool,
    on_press: F,
) -> Option<El>
where
    F: Fn(&mut S, &mut Tx) + Clone + 'static,
{
    if banner.pending == 0 && !banner.stalled && banner.paused_until_label.is_none() {
        return None;
    }

    let i = theme::ink(k.dark);
    let contrast = theme::look().contrast;
    let reduced = turn::reduced();
    let paused = banner.stalled || banner.paused_until_label.is_some();

    let words = if let Some(until) = &banner.paused_until_label {
        if compact_width { "Sorting paused".to_owned() } else { format!("Sorting paused until {until}") }
    } else if banner.stalled {
        if compact_width { "Sorting paused".to_owned() } else { format!("Sorting paused · {} waiting", banner.pending) }
    } else if compact_width {
        format!("Sorting {}…", banner.pending)
    } else {
        format!("Sorting {} {}…", banner.pending, if banner.pending == 1 { "email" } else { "emails" })
    };

    let tip = if banner.stalled {
        "Retry background sorting"
    } else if banner.hiding_unsorted {
        "Show unsorted emails"
    } else {
        "Hide unsorted emails while sorting"
    };

    let tone = if paused { k.c.warning.fg } else { i.muted };
    let dot_color = if paused { k.c.warning.fg } else { i.accent };
    let dot = {
        let d = el().size(6.0, 6.0).radius(3.0).fill(dot_color).a11y_hidden();
        if paused || reduced { d } else { d.looping(LoopSpec::opacity(1.6, 0.0, 1.0, 0.35)) }
    };

    let pill = row()
        .key("band-sorting-pill")
        .role("button")
        .label(format!("{words}. {tip}"))
        .busy(!paused)
        .help(tooltip::unless_touch(tip.to_owned()))
        .h(26.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(craft::KEY)
        .fill(i.chip)
        .border(if contrast { 1.5 } else { 1.0 }, if paused { k.alpha(k.c.warning.fg, 0.35) } else { i.rule })
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(motion::HOVER_IN, motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(dot)
        .child(text(words).font(weight(ty::META, 520.0).features("'tnum' 1")).color(tone).group_color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| on_press(s, tx));

    Some(k.interactive(craft::press(pill)))
}

/// Settled triage section/bucket badge for the reader byline or search results.
pub fn settled_triage_badge<S: Host>(
    k: &Kit,
    target: TriageBadgeTarget,
    urgency: TriageUrgency,
    why_hint: Option<&str>,
    on_inspect_why: Option<impl Fn(&mut S, &mut Tx) + Clone + 'static>,
) -> El {
    let i = theme::ink(k.dark);
    let contrast = theme::look().contrast;

    let (dot_c, fg, bg, rim) = match urgency {
        TriageUrgency::Critical => {
            let d = k.c.danger.fg;
            (d, d, k.alpha(d, if k.dark { 0.16 } else { 0.10 }), k.alpha(d, if contrast { 0.50 } else { 0.28 }))
        }
        TriageUrgency::High if target == TriageBadgeTarget::NeedsYou => {
            let w = k.c.warning.fg;
            (w, i.text, i.chip, k.alpha(w, if contrast { 0.45 } else { 0.25 }))
        }
        _ => (target.dot_color(k), i.text, i.chip, i.rule),
    };

    let spoken = match urgency {
        TriageUrgency::Critical => format!("{}, critical urgency", target.label()),
        TriageUrgency::High => format!("{}, high priority", target.label()),
        _ => target.label().to_owned(),
    };

    let base = row()
        .key("settled-triage-badge")
        .h(22.0)
        .px(8.0)
        .gap(5.5)
        .center_y()
        .radius(6.0)
        .fill(bg)
        .border(if contrast { 1.5 } else { 1.0 }, rim)
        .child(el().size(6.0, 6.0).radius(3.0).fill(dot_c).a11y_hidden())
        .child(text(target.label()).font(TextStyle::new(12.0, 520.0).lh(15.0)).color(fg).a11y_hidden());

    if let Some(handler) = on_inspect_why {
        let tip = match why_hint {
            Some(w) if !w.is_empty() => tooltip::with_keys(w, [crate::keys::here("⇧W")]),
            _ => tooltip::with_keys("Why it’s here or move", [crate::keys::here("⇧W")]),
        };
        k.interactive(craft::press(
            base.role("button")
                .label(spoken)
                .help(tooltip::unless_touch(tip))
                .shortcut_hint(crate::keys::here("⇧W"))
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(motion::HOVER_IN, motion::HOVER_OUT)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| handler(s, tx)),
        ))
    } else {
        let b = base.label(spoken);
        match why_hint {
            Some(w) if !w.is_empty() => b.help(tooltip::unless_touch(w.to_owned())),
            _ => b,
        }
    }
}

/// Compact `20 pt` virtual-row-safe due-date badge (`.focusable(false)`, `.a11y_hidden()`).
pub fn row_due_badge(k: &Kit, label: &str, urgent: bool) -> El {
    let i = theme::ink(k.dark);
    let contrast = theme::look().contrast;
    let (fg, bg, rim) = if urgent {
        let d = k.c.danger.fg;
        (d, k.alpha(d, if k.dark { 0.16 } else { 0.11 }), k.alpha(d, if contrast { 0.50 } else { 0.26 }))
    } else {
        (i.muted, i.chip, i.rule)
    };

    row()
        .key("row-due-badge")
        .focusable(false)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(craft::KEYCAP)
        .fill(bg)
        .border(if contrast { 1.5 } else { 1.0 }, rim)
        .a11y_hidden()
        .children(urgent.then(|| icon(&icons::CLOCK, 11.0).color(fg)))
        .child(text(label.to_owned()).font(TextStyle::new(11.5, 540.0).lh(14.0).features("'tnum' 1")).color(fg))
}

// ---------------------------------------------------------------------------------------------
// 5. Ask AI spotlight row & starter prompts
// ---------------------------------------------------------------------------------------------

/// Grounding scope summarized on [`AskAiRow`]'s secondary line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskScope {
    AllMail { matching_threads: usize },
    Mailbox { name: String, matching_threads: usize },
    OpenThread { subject: String },
}

impl Default for AskScope {
    fn default() -> Self {
        Self::AllMail { matching_threads: 0 }
    }
}

impl AskScope {
    fn subtitle(&self) -> String {
        match self {
            Self::AllMail { matching_threads: 0 } => "Asks all your mail, and shows where each answer is from".to_owned(),
            Self::AllMail { matching_threads: 1 } => "1 conversation matches. The answer shows where it's from.".to_owned(),
            Self::AllMail { matching_threads } => format!("{matching_threads} conversations match. The answer shows where it's from."),
            Self::Mailbox { name, matching_threads: 0 } => format!("Asks only {name}, and shows where each answer is from"),
            Self::Mailbox { name, matching_threads: 1 } => format!("1 conversation in {name} matches. The answer shows where it's from."),
            Self::Mailbox { name, matching_threads } => format!("{matching_threads} conversations in {name} match. The answer shows where it's from."),
            Self::OpenThread { subject } => {
                let clean = subject.trim();
                if clean.is_empty() { "Asks only the open conversation".to_owned() } else { format!("Asks only “{clean}”") }
            }
        }
    }
}

/// Lifecycle phase of [`AskAiRow`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AskPhase {
    #[default]
    Ready,
    Searching { step: String },
    Streaming { step: String },
}

impl AskPhase {
    pub const fn is_busy(&self) -> bool {
        !matches!(self, Self::Ready)
    }

    fn status_line(&self) -> Option<&str> {
        match self {
            Self::Ready => None,
            Self::Searching { step } | Self::Streaming { step } => {
                let s = step.trim();
                Some(if s.is_empty() { "Looking through your mail…" } else { s })
            }
        }
    }
}

/// Builds the opaque `"Ask Aplos"` spotlight escalation row (`<S: Host>` convenience entrypoint).
pub fn ask_ai_row<S: Host>(
    k: &Kit,
    query: impl Into<String>,
    scope: AskScope,
    phase: AskPhase,
    active: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    AskAiRow::new(query).scope(scope).phase(phase).active(active).on_press(on_press).build(k)
}

/// Primary `"Ask Aplos: “«query»”"` spotlight escalation row pinned at index `0` of unified search.
pub struct AskAiRow<S: Host> {
    key: String,
    prefix: String,
    query: String,
    lead_icon: &'static Icon,
    subtitle_override: Option<String>,
    scope: AskScope,
    phase: AskPhase,
    active: bool,
    in_sheet: bool,
    position: Option<(usize, usize)>,
    on_press: Option<Box<dyn Fn(&mut S, &mut Tx)>>,
}

impl<S: Host> AskAiRow<S> {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            key: ASK_SPOTLIGHT_KEY.to_owned(),
            prefix: "Ask Aplos: ".to_owned(),
            query: query.into(),
            lead_icon: &ASK_PROMPT,
            subtitle_override: None,
            scope: AskScope::default(),
            phase: AskPhase::Ready,
            active: false,
            in_sheet: false,
            position: None,
            on_press: None,
        }
    }

    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = clean_key(&key.into());
        self
    }

    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.lead_icon = glyph;
        self
    }

    pub fn scope(mut self, scope: AskScope) -> Self {
        self.scope = scope;
        self
    }

    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        let s = subtitle.into();
        self.subtitle_override = (!s.trim().is_empty()).then_some(s);
        self
    }

    pub fn phase(mut self, phase: AskPhase) -> Self {
        self.phase = phase;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn in_sheet(mut self, in_sheet: bool) -> Self {
        self.in_sheet = in_sheet;
        self
    }

    pub fn position_in_set(mut self, pos: usize, total: usize) -> Self {
        self.position = Some((pos, total));
        self
    }

    pub fn on_press(mut self, f: impl Fn(&mut S, &mut Tx) + 'static) -> Self {
        self.on_press = Some(Box::new(f));
        self
    }

    pub fn build(self, k: &Kit) -> El {
        let i = theme::ink(k.dark);
        let contrast = theme::look().contrast;
        let busy = self.phase.is_busy();
        let clean_q = self.query.trim();

        let badge_bg = k.alpha(i.accent, if k.dark { 0.16 } else { 0.10 });
        let badge_inner = if busy {
            Spinner::new().size(14.0).color(i.accent).build(k).a11y_hidden()
        } else {
            icon(self.lead_icon, 14.0).color(i.accent).a11y_hidden()
        };
        let lead_badge = row()
            .key("ask-lead")
            .size(28.0, 28.0)
            .center()
            .radius(craft::CELL)
            .fill(badge_bg)
            .child(badge_inner)
            .a11y_hidden();

        let (title_str, spans) = if clean_q.is_empty() {
            ("Ask Aplos across your mail…".to_owned(), Vec::new())
        } else {
            let quoted = format!("“{clean_q}”");
            let start = self.prefix.len();
            let full = format!("{}{quoted}", self.prefix);
            let q_color = if self.active { i.accent } else { i.text };
            (full, vec![Span::new(start, start + quoted.len()).color(q_color).weight(600.0)])
        };

        let title_el = rich(title_str.clone(), spans)
            .key("ask-title")
            .font(weight(ty::UI, 560.0))
            .color(i.text)
            .truncate()
            .w_full()
            .min_w(0.0)
            .a11y_hidden();

        let sub_text = self
            .phase
            .status_line()
            .map(str::to_owned)
            .or(self.subtitle_override)
            .unwrap_or_else(|| self.scope.subtitle());

        let sub_el = text(sub_text.clone())
            .key("ask-sub")
            .font(ty::META)
            .color(if busy { i.accent } else if self.active { i.muted } else { i.faint })
            .truncate()
            .w_full()
            .min_w(0.0)
            .a11y_hidden();

        let body_col = col().key("ask-body").grow(1.0).shrink().min_w(0.0).gap(1.0).child(title_el).child(sub_el);

        let caps: Vec<String> = if busy {
            vec!["Esc".to_owned()]
        } else if self.active {
            vec![keys::enter().to_owned()]
        } else {
            keys::chord(true, false, false, keys::enter())
        };

        let shortcut_str = keys::join(&caps);
        let tip_action = if busy { "Stop" } else { "Ask Aplos" };
        let tip = tooltip::unless_touch(tooltip::with_keys(tip_action, &caps));

        let trailing_caps = (!f::touch()).then(|| {
            let mut r = row().key("ask-caps").gap(3.0).center_y().a11y_hidden();
            for cap in &caps {
                r = r.child(keycap::chip(k, cap));
            }
            r
        });

        let radius = if self.in_sheet { depth::sheet_row() } else { craft::KEY };
        let a11y_name = format!("{title_str}, {sub_text}");

        let mut r = row()
            .key(self.key)
            .role("option")
            .label(a11y_name)
            .help(tip)
            .shortcut_hint(shortcut_str)
            .busy(busy)
            .focus_selected(self.active)
            .focusable(true)
            .focus_ring(2.0, 0.0, i.accent)
            .w_full()
            .min_h(SPOTLIGHT_MIN_H)
            .px(10.0)
            .py(8.0)
            .gap(10.0)
            .center_y()
            .radius(radius)
            .hover_group()
            .hover_motion(motion::HOVER_IN, motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(lead_badge)
            .child(body_col)
            .children(trailing_caps);

        if let Some((pos, total)) = self.position {
            r = r.position_in_set(pos, total);
        }

        r = if self.active {
            let accent_rim = k.alpha(i.accent, if contrast { 0.50 } else if k.dark { 0.28 } else { 0.22 });
            let lifted = craft::lift(r, k.dark, i.cursor).border(if contrast { 1.5 } else { 1.0 }, accent_rim);
            k.interactive_with(lifted, Color::TRANSPARENT, i.pressed)
        } else {
            k.interactive(r.fill(i.chip).border(if contrast { 1.5 } else { 1.0 }, i.rule))
        };

        if let Some(handler) = self.on_press {
            r = r.on_press_tx(handler);
        }
        r
    }
}

/// Context-aware zero-state starter prompt descriptor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StarterPrompt {
    pub id: String,
    pub label: String,
    pub prompt: String,
    pub meta: Option<String>,
}

impl StarterPrompt {
    pub fn new(id: impl Into<String>, label: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), prompt: prompt.into(), meta: None }
    }

    pub fn with_meta(mut self, meta: impl Into<String>) -> Self {
        let m = meta.into();
        self.meta = (!m.trim().is_empty()).then_some(m);
        self
    }
}

/// One starter prompt row (`craft::lift` when active, zero side bars).
pub fn starter_prompt_row<S: Host>(
    k: &Kit,
    prompt: &StarterPrompt,
    active: bool,
    in_sheet: bool,
    shortcut_digit: Option<u8>,
    on_pick: impl Fn(&mut S, String, &mut Tx) + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let radius = if in_sheet { depth::sheet_row() } else { depth::row() };
    let row_key = format!("unified-starter-{}", clean_key(&prompt.id));
    let a11y_label = match prompt.meta.as_deref() {
        Some(meta) => format!("Ask Aplos: {}, {meta}", prompt.label),
        None => format!("Ask Aplos: {}", prompt.label),
    };
    let chord_caps = shortcut_digit
        .filter(|&d| (1..=9).contains(&d))
        .map(|d| keys::chord(true, false, false, &d.to_string()));

    let mut r = row()
        .key(row_key)
        .role("option")
        .label(a11y_label)
        .focus_selected(active)
        .focusable(true)
        .focus_ring(2.0, 0.0, i.accent)
        .w_full()
        .min_h(34.0)
        .px(9.0)
        .py(7.0)
        .gap(9.0)
        .center_y()
        .radius(radius)
        .hover_group()
        .hover_motion(motion::HOVER_IN, motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(
            row()
                .size(16.0, 16.0)
                .center()
                .child(icon(&ASK_PROMPT, 13.5).color(if active { i.accent } else { i.muted }).group_color(i.accent))
                .a11y_hidden(),
        )
        .child(
            text(prompt.label.clone())
                .key("starter-label")
                .font(ty::UI)
                .color(if active { i.text } else { i.body })
                .group_color(i.text)
                .wrap()
                .max_lines(2)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .children(prompt.meta.as_ref().map(|m| {
            text(m.clone())
                .key("starter-meta")
                .font(ty::META)
                .color(if active { i.muted } else { i.faint })
                .a11y_hidden()
        }));

    if let Some(caps) = &chord_caps {
        r = r.help(tooltip::unless_touch(tooltip::keys(caps))).shortcut_hint(keys::join(caps));
    } else {
        r = r.help_when_truncated(prompt.label.clone());
    }

    r = if active {
        k.interactive_with(craft::lift(r, k.dark, i.cursor), Color::TRANSPARENT, i.pressed)
    } else {
        k.interactive(r)
    };

    let submitted = prompt.prompt.clone();
    craft::press(r).on_press_tx(move |s: &mut S, tx: &mut Tx| on_pick(s, submitted.clone(), tx))
}

/// Complete `"Suggested prompts"` section (`ty::HEADING` + starter rows).
pub fn starter_prompt_section<S: Host>(
    k: &Kit,
    heading: &str,
    prompts: &[StarterPrompt],
    active_index: Option<usize>,
    in_sheet: bool,
    enable_cmd_digits: bool,
    on_pick: impl Fn(&mut S, String, &mut Tx) + Clone + 'static,
) -> Option<El> {
    if prompts.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let total = prompts.len();

    let mut section = col().key("unified-starters").w_full().gap(2.0).child(
        row()
            .key("unified-starters-head")
            .w_full()
            .h(26.0)
            .px(8.0)
            .center_y()
            .role("heading")
            .label(heading.to_owned())
            .child(text(heading.to_owned()).font(ty::HEADING).color(i.faint).a11y_hidden()),
    );

    for (idx, p) in prompts.iter().enumerate() {
        let digit = (enable_cmd_digits && idx < 9).then_some((idx + 1) as u8);
        let row_el = starter_prompt_row(k, p, active_index == Some(idx), in_sheet, digit, on_pick.clone())
            .position_in_set(idx + 1, total);
        section = section.child(row_el);
    }

    Some(section)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_key_replaces_path_separators() {
        assert_eq!(clean_key("acct/1:msg/42\\x"), "acct_1:msg_42_x");
    }

    #[test]
    fn citation_data_adapts_api_citation() {
        let api = AiCitation {
            index: 2,
            thread_key: ThreadKey::new("work", "t42"),
            message_id: Some("m9".into()),
            sender: "Maya Chen".into(),
            subject: "Q4 Stripe invoice".into(),
            date_label: "Nov 14".into(),
            quote: "Please approve before 4 PM".into(),
            read_in_part: false,
        };
        let data = CitationData::from_api(&api);
        assert_eq!(data.badge_text(), "[2]");
        assert_eq!(data.display_label(CitationLayout::StripChip).as_deref(), Some("Maya Chen · Q4 Stripe invoice · Nov 14"));
        assert!(data.a11y_label().contains("Source 2: Maya Chen"));
    }

    #[test]
    fn estimate_pill_width_stays_bounded() {
        let w = estimate_pill_width("Pay $42.10", true, None, SuggestedPillSurface::CompactRow, true);
        assert!(w > 40.0 && w <= 136.0);
        let wide = estimate_pill_width("A very long action label that would otherwise overflow", true, None, SuggestedPillSurface::CompactRowTight, true);
        assert_eq!(wide, 108.0);
    }

    #[test]
    fn reader_mode_round_trips() {
        assert_eq!(ReaderMode::from_index(ReaderMode::Summary.index()), ReaderMode::Summary);
        assert_eq!(ReaderMode::from_index(ReaderMode::Full.index()), ReaderMode::Full);
        assert_eq!(ReaderMode::Summary.toggled(), ReaderMode::Full);
    }
}
