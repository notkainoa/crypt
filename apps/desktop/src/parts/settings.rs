//! Full in-window Settings modal: a quiet two-pane sheet styled with Aplos Mail's Strata × Detent
//! tokens. A left sidebar carries live search (`/`) and minimal category navigation; the right pane
//! renders minimal grouped cards with live effect and a top-right close button (`×` / `Esc`).
//!
//! Compact secondary dialogs (`Overlay::AddAccount`, `Overlay::Rule`, `Overlay::DeleteLabel`) keep
//! their focused single-column sheet in `sheet()` and `delete_dialog()`.

use inbox_api::{
    AiConfigPatch, AiConfigView, AiModelInfo, AiModelsSource, AiProviderId, AiTaskTier, AppleAiState, KeySource,
    ReasoningLevel, SidebarBucket, TriageCatchupScope, TriageRunMode, curated_latest_models,
    reasoning_description,
};
use inbox_core::settings::{RowLines, ThreadReadMode, ViewLayout};
use inbox_core::{Accent, Appearance, PresetId, QuietDays, QuietHours, TextSize, Theme, ThemeId};
use rune::{Color, El, Icon, PopupItem, PopupMenu, Shadow, TextEdit, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::accounts::Accounts;
use crate::host::Host;
use crate::icons;
use crate::mail::ai_state::AiReq;
use crate::mail::{Event, Mail, Overlay};
use crate::native::{MacChange, MacState, Notify};
use crate::parts::accounts;
use crate::parts::keycap;
use crate::theme::Craft as _;
use crate::theme::{self, chosen_style, ty, weight};

/// Key for the Settings sidebar search input (recognized as a typing field in `app::typing`).
pub const SEARCH_KEY: &str = "settings-search";

/// Compact sheet width (Add account, Rule editor).
const SHEET_W: f32 = 560.0;
const ROW_H: f32 = 48.0;
/// Full Settings modal geometry.
const MODAL_MIN_W: f32 = 300.0;
const MODAL_MAX_W: f32 = 1020.0;
const MODAL_MIN_H: f32 = 360.0;
const MODAL_MAX_H: f32 = 780.0;
const SIDEBAR_MIN_W: f32 = 196.0;
const SIDEBAR_MAX_W: f32 = 236.0;
const TWO_PANE_MIN_W: f32 = 640.0;

/// Reactive Settings modal dimensions derived from window size and safe-area insets.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ModalGeometry {
    modal_w: f32,
    modal_h: f32,
    pad_x: f32,
    pad_y: f32,
    two_pane: bool,
    sidebar_w: f32,
    content_pad_x: f32,
    content_w: f32,
}

fn modal_geometry(width: f32, height: f32, safe_top: f32, safe_bottom: f32) -> ModalGeometry {
    let min_pad_x = if width < 700.0 { 16.0 } else { 24.0 };
    let min_pad_y = if height < 680.0 { 20.0 } else { 24.0 };

    let avail_w = (width - min_pad_x * 2.0).max(0.0);
    let avail_h = (height - safe_top - safe_bottom).max(0.0);
    let max_fit_h = (avail_h - min_pad_y * 2.0).max(0.0);

    // Smoothly reactive proportional sizing so both the modal and its outer margins
    // breathe with the window instead of locking to fixed side margins, while capping
    // at ergonomic reading/form bounds on large displays.
    let target_w = (240.0 + width * 0.56).round();
    let modal_w = target_w.clamp(MODAL_MIN_W, MODAL_MAX_W).min(avail_w);

    let target_h = (160.0 + avail_h * 0.64).round();
    let modal_h = target_h.clamp(MODAL_MIN_H, MODAL_MAX_H).min(max_fit_h);

    let two_pane = modal_w >= TWO_PANE_MIN_W;
    let sidebar_w = if two_pane {
        (modal_w * 0.23).round().clamp(SIDEBAR_MIN_W, SIDEBAR_MAX_W)
    } else {
        0.0
    };
    let content_pad_x = if !two_pane {
        16.0
    } else if modal_w < 740.0 {
        22.0
    } else if modal_w >= 960.0 {
        32.0
    } else {
        28.0
    };
    let pane_w = if two_pane { modal_w - sidebar_w - 1.0 } else { modal_w };
    let content_w = (pane_w - content_pad_x * 2.0).max(260.0);

    ModalGeometry {
        modal_w,
        modal_h,
        pad_x: min_pad_x,
        pad_y: min_pad_y,
        two_pane,
        sidebar_w,
        content_pad_x,
        content_w,
    }
}
/// Swatch press target: 32pt.
const TARGET: f32 = 32.0;

/// Top-level sections in the Settings sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    General,
    Appearance,
    Accounts,
    Ai,
    Inbox,
    Snippets,
    Rules,
    Keyboard,
    Privacy,
    Advanced,
}

impl Section {
    const ALL: [Section; 10] = [
        Section::General,
        Section::Appearance,
        Section::Accounts,
        Section::Ai,
        Section::Inbox,
        Section::Snippets,
        Section::Rules,
        Section::Keyboard,
        Section::Privacy,
        Section::Advanced,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::General => crate::words::GENERAL,
            Section::Appearance => "Appearance",
            Section::Accounts => "Accounts",
            Section::Ai => "AI",
            Section::Inbox => "Inbox",
            Section::Snippets => crate::words::SNIPPETS,
            Section::Rules => "Rules",
            Section::Keyboard => "Keyboard",
            Section::Privacy => "Privacy",
            Section::Advanced => crate::words::ADVANCED,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Section::General => "settings-nav-general",
            Section::Appearance => "settings-nav-appearance",
            Section::Accounts => "settings-nav-accounts",
            Section::Ai => "settings-nav-ai",
            Section::Inbox => "settings-nav-inbox",
            Section::Snippets => "settings-nav-snippets",
            Section::Rules => "settings-nav-rules",
            Section::Keyboard => "settings-nav-keyboard",
            Section::Privacy => "settings-nav-privacy",
            Section::Advanced => "settings-nav-advanced",
        }
    }

    fn glyph(self) -> &'static Icon {
        match self {
            Section::General => &icons::GEAR,
            Section::Appearance => &icons::APPEARANCE,
            Section::Accounts => &icons::ACCOUNT,
            Section::Ai => &icons::SPARKLE,
            Section::Inbox => &icons::TRAY,
            Section::Snippets => &icons::DRAFT,
            Section::Rules => &icons::SLIDERS,
            Section::Keyboard => &icons::KEYBOARD,
            Section::Privacy => &icons::SHIELD,
            Section::Advanced => &icons::TERMINAL,
        }
    }
}

/// Maps any setting or heading key (`OpenSettingsAt(key)`) to the sidebar section that owns it.
pub fn section_for_key(key: &str) -> Section {
    if key == "ai" || key.starts_with("ai-") || key.starts_with("opencode") {
        return Section::Ai;
    }
    if in_advanced(key) {
        return Section::Advanced;
    }
    if key == crate::mail::rules::SECTION || key.starts_with("rule") {
        return Section::Rules;
    }
    if key == "accounts-heading" || key == "signatures" || key.starts_with("account-") {
        return Section::Accounts;
    }
    if key == "snippets-heading" || key == "snippets" || key.starts_with("snippet-") {
        return Section::Snippets;
    }
    if matches!(
        key,
        "appearance-heading"
            | "mode"
            | "theme"
            | "accent"
            | "text-size"
            | "sidebar-setting"
            | "view-layout-setting"
            | "row-lines"
            | "reduce-motion"
            | "opening"
            | "reset-appearance"
    )
        || key.starts_with("theme-")
    {
        return Section::Appearance;
    }
    if matches!(key, "inbox-heading" | "bundles" | "fold-senders" | "codes-done" | "auto-archive-signin" | "morning-brief") {
        return Section::Inbox;
    }
    if matches!(key, "keyboard-heading" | "keyboard" | "keymap-preset" | "reset-keybindings")
        || key.starts_with("keybind-")
    {
        return Section::Keyboard;
    }
    if matches!(
        key,
        "images" | "images-heading" | "auto-images" | "images-exceptions" | "pictures" | "pictures-heading" | "contact-pictures" | "gravatar" | "blocked" | "blocked-heading"
    ) || key.starts_with("trusted-")
        || key.starts_with("blocked-")
    {
        return Section::Privacy;
    }
    Section::General
}

/// What lives in Settings' Advanced section, by key.
pub fn in_advanced(key: &str) -> bool {
    key == "advanced"
        || ["agent", "remote-open", "client-", "clients-", "ms-client"]
            .iter()
            .any(|p| key.starts_with(p))
}

/// Host bridge for `Section::Ai` settings actions (`AiReq::*` + dedicated AI text fields),
/// implemented directly for [`crate::app::App`] so Settings stays decoupled from `Host`.
pub trait AiSettingsHost: Host {
    fn ai_ask(&mut self, req: AiReq, tx: &mut Tx);
    fn ai_key_input_edit(&mut self) -> &mut TextEdit;
    fn ai_base_url_input_edit(&mut self) -> &mut TextEdit;
    fn ai_custom_triage_model_edit(&mut self) -> &mut TextEdit;
    fn ai_custom_chat_model_edit(&mut self) -> &mut TextEdit;
    fn ai_personal_context_edit(&mut self) -> &mut TextEdit;
    fn ai_clear_status(&mut self);
}

impl AiSettingsHost for crate::app::App {
    fn ai_ask(&mut self, req: AiReq, tx: &mut Tx) {
        self.mail.ai.ask(req);
        // Trigger `App::send` -> `self.pump()` so the request dispatches immediately.
        self.send(Event::Tick, tx);
    }

    fn ai_key_input_edit(&mut self) -> &mut TextEdit {
        &mut self.mail.ai_key_input
    }

    fn ai_base_url_input_edit(&mut self) -> &mut TextEdit {
        &mut self.mail.ai_base_url_input
    }

    fn ai_custom_triage_model_edit(&mut self) -> &mut TextEdit {
        &mut self.mail.ai_custom_triage_model
    }

    fn ai_custom_chat_model_edit(&mut self) -> &mut TextEdit {
        &mut self.mail.ai_custom_chat_model
    }

    fn ai_personal_context_edit(&mut self) -> &mut TextEdit {
        &mut self.mail.ai_personal_context
    }

    fn ai_clear_status(&mut self) {
        self.mail.ai.test = None;
        self.mail.ai.fault = None;
        self.mail.ai.rev += 1;
    }
}

/// Effective AI display toggles for `Section::Ai` (`Settings` defaults + any in-session edits
/// until Wave C wires dedicated `Event::SetAi*` persistence variants).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AiDisplayPrefs {
    pub ai_row_summaries: bool,
    pub ai_row_actions: bool,
    pub ai_home_sorting: bool,
    pub thread_read_mode: ThreadReadMode,
}

#[derive(Default)]
struct AiSettingsUi {
    editing_key: bool,
    key_revealed: bool,
    key_notice: Option<(String, bool)>,
    editing_custom_triage: bool,
    editing_custom_chat: bool,
    show_all_models: bool,
    model_notice: Option<(String, bool)>,
}

thread_local! {
    static AI_UI: std::cell::RefCell<AiSettingsUi> = std::cell::RefCell::new(AiSettingsUi::default());
}

/// Called by `App::sync_ai_state` once `AiReq::KeySet` succeeds so the key editor collapses cleanly.
pub fn on_ai_key_saved() {
    AI_UI.with(|u| {
        let mut u = u.borrow_mut();
        u.editing_key = false;
        u.key_revealed = false;
        u.key_notice = None;
    });
}

/// Reads the current AI display preferences from persisted `mail.settings()`.
pub fn ai_display_prefs(mail: &Mail) -> AiDisplayPrefs {
    let s = mail.settings();
    AiDisplayPrefs {
        ai_row_summaries: s.ai_row_summaries,
        ai_row_actions: s.ai_row_actions,
        ai_home_sorting: s.ai_home_sorting,
        thread_read_mode: s.thread_read_mode,
    }
}

/// Surface fill for grouped setting cards inside the `i.page` content pane.
fn card_fill(dark: bool) -> Color {
    let i = theme::ink(dark);
    if dark { i.float } else { i.raised }
}

/// Background fill for the left Settings navigation rail.
fn sidebar_fill(dark: bool) -> Color {
    let i = theme::ink(dark);
    if dark { i.sidebar } else { i.canvas }
}

/// A shared setting row used by embedded sub-pages (`accounts::detail`, `opencode`, `agents`,
/// `remote`, `servers`).
pub(super) fn setting(k: &Kit, key: &str, label: &str, control: El) -> El {
    let i = theme::ink(k.dark);
    if theme::frame::phone()
        && matches!(
            key,
            "mode"
                | "theme"
                | "accent"
                | "density"
                | "text-size"
                | "conversations"
                | "bundles"
                | "codes-done"
                | "auto-archive-signin"
                | "morning-brief"
                | "keymap-preset"
                | "auto-images"
                | "contact-pictures"
                | "gravatar"
        )
    {
        return col()
            .key(key.to_owned())
            .role("presentation")
            .w_full()
            .px(24.0)
            .py(8.0)
            .gap(8.0)
            .child(text(label.to_owned()).font(ty::CONTROL).color(i.text).a11y_hidden())
            .child(control);
    }
    row()
        .key(key.to_owned())
        .role("presentation")
        .w_full()
        .min_h(ROW_H)
        .px(24.0)
        .py(6.0)
        .gap(16.0)
        .center_y()
        .justify_between()
        // Long words take a second line in a narrow window; the control keeps to its column.
        .child(text(label.to_owned()).font(ty::CONTROL).color(i.text).wrap().shrink().min_w(0.0).a11y_hidden())
        .child(control)
}

pub(super) fn heading(k: &Kit, key: &str, label: &str) -> El {
    let i = theme::ink(k.dark);
    let marked = MARKED.with(|m| m.borrow().as_deref() == Some(key));
    row()
        .key(key.to_owned())
        .w_full()
        .px(24.0)
        .pt(14.0)
        .pb(4.0)
        .child(
            text(label.to_owned())
                .font(if marked { weight(ty::HEADING, 640.0) } else { ty::HEADING })
                .color(if marked { i.accent } else { i.muted })
                .role("heading"),
        )
}

thread_local! {
    /// The section or setting key Settings was opened at (`mark_section`), while it stays open.
    static MARKED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Marks a section or setting key while Settings stays open (from ⌘K or Settings search).
pub fn mark_section(key: Option<String>) {
    MARKED.with(|m| *m.borrow_mut() = key);
}

pub(super) fn is_marked(key: &str) -> bool {
    MARKED.with(|m| m.borrow().as_deref() == Some(key))
}

/// A minimal grouped card matching Aplos Mail's surface language: optional quiet heading above,
/// rounded card with 1pt hairline border, and hairline dividers between rows.
fn group_card(k: &Kit, key: &str, heading_key: Option<&str>, title: Option<&str>, items: Vec<El>) -> El {
    let i = theme::ink(k.dark);
    let mut card = col()
        .key(format!("{key}-card"))
        .w_full()
        .radius(12.0)
        .fill(card_fill(k.dark))
        .border(1.0, i.rule)
        .clip_rounded(12.0);
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            card = card.child(el().w_full().h(1.0).fill(i.rule).a11y_hidden());
        }
        card = card.child(item);
    }
    let mut wrap = col().key(key.to_owned()).w_full();
    if let Some(label) = title {
        let hkey = heading_key.unwrap_or(key);
        let marked = is_marked(hkey);
        wrap = wrap.child(
            row()
                .key(hkey.to_owned())
                .w_full()
                .pb(8.0)
                .child(
                    text(label.to_owned())
                        .font(if marked { weight(ty::HEADING, 640.0) } else { ty::HEADING })
                        .color(if marked { i.accent } else { i.muted })
                        .role("heading"),
                ),
        );
    }
    wrap.child(card)
}

/// Wraps an existing multi-row section builder (`accounts::section`, `snippets::section`,
/// `rules::section`, `opencode::section`, `agents::section`) in the same minimal rounded card.
fn card_box(k: &Kit, key: &str, title: Option<(&str, &str)>, inner: El) -> El {
    let i = theme::ink(k.dark);
    let card = col()
        .key(format!("{key}-card"))
        .w_full()
        .py(4.0)
        .radius(12.0)
        .fill(card_fill(k.dark))
        .border(1.0, i.rule)
        .clip_rounded(12.0)
        .child(inner);
    let mut wrap = col().key(key.to_owned()).w_full();
    if let Some((hkey, label)) = title {
        let marked = is_marked(hkey);
        wrap = wrap.child(
            row()
                .key(hkey.to_owned())
                .w_full()
                .pb(8.0)
                .child(
                    text(label.to_owned())
                        .font(if marked { weight(ty::HEADING, 640.0) } else { ty::HEADING })
                        .color(if marked { i.accent } else { i.muted })
                        .role("heading"),
                ),
        );
    }
    wrap.child(card)
}

/// One clean row inside a `group_card`: title + optional muted subtitle on the left, control on
/// the right (stacks cleanly on phone widths when `stack_on_phone` is true).
/// Where a card row's control goes under its words instead of beside them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stack {
    Never,
    /// On a phone's width.
    Phone,
    Always,
}

impl From<bool> for Stack {
    fn from(on_phone: bool) -> Stack {
        if on_phone { Stack::Phone } else { Stack::Never }
    }
}

fn card_row(k: &Kit, key: &str, label: &str, desc: Option<&str>, control: El, stack: impl Into<Stack>) -> El {
    let stack = stack.into();
    let i = theme::ink(k.dark);
    let marked = is_marked(key);
    let label_col = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(label.to_owned())
                .font(if marked { weight(ty::CONTROL, 600.0) } else { ty::CONTROL })
                .color(if marked { i.accent } else { i.text })
                .a11y_hidden(),
        )
        .children(desc.map(|d| text(d.to_owned()).font(ty::META).color(i.muted).wrap().w_full().a11y_hidden()));
    if stack == Stack::Always || (theme::frame::phone() && stack == Stack::Phone) {
        return col()
            .key(key.to_owned())
            .role("presentation")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(10.0)
            .child(label_col)
            .child(control);
    }
    let mut r = row()
        .key(key.to_owned())
        .role("presentation")
        .w_full()
        .min_h(52.0)
        .px(16.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .justify_between()
        .child(label_col)
        .child(control);
    if stack == Stack::Phone {
        r = r.flex_wrap();
    }
    r
}

/// Minimal pill toggle switch styled with Aplos Mail's accent + Detent well and spring motion.
pub(crate) fn toggle_switch<S: Host>(
    k: &Kit,
    key: &str,
    label: &str,
    on: bool,
    on_toggle: impl Fn(&mut S, bool, &mut Tx) + Clone + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let knob = el()
        .key("knob")
        .size(16.0, 16.0)
        .radius(8.0)
        .fill(Color::WHITE)
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.0,
            color: Color::BLACK.alpha(if k.dark { 0.36 } else { 0.22 }),
            ..Shadow::default()
        })
        .absolute(if on { 21.0 } else { 3.0 }, 3.0)
        .token_motion(theme::craft::DETENT)
        .a11y_hidden();
    let mut track = el()
        .key(format!("{key}-switch"))
        .role("switch")
        .label(label.to_owned())
        .checked(on)
        .size(40.0, 22.0)
        .min_w(40.0)
        .radius(11.0)
        .focusable(true)
        .focus_ring(2.0, 2.0, i.accent)
        .cursor(rune::Cursor::Pointer)
        .child(knob);
    track = if on {
        track.fill(i.accent)
    } else {
        track.fill(i.well).border(1.0, i.well_edge)
    };
    let on_click = on_toggle.clone();
    track
        .on_press_tx(move |s: &mut S, tx: &mut Tx| on_click(s, !on, tx))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl || ev.mods.shift);
            if plain && ev.key == rune::Key::Enter && !tx.key_repeat() {
                on_toggle(s, !on, tx);
                return true;
            }
            false
        })
}

/// The widest of a segmented control's words, at the weight the chosen one has.
fn seg_widest(labels: &[&str]) -> f32 {
    let font = weight(ty::UI, 600.0);
    labels.iter().map(|l| rune::text::measure(l, &[], font, None).0).fold(0.0_f32, f32::max)
}

/// The room a segmented control has beside its row's words.
fn seg_beside(content_w: f32) -> f32 {
    (content_w - 170.0).clamp(0.0, 380.0)
}

/// Where a segmented control goes: under its row's words when beside them its own would be cut.
fn seg_stack(labels: &[&str], content_w: f32) -> Stack {
    let whole = ((seg_widest(labels) + 20.0) * labels.len() as f32 + 8.0).ceil();
    if whole > seg_beside(content_w) { Stack::Always } else { Stack::Phone }
}

fn seg_w_for(labels: &[&str], content_w: f32) -> f32 {
    let n = labels.len().max(1) as f32;
    let desired = ((seg_widest(labels) + 26.0).max(58.0) * n + 6.0).ceil();
    let max_w = if theme::frame::phone() || seg_stack(labels, content_w) == Stack::Always {
        (content_w - 32.0).max(180.0)
    } else {
        seg_beside(content_w)
    };
    desired.min(max_w)
}

/// [`seg_stack`] for a choice's options.
fn stack_for<T: Copy>(options: &[T], name: fn(T) -> &'static str, content_w: f32) -> Stack {
    seg_stack(&options.iter().map(|o| name(*o)).collect::<Vec<_>>(), content_w)
}

fn segments_w<S: Host, T: Copy + PartialEq + 'static>(
    k: &Kit,
    label: &str,
    options: &[T],
    current: T,
    name: fn(T) -> &'static str,
    event: fn(T) -> Event,
    content_w: f32,
) -> El {
    let labels: Vec<&str> = options.iter().map(|o| name(*o)).collect();
    let selected = options.iter().position(|o| *o == current);
    let width = seg_w_for(&labels, content_w);
    let options = options.to_vec();
    theme::Segmented::new(&labels, selected)
        .label(label.to_owned())
        .width(Some(width))
        .on_pick(move |s: &mut S, i: usize, tx: &mut Tx| {
            if let Some(o) = options.get(i) {
                s.send(event(*o), tx);
            }
        })
        .build(k)
}

fn text_sizes<S: Host>(k: &Kit, current: TextSize, content_w: f32) -> El {
    let labels: Vec<&str> = TextSize::ALL.iter().map(|o| o.name()).collect();
    let selected = TextSize::ALL.iter().position(|o| *o == current);
    let width = seg_w_for(&labels, content_w);
    theme::Segmented::new(&labels, selected)
        .label("Text size".to_owned())
        .width(Some(width))
        .on_pick(move |s: &mut S, i: usize, tx: &mut Tx| {
            if let Some(o) = TextSize::ALL.get(i) {
                s.send(Event::SetTextSize(*o), tx);
                tx.scroll_into_view("text-size");
            }
        })
        .build(k)
}

fn mac_segments_w<S: Host, T: Copy + PartialEq + 'static>(
    k: &Kit,
    label: &str,
    options: &[T],
    current: T,
    name: fn(T) -> &'static str,
    change: fn(T) -> MacChange,
    content_w: f32,
) -> El {
    let labels: Vec<&str> = options.iter().map(|o| name(*o)).collect();
    let selected = options.iter().position(|o| *o == current);
    let width = seg_w_for(&labels, content_w);
    let options = options.to_vec();
    theme::Segmented::new(&labels, selected)
        .label(label.to_owned())
        .width(Some(width))
        .on_pick(move |s: &mut S, i: usize, tx: &mut Tx| {
            if let Some(o) = options.get(i) {
                s.set_mac(change(*o), tx);
            }
        })
        .build(k)
}

/// One quiet note/action row inside a card.
fn card_note<S: Host>(k: &Kit, key: &str, line: &str, action: Option<(&str, MacChange)>) -> El {
    let i = theme::ink(k.dark);
    let mut r = row()
        .key(key.to_owned())
        .w_full()
        .min_h(44.0)
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(text(line.to_owned()).font(ty::META).color(i.muted).wrap().grow(1.0).shrink().min_w(0.0));
    if let Some((label, change)) = action {
        let b = row()
            .key(format!("{key}-open"))
            .role("button")
            .label(label.to_owned())
            .h(30.0)
            .px(12.0)
            .center_y()
            .radius(8.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(label.to_owned()).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.set_mac(change.clone(), tx));
        r = r.child(k.interactive(b));
    }
    r
}

/// Quiet text button (Reset appearance, Open themes folder, Reset shortcuts).
fn quiet<S: Host>(k: &Kit, key: &str, label: String, event: Event) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(10.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label).font(ty::UI).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx));
    k.interactive(b)
}

/// A group of radio choices that is one Tab stop.
pub(super) fn choices(key: &str, label: &str, items: impl Iterator<Item = El>) -> El {
    row()
        .key(key.to_owned())
        .gap(0.0)
        .center_y()
        .role("radiogroup")
        .label(label.to_owned())
        .focus_group()
        .children(items)
}

/// One choice in a radio group.
pub(super) fn choice<S: Host>(k: &Kit, key: String, label: String, on: bool, at: (usize, usize), event: Event) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key)
        .role("radio")
        .label(label)
        .checked(on)
        .position_in_set(at.0 + 1, at.1)
        .h(TARGET)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_selected(on)
        .focus_ring(2.0, 0.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx))
}

/// Nine accent swatches + current accent name.
fn accents<S: Host>(k: &Kit, current: Accent) -> El {
    let i = theme::ink(k.dark);
    let n = Accent::ALL.len();
    let items = Accent::ALL.iter().enumerate().map(|(at, &a)| {
        let on = current == a;
        let mut dot = row().size(20.0, 20.0).center().radius(10.0).fill(theme::accent(a, k.dark)).a11y_hidden();
        if on {
            dot = dot.outline(2.0, 2.0, i.text).child(icon(&glyphs::CHECK_SMALL, 11.0).color(i.page));
        }
        choice::<S>(k, format!("accent-{}", a.name().to_lowercase()), a.name().to_owned(), on, (at, n), Event::SetAccent(a))
            .w(28.0)
            .h(28.0)
            .radius(14.0)
            .help(a.name().to_owned())
            .child(dot)
    });
    row()
        .gap(10.0)
        .center_y()
        .child(choices("accent-choices", "Accent", items))
        .children((!theme::frame::phone()).then(|| text(current.name().to_owned()).font(ty::META).color(i.muted).w(56.0).a11y_hidden()))
}

/// Built-in and user themes in a clean 3-column grid.
fn themes<S: Host>(k: &Kit, current: &ThemeId, content_w: f32) -> El {
    let i = theme::ink(k.dark);
    let loaded = crate::themes::loaded();
    let mut all: Vec<(ThemeId, String, theme::ThemeRef, Accent)> = Theme::ALL
        .iter()
        .map(|&t| (ThemeId::of(t), t.name().to_owned(), theme::ThemeRef::built_in(t), t.accent()))
        .collect();
    for (at, t) in loaded.themes.iter().enumerate() {
        all.push((
            ThemeId(t.id.clone()),
            t.name.clone(),
            theme::ThemeRef { base: t.extends, user: Some((at as u32, loaded.generation)) },
            t.accent,
        ));
    }
    let n = all.len();
    let gap = 6.0;
    let grid_w = if theme::frame::phone() {
        (content_w - 32.0).max(200.0)
    } else {
        (content_w - 150.0).clamp(240.0, 360.0)
    };
    let cols = if grid_w < 240.0 || n <= 2 || n == 4 { 2 } else { 3 };
    let w = ((grid_w - (cols as f32 - 1.0) * gap) / cols as f32).floor();
    let half = |r: theme::ThemeRef, accent: Accent, dark: bool, corners: [f32; 4]| {
        let ti = theme::palette(theme::Look { theme: r, accent, dark, ..theme::look() });
        if theme::flush_canvas_of(r.base) {
            // Preview T3 Code's elevated sidebar meeting its flush main canvas in each half.
            row()
                .w(11.0)
                .h_full()
                .corners(corners)
                .fill(ti.canvas)
                .child(el().w(4.0).h_full().corners([corners[0], 0.0, 0.0, corners[3]]).fill(ti.canvas))
                .child(
                    row()
                        .w(7.0)
                        .h_full()
                        .center()
                        .corners([0.0, corners[1], corners[2], 0.0])
                        .fill(ti.page)
                        .child(el().size(4.0, 4.0).radius(2.0).fill(ti.accent)),
                )
        } else {
            row()
                .w(11.0)
                .h_full()
                .center()
                .corners(corners)
                .fill(ti.page)
                .child(el().size(5.0, 5.0).radius(2.5).fill(ti.accent))
        }
    };
    let chips: Vec<El> = all
        .into_iter()
        .enumerate()
        .map(|(at, (id, name, r, accent))| {
            let on = *current == id;
            let swatch = row()
                .size(24.0, 18.0)
                .radius(5.0)
                .border(1.0, i.edge)
                .a11y_hidden()
                .child(half(r, accent, false, [4.0, 0.0, 0.0, 4.0]))
                .child(half(r, accent, true, [0.0, 4.0, 4.0, 0.0]));
            let (font, color) = chosen_style(on);
            let mut c = choice::<S>(k, format!("theme-{}", id.as_str()), name.clone(), on, (at, n), Event::SetTheme(id))
                .w(w)
                .h(34.0)
                .px(8.0)
                .gap(7.0)
                .justify_start()
                .child(swatch)
                .child(text(name).font(font).color(color).truncate().shrink().min_w(0.0).a11y_hidden());
            if on {
                c = c.fill(i.chosen).border(1.0, i.chosen_edge);
            } else {
                c = c.hover(i.hover);
            }
            c
        })
        .collect();
    let mut lines = col()
        .key("theme-choices")
        .w(grid_w)
        .gap(gap)
        .role("radiogroup")
        .label("Theme")
        .focus_group();
    let mut chips = chips.into_iter().peekable();
    while chips.peek().is_some() {
        lines = lines.child(row().gap(gap).children(chips.by_ref().take(cols)));
    }
    lines
}

fn theme_notes<S: Host>(k: &Kit) -> Option<El> {
    let i = theme::ink(k.dark);
    let loaded = crate::themes::loaded();
    if loaded.problems.is_empty() && loaded.themes.iter().all(|t| t.warning.is_none()) && loaded.folder.is_none() {
        return None;
    }
    let mut out = col().key("theme-notes").w_full().px(16.0).py(10.0).gap(6.0);
    for (file, why) in &loaded.problems {
        out = out.child(
            text(format!("{file} isn't loaded: {why}"))
                .key(format!("theme-problem-{file}"))
                .font(ty::META)
                .color(i.muted)
                .wrap()
                .w_full()
                .role("status"),
        );
    }
    for t in &loaded.themes {
        if let Some(w) = &t.warning {
            out = out.child(
                text(format!("{} loaded, but {w}.", t.file))
                    .key(format!("theme-warning-{}", t.id))
                    .font(ty::META)
                    .color(i.muted)
                    .wrap()
                    .w_full()
                    .role("status"),
            );
        }
    }
    if loaded.folder.is_some() {
        out = out.child(
            row()
                .key("theme-actions")
                .w_full()
                .gap(8.0)
                .ml(-10.0)
                .child(quiet::<S>(k, "themes-folder", crate::words::THEMES_FOLDER.to_owned(), Event::ThemesFolder))
                .child(quiet::<S>(k, "new-theme", crate::words::NEW_THEME.to_owned(), Event::NewTheme)),
        );
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// Section views

/// Half-hour time-of-day selector button for Quiet hours (`00:00`..`23:30`, preserving any custom
/// stored minute), formatted on the person's 12- or 24-hour clock.
fn quiet_time_button<S: Host>(
    k: &Kit,
    key: &str,
    a11y_label: &str,
    current_min: u16,
    hour12: bool,
    on_pick: impl Fn(&mut S, u16, &mut Tx) + Clone + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let current = current_min % inbox_core::quiet_hours::MINUTES_PER_DAY;
    let shown = QuietHours::format_time(current, hour12);
    let anchor = key.to_owned();

    let mut slots: Vec<u16> = (0..48).map(|half| half * 30).collect();
    if !slots.contains(&current) {
        slots.push(current);
        slots.sort_unstable();
    }

    let open_menu = {
        let anchor = anchor.clone();
        move |_s: &mut S, tx: &mut Tx| {
            let mut menu = PopupMenu::new();
            for &min in &slots {
                let id = min.to_string();
                let label = QuietHours::format_time(min, hour12);
                menu = menu.item(PopupItem::new(id, label).checked(min == current));
            }
            let on_pick = on_pick.clone();
            tx.popup_menu(menu, &anchor, move |s: &mut S, picked, tx| {
                if let Some(min) = picked.and_then(|id| id.parse::<u16>().ok()) {
                    on_pick(s, min, tx);
                }
            });
        }
    };

    let open_on_enter = open_menu.clone();
    let b = row()
        .key(anchor)
        .role("button")
        .label(format!("{a11y_label}: {shown}"))
        .min_w(104.0)
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .border(1.0, i.rule)
        .fill(i.page)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(shown).font(ty::CONTROL).color(i.text).a11y_hidden())
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(i.muted).a11y_hidden())
        .on_press_tx(open_menu)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl || ev.mods.shift);
            if plain && ev.key == rune::Key::Enter && !tx.key_repeat() {
                open_on_enter(s, tx);
                return true;
            }
            false
        });
    k.interactive(b)
}

fn general_section<S: Host>(k: &Kit, mail: &Mail, mac: &MacState, remote: &crate::remote::Remote, content_w: f32) -> El {
    let mut out = col().key("settings-general").w_full().gap(20.0);
    if !cfg!(target_arch = "wasm32") {
        use inbox_mac::{LoginItem, Permission};

        // Notifications & badge card
        let mut notif_rows = Vec::new();
        notif_rows.push(card_row(
            k,
            "notify",
            "New mail",
            Some("What brings up an alert. Newsletters, offers and updates never do. Conversations you watch do, unless it's off."),
            mac_segments_w::<S, Notify>(
                k,
                "Notifications",
                &Notify::ALL,
                mac.prefs.notify,
                Notify::name,
                MacChange::Notify,
                content_w,
            ),
            stack_for(&Notify::ALL, Notify::name, content_w),
        ));
        #[cfg(target_os = "macos")]
        if mac.permission == Permission::Refused && mac.prefs.notify != Notify::Off {
            notif_rows.push(card_note::<S>(
                k,
                "notify-off",
                "Notifications are turned off in System Settings.",
                Some(("Open System Settings", MacChange::OpenNotificationSettings)),
            ));
        }
        #[cfg(target_os = "windows")]
        if mac.permission == Permission::Refused && mac.prefs.notify != Notify::Off {
            notif_rows.push(card_note::<S>(
                k,
                "notify-off",
                "Notifications are turned off in Windows Settings.",
                Some(("Open Settings", MacChange::OpenNotificationSettings)),
            ));
        }
        #[cfg(target_os = "linux")]
        if matches!(mac.permission, Permission::Refused | Permission::Unavailable) && mac.prefs.notify != Notify::Off {
            notif_rows.push(card_note::<S>(k, "notify-off", "No desktop notification service is running.", None));
        }

        // Quiet hours toggle and schedule controls
        let qh = mail.settings().quiet_hours;
        let clock = mail.clock();
        let hour12 = if clock.zone == inbox_core::time::Zone::System {
            inbox_core::time::hour12()
        } else {
            clock.hour12
        };
        notif_rows.push(card_row(
            k,
            "quiet-hours",
            crate::words::QUIET_HOURS,
            Some(crate::words::QUIET_HOURS_DESC),
            toggle_switch::<S>(
                k,
                "quiet-hours",
                crate::words::QUIET_HOURS,
                qh.enabled,
                move |s, on, tx| {
                    s.send(Event::SetQuietHours(QuietHours { enabled: on, ..qh }), tx);
                },
            ),
            false,
        ));
        if qh.enabled {
            let i = theme::ink(k.dark);
            let time_controls = row()
                .key("quiet-hours-range")
                .gap(8.0)
                .center_y()
                .child(quiet_time_button::<S>(
                    k,
                    "quiet-hours-start",
                    "Quiet hours start",
                    qh.start_min,
                    hour12,
                    move |s, start_min, tx| {
                        s.send(Event::SetQuietHours(QuietHours { start_min, ..qh }), tx);
                    },
                ))
                .child(text("to").font(ty::META).color(i.muted).a11y_hidden())
                .child(quiet_time_button::<S>(
                    k,
                    "quiet-hours-end",
                    "Quiet hours end",
                    qh.end_min,
                    hour12,
                    move |s, end_min, tx| {
                        s.send(Event::SetQuietHours(QuietHours { end_min, ..qh }), tx);
                    },
                ));
            let same_time_note = qh.is_empty_window().then_some(crate::words::QUIET_HOURS_SAME_TIME);
            notif_rows.push(card_row(
                k,
                "quiet-hours-time",
                crate::words::QUIET_HOURS_HOURS,
                same_time_note,
                time_controls,
                true,
            ));

            let day_labels: Vec<&str> = QuietDays::ALL.iter().map(|d| d.name()).collect();
            let day_selected = QuietDays::ALL.iter().position(|&d| d == qh.days);
            let day_width = seg_w_for(&day_labels, content_w);
            let days_control = theme::Segmented::new(&day_labels, day_selected)
                .label("Quiet hours days".to_owned())
                .width(Some(day_width))
                .on_pick(move |s: &mut S, idx: usize, tx: &mut Tx| {
                    if let Some(&days) = QuietDays::ALL.get(idx) {
                        s.send(Event::SetQuietHours(QuietHours { days, ..qh }), tx);
                    }
                })
                .build(k);
            notif_rows.push(card_row(
                k,
                "quiet-hours-days",
                crate::words::QUIET_HOURS_DAYS,
                None,
                days_control,
                true,
            ));
        }

        #[cfg(not(target_os = "linux"))]
        {
            notif_rows.push(card_row(
                k,
                "badge",
                crate::words::BADGE_LABEL,
                Some("Count what needs you on the app icon, or all unread mail."),
                mac_segments_w::<S, crate::native::Badge>(
                    k,
                    crate::words::BADGE_LABEL,
                    &crate::native::Badge::ALL,
                    mac.prefs.badge_choice(),
                    crate::native::Badge::name,
                    MacChange::Badge,
                    content_w,
                ),
                stack_for(&crate::native::Badge::ALL, crate::native::Badge::name, content_w),
            ));
        }
        out = out.child(group_card(k, "mac-notifications", Some("mac-heading"), Some("Notifications"), notif_rows));

        // Startup & system card
        let mut sys_rows = Vec::new();
        if mac.login != LoginItem::Unavailable {
            let on = matches!(mac.login, LoginItem::On | LoginItem::NeedsApproval);
            sys_rows.push(card_row(
                k,
                "login",
                "Open at login",
                Some("Launch automatically when you sign in to this computer."),
                toggle_switch::<S>(k, "login", "Open at login", on, |s, v, tx| s.set_mac(MacChange::Login(v), tx)),
                false,
            ));
            #[cfg(target_os = "macos")]
            if mac.login == LoginItem::NeedsApproval {
                sys_rows.push(card_note::<S>(
                    k,
                    "login-approve",
                    "Allow login access in System Settings › Login Items.",
                    Some(("Open Login Items", MacChange::OpenLoginItems)),
                ));
            } else if mac.login_error.is_some() {
                sys_rows.push(card_note::<S>(
                    k,
                    "login-error",
                    "Couldn't update login item. Allow it in System Settings › Login Items.",
                    Some(("Open Login Items", MacChange::OpenLoginItems)),
                ));
            }
            #[cfg(target_os = "windows")]
            if mac.login_error.is_some() {
                sys_rows.push(card_note::<S>(
                    k,
                    "login-error",
                    "Couldn't set to open at login.",
                    Some(("Open Startup Apps", MacChange::OpenLoginItems)),
                ));
            }
            #[cfg(target_os = "linux")]
            if mac.login_error.is_some() {
                sys_rows.push(card_note::<S>(k, "login-error", "Couldn't update autostart entry.", None));
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(control) = mail_links::<S>(k, &mac.mail_links) {
            sys_rows.push(card_row(
                k,
                "mail-links",
                "Email links",
                Some("Default mail client for mailto: links."),
                control,
                false,
            ));
        }
        if !sys_rows.is_empty() {
            out = out.child(group_card(k, "mac-system", None, Some("System"), sys_rows));
        }
    }

    // Updates & support card
    let mut app_rows = Vec::new();
    let update = match mac.update {
        crate::native::Update::Off => None,
        crate::native::Update::Idle => Some((crate::native::name_and_version(), Some(crate::words::CHECK_FOR_UPDATES))),
        crate::native::Update::Checking => Some((crate::words::CHECKING_FOR_UPDATES.to_owned(), None)),
        crate::native::Update::Current => Some((crate::words::UP_TO_DATE.to_owned(), Some(crate::words::CHECK_FOR_UPDATES))),
        crate::native::Update::Ready => Some((crate::words::UPDATE_READY.to_owned(), Some(crate::words::RESTART_TO_UPDATE))),
    };
    if let Some((line, action)) = update {
        app_rows.push(card_note::<S>(k, "updates", &line, action.map(|a| (a, MacChange::Update))));
    }
    app_rows.push(card_note::<S>(
        k,
        "report-issue",
        "Found a bug or have feedback?",
        Some((crate::words::REPORT_ISSUE, MacChange::ReportIssue)),
    ));
    out = out.child(group_card(k, "general-app", None, Some("About"), app_rows));

    if cfg!(target_arch = "wasm32") {
        out = out.child(card_box(k, "general-session", Some(("session-heading", "Session")), crate::parts::remote::sign_out::<S>(k, remote)));
    }
    out
}

fn appearance_section<S: Host>(k: &Kit, mail: &Mail, content_w: f32) -> El {
    let settings = mail.settings();
    let i = theme::ink(k.dark);
    let mut out = col().key("settings-appearance").w_full().gap(20.0);

    // Theme & colors card
    let mut theme_rows = Vec::new();
    theme_rows.push(card_row(
        k,
        "mode",
        "Mode",
        Some("Follow your system appearance or lock light or dark."),
        segments_w::<S, Appearance>(
            k,
            "Mode",
            &Appearance::ALL,
            settings.appearance,
            Appearance::name,
            Event::SetAppearance,
            content_w,
        ),
        stack_for(&Appearance::ALL, Appearance::name, content_w),
    ));

    let theme_row = if theme::frame::phone() {
        col()
            .key("theme")
            .role("presentation")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(10.0)
            .child(text("Theme").font(ty::CONTROL).color(i.text).a11y_hidden())
            .child(themes::<S>(k, &settings.theme, content_w))
    } else {
        row()
            .key("theme")
            .role("presentation")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(16.0)
            .items_start()
            .justify_between()
            .child(row().h(34.0).center_y().child(text("Theme").font(ty::CONTROL).color(i.text).a11y_hidden()))
            .child(themes::<S>(k, &settings.theme, content_w))
    };
    theme_rows.push(theme_row);
    if let Some(notes) = theme_notes::<S>(k) {
        theme_rows.push(notes);
    }
    theme_rows.push(card_row(k, "accent", "Accent", None, accents::<S>(k, settings.accent), true));
    out = out.child(group_card(k, "appearance-theme", Some("appearance-heading"), Some("Theme"), theme_rows));

    // Layout & motion card
    let layout_rows = vec![
        card_row(
            k,
            "text-size",
            "Text size",
            Some("Scales text and controls across the window."),
            text_sizes::<S>(k, settings.text_size, content_w),
            seg_stack(&TextSize::ALL.iter().map(|o| o.name()).collect::<Vec<_>>(), content_w),
        ),
        sidebar_setting::<S>(k, mail.sidebar_docked(), content_w),
        view_layout_setting::<S>(k, settings.view_layout, content_w),
        card_row(
            k,
            "row-lines",
            "Row layout",
            Some("Auto uses 1 line when wide and 2 lines in narrow panes."),
            segments_w::<S, RowLines>(
                k,
                "Row layout",
                &RowLines::ALL,
                settings.row_lines,
                RowLines::name,
                Event::SetRowLines,
                content_w,
            ),
            stack_for(&RowLines::ALL, RowLines::name, content_w),
        ),
        card_row(
            k,
            "reduce-motion",
            crate::words::REDUCE_MOTION,
            Some("Minimize slide, fold, and fade transitions across the app."),
            segments_w::<S, bool>(
                k,
                crate::words::REDUCE_MOTION,
                &[false, true],
                settings.reduce_motion,
                |on| if on { "On" } else { "Off" },
                Event::SetReduceMotion,
                content_w,
            ),
            stack_for(&[false, true], |on| if on { "On" } else { "Off" }, content_w),
        ),
    ];
    out = out.child(group_card(k, "appearance-layout", None, Some("Layout & motion"), layout_rows));

    if !settings.is_appearance_default() {
        out = out.child(row().w_full().child(quiet::<S>(k, "reset-appearance", "Reset appearance to defaults".to_owned(), Event::ResetAppearance)));
    }
    out
}

fn accounts_section<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts) -> El {
    col()
        .key("settings-accounts")
        .w_full()
        .gap(20.0)
        .child(card_box(
            k,
            "accounts-group",
            Some(("accounts-heading", "Connected accounts")),
            accounts::section::<S>(k, mail, accounts),
        ))
}

const CUSTOM_MODEL_SENTINEL: &str = "__custom_model__";
const TOGGLE_ALL_MODELS_SENTINEL: &str = "__toggle_all_models__";

fn format_tokens(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub(crate) fn validate_api_key(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Paste an API key first.");
    }
    if trimmed.chars().any(|c| !c.is_ascii_graphic()) {
        return Err("API keys cannot contain spaces, line breaks, or non-ASCII characters.");
    }
    Ok(trimmed.to_owned())
}

fn submit_api_key<S: AiSettingsHost>(s: &mut S, provider: AiProviderId, tx: &mut Tx) {
    if s.mail().ai.saving_key {
        return;
    }
    let raw = s.ai_key_input_edit().text.clone();
    match validate_api_key(&raw) {
        Ok(clean) => {
            AI_UI.with(|u| {
                u.borrow_mut().key_notice = None;
            });
            s.ai_ask(
                AiReq::KeySet {
                    provider,
                    key: zeroize::Zeroizing::new(clean),
                },
                tx,
            );
        }
        Err(msg) => {
            AI_UI.with(|u| {
                u.borrow_mut().key_notice = Some((msg.to_owned(), true));
            });
        }
    }
}

fn submit_ollama_url<S: AiSettingsHost>(s: &mut S, tx: &mut Tx) {
    if s.mail().ai.saving_config {
        return;
    }
    let url = s.ai_base_url_input_edit().text.trim().to_owned();
    if !url.is_empty() && !(url.starts_with("http://") || url.starts_with("https://")) {
        AI_UI.with(|u| {
            u.borrow_mut().key_notice = Some(("Server URL must start with http:// or https://".to_owned(), true));
        });
        return;
    }
    AI_UI.with(|u| {
        u.borrow_mut().key_notice = None;
    });
    s.ai_ask(
        AiReq::ConfigSet(AiConfigPatch {
            custom_base_url: (!url.is_empty()).then_some(url.clone()),
            clear_custom_base_url: url.is_empty(),
            ..AiConfigPatch::default()
        }),
        tx,
    );
}

fn submit_custom_model<S: AiSettingsHost>(s: &mut S, provider: AiProviderId, for_chat: bool, tx: &mut Tx) {
    let raw = if for_chat {
        s.ai_custom_chat_model_edit().text.trim().to_owned()
    } else {
        s.ai_custom_triage_model_edit().text.trim().to_owned()
    };
    if raw.is_empty() || !provider.model_matches(&raw) {
        AI_UI.with(|u| {
            u.borrow_mut().model_notice = Some((
                format!("“{raw}” isn't a valid model ID for {}.", provider.label()),
                true,
            ));
        });
        return;
    }
    AI_UI.with(|u| {
        let mut u = u.borrow_mut();
        if for_chat {
            u.editing_custom_chat = false;
        } else {
            u.editing_custom_triage = false;
        }
        u.model_notice = None;
    });
    let patch = if for_chat {
        AiConfigPatch { chat_model: Some(raw), ..AiConfigPatch::default() }
    } else {
        AiConfigPatch { triage_model: Some(raw), ..AiConfigPatch::default() }
    };
    s.ai_ask(AiReq::ConfigSet(patch), tx);
}

fn ai_button<S: AiSettingsHost>(
    k: &Kit,
    key: &str,
    label: &str,
    primary: bool,
    danger: bool,
    disabled: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let i = theme::ink(k.dark);
    if disabled {
        return row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .disabled(true)
            .focusable(false)
            .h(30.0)
            .px(12.0)
            .center()
            .radius(8.0)
            .fill(i.chip)
            .border(1.0, i.rule)
            .cursor(rune::Cursor::Default)
            .child(
                text(label.to_owned())
                    .font(if primary { ty::UI_MEDIUM } else { ty::UI })
                    .color(i.faint)
                    .a11y_hidden(),
            );
    }
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(
            text(label.to_owned())
                .font(if primary { ty::UI_MEDIUM } else { ty::UI })
                .color(if primary {
                    i.on_primary
                } else if danger {
                    k.c.danger.fg
                } else {
                    i.text
                })
                .a11y_hidden(),
        );
    b = if primary {
        b.craft_primary(k.dark)
    } else if danger {
        b.hover(i.hover).press(i.pressed)
    } else {
        b.craft_key(k.dark)
    };
    k.interactive(b).on_press_tx(on_press)
}

/// Apple Intelligence's one row: whether this Mac can use it, and the button that helps with that.
fn apple_row<S: AiSettingsHost>(k: &Kit, mail: &Mail, testing: bool, loading: bool, notice: Option<(String, bool)>) -> El {
    let i = theme::ink(k.dark);
    let provider = AiProviderId::AppleIntelligence;
    // The model list says it: a live one is ready, and otherwise its error is the reason.
    let list = mail.ai.models.get(&provider);
    // (A test that found it away knows better than a list from before.)
    let tested = mail.ai.test.as_ref().filter(|t| t.provider == provider && !t.ok).and_then(|t| AppleAiState::from_sentence(&t.message));
    let state = tested.or_else(|| list.and_then(|l| match (&l.error, l.source) {
        (None, AiModelsSource::Live | AiModelsSource::Cached) => Some(AppleAiState::Ready),
        (Some(why), _) => AppleAiState::from_sentence(why),
        (None, AiModelsSource::Defaults) => None,
    }));
    let line = match (state, list.and_then(|l| l.error.as_deref())) {
        (Some(state), _) => state.sentence().to_owned(),
        (None, Some(why)) => why.to_owned(),
        (None, None) => "Checking whether this Mac can use it…".to_owned(),
    };
    let never = matches!(state, Some(AppleAiState::NotThisMac | AppleAiState::NotInThisBuild));
    let mut buttons = row().gap(6.0).center_y().flex_wrap();
    if state.is_some_and(AppleAiState::is_for_system_settings) {
        buttons = buttons.child(ai_button::<S>(k, "ai-apple-settings", "Open System Settings", false, false, false, |_s, _tx| {
            #[cfg(not(target_arch = "wasm32"))]
            crate::native::open_apple_intelligence();
        }));
    }
    buttons = buttons.child(if state == Some(AppleAiState::Ready) {
        ai_button::<S>(k, "ai-apple-test", if testing { "Testing…" } else { "Test" }, false, false, testing, move |s, tx| {
            AI_UI.with(|u| u.borrow_mut().key_notice = None);
            s.ai_ask(AiReq::TestProvider { provider }, tx);
        })
    } else if never {
        el()
    } else {
        ai_button::<S>(k, "ai-apple-check", if loading { "Checking…" } else { "Check again" }, false, false, loading, move |s, tx| {
            s.ai_clear_status();
            s.ai_ask(AiReq::FetchModels { provider, force_refresh: true }, tx);
        })
    });
    col()
        .key("ai-apple-row")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(220.0)
                        .gap(2.0)
                        .child(text(line).key("ai-apple-state").role("status").font(ty::CONTROL).color(i.text).wrap())
                        // Not where it can never be used.
                        .children((!never).then(|| text(crate::words::APPLE_READS_LITTLE).font(ty::META).color(i.muted).wrap())),
                )
                .child(buttons),
        )
        // (What the row says already isn't said again under it.)
        .children(if tested.is_some() { None } else { ai_status_banner(k, mail, provider, notice) })
}

fn ai_status_banner(k: &Kit, mail: &Mail, provider: AiProviderId, key_notice: Option<(String, bool)>) -> Option<El> {
    let i = theme::ink(k.dark);
    if let Some((msg, is_err)) = key_notice {
        return Some(
            row()
                .key("ai-key-notice")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(el().size(6.0, 6.0).radius(3.0).fill(if is_err { k.c.danger.fg } else { i.accent }).a11y_hidden())
                .child(
                    text(msg)
                        .font(ty::META)
                        .color(if is_err { k.c.danger.fg } else { i.muted })
                        .role(if is_err { "alert" } else { "status" })
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    if let Some(fault) = mail.ai.fault.as_ref() {
        let msg = crate::mail::dir::sentence(*fault).to_owned();
        return Some(
            row()
                .key("ai-fault-status")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(el().size(6.0, 6.0).radius(3.0).fill(k.c.danger.fg).a11y_hidden())
                .child(text(msg).font(ty::META).color(k.c.danger.fg).role("alert").wrap().grow(1.0).shrink().min_w(0.0)),
        );
    }
    if let Some(res) = mail.ai.test.as_ref().filter(|t| t.provider == provider) {
        let line = match (res.ok, res.latency_ms) {
            (true, Some(ms)) => format!("{} · {ms} ms", if res.message.is_empty() { "Connected" } else { &res.message }),
            (true, None) => if res.message.is_empty() { "Connected".to_owned() } else { res.message.clone() },
            (false, _) => if res.message.is_empty() { "Connection check failed.".to_owned() } else { res.message.clone() },
        };
        return Some(
            row()
                .key("ai-test-status")
                .w_full()
                .gap(6.0)
                .center_y()
                .child(el().size(6.0, 6.0).radius(3.0).fill(if res.ok { i.accent } else { k.c.danger.fg }).a11y_hidden())
                .child(text(line).role(if res.ok { "status" } else { "alert" }).font(ty::META).color(if res.ok { i.muted } else { k.c.danger.fg }).wrap().grow(1.0).shrink().min_w(0.0)),
        );
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AiMenuEntry {
    Item(String, String, bool),
    Separator,
}

pub(crate) fn model_picker_items(
    provider: AiProviderId,
    models: &[AiModelInfo],
    current: &str,
    for_chat: bool,
    show_all: bool,
) -> (String, Vec<AiMenuEntry>, usize) {
    let active = if !current.is_empty() && provider.model_matches(current) {
        current.to_owned()
    } else if for_chat {
        provider.default_chat_model().to_owned()
    } else {
        provider.default_triage_model().to_owned()
    };
    let (latest, hidden) = curated_latest_models(provider, models, &[active.as_str()]);
    let hidden_count = hidden.len();
    let visible_models: &[AiModelInfo] = if show_all || hidden_count == 0 {
        models
    } else {
        &latest
    };
    let mut items: Vec<AiMenuEntry> = visible_models
        .iter()
        .map(|m| {
            let label = match m.display_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(name) if name != m.id => format!("{name} ({})", m.id),
                _ => m.id.clone(),
            };
            AiMenuEntry::Item(m.id.clone(), label, m.id == active)
        })
        .collect();
    if !active.is_empty()
        && !items
            .iter()
            .any(|e| matches!(e, AiMenuEntry::Item(id, _, _) if id == &active))
    {
        items.insert(0, AiMenuEntry::Item(active.clone(), active.clone(), true));
    }
    if !items.is_empty() {
        items.push(AiMenuEntry::Separator);
    }
    if hidden_count > 0 {
        let toggle_label = if show_all {
            "Show latest per family only".to_owned()
        } else {
            format!("Show more (+{hidden_count} older)…")
        };
        items.push(AiMenuEntry::Item(
            TOGGLE_ALL_MODELS_SENTINEL.to_owned(),
            toggle_label,
            false,
        ));
    }
    items.push(AiMenuEntry::Item(
        CUSTOM_MODEL_SENTINEL.to_owned(),
        "Custom model ID…".to_owned(),
        false,
    ));
    let shown = models
        .iter()
        .find(|m| m.id == active)
        .and_then(|m| m.display_name.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map_or_else(|| active.clone(), str::to_owned);
    (shown, items, hidden_count)
}

pub(crate) fn ai_popup_entries_button<S: AiSettingsHost>(
    k: &Kit,
    key: &str,
    a11y_label: &str,
    shown: String,
    items: Vec<AiMenuEntry>,
    on_pick: impl Fn(&mut S, String, &mut Tx) + Clone + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let anchor = key.to_owned();
    let b = row()
        .key(anchor.clone())
        .role("button")
        .label(format!("{a11y_label}: {shown}"))
        .min_w(168.0)
        .max_w(260.0)
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .border(1.0, i.rule)
        .fill(i.page)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(shown).font(ty::CONTROL).color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
        .child(icon(&icons::CHEVRON_DOWN, 12.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            let mut menu = PopupMenu::new();
            for entry in &items {
                match entry {
                    AiMenuEntry::Item(id, name, checked) => {
                        menu = menu.item(PopupItem::new(id.as_str(), name.as_str()).checked(*checked));
                    }
                    AiMenuEntry::Separator => {
                        menu = menu.separator();
                    }
                }
            }
            let on_pick = on_pick.clone();
            tx.popup_menu(menu, &anchor, move |s: &mut S, picked, tx| {
                if let Some(id) = picked {
                    on_pick(s, id.to_owned(), tx);
                }
            });
        });
    k.interactive(b)
}

fn ai_popup_button<S: AiSettingsHost>(
    k: &Kit,
    key: &str,
    a11y_label: &str,
    shown: String,
    items: Vec<(String, String, bool)>,
    on_pick: impl Fn(&mut S, String, &mut Tx) + Clone + 'static,
) -> El {
    let entries = items
        .into_iter()
        .map(|(id, name, checked)| AiMenuEntry::Item(id, name, checked))
        .collect();
    ai_popup_entries_button(k, key, a11y_label, shown, entries, on_pick)
}

fn ai_reasoning_row<S: AiSettingsHost>(
    k: &Kit,
    key: &str,
    title: &str,
    level: ReasoningLevel,
    tier: AiTaskTier,
    model_id: &str,
    content_w: f32,
    on_pick: impl Fn(&mut S, ReasoningLevel, &mut Tx) + Clone + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let marked = is_marked(key);
    let labels: Vec<&str> = ReasoningLevel::ALL.iter().map(|r| r.label()).collect();
    let sel = ReasoningLevel::ALL.iter().position(|&r| r == level);
    let seg_w = seg_w_for(&labels, content_w);
    let seg = theme::Segmented::new(&labels, sel)
        .label(title.to_owned())
        .width(Some(seg_w))
        .on_pick(move |s: &mut S, idx: usize, tx: &mut Tx| {
            if let Some(&lvl) = ReasoningLevel::ALL.get(idx) {
                on_pick(s, lvl, tx);
            }
        })
        .build(k);

    // What Auto comes to is said in words under it, not again in a chip.
    let heading_row = text(title.to_owned())
        .font(if marked { weight(ty::CONTROL, 600.0) } else { ty::CONTROL })
        .color(if marked { i.accent } else { i.text })
        .a11y_hidden();
    let desc = reasoning_description(level, tier, model_id);
    let label_col = col()
        .grow(1.0)
        .shrink()
        .min_w(180.0)
        .gap(3.0)
        .child(heading_row)
        .child(text(desc).font(ty::META).color(i.muted).wrap().w_full().a11y_hidden());

    if theme::frame::phone() || seg_stack(&labels, content_w) == Stack::Always {
        return col()
            .key(key.to_owned())
            .role("presentation")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(10.0)
            .child(label_col)
            .child(seg);
    }
    row()
        .key(key.to_owned())
        .role("presentation")
        .w_full()
        .min_h(52.0)
        .px(16.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .justify_between()
        .flex_wrap()
        .child(label_col)
        .child(seg)
}

fn ai_section<S: AiSettingsHost>(k: &Kit, mail: &Mail, content_w: f32) -> El {
    let i = theme::ink(k.dark);
    let cfg = mail.ai.config.clone().unwrap_or_else(AiConfigView::default);
    let provider = cfg.provider;
    let prefs = ai_display_prefs(mail);
    let (
        editing_key,
        key_revealed,
        key_notice,
        editing_custom_triage,
        editing_custom_chat,
        show_all_models,
        model_notice,
    ) = AI_UI.with(|u| {
        let u = u.borrow();
        (
            u.editing_key,
            u.key_revealed,
            u.key_notice.clone(),
            u.editing_custom_triage,
            u.editing_custom_chat,
            u.show_all_models,
            u.model_notice.clone(),
        )
    });
    let testing_here = mail.ai.testing.is_some();
    let saving_key = mail.ai.saving_key;
    let clearing_key = mail.ai.clearing_key;
    let saving_config = mail.ai.saving_config;
    let loading_models = mail.ai.models_loading.contains(&provider);

    let mut out = col().key("settings-ai").w_full().gap(20.0);

    // ── Card 1: Provider & Credentials ───────────────────────────────────────────────────────
    let mut provider_rows = Vec::new();
    let provider_items: Vec<(String, String, bool)> = AiProviderId::offered()
        .map(|p| (p.slug().to_owned(), p.label().to_owned(), p == provider))
        .collect();
    let provider_picker = ai_popup_button::<S>(
        k,
        "ai-provider-menu",
        "AI provider",
        provider.label().to_owned(),
        provider_items,
        |s, slug, tx| {
            let Some(next) = AiProviderId::from_slug(&slug) else { return };
            // Clear secrets, custom model editors, and stale test/fault state on provider switch.
            *s.ai_key_input_edit() = TextEdit::new("").secure();
            *s.ai_custom_triage_model_edit() = TextEdit::new("");
            *s.ai_custom_chat_model_edit() = TextEdit::new("");
            s.ai_clear_status();
            AI_UI.with(|u| {
                let mut u = u.borrow_mut();
                u.editing_key = false;
                u.key_revealed = false;
                u.key_notice = None;
                u.editing_custom_triage = false;
                u.editing_custom_chat = false;
                u.show_all_models = false;
                u.model_notice = None;
            });
            // Omit `triage_model` and `chat_model` so per-provider memory restores remembered models.
            s.ai_ask(
                AiReq::ConfigSet(AiConfigPatch {
                    provider: Some(next),
                    ..AiConfigPatch::default()
                }),
                tx,
            );
            s.ai_ask(AiReq::FetchModels { provider: next, force_refresh: false }, tx);
        },
    );
    provider_rows.push(card_row(
        k,
        "ai-provider",
        "Provider",
        Some("Choose which model provider powers sorting, summaries, and chat."),
        provider_picker,
        true,
    ));

    // API Key (write-only OS Keychain, zero characters ever returned from engine)
    if provider.needs_key() {
        let key_status_line = match cfg.key_source {
            KeySource::Keychain => "Saved in Keychain".to_owned(),
            KeySource::Env => match provider.env_var() {
                Some(var) => format!("From environment ({var})"),
                None => "From environment".to_owned(),
            },
            KeySource::None => "Not configured".to_owned(),
        };
        let show_editor = cfg.key_source == KeySource::None || editing_key;
        let has_unsaved_key = !mail.ai_key_input.text.trim().is_empty();

        let mut key_col = col()
            .key("ai-key")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(140.0)
                            .gap(2.0)
                            .child(text("API key").font(ty::CONTROL).color(i.text))
                            .child(text(key_status_line).key("ai-key-source").font(ty::META).color(i.muted)),
                    )
                    .children((!show_editor).then(|| {
                        let mut acts = row().gap(6.0).center_y().flex_wrap();
                        acts = acts.child(ai_button::<S>(
                            k,
                            "ai-key-test",
                            if testing_here { "Testing…" } else { "Test connection" },
                            false,
                            false,
                            testing_here || saving_key || clearing_key,
                            move |s, tx| {
                                AI_UI.with(|u| u.borrow_mut().key_notice = None);
                                s.ai_ask(AiReq::TestProvider { provider }, tx);
                            },
                        ));
                        if cfg.key_source == KeySource::Keychain {
                            acts = acts
                                .child(ai_button::<S>(
                                    k,
                                    "ai-key-replace",
                                    "Replace",
                                    false,
                                    false,
                                    saving_key || clearing_key,
                                    |s, tx| {
                                        *s.ai_key_input_edit() = TextEdit::new("").secure();
                                        s.ai_clear_status();
                                        AI_UI.with(|u| {
                                            let mut u = u.borrow_mut();
                                            u.editing_key = true;
                                            u.key_revealed = false;
                                            u.key_notice = None;
                                        });
                                        tx.focus("ai-key-input", true);
                                    },
                                ))
                                .child(ai_button::<S>(
                                    k,
                                    "ai-key-clear",
                                    if clearing_key { "Clearing…" } else { "Clear" },
                                    false,
                                    true,
                                    clearing_key || saving_key || testing_here,
                                    move |s, tx| {
                                        *s.ai_key_input_edit() = TextEdit::new("").secure();
                                        AI_UI.with(|u| {
                                            let mut u = u.borrow_mut();
                                            u.editing_key = false;
                                            u.key_notice = None;
                                        });
                                        s.ai_ask(AiReq::KeyClear { provider }, tx);
                                    },
                                ));
                        }
                        acts
                    })),
            );

        if show_editor {
            let mut key_input = rune::text_input(&mail.ai_key_input, ty::UI)
                .key("ai-key-input")
                .single_line()
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .color(i.text)
                .placeholder("Paste API key", i.faint)
                .caret(i.text, k.selection())
                .label("API key")
                .on_edit(|s: &mut S| s.ai_key_input_edit())
                .on_input_change(|s: &mut S, _tx: &mut Tx| {
                    AI_UI.with(|u| u.borrow_mut().key_notice = None);
                    s.ai_clear_status();
                })
                .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if s.ai_key_input_edit().is_composing() {
                        return true;
                    }
                    match ev.key {
                        rune::Key::Enter => {
                            submit_api_key(s, provider, tx);
                            true
                        }
                        rune::Key::Escape => {
                            *s.ai_key_input_edit() = TextEdit::new("").secure();
                            AI_UI.with(|u| {
                                let mut u = u.borrow_mut();
                                u.editing_key = false;
                                u.key_revealed = false;
                                u.key_notice = None;
                            });
                            true
                        }
                        _ => false,
                    }
                });
            if !key_revealed {
                key_input = key_input.secure();
            }
            let reveal_label = if key_revealed { "Hide" } else { "Show" };
            let reveal_btn = k.interactive(
                row()
                    .key("ai-key-reveal")
                    .role("button")
                    .label(reveal_label)
                    .h(22.0)
                    .px(7.0)
                    .center()
                    .radius(5.0)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .hover(i.hover)
                    .press(i.pressed)
                    .hover_group()
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(text(reveal_label).font(ty::META).color(i.muted).group_color(i.text).a11y_hidden())
                    .on_press_tx(|_s: &mut S, _tx: &mut Tx| {
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.key_revealed = !u.key_revealed;
                        });
                    }),
            );
            let input_box = theme::craft::well(
                row()
                    .key("ai-key-well")
                    .grow(1.0)
                    .min_w(160.0)
                    .h(32.0)
                    .pl(10.0)
                    .pr(5.0)
                    .gap(6.0)
                    .center_y()
                    .radius(theme::craft::WELL)
                    .child(key_input)
                    .child(reveal_btn),
                k.dark,
            );
            let save_btn = ai_button::<S>(
                k,
                "ai-key-save",
                if saving_key { "Saving…" } else { "Save" },
                true,
                false,
                saving_key,
                move |s, tx| submit_api_key(s, provider, tx),
            );
            let test_disabled = testing_here || saving_key || has_unsaved_key || cfg.key_source == KeySource::None;
            let test_label = if testing_here {
                "Testing…"
            } else if has_unsaved_key {
                "Save to test"
            } else {
                "Test connection"
            };
            let test_btn = ai_button::<S>(
                k,
                "ai-key-test-edit",
                test_label,
                false,
                false,
                test_disabled,
                move |s, tx| {
                    AI_UI.with(|u| u.borrow_mut().key_notice = None);
                    s.ai_ask(AiReq::TestProvider { provider }, tx);
                },
            );
            let cancel_btn = editing_key.then(|| {
                ai_button::<S>(k, "ai-key-cancel", "Cancel", false, false, saving_key, |s, _tx| {
                    *s.ai_key_input_edit() = TextEdit::new("").secure();
                    AI_UI.with(|u| {
                        let mut u = u.borrow_mut();
                        u.editing_key = false;
                        u.key_revealed = false;
                        u.key_notice = None;
                    });
                })
            });
            key_col = key_col.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(input_box)
                    .children(cancel_btn)
                    .child(test_btn)
                    .child(save_btn),
            );
        }

        if let Some(banner) = ai_status_banner(k, mail, provider, key_notice.clone()) {
            key_col = key_col.child(banner);
        }
        if provider == AiProviderId::Gemini {
            key_col = key_col.child(text(crate::words::GOOGLE_FREE_KEY).key("ai-google-free-key").font(ty::META).color(i.muted).wrap());
        }

        provider_rows.push(key_col);
    } else if provider == AiProviderId::Ollama {
        let saved_url = cfg.custom_base_url.clone().unwrap_or_default();
        let placeholder = if saved_url.is_empty() {
            "http://localhost:11434"
        } else {
            saved_url.as_str()
        };
        let saved_url_esc = saved_url.clone();
        let url_input = rune::text_input(&mail.ai_base_url_input, ty::UI)
            .key("ai-base-url")
            .single_line()
            .grow(1.0)
            .min_w(160.0)
            .color(i.text)
            .placeholder(placeholder, i.faint)
            .caret(i.text, k.selection())
            .label("Ollama server URL")
            .on_edit(|s: &mut S| s.ai_base_url_input_edit())
            .on_input_change(|s: &mut S, _tx: &mut Tx| {
                AI_UI.with(|u| u.borrow_mut().key_notice = None);
                s.ai_clear_status();
            })
            .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                if s.ai_base_url_input_edit().is_composing() {
                    return true;
                }
                match ev.key {
                    rune::Key::Enter => {
                        submit_ollama_url(s, tx);
                        true
                    }
                    rune::Key::Escape => {
                        *s.ai_base_url_input_edit() = TextEdit::new(&saved_url_esc);
                        AI_UI.with(|u| u.borrow_mut().key_notice = None);
                        true
                    }
                    _ => false,
                }
            });
        let url_well = theme::craft::well(
            row()
                .grow(1.0)
                .min_w(160.0)
                .h(32.0)
                .px(10.0)
                .center_y()
                .radius(theme::craft::WELL)
                .child(url_input),
            k.dark,
        );
        let mut ollama_col = col()
            .key("ai-ollama-row")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(8.0)
            .child(text("Local server URL").font(ty::CONTROL).color(i.text))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(url_well)
                    .child(ai_button::<S>(
                        k,
                        "ai-ollama-save",
                        if saving_config { "Saving…" } else { "Save" },
                        true,
                        false,
                        saving_config,
                        |s, tx| submit_ollama_url(s, tx),
                    ))
                    .child(ai_button::<S>(
                        k,
                        "ai-ollama-test",
                        if testing_here { "Testing…" } else { "Test connection" },
                        false,
                        false,
                        testing_here || saving_config,
                        |s, tx| {
                            AI_UI.with(|u| u.borrow_mut().key_notice = None);
                            s.ai_ask(AiReq::TestProvider { provider: AiProviderId::Ollama }, tx);
                        },
                    )),
            );
        if let Some(banner) = ai_status_banner(k, mail, AiProviderId::Ollama, key_notice.clone()) {
            ollama_col = ollama_col.child(banner);
        }
        provider_rows.push(ollama_col);
    } else if provider == AiProviderId::AppleIntelligence {
        provider_rows.push(apple_row::<S>(k, mail, testing_here, loading_models, key_notice.clone()));
    }

    // OpenCode's connection, where the others have their key. Also while it is connected beside
    // another provider, and when a draft that needs it led here.
    let by_opencode = provider == AiProviderId::OpenCode;
    let opencode_on = mail.opencode_on() == Some(true);
    if !cfg!(target_arch = "wasm32") && (by_opencode || opencode_on || is_marked("opencode-row")) {
        provider_rows.push(crate::parts::opencode::connection::<S>(k, mail, by_opencode));
    }
    if mail.ai.sorting_went_off {
        provider_rows.push(
            row().key("ai-sorting-off").w_full().px(16.0).py(12.0).child(text(crate::words::SORTING_WENT_OFF).role("status").font(ty::META).color(i.text).wrap().w_full()),
        );
    }
    out = out.child(group_card(k, "ai-provider-grp", Some("ai-heading"), Some("Provider"), provider_rows));

    // ── Card 2: Models & Reasoning (Curated Latest-Per-Family + Show More + Reasoning) ──────
    // Not while OpenCode does the work and this one has no key: two cards then each said which model
    // sorts the mail, and this one asked for a key nothing needed.
    let idle = opencode_on && provider.needs_key() && cfg.key_source == KeySource::None;
    // OpenCode's come with its connection. Apple Intelligence has one model and nothing to set.
    if provider != AiProviderId::AppleIntelligence && !idle && (!by_opencode || opencode_on) {
        let fetched = mail.ai.models.get(&provider);
        let fallback_models;
        let model_slice: &[AiModelInfo] = match fetched {
            Some(list) if !list.models.is_empty() => &list.models,
            _ => {
                fallback_models = provider.default_models();
                &fallback_models
            }
        };
        let triage_seed = if !cfg.triage_model.is_empty() && provider.model_matches(&cfg.triage_model) {
            cfg.triage_model.clone()
        } else {
            provider.default_triage_model().to_owned()
        };
        let chat_seed = if !cfg.chat_model.is_empty() && provider.model_matches(&cfg.chat_model) {
            cfg.chat_model.clone()
        } else {
            provider.default_chat_model().to_owned()
        };
        let (curated_models, hidden_models) =
            curated_latest_models(provider, model_slice, &[triage_seed.as_str(), chat_seed.as_str()]);
        let total_hidden = hidden_models.len();
        let (mut triage_shown, triage_opts, _) =
            model_picker_items(provider, model_slice, &cfg.triage_model, false, show_all_models);
        // (OpenCode has models that only sort.)
        let writers: Vec<AiModelInfo> = model_slice.iter().filter(|m| !m.sorts_only).cloned().collect();
        let (mut chat_shown, chat_opts, _) =
            model_picker_items(provider, &writers, &cfg.chat_model, true, show_all_models);
        for shown in [&mut triage_shown, &mut chat_shown] {
            if shown.is_empty() {
                *shown = "None yet".to_owned();
            }
        }
        let free_only = by_opencode && writers.is_empty() && cfg.chat_model.is_empty() && fetched.is_some_and(|l| !l.models.is_empty());
        let sorts_only = model_slice.iter().any(|m| m.sorts_only && m.id == triage_seed);

        let no_key_yet = format!("Add a key for {} above to use these models.", provider.label());
        let models_status_text = if loading_models {
            format!("Getting the newest models from {}…", provider.label())
        } else if let Some(list) = fetched {
            match list.source {
                AiModelsSource::Live | AiModelsSource::Cached => {
                    if total_hidden > 0 && !show_all_models {
                        format!(
                            "The {} newest models from {}. {} older {} hidden.",
                            curated_models.len(),
                            provider.label(),
                            total_hidden,
                            if total_hidden == 1 { "one is" } else { "ones are" }
                        )
                    } else if list.models.len() == 1 {
                        format!("One model from {}.", provider.label())
                    } else {
                        format!("All {} models from {}.", list.models.len(), provider.label())
                    }
                }
                AiModelsSource::Defaults => {
                    if provider.needs_key() && cfg.key_source == KeySource::None {
                        no_key_yet.clone()
                    } else if let Some(err) = list.error.as_deref().filter(|s| !s.trim().is_empty()) {
                        format!("Couldn't get the newest models from {}. {err}", provider.label())
                    } else {
                        format!("This list may be out of date. Refresh it to get the newest models from {}.", provider.label())
                    }
                }
            }
        } else if provider.needs_key() && cfg.key_source == KeySource::None {
            no_key_yet
        } else {
            format!("This list may be out of date. Refresh it to get the newest models from {}.", provider.label())
        };

        let mut model_rows = Vec::new();

        // Compact live-models status, Show more / Show latest toggle & Refresh row
        let mut status_actions = row().gap(6.0).center_y().flex_wrap();
        if total_hidden > 0 {
            let toggle_label = if show_all_models {
                "Show newest only".to_owned()
            } else {
                "Show older models".to_owned()
            };
            status_actions = status_actions.child(ai_button::<S>(
                k,
                "ai-models-toggle-all",
                &toggle_label,
                false,
                false,
                false,
                |_s, _tx| {
                    AI_UI.with(|u| {
                        let mut u = u.borrow_mut();
                        u.show_all_models = !u.show_all_models;
                    });
                },
            ));
        }
        // Without a key there is nothing to refresh from.
        if !(provider.needs_key() && cfg.key_source == KeySource::None) {
            status_actions = status_actions.child(ai_button::<S>(
                k,
                "ai-models-refresh",
                if loading_models { "Refreshing…" } else { "Refresh" },
                false,
                false,
                loading_models,
                move |s, tx| {
                    AI_UI.with(|u| u.borrow_mut().model_notice = None);
                    s.ai_ask(AiReq::FetchModels { provider, force_refresh: true }, tx);
                },
            ));
        }
        model_rows.push(
            row()
                .key("ai-models-status")
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(12.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    text(models_status_text)
                        .role("status")
                        .font(ty::META)
                        .color(i.muted)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(160.0),
                )
                .child(status_actions),
        );

        let triage_seed_pick = triage_seed.clone();
        model_rows.push(card_row(
            k,
            "ai-triage-model",
            "Model for sorting",
            Some(if sorts_only { crate::words::OPENCODE_SORTS_ONLY } else { "Sorts new mail and writes the one-line summaries." }),
            ai_popup_entries_button::<S>(
                k,
                "ai-triage-model-menu",
                "Model for sorting",
                triage_shown,
                triage_opts,
                move |s, model, tx| {
                    if model == TOGGLE_ALL_MODELS_SENTINEL {
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.show_all_models = !u.show_all_models;
                        });
                    } else if model == CUSTOM_MODEL_SENTINEL {
                        *s.ai_custom_triage_model_edit() = TextEdit::new(&triage_seed_pick);
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.editing_custom_triage = true;
                            u.model_notice = None;
                        });
                        tx.focus("ai-custom-triage-model", true);
                    } else {
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.editing_custom_triage = false;
                            u.model_notice = None;
                        });
                        s.ai_ask(
                            AiReq::ConfigSet(AiConfigPatch {
                                triage_model: Some(model),
                                ..AiConfigPatch::default()
                            }),
                            tx,
                        );
                    }
                },
            ),
            true,
        ));

        if editing_custom_triage {
            let input = rune::text_input(&mail.ai_custom_triage_model, ty::UI)
                .key("ai-custom-triage-model")
                .single_line()
                .grow(1.0)
                .min_w(160.0)
                .color(i.text)
                .placeholder(provider.default_triage_model(), i.faint)
                .caret(i.text, k.selection())
                .label("Another model for sorting")
                .on_edit(|s: &mut S| s.ai_custom_triage_model_edit())
                .on_input_change(|_s: &mut S, _tx: &mut Tx| {
                    AI_UI.with(|u| u.borrow_mut().model_notice = None);
                })
                .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if s.ai_custom_triage_model_edit().is_composing() {
                        return true;
                    }
                    match ev.key {
                        rune::Key::Enter => {
                            submit_custom_model(s, provider, false, tx);
                            true
                        }
                        rune::Key::Escape => {
                            AI_UI.with(|u| {
                                let mut u = u.borrow_mut();
                                u.editing_custom_triage = false;
                                u.model_notice = None;
                            });
                            true
                        }
                        _ => false,
                    }
                });
            let well = theme::craft::well(
                row().grow(1.0).min_w(160.0).h(32.0).px(10.0).center_y().radius(theme::craft::WELL).child(input),
                k.dark,
            );
            model_rows.push(
                row()
                    .key("ai-custom-triage-row")
                    .w_full()
                    .px(16.0)
                    .py(10.0)
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(well)
                    .child(ai_button::<S>(k, "ai-custom-triage-cancel", "Cancel", false, false, false, |_s, _tx| {
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.editing_custom_triage = false;
                            u.model_notice = None;
                        });
                    }))
                    .child(ai_button::<S>(
                        k,
                        "ai-custom-triage-save",
                        "Save",
                        true,
                        false,
                        saving_config,
                        move |s, tx| submit_custom_model(s, provider, false, tx),
                    )),
            );
        }

        // (How long to think is set in OpenCode for its models.)
        model_rows.extend((!by_opencode).then(|| ai_reasoning_row::<S>(
            k,
            "ai-triage-reasoning",
            "Thinking when sorting",
            cfg.triage_reasoning,
            AiTaskTier::Triage,
            &triage_seed,
            content_w,
            |s, level, tx| {
                s.ai_ask(
                    AiReq::ConfigSet(AiConfigPatch {
                        triage_reasoning: Some(level),
                        ..AiConfigPatch::default()
                    }),
                    tx,
                );
            },
        )));

        let chat_seed_pick = chat_seed.clone();
        model_rows.push(card_row(
            k,
            "ai-chat-model",
            "Model for questions and drafts",
            Some(if free_only { crate::words::OPENCODE_FREE_ONLY } else if by_opencode && cfg.chat_model.is_empty() && !writers.is_empty() { crate::words::OPENCODE_PICK_WRITER } else { "Answers what you ask, sums up long conversations and drafts replies." }),
            ai_popup_entries_button::<S>(
                k,
                "ai-chat-model-menu",
                "Model for questions and drafts",
                chat_shown,
                chat_opts,
                move |s, model, tx| {
                    if model == TOGGLE_ALL_MODELS_SENTINEL {
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.show_all_models = !u.show_all_models;
                        });
                    } else if model == CUSTOM_MODEL_SENTINEL {
                        *s.ai_custom_chat_model_edit() = TextEdit::new(&chat_seed_pick);
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.editing_custom_chat = true;
                            u.model_notice = None;
                        });
                        tx.focus("ai-custom-chat-model", true);
                    } else {
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.editing_custom_chat = false;
                            u.model_notice = None;
                        });
                        s.ai_ask(
                            AiReq::ConfigSet(AiConfigPatch {
                                chat_model: Some(model),
                                ..AiConfigPatch::default()
                            }),
                            tx,
                        );
                    }
                },
            ),
            true,
        ));

        if editing_custom_chat {
            let input = rune::text_input(&mail.ai_custom_chat_model, ty::UI)
                .key("ai-custom-chat-model")
                .single_line()
                .grow(1.0)
                .min_w(160.0)
                .color(i.text)
                .placeholder(provider.default_chat_model(), i.faint)
                .caret(i.text, k.selection())
                .label("Custom capable chat model ID")
                .on_edit(|s: &mut S| s.ai_custom_chat_model_edit())
                .on_input_change(|_s: &mut S, _tx: &mut Tx| {
                    AI_UI.with(|u| u.borrow_mut().model_notice = None);
                })
                .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if s.ai_custom_chat_model_edit().is_composing() {
                        return true;
                    }
                    match ev.key {
                        rune::Key::Enter => {
                            submit_custom_model(s, provider, true, tx);
                            true
                        }
                        rune::Key::Escape => {
                            AI_UI.with(|u| {
                                let mut u = u.borrow_mut();
                                u.editing_custom_chat = false;
                                u.model_notice = None;
                            });
                            true
                        }
                        _ => false,
                    }
                });
            let well = theme::craft::well(
                row().grow(1.0).min_w(160.0).h(32.0).px(10.0).center_y().radius(theme::craft::WELL).child(input),
                k.dark,
            );
            model_rows.push(
                row()
                    .key("ai-custom-chat-row")
                    .w_full()
                    .px(16.0)
                    .py(10.0)
                    .gap(8.0)
                    .center_y()
                    .flex_wrap()
                    .child(well)
                    .child(ai_button::<S>(k, "ai-custom-chat-cancel", "Cancel", false, false, false, |_s, _tx| {
                        AI_UI.with(|u| {
                            let mut u = u.borrow_mut();
                            u.editing_custom_chat = false;
                            u.model_notice = None;
                        });
                    }))
                    .child(ai_button::<S>(
                        k,
                        "ai-custom-chat-save",
                        "Save",
                        true,
                        false,
                        saving_config,
                        move |s, tx| submit_custom_model(s, provider, true, tx),
                    )),
            );
        }

        model_rows.extend((!by_opencode).then(|| ai_reasoning_row::<S>(
            k,
            "ai-chat-reasoning",
            "Thinking when answering",
            cfg.chat_reasoning,
            AiTaskTier::Chat,
            &chat_seed,
            content_w,
            |s, level, tx| {
                s.ai_ask(
                    AiReq::ConfigSet(AiConfigPatch {
                        chat_reasoning: Some(level),
                        ..AiConfigPatch::default()
                    }),
                    tx,
                );
            },
        )));

        if let Some((msg, is_err)) = model_notice {
            model_rows.push(
                row()
                    .key("ai-model-notice")
                    .w_full()
                    .px(16.0)
                    .py(8.0)
                    .child(
                        text(msg)
                            .font(ty::META)
                            .color(if is_err { k.c.danger.fg } else { i.muted })
                            .role(if is_err { "alert" } else { "status" })
                            .wrap(),
                    ),
            );
        }

        out = out.child(group_card(k, "ai-models-grp", Some("ai-models"), Some("Models"), model_rows));
    }

    // ── Card 3: Triage & Reading Toggles ─────────────────────────────────────────────────────
    let read_mode_labels: Vec<&str> = ThreadReadMode::ALL.iter().map(|m| m.name()).collect();
    let read_mode_sel = ThreadReadMode::ALL.iter().position(|&m| m == prefs.thread_read_mode);
    let read_mode_seg = theme::Segmented::new(&read_mode_labels, read_mode_sel)
        .label("Default email view")
        .width(Some(seg_w_for(&read_mode_labels, content_w)))
        .on_pick(|s: &mut S, idx: usize, tx: &mut Tx| {
            if let Some(&mode) = ThreadReadMode::ALL.get(idx) {
                s.send(Event::SetThreadReadMode(mode), tx);
            }
        })
        .build(k);

    let auto_triage_desc = if cfg.auto_triage {
        "On: new mail, and mail not sorted yet, goes to your AI provider in the background."
    } else {
        concat!("Off: emails are sorted on ", mac!(), ". They only go to your AI provider when you ask, such as with Sort again, Ask or a draft.")
    };

    let triage_rows = vec![
        card_row(
            k,
            "ai-auto-triage",
            "Sort new mail with AI",
            Some(auto_triage_desc),
            toggle_switch::<S>(k, "ai-auto-triage", "Sort new mail with AI", cfg.auto_triage, |s, v, tx| {
                s.ai_ask(
                    AiReq::ConfigSet(AiConfigPatch {
                        auto_triage: Some(v),
                        ..AiConfigPatch::default()
                    }),
                    tx,
                );
            }),
            false,
        ),
        card_row(
            k,
            "ai-row-summaries",
            "Row summaries",
            Some("Shows one line from the AI in place of the subject."),
            toggle_switch::<S>(k, "ai-row-summaries", "Row summaries", prefs.ai_row_summaries, |s, v, tx| {
                s.send(Event::SetAiRowSummaries(v), tx);
            }),
            false,
        ),
        card_row(
            k,
            "ai-row-actions",
            "Row action buttons",
            Some("Puts what a mail asks for on its row, such as Reply or Pay."),
            toggle_switch::<S>(k, "ai-row-actions", "Row action buttons", prefs.ai_row_actions, |s, v, tx| {
                s.send(Event::SetAiRowActions(v), tx);
            }),
            false,
        ),
        card_row(
            k,
            "ai-home-sorting",
            "Inbox tabs",
            Some("Sorts the inbox into Needs you, Updates, New people, Waiting on and Sign-ins."),
            toggle_switch::<S>(k, "ai-home-sorting", "Inbox tabs", prefs.ai_home_sorting, |s, v, tx| {
                s.send(Event::SetAiHomeSorting(v), tx);
            }),
            false,
        ),
        card_row(
            k,
            "ai-read-mode",
            "Default email view",
            Some("Smart opens dense or structured emails in Summary and short notes in Full."),
            read_mode_seg,
            seg_stack(&read_mode_labels, content_w),
        ),
    ];
    out = out.child(group_card(k, "ai-triage-grp", None, Some("Sorting and reading"), triage_rows));

    // ── Card 4: Inbox Triage Coverage & Actions ──────────────────────────────────────────────
    let status = mail.ai.status.as_ref();
    let progress = mail.ai.progress.as_ref();
    let total_count = progress
        .map(|p| p.total_count)
        .filter(|&n| n > 0)
        .or_else(|| status.map(|s| s.total_count))
        .unwrap_or(0);
    let triaged_count = progress
        .filter(|p| p.total_count > 0 || p.triaged_count > 0)
        .map(|p| p.triaged_count)
        .or_else(|| status.map(|s| s.triaged_count))
        .unwrap_or(0);
    let untriaged_count = progress
        .filter(|p| p.total_count > 0 || p.untriaged_count > 0 || p.triaged_count > 0)
        .map(|p| p.untriaged_count)
        .or_else(|| status.map(|s| s.untriaged_count))
        .unwrap_or(0);
    let failed_count = progress
        .filter(|p| p.total_count > 0 || p.failed_count > 0)
        .map(|p| p.failed_count)
        .or_else(|| status.map(|s| s.failed_count))
        .unwrap_or(0);
    let pending_count = progress
        .map(|p| p.pending)
        .or_else(|| status.map(|s| s.pending_count))
        .unwrap_or(0);
    let in_flight_done = progress
        .map(|p| p.in_flight_done)
        .or_else(|| status.map(|s| s.in_flight_done))
        .unwrap_or(0);
    let in_flight_total = progress
        .map(|p| p.in_flight_total)
        .or_else(|| status.map(|s| s.in_flight_total))
        .unwrap_or(0);
    let active_mode = mail
        .ai
        .retriage_in_flight
        .or_else(|| progress.and_then(|p| p.in_flight_mode))
        .or_else(|| status.and_then(|s| s.in_flight_mode));
    let triage_running = mail.ai.is_triage_running();
    let paused = progress.is_some_and(|p| p.paused) || status.is_some_and(|s| s.paused);
    let pause_reason = progress
        .and_then(|p| p.reason.as_deref())
        .or_else(|| status.and_then(|s| s.reason.as_deref()));
    let last_summary = mail
        .ai
        .last_retriage_notice
        .as_deref()
        .or_else(|| progress.and_then(|p| p.last_run_summary.as_deref()))
        .or_else(|| status.and_then(|s| s.last_run_summary.as_deref()))
        .filter(|s| !s.trim().is_empty());

    let coverage_headline = if triage_running {
        match active_mode {
            Some(TriageRunMode::RetriageAll) if in_flight_total > 0 => {
                format!("Sorting everything again… {} / {}", format_tokens(in_flight_done), format_tokens(in_flight_total))
            }
            Some(TriageRunMode::RetriageAll) => "Sorting everything again…".to_owned(),
            _ if in_flight_total > 0 => {
                format!("Catching up… {} / {}", format_tokens(in_flight_done), format_tokens(in_flight_total))
            }
            _ if pending_count > 0 => format!("Catching up… {} left", format_tokens(pending_count)),
            _ => "Catching up…".to_owned(),
        }
    } else if total_count > 0 {
        if untriaged_count == 0 && failed_count == 0 {
            format!("{} of {} sorted", format_tokens(triaged_count), format_tokens(total_count))
        } else if failed_count > 0 {
            format!(
                "{} sorted · {} not yet · {} failed",
                format_tokens(triaged_count),
                format_tokens(untriaged_count),
                format_tokens(failed_count)
            )
        } else {
            format!("{} sorted · {} not yet", format_tokens(triaged_count), format_tokens(untriaged_count))
        }
    } else if triaged_count > 0 {
        format!("{} sorted", format_tokens(triaged_count))
    } else {
        "Nothing counted yet".to_owned()
    };

    let coverage_subline: Option<(String, bool)> = if paused {
        let why = match pause_reason {
            Some("budget") => "Paused — daily token cap reached",
            Some("auth") => "Paused — check API key",
            Some("offline") => "Paused — offline",
            Some("busy") => "macOS is holding Apple Intelligence back for now. It goes on by itself",
            Some("notReady") => "Apple Intelligence isn't ready, so mail is sorted without it",
            Some("timeout") => "Paused — the AI took too long to answer",
            Some("off") => "The AI doesn't sort by itself",
            _ => "Paused",
        };
        Some((why.to_owned(), !matches!(pause_reason, Some("off"))))
    } else if !triage_running {
        last_summary.map(|s| (s.to_owned(), false))
    } else {
        None
    };

    let cov_frac = if triage_running && in_flight_total > 0 {
        (in_flight_done as f32 / in_flight_total as f32).clamp(0.0, 1.0)
    } else if total_count > 0 {
        (triaged_count as f32 / total_count as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let bar_w = (content_w - 34.0).max(120.0);

    let mut headline_el = text(coverage_headline)
        .key("ai-triage-headline")
        .role("status")
        .font(ty::META)
        .color(if triage_running { i.accent } else { i.text });
    if triage_running {
        headline_el = headline_el.label(if matches!(active_mode, Some(TriageRunMode::RetriageAll)) {
            "Sorting everything again…"
        } else {
            "Catching up…"
        });
    }

    let mut coverage_row = col()
        .key("ai-triage-coverage")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(text("Sorted so far").font(ty::CONTROL).color(i.text))
                .child(headline_el),
        )
        .child(
            el()
                .key("ai-coverage-track")
                .w(bar_w)
                .h(5.0)
                .radius(2.5)
                .fill(i.well)
                .child(
                    el()
                        .key("ai-coverage-fill")
                        .w((bar_w * cov_frac).round().max(if cov_frac > 0.0 { 4.0 } else { 0.0 }))
                        .h(5.0)
                        .radius(2.5)
                        .fill(if paused && pause_reason != Some("off") { i.muted } else { i.accent }),
                )
                .a11y_hidden(),
        );
    if let Some((line, warn)) = coverage_subline {
        coverage_row = coverage_row.child(
            text(line)
                .key("ai-triage-subline")
                .role(if warn { "alert" } else { "status" })
                .font(ty::META)
                .color(if warn { k.c.danger.fg } else { i.muted })
                .wrap(),
        );
    }

    let scope = cfg.catchup_scope;
    let scope_counts = status.map(|st| st.scope_counts).unwrap_or_default();
    let scope_total = scope_counts.total_for(scope);
    let scope_untriaged = scope_counts.untriaged_for(scope);
    let effective_total = if scope_total > 0 { scope_total } else { total_count };
    let effective_untriaged = if scope_total > 0 { scope_untriaged } else { untriaged_count };

    let mut scope_pills = row()
        .key("ai-catchup-scope-choices")
        .role("radiogroup")
        .label("Catch-up scope")
        .w_full()
        .gap(6.0)
        .flex_wrap();
    for (idx, opt) in TriageCatchupScope::ALL.into_iter().enumerate() {
        let on = opt == scope;
        let opt_label = opt.label();
        let chip = row()
            .key(format!("ai-scope-{}", idx))
            .role("radio")
            .label(opt_label.to_owned())
            .checked(on)
            .position_in_set(idx + 1, TriageCatchupScope::ALL.len())
            .h(28.0)
            .px(10.0)
            .center()
            .radius(7.0)
            .focusable(true)
            .focus_selected(on)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(
                text(opt_label)
                    .font(if on { ty::UI_MEDIUM } else { ty::UI })
                    .color(if on { i.text } else { i.muted })
                    .a11y_hidden(),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                s.ai_ask(
                    AiReq::ConfigSet(AiConfigPatch {
                        catchup_scope: Some(opt),
                        ..AiConfigPatch::default()
                    }),
                    tx,
                );
            });
        let chip = if on {
            k.interactive_with(chip.fill(i.chosen).border(1.0, i.chosen_edge), rune::Color::TRANSPARENT, i.pressed)
        } else {
            k.interactive(chip.fill(i.page).border(1.0, i.rule).hover(i.hover))
        };
        scope_pills = scope_pills.child(chip);
    }
    let scope_preview = format!(
        "{}: {} conversations, {} not sorted yet",
        scope.label(),
        format_tokens(effective_total),
        format_tokens(effective_untriaged),
    );
    let scope_row = col()
        .key("ai-catchup-scope")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(text("Catch-up scope").font(ty::CONTROL).color(i.text))
                .child(
                    text("Choose how much of your inbox Aplos covers when catching up or sorting again.")
                        .font(ty::META)
                        .color(i.muted)
                        .wrap(),
                ),
        )
        .child(scope_pills)
        .child(
            text(scope_preview)
                .key("ai-scope-preview")
                .font(ty::META)
                .color(i.muted)
                .wrap(),
        );

    let catchup_needed = effective_untriaged.saturating_add(failed_count);
    let catchup_caught_up = effective_total > 0 && catchup_needed == 0;
    let catchup_label = if triage_running && active_mode != Some(TriageRunMode::RetriageAll) {
        "Catching up…".to_owned()
    } else if catchup_caught_up {
        "All caught up".to_owned()
    } else if catchup_needed > 0 {
        format!("Sort the rest ({})", format_tokens(catchup_needed))
    } else {
        "Sort the rest".to_owned()
    };
    let catchup_row = card_row(
        k,
        "ai-catchup",
        "Sort the rest",
        Some("Sorts only what isn't sorted yet, in the place chosen above."),
        ai_button::<S>(
            k,
            "ai-catchup-btn",
            &catchup_label,
            true,
            false,
            triage_running || catchup_caught_up,
            |s, tx| {
                s.send(Event::RunTriageInbox(TriageRunMode::CatchUp), tx);
            },
        ),
        true,
    );

    let retriage_label = if triage_running && active_mode == Some(TriageRunMode::RetriageAll) {
        "Sorting again…".to_owned()
    } else if effective_total > 0 {
        format!("Sort all again ({})", format_tokens(effective_total))
    } else {
        "Sort all again".to_owned()
    };
    let retriage_desc = if effective_total > 0 {
        format!(
            "Sorts all {} conversations in the place chosen above again. What you moved yourself stays.",
            format_tokens(effective_total)
        )
    } else {
        "Sorts everything in the place chosen above again. What you moved yourself stays.".to_owned()
    };
    let retriage_row = card_row(
        k,
        "ai-retriage",
        "Sort all again",
        Some(&retriage_desc),
        ai_button::<S>(
            k,
            "ai-retriage-btn",
            &retriage_label,
            false,
            false,
            triage_running,
            |s, tx| {
                s.send(Event::RunTriageInbox(TriageRunMode::RetriageAll), tx);
            },
        ),
        true,
    );

    // ── Daily Token Budget Row ───────────────────────────────────────────────────────────────
    let used = mail.ai.status.as_ref().map_or(cfg.daily_tokens_used, |st| st.daily_tokens_used);
    let cap = mail.ai.status.as_ref().map_or(cfg.daily_token_cap, |st| st.daily_token_cap).max(1);
    let frac = (used as f32 / cap as f32).clamp(0.0, 1.0);
    let cap_choices: [u64; 4] = [50_000, 150_000, 300_000, 500_000];
    let cap_items: Vec<(String, String, bool)> = cap_choices
        .iter()
        .map(|&v| (v.to_string(), format!("{} tokens", format_tokens(v)), v == cap))
        .collect();
    let cap_menu = ai_popup_button::<S>(
        k,
        "ai-token-cap-menu",
        "Daily token limit",
        format!("{} tokens", format_tokens(cap)),
        cap_items,
        |s, picked, tx| {
            if let Ok(v) = picked.parse::<u64>() {
                s.ai_ask(
                    AiReq::ConfigSet(AiConfigPatch {
                        daily_token_cap: Some(v),
                        ..AiConfigPatch::default()
                    }),
                    tx,
                );
            }
        },
    );
    let usage_meter = col()
        .key("ai-usage-meter")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(160.0)
                        .gap(2.0)
                        .child(text("Daily token budget").font(ty::CONTROL).color(i.text))
                        .child(
                            text(format!("{} / {} tokens used today", format_tokens(used), format_tokens(cap)))
                                .font(ty::META)
                                .color(i.muted),
                        ),
                )
                .child(cap_menu),
        )
        .child(
            el()
                .key("ai-usage-track")
                .w(bar_w)
                .h(5.0)
                .radius(2.5)
                .fill(i.well)
                .child(
                    el()
                        .key("ai-usage-fill")
                        .w((bar_w * frac).round().max(if used > 0 { 4.0 } else { 0.0 }))
                        .h(5.0)
                        .radius(2.5)
                        .fill(if frac >= 0.95 { k.c.danger.fg } else { i.accent }),
                )
                .a11y_hidden(),
        );

    out = out.child(group_card(
        k,
        "ai-usage-grp",
        None,
        Some("How far it is, and what it used"),
        // Apple Intelligence is free and has no limit.
        [coverage_row, scope_row, catchup_row, retriage_row].into_iter().chain((provider != AiProviderId::AppleIntelligence).then_some(usage_meter)).collect(),
    ));

    // ── Card 5: Per-Account AI Toggle ────────────────────────────────────────────────────────
    if !mail.directory().accounts.is_empty() {
        let mut acct_rows = Vec::with_capacity(mail.directory().accounts.len());
        let sorts = |on: bool| match (on, cfg.auto_triage) {
            (false, _) => "The AI leaves it alone",
            (true, true) => "The AI sorts it",
            (true, false) => "The AI sorts it when you ask",
        };
        for acct in &mail.directory().accounts {
            let acct_id = acct.info.id.clone();
            let enabled = !cfg.disabled_accounts.contains(&acct_id);
            let title = if acct.info.name.trim().is_empty() {
                acct.info.address.clone().unwrap_or_else(|| acct_id.clone())
            } else {
                acct.info.name.clone()
            };
            let desc = match acct.info.address.as_deref() {
                Some(addr) if !addr.eq_ignore_ascii_case(&title) => {
                    format!("{addr} · {}", sorts(enabled))
                }
                _ => {
                    sorts(enabled).to_owned()
                }
            };
            let acct_for_toggle = acct_id.clone();
            let toggle_control = row()
                .gap(8.0)
                .center_y()
                .child(
                    text(if enabled { "On" } else { "Off" })
                        .font(ty::META)
                        .color(if enabled { i.text } else { i.faint })
                        .a11y_hidden(),
                )
                .child(toggle_switch::<S>(
                    k,
                    &format!("ai-account-{}", acct_id),
                    &format!("Sort {title} with AI"),
                    enabled,
                    move |s, next_enabled, tx| {
                        s.ai_ask(
                            AiReq::ConfigSet(AiConfigPatch {
                                set_account_enabled: Some((acct_for_toggle.clone(), next_enabled)),
                                ..AiConfigPatch::default()
                            }),
                            tx,
                        );
                        s.ai_ask(AiReq::Status, tx);
                    },
                ));
            acct_rows.push(card_row(
                k,
                &format!("ai-account-row-{}", acct_id),
                &title,
                Some(&desc),
                toggle_control,
                false,
            ));
        }
        out = out.child(group_card(
            k,
            "ai-accounts-grp",
            Some("ai-accounts"),
            Some("Accounts"),
            acct_rows,
        ));
    }

    // ── Card 6: Personal Context ("About me & sorting rules") ───────────────────────────────
    {
        let saved_ctx = cfg.personal_context.clone();
        let current_ctx = mail.ai_personal_context.text.as_str();
        let char_count = current_ctx.chars().count();
        let unchanged = current_ctx.trim() == saved_ctx.trim();
        let saved_ctx_esc = saved_ctx.clone();
        let ctx_input = rune::text_input(&mail.ai_personal_context, ty::UI)
            .key("ai-personal-context")
            .w_full()
            .min_h(84.0)
            .color(i.text)
            .placeholder(
                "e.g., I'm a founder at Acme. Emails from investors and @acme.com are always high priority. Mark mail from recruiters done.",
                i.faint,
            )
            .caret(i.text, k.selection())
            .label("About me and sorting rules")
            .on_edit(|s: &mut S| s.ai_personal_context_edit())
            .on_submit(|s: &mut S, _tx: &mut Tx| {
                s.ai_personal_context_edit().insert("\n");
            })
            .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                if s.ai_personal_context_edit().is_composing() {
                    return true;
                }
                if ev.key == rune::Key::Enter && ev.mods.cmd {
                    let text = s.ai_personal_context_edit().text.trim().to_owned();
                    s.ai_ask(
                        AiReq::ConfigSet(AiConfigPatch {
                            personal_context: Some(text),
                            ..AiConfigPatch::default()
                        }),
                        tx,
                    );
                    return true;
                }
                if ev.key == rune::Key::Escape {
                    *s.ai_personal_context_edit() = TextEdit::new(&saved_ctx_esc);
                    return true;
                }
                false
            });
        let ctx_well = theme::craft::well(
            col()
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(theme::craft::WELL)
                .child(ctx_input),
            k.dark,
        );
        let over_cap = char_count > 4_000;
        let count_line = format!("{} / 4,000 chars", format_tokens(char_count as u64));
        let context_row = col()
            .key("ai-personal-context-row")
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(10.0)
            .child(
                col()
                    .w_full()
                    .gap(2.0)
                    .child(text("About me & sorting rules").font(ty::CONTROL).color(i.text))
                    .child(
                        text("Tell Aplos who you are, which senders matter most, and how you want mail prioritized or filed.")
                            .font(ty::META)
                            .color(i.muted)
                            .wrap(),
                    ),
            )
            .child(ctx_well)
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        text(count_line)
                            .key("ai-personal-context-count")
                            .font(ty::META)
                            .color(if over_cap { k.c.danger.fg } else { i.faint }),
                    )
                    .child(ai_button::<S>(
                        k,
                        "ai-personal-context-save",
                        if saving_config { "Saving…" } else { "Save context" },
                        true,
                        false,
                        saving_config || unchanged,
                        |s, tx| {
                            let text = s.ai_personal_context_edit().text.trim().to_owned();
                            s.ai_ask(
                                AiReq::ConfigSet(AiConfigPatch {
                                    personal_context: Some(text),
                                    ..AiConfigPatch::default()
                                }),
                                tx,
                            );
                        },
                    )),
            );
        out = out.child(group_card(
            k,
            "ai-context-grp",
            Some("ai-personal-context-heading"),
            Some("About me & sorting rules"),
            vec![context_row],
        ));
    }

    // ── Card 7: Learned Rules ────────────────────────────────────────────────────────────────
    {
        let mut rule_rows = Vec::new();
        if mail.ai.rules.is_empty() {
            let empty_msg = if mail.ai.rules_loading {
                "Loading sender rules…"
            } else {
                "No rules yet. Move an email, then press “Always put …’s mail in …” in the notice."
            };
            rule_rows.push(
                row()
                    .key("ai-rules-empty")
                    .w_full()
                    .px(16.0)
                    .py(14.0)
                    .child(text(empty_msg).font(ty::META).color(i.muted).wrap().w_full()),
            );
        } else {
            for (idx, rule) in mail.ai.rules.iter().enumerate() {
                let dest = match (rule.bucket, rule.section) {
                    (SidebarBucket::Home, Some(sec)) => format!("Home · {}", sec.label()),
                    (SidebarBucket::Home, None) => "Home".to_owned(),
                    (bucket, _) => bucket.label().to_owned(),
                };
                let is_user = rule.source.eq_ignore_ascii_case("user");
                let badge_text = if is_user { "You" } else { "Learned" };
                let badge = row()
                    .key(format!("ai-rule-badge-{idx}"))
                    .h(20.0)
                    .px(7.0)
                    .center()
                    .radius(5.0)
                    .fill(if is_user { i.chosen } else { i.chip })
                    .border(1.0, if is_user { i.chosen_edge } else { i.rule })
                    .child(
                        text(badge_text)
                            .font(ty::META)
                            .color(if is_user { i.text } else { i.muted })
                            .a11y_hidden(),
                    );
                let acct = rule.account.clone();
                let sender = rule.sender.clone();
                let shape = rule.shape.clone();
                let sub = if !rule.shape.is_empty() && rule.shape != "*" && !rule.shape.eq_ignore_ascii_case("any") {
                    format!("{dest} · {}", rule.shape)
                } else {
                    dest
                };
                let del_btn = ai_button::<S>(
                    k,
                    &format!("ai-rule-del-{idx}"),
                    "Remove",
                    false,
                    true,
                    false,
                    move |s, tx| {
                        s.ai_ask(
                            AiReq::DeleteRule {
                                account: acct.clone(),
                                sender: sender.clone(),
                                shape: shape.clone(),
                            },
                            tx,
                        );
                    },
                )
                .label(format!("Remove rule for {}", rule.sender));
                rule_rows.push(
                    row()
                        .key(format!("ai-rule-{idx}"))
                        .w_full()
                        .min_h(48.0)
                        .px(16.0)
                        .py(10.0)
                        .gap(12.0)
                        .center_y()
                        .justify_between()
                        .flex_wrap()
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(140.0)
                                .gap(2.0)
                                .child(
                                    text(rule.sender.clone())
                                        .font(ty::CONTROL)
                                        .color(i.text)
                                        .truncate()
                                        .w_full()
                                        .min_w(0.0),
                                )
                                .child(
                                    text(sub)
                                        .font(ty::META)
                                        .color(i.muted)
                                        .truncate()
                                        .w_full()
                                        .min_w(0.0),
                                ),
                        )
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(badge)
                                .child(del_btn),
                        ),
                );
            }
        }
        out = out.child(group_card(
            k,
            "ai-rules-grp",
            Some("ai-learned-rules"),
            Some("Learned rules"),
            rule_rows,
        ));
    }

    out
}

/// A sender whose mail the person keeps unfolded, with Fold again.
fn unfolded_row<S: Host>(k: &Kit, id: &str, name: &str) -> El {
    let i = theme::ink(k.dark);
    let again = id.to_owned();
    let button = k.interactive(
        row()
            .key(format!("unfolded-{id}-again"))
            .role("button")
            .label(format!("Fold {name} again"))
            .h(28.0)
            .px(10.0)
            .center()
            .radius(7.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text("Fold again").font(ty::UI).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::FoldAgain(again.clone()), tx)),
    );
    card_row(k, &format!("unfolded-{id}"), name, None, button, false)
}

fn inbox_section<S: Host>(k: &Kit, mail: &Mail, content_w: f32) -> El {
    let settings = mail.settings();
    let mut fold_rows = vec![card_row(
        k,
        "fold-senders",
        "One row per sender",
        Some("In Updates, Newsletters and Other. Starred mail, sign-in codes and mail from people keep their own rows."),
        toggle_switch::<S>(k, "fold-senders", "One row per sender", settings.fold_senders, |s, v, tx| s.send(Event::FoldSenders(v), tx)),
        false,
    )];
    if settings.fold_senders {
        fold_rows.extend(settings.never_fold.iter().map(|(id, who)| unfolded_row::<S>(k, id, &who.name)));
    }
    let org_rows = vec![
        card_row(
            k,
            "bundles",
            "Bundles",
            Some("Shows the inbox as one list, with newsletters, receipts and updates in bundles. Its tabs go away."),
            toggle_switch::<S>(k, "bundles", "Bundles", mail.bundles(), |s, v, tx| s.send(Event::SetBundles(v), tx)),
            false,
        ),
        card_row(
            k,
            "morning-brief",
            crate::words::MORNING_BRIEF,
            Some("In the morning, until noon, a short summary of unread mail stands at the top of your inbox."),
            toggle_switch::<S>(k, "morning-brief", crate::words::MORNING_BRIEF, settings.morning_brief, |s, v, tx| {
                s.send(Event::SetMorningBrief(v), tx)
            }),
            false,
        ),
    ];

    let codes_rows = vec![
        card_row(
            k,
            "codes-done",
            "Done after copying a code",
            Some("Marks a sign-in email done once you've copied its code."),
            toggle_switch::<S>(k, "codes-done", "Done after copying a code", crate::mail::smart::done_after_copy(), |s, v, tx| {
                s.send(Event::Glance(crate::mail::smart::Act::DoneAfterCopy(v)), tx)
            }),
            false,
        ),
        card_row(
            k,
            "auto-archive-signin",
            "Expired sign-in codes & links",
            Some("Marks sign-in codes and links done once they've expired."),
            segments_w::<S, bool>(
                k,
                "Expired sign-in codes & links",
                &[true, false],
                settings.auto_archive_signin_codes,
                |b| if b { "Mark done" } else { "Keep" },
                Event::SetAutoArchiveSignin,
                content_w,
            ),
            stack_for(&[true, false], |b| if b { "Mark done" } else { "Keep" }, content_w),
        ),
    ];

    col()
        .key("settings-inbox")
        .w_full()
        .gap(20.0)
        .child(group_card(k, "inbox-org", Some("inbox-heading"), Some("Organization"), org_rows))
        .child(group_card(k, "inbox-fold", None, Some("Low-priority mail"), fold_rows))
        .child(group_card(k, "inbox-codes", None, Some("Sign-in codes & links"), codes_rows))
}

fn snippets_section<S: Host>(k: &Kit, mail: &Mail, composer: &crate::compose::Composer) -> El {
    let i = theme::ink(k.dark);
    col()
        .key("settings-snippets")
        .w_full()
        .gap(12.0)
        .child(
            text("Type ; followed by a snippet name while composing to insert saved text.")
                .font(ty::UI)
                .color(i.muted)
                .wrap()
                .w_full(),
        )
        .child(card_box(k, "snippets-group", None, crate::parts::snippets::section::<S>(k, mail, composer)))
}

fn rules_section<S: Host>(k: &Kit, mail: &Mail) -> El {
    col()
        .key("settings-rules")
        .w_full()
        .gap(20.0)
        .child(card_box(k, "rules-group", None, crate::parts::rules::section::<S>(k, mail)))
}

fn keyboard_section<S: Host>(k: &Kit, content_w: f32) -> El {
    let i = theme::ink(k.dark);
    let cfg = crate::keybindings::current();
    let preset = segments_w::<S, inbox_core::KeymapPreset>(
        k,
        "Shortcut preset",
        &inbox_core::KeymapPreset::ALL,
        cfg.preset,
        inbox_core::KeymapPreset::name,
        Event::SetKeymapPreset,
        content_w,
    );
    let preset_card = group_card(
        k,
        "keyboard-preset",
        Some("keyboard-heading"),
        Some("Preset"),
        vec![card_row(
            k,
            "keymap-preset",
            "Shortcut preset",
            Some("The keys to start from. Press a key below to try the next one that's free."),
            preset,
            stack_for(&inbox_core::KeymapPreset::ALL, inbox_core::KeymapPreset::name, content_w),
        )],
    );

    let editable: &[(&str, &str)] = &[
        ("pin", "Pin / Unpin"),
        ("watch", "Watch / Stop watching"),
        ("archive", "Mark done"),
        ("remind", "Remind me"),
        ("read", "Mark read / unread"),
        ("mute", "Mute"),
        ("star", "Star / Unstar"),
        ("delete", "Delete"),
    ];
    let mut shortcut_rows = Vec::with_capacity(editable.len());
    for &(id, label) in editable {
        let shown = crate::keybindings::display_primary(id);
        let cmd_id = id.to_owned();
        let pill = row()
            .key(format!("keybind-{id}"))
            .role("button")
            .label(format!("Change {label} shortcut, currently {shown}"))
            .h(28.0)
            .min_w(34.0)
            .px(10.0)
            .center()
            .radius(theme::craft::KEY)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(shown).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::CycleKeyOverride(cmd_id.clone()), tx));
        shortcut_rows.push(
            row()
                .key(format!("keybind-row-{id}"))
                .role("listitem")
                .label(label.to_owned())
                .w_full()
                .min_h(44.0)
                .px(16.0)
                .gap(12.0)
                .center_y()
                .justify_between()
                .child(text(label.to_owned()).font(ty::CONTROL).color(i.text).a11y_hidden())
                .child(k.interactive(pill)),
        );
    }

    let mut out = col()
        .key("keyboard")
        .w_full()
        .gap(20.0)
        .child(preset_card)
        .child(group_card(k, "keymap-overrides", None, Some("Custom shortcuts"), shortcut_rows));
    if !cfg.overrides.is_empty() {
        out = out.child(row().w_full().child(quiet::<S>(k, "reset-keybindings", "Reset shortcuts".to_owned(), Event::ResetKeybindings)));
    }
    out
}

fn privacy_section<S: Host>(k: &Kit, mail: &Mail, composer: &crate::compose::Composer) -> El {
    let i = theme::ink(k.dark);
    let s = mail.settings();
    let auto = mail.auto_images();

    // Remote images card
    let mut img_rows = Vec::new();
    img_rows.push(card_row(
        k,
        "auto-images",
        "Load images automatically",
        Some("Known tracking pixels, spam, and suspicious senders always stay blocked."),
        toggle_switch::<S>(k, "auto-images", "Load images", auto, |s, v, tx| s.send(Event::SetAutoImages(v), tx)),
        false,
    ));
    if let Some(list) = composer.outbox.image_senders.as_ref()
        && (!auto || !list.is_empty())
    {
        if list.is_empty() {
            img_rows.push(
                row()
                    .key("images-exceptions")
                    .w_full()
                    .min_h(46.0)
                    .px(16.0)
                    .gap(16.0)
                    .center_y()
                    .justify_between()
                    .child(text("Always show images from").font(ty::CONTROL).color(i.text))
                    .child(text("No one yet").font(ty::UI).color(i.muted)),
            );
        } else {
            let mut trusted_list = col()
                .key("images-exceptions")
                .w_full()
                .py(6.0)
                .child(
                    row()
                        .w_full()
                        .px(16.0)
                        .pt(6.0)
                        .pb(4.0)
                        .child(text("Always show images from").font(ty::META).color(i.muted)),
                );
            let mut list_el = col().key("images-list").w_full().role("list");
            for entry in list {
                let sender = entry.sender.clone();
                let shown = match sender.strip_prefix('@') {
                    Some(domain) => format!("Anyone at {domain}"),
                    None => sender.clone(),
                };
                let a = sender.clone();
                let remove = row()
                    .key(format!("trusted-{sender}-remove"))
                    .role("button")
                    .label(format!("Stop always showing images from {shown}"))
                    .h(28.0)
                    .px(10.0)
                    .center()
                    .radius(7.0)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(text("Remove").font(ty::UI).color(i.muted).group_color(i.text).a11y_hidden())
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::TrustSender(a.clone(), false), tx));
                list_el = list_el.child(
                    row()
                        .key(format!("trusted-{sender}"))
                        .role("listitem")
                        .label(shown.clone())
                        .w_full()
                        .h(36.0)
                        .px(16.0)
                        .gap(12.0)
                        .center_y()
                        .justify_between()
                        .child(text(shown).font(ty::CONTROL).color(i.text).truncate().shrink().a11y_hidden())
                        .child(k.interactive(remove)),
                );
            }
            trusted_list = trusted_list.child(list_el);
            img_rows.push(trusted_list);
        }
    }

    // Sender pictures card
    use crate::mail::faces::ContactsAccess as A;
    let access = match crate::mail::faces::contacts_access() {
        A::Denied | A::Restricted if s.contact_pictures => {
            "macOS doesn't allow reading Contacts. Enable it in System Settings › Privacy & Security › Contacts."
        }
        A::NotAsked if s.contact_pictures => "macOS will ask for permission once.",
        _ => concat!("Use pictures you've set for people in Contacts, read only on ", mac!(), "."),
    };
    let contacts = card_row(
        k,
        "contact-pictures",
        "From Contacts",
        Some(access),
        toggle_switch::<S>(k, "contact-pictures", "From Contacts", s.contact_pictures, |s, v, tx| {
            s.send(Event::SetContactPictures(v), tx)
        }),
        false,
    );
    // Only a Mac has Contacts to read them from.
    let mut pic_rows: Vec<El> = HAS_CONTACTS.then_some(contacts).into_iter().collect();
    pic_rows.push(
        card_row(
            k,
            "gravatar",
            "From Gravatar",
            Some("Asks Gravatar for a sender's picture, which tells it whose mail you read. Company logos and initials ask nobody."),
            toggle_switch::<S>(k, "gravatar", "From Gravatar", s.gravatar, |s, v, tx| s.send(Event::SetGravatar(v), tx)),
            false,
        ),
    );

    let mut out = col()
        .key("images")
        .w_full()
        .gap(20.0)
        .child(group_card(k, "privacy-images", Some("images-heading"), Some("Images"), img_rows))
        .child(group_card(k, "pictures", Some("pictures-heading"), Some("Sender pictures"), pic_rows));
    if let Some(blocked) = crate::parts::quiet::blocked::<S>(k, mail) {
        out = out.child(card_box(k, "privacy-blocked", None, blocked));
    }
    out
}

fn advanced_section<S: Host>(
    k: &Kit,
    mail: &Mail,
    accounts: &Accounts,
    remote: &crate::remote::Remote,
    agents: &crate::agents::Agents,
    content_w: f32,
) -> El {
    let native = !cfg!(target_arch = "wasm32");
    let mut out = col().key("advanced").w_full().gap(20.0);
    if native && remote.available {
        out = out.child(card_box(k, "advanced-agents", None, crate::parts::agents::section::<S>(k, mail, agents)));
    }
    if let Some(servers) = crate::parts::remote::row_in_settings::<S>(k, remote) {
        out = out.child(card_box(
            k,
            "advanced-servers",
            Some(("servers-heading", crate::parts::remote::page_name())),
            servers,
        ));
    }
    if let Some(clients) = accounts::clients_block::<S>(k, mail, accounts, (content_w - 140.0).max(200.0)) {
        out = out.child(card_box(k, "advanced-clients", None, clients));
    }
    out
}

fn has_advanced<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts, remote: &crate::remote::Remote) -> bool {
    remote.available
        || crate::parts::remote::row_in_settings::<S>(k, remote).is_some()
        || accounts::clients_block::<S>(k, mail, accounts, 320.0).is_some()
}

// ---------------------------------------------------------------------------------------------
// Search index & results

struct SearchEntry {
    title: &'static str,
    subtitle: &'static str,
    keywords: &'static str,
    section: Section,
    target_key: &'static str,
}

/// Whether there are Contacts to take senders' pictures from.
const HAS_CONTACTS: bool = cfg!(target_os = "macos");

/// Whether this computer has the setting: some are a Mac's alone.
fn is_here(entry: &SearchEntry) -> bool {
    entry.target_key != "mail-links" || cfg!(target_os = "macos")
}

const SEARCH_INDEX: &[SearchEntry] = &[
    // General
    SearchEntry { title: "Notifications", subtitle: "Desktop alerts for incoming mail", keywords: "notify alerts sound push banner", section: Section::General, target_key: "notify" },
    SearchEntry { title: "Quiet hours", subtitle: "No alerts in the hours you choose, except sign-in codes", keywords: "quiet hours do not disturb dnd mute silence night sleep schedule notifications", section: Section::General, target_key: "quiet-hours" },
    SearchEntry { title: crate::words::BADGE_LABEL, subtitle: "How many are unread, on the app's icon", keywords: "badge counter icon unread dock taskbar", section: Section::General, target_key: "badge" },
    SearchEntry { title: "Open at login", subtitle: "Launch automatically on startup", keywords: "startup autostart boot login start with windows mac", section: Section::General, target_key: "login" },
    SearchEntry { title: "Email links", subtitle: "Default app for mailto links", keywords: "default mail app mailto browser", section: Section::General, target_key: "mail-links" },
    SearchEntry { title: "Software updates", subtitle: "Check for new versions", keywords: "version update upgrade restart", section: Section::General, target_key: "updates" },
    SearchEntry { title: "Report an issue", subtitle: "Send feedback or report a bug", keywords: "help bug feedback support github", section: Section::General, target_key: "report-issue" },
    // Appearance
    SearchEntry { title: "Mode", subtitle: "System, Light, or Dark appearance", keywords: "dark light system appearance mode", section: Section::Appearance, target_key: "mode" },
    SearchEntry { title: "Theme", subtitle: "Built-in and custom color themes", keywords: "color palette opencode soft avec t3code t3 code custom theme folder", section: Section::Appearance, target_key: "theme" },
    SearchEntry { title: "Accent", subtitle: "Highlight color for unread and focus", keywords: "color colour blue indigo teal green amber rose violet", section: Section::Appearance, target_key: "accent" },
    SearchEntry { title: "Text size", subtitle: "Scale text and controls across the app", keywords: "font size zoom scale smaller larger", section: Section::Appearance, target_key: "text-size" },
    SearchEntry { title: "Sidebar", subtitle: "Drawer overlay or docked sidebar layout", keywords: "drawer docked navigation layout panel", section: Section::Appearance, target_key: "sidebar-setting" },
    SearchEntry { title: "Inbox view", subtitle: "Split view or always Zen reading layout", keywords: "split view zen mode reading layout conversation pane side by side", section: Section::Appearance, target_key: "view-layout-setting" },
    SearchEntry { title: "Row layout", subtitle: "Auto on width, 2 lines, or 1 line", keywords: "1 line 2 line auto rows compact list density", section: Section::Appearance, target_key: "row-lines" },
    SearchEntry { title: "Reduce motion", subtitle: "Minimize slide, fold, and fade transitions across the app", keywords: "animation motion reduce accessibility slide fold fade transition", section: Section::Appearance, target_key: "reduce-motion" },
    // Accounts
    SearchEntry { title: "Connected accounts", subtitle: "Manage Gmail, Outlook, iCloud, and IMAP accounts", keywords: "email account add remove delete sign in sync", section: Section::Accounts, target_key: "accounts-heading" },
    SearchEntry { title: "Addresses & signatures", subtitle: "Send-as aliases and email signatures", keywords: "signature alias identity from default", section: Section::Accounts, target_key: "signatures" },
    // AI
    SearchEntry { title: "AI provider", subtitle: "Choose Gemini, Anthropic, OpenAI, OpenRouter, Ollama, or OpenCode", keywords: "ai llm gemini anthropic claude openai gpt openrouter ollama opencode provider", section: Section::Ai, target_key: "ai-provider" },
    SearchEntry { title: "API key", subtitle: concat!("Kept in ", mac!(keychain)), keywords: "api key secret keychain credential test connection gemini anthropic claude openai openrouter", section: Section::Ai, target_key: "ai-key" },
    SearchEntry { title: "AI models", subtitle: "The models that sort, answer and draft", keywords: "model for sorting questions and drafts fast capable reasoning thinking model flash pro sonnet haiku opus fable gpt llama triage chat show more", section: Section::Ai, target_key: "ai-models" },
    SearchEntry { title: "Thinking when sorting and answering", subtitle: "How long the AI thinks first", keywords: "reasoning thinking effort auto off low medium high triage chat", section: Section::Ai, target_key: "ai-triage-reasoning" },
    SearchEntry { title: "Sort new mail with AI", subtitle: "Automatic AI sorting, row summaries, and row actions", keywords: "auto triage sorting summaries actions home tabs", section: Section::Ai, target_key: "ai-auto-triage" },
    SearchEntry { title: "Row summaries", subtitle: "One line from the AI in place of the subject", keywords: "ai summary line subject", section: Section::Ai, target_key: "ai-row-summaries" },
    SearchEntry { title: "Row action buttons", subtitle: "Reply, Pay and the like on a row", keywords: "ai buttons actions", section: Section::Ai, target_key: "ai-row-actions" },
    SearchEntry { title: "Inbox tabs", subtitle: "Needs you, Updates, New people, Waiting on and Sign-ins", keywords: "home sorting categories split", section: Section::Ai, target_key: "ai-home-sorting" },
    SearchEntry { title: "Default email view", subtitle: "Open conversations in Smart, Summary, or Full mode", keywords: "read mode smart summary full reader ai", section: Section::Ai, target_key: "ai-read-mode" },
    SearchEntry { title: "Daily limit", subtitle: "How much the AI has used today, and when it stops", keywords: "tokens budget limit usage cap meter", section: Section::Ai, target_key: "ai-usage-meter" },
    SearchEntry { title: "Sort the rest", subtitle: "Sort what the AI hasn't sorted yet", keywords: "catch up untriaged pending failed triage ai inbox", section: Section::Ai, target_key: "ai-catchup" },
    SearchEntry { title: "What to sort", subtitle: "The last 14, 30 or 90 days, or everything", keywords: "scope catchup days everything coverage triage ai", section: Section::Ai, target_key: "ai-catchup-scope" },
    SearchEntry { title: "Sort all again", subtitle: "Sort the whole inbox again, with new summaries", keywords: "retriage resort reclassify refresh ai inbox all", section: Section::Ai, target_key: "ai-retriage" },
    SearchEntry { title: "AI accounts", subtitle: "Which accounts the AI sorts", keywords: "account toggle disable enable per account ai triage", section: Section::Ai, target_key: "ai-accounts" },
    SearchEntry { title: "About me & sorting rules", subtitle: "What the AI should know about you and your mail", keywords: "personal context about me prompt sorting instructions rules ai", section: Section::Ai, target_key: "ai-personal-context-heading" },
    SearchEntry { title: "Learned rules", subtitle: "Where a sender's mail always goes", keywords: "learned rules sender always file routing delete remove ai", section: Section::Ai, target_key: "ai-learned-rules" },
    SearchEntry { title: "OpenCode", subtitle: "Start or connect OpenCode, here or on another server", keywords: "ai llm model draft sort opencode server", section: Section::Ai, target_key: "opencode-row" },
    // Inbox
    SearchEntry { title: "Bundles", subtitle: "One list with newsletters and updates in bundles, no tabs", keywords: "inbox tabs categories group newsletters", section: Section::Inbox, target_key: "bundles" },
    SearchEntry { title: "One row per sender", subtitle: "Updates, Newsletters and Other show each sender once", keywords: "fold senders group collapse", section: Section::Inbox, target_key: "fold-senders" },
    SearchEntry { title: "Morning brief", subtitle: "Quiet summary of unread mail", keywords: "digest summary brief unread", section: Section::Inbox, target_key: "morning-brief" },
    SearchEntry { title: "Done after copying a code", subtitle: "Marks a sign-in email done once its code is copied", keywords: "otp sign-in code 2fa verification copy archive", section: Section::Inbox, target_key: "codes-done" },
    SearchEntry { title: "Expired sign-in codes & links", subtitle: "Mark expired sign-in codes and links done", keywords: "otp 2fa login code magic link expire archive clean", section: Section::Inbox, target_key: "auto-archive-signin" },
    // Snippets
    SearchEntry { title: "Snippets", subtitle: "Reusable text templates triggered with ;", keywords: "canned replies templates macros saved text", section: Section::Snippets, target_key: "snippets-heading" },
    // Rules
    SearchEntry { title: "Rules", subtitle: "Automatic actions on incoming mail", keywords: "filters automation autopilot cold sales outreach", section: Section::Rules, target_key: crate::mail::rules::SECTION },
    // Keyboard
    SearchEntry { title: "Shortcut preset", subtitle: "Superhuman or Gmail keybindings", keywords: "keymap hotkeys vim superhuman gmail", section: Section::Keyboard, target_key: "keymap-preset" },
    SearchEntry { title: "Custom shortcuts", subtitle: "Override individual action keys", keywords: "pin watch archive remind read mute star delete keybind", section: Section::Keyboard, target_key: "keymap-overrides" },
    // Privacy
    SearchEntry { title: "Load images automatically", subtitle: "And whose are always shown", keywords: "remote images pictures trackers tracking pixels exceptions privacy", section: Section::Privacy, target_key: "auto-images" },
    SearchEntry { title: "Sender pictures", subtitle: "Where senders' pictures come from", keywords: "avatars faces contacts gravatar bimi photos", section: Section::Privacy, target_key: "pictures-heading" },
    SearchEntry { title: "Blocked senders", subtitle: "Manage addresses you've blocked", keywords: "block unblock mute spam quiet", section: Section::Privacy, target_key: "blocked-heading" },
    // Advanced
    SearchEntry { title: "Agents", subtitle: "Local AI agents, MCP setup, permissions, and hooks", keywords: "mcp claude code opencode hooks permissions", section: Section::Advanced, target_key: "agents-heading" },
    SearchEntry { title: "Servers & remote access", subtitle: "Sync across Macs and browser access", keywords: "remote sync devices qr browser keep running background", section: Section::Advanced, target_key: "remote-open" },
    SearchEntry { title: "OAuth clients", subtitle: "Custom Google and Microsoft client credentials", keywords: "google microsoft oauth client id secret", section: Section::Advanced, target_key: "clients-heading" },
];

fn search_matches(query: &str, visible: &[Section]) -> Vec<&'static SearchEntry> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    SEARCH_INDEX
        .iter()
        .filter(|entry| visible.contains(&entry.section) && is_here(entry))
        .filter(|entry| {
            let hay = format!(
                "{} {} {} {}",
                entry.title.to_lowercase(),
                entry.subtitle.to_lowercase(),
                entry.keywords.to_lowercase(),
                entry.section.title().to_lowercase()
            );
            tokens.iter().all(|tok| hay.contains(tok))
        })
        .collect()
}

fn jump_to_result<S: Host>(s: &mut S, entry: &'static SearchEntry, tx: &mut Tx) {
    s.set_settings_section(entry.section);
    mark_section(Some(entry.target_key.to_owned()));
    if entry.target_key == "signatures" {
        s.send(Event::OpenSettingsAt("signatures"), tx);
    } else {
        tx.scroll_into_view(entry.target_key);
    }
}

fn search_results_view<S: Host>(k: &Kit, query: &str, matches: &[&'static SearchEntry]) -> El {
    let i = theme::ink(k.dark);
    if matches.is_empty() {
        return col()
            .key("settings-search-empty")
            .role("status")
            .w_full()
            .py(56.0)
            .center()
            .gap(6.0)
            .child(text(format!("No settings match “{}”", query.trim())).font(ty::CONTROL).color(i.text))
            .child(text("Try another keyword like theme, notifications, shortcuts, or accounts.").font(ty::META).color(i.muted));
    }

    // Group matching results by section while preserving section order.
    let mut out = col().key("settings-search-results").w_full().gap(18.0);
    for &sec in &Section::ALL {
        let sec_hits: Vec<&'static SearchEntry> = matches.iter().copied().filter(|e| e.section == sec).collect();
        if sec_hits.is_empty() {
            continue;
        }
        let rows: Vec<El> = sec_hits
            .into_iter()
            .map(|entry| {
                let r = row()
                    .key(format!("search-hit-{}", entry.target_key))
                    .role("button")
                    .label(format!("{}, {}", entry.title, entry.section.title()))
                    .w_full()
                    .min_h(52.0)
                    .px(16.0)
                    .py(10.0)
                    .gap(12.0)
                    .center_y()
                    .justify_between()
                    .focusable(true)
                    .focus_ring(2.0, 0.0, i.accent)
                    .hover(i.hover)
                    .press(i.pressed)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(2.0)
                            .child(text(entry.title).font(ty::CONTROL).color(i.text).a11y_hidden())
                            .child(text(entry.subtitle).font(ty::META).color(i.muted).truncate().a11y_hidden()),
                    )
                    .child(icon(&icons::CHEVRON_RIGHT, 12.0).color(i.faint).a11y_hidden())
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| jump_to_result(s, entry, tx))
                    .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                        if ev.key == rune::Key::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift {
                            jump_to_result(s, entry, tx);
                            return true;
                        }
                        false
                    });
                k.interactive(r)
            })
            .collect();
        out = out.child(group_card(
            k,
            &format!("search-group-{}", sec.key()),
            None,
            Some(sec.title()),
            rows,
        ));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Full two-pane Settings modal

fn sidebar_search<S: Host>(k: &Kit, search: &TextEdit, first_hit: Option<&'static SearchEntry>) -> El {
    let i = theme::ink(k.dark);
    let empty = search.text.is_empty();
    let input = rune::text_input(search, ty::UI)
        .key(SEARCH_KEY)
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .color(i.text)
        .placeholder("Search", i.faint)
        .caret(i.text, k.selection())
        .label("Search settings")
        .on_edit(|s: &mut S| s.settings_search_edit())
        .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| match ev.key {
            rune::Key::Escape => {
                if !s.settings_search().text.is_empty() {
                    *s.settings_search_edit() = TextEdit::new("");
                    s.settings_search_edit().focused = true;
                    return true;
                }
                false
            }
            rune::Key::Enter => {
                if let Some(hit) = first_hit {
                    jump_to_result(s, hit, tx);
                    return true;
                }
                false
            }
            _ => false,
        });

    let trailing = if empty {
        (!theme::frame::touch()).then(|| keycap::chip(k, "/"))
    } else {
        let clear = row()
            .key("settings-search-clear")
            .role("button")
            .label("Clear search")
            .size(22.0, 22.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 0.0, i.accent)
            .hover(i.hover)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&icons::CLOSE, 11.0).color(i.muted).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| {
                *s.settings_search_edit() = TextEdit::new("");
                tx.focus(SEARCH_KEY, true);
            });
        Some(k.interactive(clear))
    };

    let well = row()
        .key("settings-search-well")
        .w_full()
        .h(34.0)
        .pl(10.0)
        .pr(6.0)
        .gap(8.0)
        .center_y()
        .radius(theme::craft::WELL)
        .child(icon(&glyphs::SEARCH, 14.0).color(i.muted).a11y_hidden())
        .child(input)
        .children(trailing);
    theme::craft::well(well, k.dark)
}

fn nav_item<S: AiSettingsHost>(k: &Kit, section: Section, active: bool) -> El {
    let i = theme::ink(k.dark);
    let mut r = row()
        .key(section.key())
        .role("button")
        .label(section.title())
        .checked(active)
        .w_full()
        .h(34.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 0.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(
            icon(section.glyph(), 15.5)
                .color(if active { i.text } else { i.muted })
                .group_color(i.text)
                .a11y_hidden(),
        )
        .child(
            text(section.title())
                .font(if active { ty::NAV_CURRENT } else { ty::NAV })
                .color(if active { i.text } else { i.muted })
                .group_color(i.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            mark_section(None);
            s.set_settings_section(section);
            if section == Section::Ai {
                let provider = s.mail().ai.config.as_ref().map_or(AiProviderId::default(), |c| c.provider);
                s.ai_ask(AiReq::ConfigGet, tx);
                s.ai_ask(AiReq::Status, tx);
                s.ai_ask(AiReq::ListRules, tx);
                s.ai_ask(AiReq::FetchModels { provider, force_refresh: false }, tx);
            }
        });
    if active {
        r = if k.dark {
            theme::craft::lift(r, true, i.selected)
        } else {
            r.fill(i.page).border(1.0, i.rule)
        };
    } else {
        r = r.hover(i.hover).press(i.pressed);
    }
    r
}

fn modal_close_button<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("sheet-close")
        .role("button")
        .label("Close")
        .help("Close")
        .shortcut_hint("Esc")
        .size(30.0, 30.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::CLOSE, 15.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press(|s: &mut S| close_sheet(s));
    k.interactive(b)
}

#[allow(clippy::too_many_arguments)]
fn full_settings_modal<S: AiSettingsHost>(
    k: &Kit,
    mail: &Mail,
    accounts: &Accounts,
    mac: &MacState,
    composer: &crate::compose::Composer,
    remote: &crate::remote::Remote,
    servers: &crate::servers::Servers,
    section: Section,
    search: &TextEdit,
    width: f32,
    height: f32,
    layer: &mut Vec<El>,
    agents: &crate::agents::Agents,
) {
    let i = theme::ink(k.dark);
    let safe = theme::frame::safe();
    let geo = modal_geometry(width, height, safe[0], safe[2]);
    let ModalGeometry {
        modal_w,
        modal_h,
        pad_x,
        pad_y,
        two_pane,
        sidebar_w,
        content_pad_x,
        content_w,
    } = geo;

    let show_inbox = mail.view().spec.id == PresetId::Column;
    let show_advanced = has_advanced::<S>(k, mail, accounts, remote);
    let visible_sections: Vec<Section> = Section::ALL
        .into_iter()
        .filter(|&s| match s {
            Section::Inbox => show_inbox,
            Section::Advanced => show_advanced,
            _ => true,
        })
        .collect();
    let active_section = if visible_sections.contains(&section) {
        section
    } else {
        Section::General
    };

    let query = search.text.trim();
    let searching = !query.is_empty();
    let hits = if searching {
        search_matches(query, &visible_sections)
    } else {
        Vec::new()
    };
    let first_hit = hits.first().copied();

    // Determine whether a drill-in sub-page is active inside the right pane.
    let subpage: Option<(Section, String, El)> = if searching {
        None
    } else if remote.page {
        if let Some(j) = &servers.joining {
            Some((
                Section::Advanced,
                crate::parts::servers::joining_title(j),
                card_box(k, "subpage-joining", None, crate::parts::servers::joining::<S>(k, mail, servers, j)),
            ))
        } else {
            Some((
                Section::Advanced,
                crate::parts::remote::page_name().to_owned(),
                card_box(k, "subpage-remote", None, crate::parts::remote::page::<S>(k, mail, remote, servers, mac)),
            ))
        }
    } else if let Some(id) = &accounts.detail
        && let Some(detail_body) = accounts::detail::<S>(k, mail, accounts, composer, id)
    {
        let a = mail.directory().account(id);
        let name = a
            .and_then(|a| a.info.address.clone())
            .or_else(|| a.map(|a| a.info.name.clone()))
            .unwrap_or_default();
        Some((Section::Accounts, name, card_box(k, "subpage-account", None, detail_body)))
    } else {
        None
    };
    // The list marks the section a page inside it belongs to, however it was opened.
    let lit = subpage.as_ref().map_or(active_section, |(sec, _, _)| *sec);

    // Header bar for the right pane.
    let header_title_style = TextStyle::new(20.0, 620.0).lh(26.0).tracking(-0.3);
    let header_left = if searching {
        let count_label = match hits.len() {
            0 => "No results".to_owned(),
            1 => "1 result".to_owned(),
            n => format!("{n} results"),
        };
        row()
            .gap(10.0)
            .center_y()
            .child(text("Search").key("title").font(header_title_style).color(i.text).role("heading"))
            .child(text(count_label).role("status").font(ty::META).color(i.muted))
    } else if let Some((parent, ref sub_title, _)) = subpage {
        let back = row()
            .key("settings-back")
            .role("button")
            .label("Back")
            .help(format!("Back to {}", parent.title()))
            .size(28.0, 28.0)
            .ml(-6.0)
            .center()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&icons::BACK, 15.0).color(i.muted).group_color(i.text).a11y_hidden())
            .on_press(|s: &mut S| {
                s.remote_back();
            });
        row()
            .gap(8.0)
            .center_y()
            .min_w(0.0)
            .shrink()
            .child(k.interactive(back))
            .child(text(parent.title()).font(ty::CONTROL).color(i.muted).a11y_hidden())
            .child(text("/").font(ty::CONTROL).color(i.faint).a11y_hidden())
            .child(
                text(sub_title.clone())
                    .key("title")
                    .font(weight(ty::CONTROL, 600.0))
                    .color(i.text)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .role("heading"),
            )
    } else {
        row().center_y().child(
            text(active_section.title())
                .key("title")
                .font(header_title_style)
                .color(i.text)
                .role("heading"),
        )
    };

    let right_header = row()
        .key("header")
        .w_full()
        .h(58.0)
        .pl(content_pad_x)
        .pr(16.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(header_left)
        .child(modal_close_button::<S>(k));

    // Right pane scrollable content.
    let body_inner = if searching {
        search_results_view::<S>(k, query, &hits)
    } else if let Some((_, _, sub_body)) = subpage {
        sub_body
    } else {
        match active_section {
            Section::General => general_section::<S>(k, mail, mac, remote, content_w),
            Section::Appearance => appearance_section::<S>(k, mail, content_w),
            Section::Accounts => accounts_section::<S>(k, mail, accounts),
            Section::Ai => ai_section::<S>(k, mail, content_w),
            Section::Inbox => inbox_section::<S>(k, mail, content_w),
            Section::Snippets => snippets_section::<S>(k, mail, composer),
            Section::Rules => rules_section::<S>(k, mail),
            Section::Keyboard => keyboard_section::<S>(k, content_w),
            Section::Privacy => privacy_section::<S>(k, mail, composer),
            Section::Advanced => advanced_section::<S>(k, mail, accounts, remote, agents, content_w),
        }
    };

    let body = col()
        .key("settings-body")
        .w_full()
        .px(content_pad_x)
        .pt(4.0)
        .pb(32.0)
        .child(body_inner);

    let scroll = col()
        .key("settings-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(20.0)
        .scroll_margin(36.0)
        .focusable(true)
        .tab_index(-1)
        .autofocus()
        .no_focus_ring()
        .child(body.transition(rune::Transition::none()));

    let right_pane = col()
        .key("settings-content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(i.page)
        .child(right_header.transition(rune::Transition::none()).instant_changes())
        .child(k.scroll_bar(scroll.transition(rune::Transition::none()).instant_changes()));

    let panel_body = if two_pane {
        let mut nav = col()
            .key("settings-nav")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(10.0)
            .pb(12.0)
            .gap(2.0)
            .scroll(rune::ScrollSpec { stick_bottom: false });
        for &sec in &visible_sections {
            nav = nav.child(nav_item::<S>(k, sec, !searching && lit == sec));
        }

        let update_ready = mac.update == crate::native::Update::Ready;
        let sidebar_foot = update_ready.then(|| {
            let b = row()
                .key("settings-sidebar-update")
                .role("button")
                .label(crate::words::RESTART_TO_UPDATE)
                .w_full()
                .h(32.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .craft_key(k.dark)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .cursor(rune::Cursor::Pointer)
                .child(el().size(6.0, 6.0).radius(3.0).fill(i.accent).a11y_hidden())
                .child(text(crate::words::RESTART_TO_UPDATE).font(ty::UI_MEDIUM).color(i.text).truncate().a11y_hidden())
                .on_press_tx(|s: &mut S, tx: &mut Tx| s.set_mac(MacChange::Update, tx));
            row().w_full().px(10.0).pb(12.0).child(k.interactive(b))
        });

        let sidebar = col()
            .key("settings-sidebar")
            .w(sidebar_w)
            .min_w(sidebar_w)
            .h_full()
            .fill(sidebar_fill(k.dark))
            .child(
                row()
                    .w_full()
                    .px(12.0)
                    .pt(14.0)
                    .pb(10.0)
                    .child(sidebar_search::<S>(k, search, first_hit)),
            )
            .child(nav)
            .children(sidebar_foot);

        row()
            .w_full()
            .h_full()
            .child(sidebar)
            .child(el().w(1.0).h_full().fill(i.rule).a11y_hidden())
            .child(right_pane)
    } else {
        // Compact narrow layout: search + horizontal section pills above the right pane.
        let mut pills = row().key("settings-nav-compact").w_full().gap(4.0).flex_wrap();
        for &sec in &visible_sections {
            let on = !searching && lit == sec;
            let mut p = row()
                .key(sec.key())
                .role("button")
                .label(sec.title())
                .checked(on)
                .h(28.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(7.0)
                .focusable(true)
                .focus_ring(2.0, 0.0, i.accent)
                .cursor(rune::Cursor::Pointer)
                .child(icon(sec.glyph(), 13.5).color(if on { i.text } else { i.muted }).a11y_hidden())
                .child(
                    text(sec.title())
                        .font(if on { ty::UI_MEDIUM } else { ty::UI })
                        .color(if on { i.text } else { i.muted })
                        .a11y_hidden(),
                )
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    mark_section(None);
                    s.set_settings_section(sec);
                    if sec == Section::Ai {
                        let provider = s.mail().ai.config.as_ref().map_or(AiProviderId::default(), |c| c.provider);
                        s.ai_ask(AiReq::ConfigGet, tx);
                        s.ai_ask(AiReq::Status, tx);
                        s.ai_ask(AiReq::ListRules, tx);
                        s.ai_ask(AiReq::FetchModels { provider, force_refresh: false }, tx);
                    }
                });
            p = if on { p.fill(i.selected) } else { p.hover(i.hover) };
            pills = pills.child(p);
        }
        let compact_bar = col()
            .w_full()
            .px(16.0)
            .pt(12.0)
            .pb(10.0)
            .gap(10.0)
            .fill(sidebar_fill(k.dark))
            .child(sidebar_search::<S>(k, search, first_hit))
            .child(pills);
        col()
            .w_full()
            .h_full()
            .child(compact_bar)
            .child(el().w_full().h(1.0).fill(i.rule).a11y_hidden())
            .child(right_pane)
    };

    let clipped_body = col()
        .w_full()
        .h_full()
        .radius(theme::depth::SHEET - 1.0)
        .clip_rounded(theme::depth::SHEET - 1.0)
        .child(panel_body);

    let panel = col()
        .key("settings-dialog")
        .role("dialog")
        .label("Settings")
        .w(modal_w)
        .h(modal_h)
        .padding(1.0)
        .radius(theme::depth::SHEET)
        .fill(i.page)
        .border(1.0, i.edge)
        .transition(rune::Transition::none())
        .modal(true, close_sheet::<S>)
        .modal_click_outside(true)
        .on_key(|_s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl);
            if plain
                && matches!(&ev.key, rune::Key::Text(t) if t == "/")
                && !tx.focused().is_some_and(|f| {
                    f.ends_with(SEARCH_KEY)
                        || f.starts_with("ai-")
                        || f.starts_with("snippet-")
                        || f.starts_with("signature-")
                        || f.starts_with("opencode-")
                        || f == "rename-field"
                })
            {
                tx.focus(SEARCH_KEY, true);
                return true;
            }
            false
        })
        .child(clipped_body);

    let panel = k.elevate(panel, &k.elevation.overlay);
    let scrim = if k.dark {
        rune::oklcha(0.0, 0.0, 0.0, 0.50)
    } else {
        rune::oklcha(0.18, 0.01, 265.0, 0.20)
    };
    layer.push(
        el()
            .key("settings-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(scrim)
            .backdrop_blur(3.0)
            .token_motion(k.motion.overlay)
            .a11y_hidden(),
    );
    layer.push(
        col()
            .key("settings-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(pad_x)
            .pt(safe[0] + pad_y)
            .pb(safe[2] + pad_y)
            .center()
            .transition(rune::Transition::none())
            .child(panel),
    );
}

/// Mounts the Settings modal (or the Add Account / Rule editor sheet) in `layer` while open.
#[allow(clippy::too_many_arguments)]
pub fn settings_dialog<S: AiSettingsHost>(
    k: &Kit,
    mail: &Mail,
    accounts: &Accounts,
    mac: &MacState,
    composer: &crate::compose::Composer,
    remote: &crate::remote::Remote,
    servers: &crate::servers::Servers,
    section: Section,
    search: &TextEdit,
    width: f32,
    height: f32,
    layer: &mut Vec<El>,
    agents: &crate::agents::Agents,
) {
    if *mail.overlay() != Overlay::Settings {
        mark_section(None);
    }
    match mail.overlay() {
        Overlay::Settings => {
            full_settings_modal::<S>(
                k, mail, accounts, mac, composer, remote, servers, section, search, width, height, layer, agents,
            );
        }
        Overlay::AddAccount { .. } => {
            let tint = accounts
                .form
                .look
                .as_ref()
                .and_then(|l| crate::parts::mark::brand_color(&l.id));
            sheet::<S>(k, &accounts::form_title(accounts), accounts::form::<S>(k, accounts), false, false, height, tint, layer);
        }
        Overlay::Rule { .. } => {
            sheet::<S>(k, &crate::parts::rules::title(mail), crate::parts::rules::sheet::<S>(k, mail, height), false, false, height, None, layer);
        }
        _ => {}
    }
}

/// The questions before something is deleted: "Delete “Receipts”?" of a label, "Move all 200 from
/// Parcelpath to Trash?" of a sender's mail.
pub fn delete_dialog<S: Host>(k: &Kit, mail: &Mail, height: f32, layer: &mut Vec<El>) {
    let (id, (title, body), yes, event) = match mail.overlay() {
        Overlay::DeleteLabel { name, label, impact, stale, .. } => {
            let impact = impact.filter(|_| !*stale && !mail.label_settling(label));
            ("delete-label", crate::words::delete_label_question(name, impact), "Delete label", Event::LabelDeleteConfirm)
        }
        Overlay::DeleteSender { id, name, keys, left } => ("delete-sender", crate::words::delete_sender_question(name, keys.len(), left), crate::words::MOVE_TO_TRASH, Event::Sender(id.clone(), crate::mail::fold::Act::DeleteAsked)),
        _ => return,
    };
    let i = theme::ink(k.dark);
    let action = |key: &str, label: &str, danger: bool, event: Event| {
        let mut b = row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .h(30.0)
            .px(12.0)
            .center()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(
                text(label.to_owned())
                    .font(if danger { ty::UI_MEDIUM } else { ty::UI })
                    .color(if danger { Color::WHITE } else { i.text })
                    .a11y_hidden(),
            );
        b = if danger {
            b.fill(k.c.danger.icon).press_scale(theme::craft::TRAVEL)
        } else {
            b.craft_key(k.dark)
        };
        k.interactive(b).on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx))
    };
    let top = if height < 760.0 { 24.0 } else { 120.0 };
    let panel = col()
        .key(id)
        .role("alertdialog")
        .label(title.clone())
        .w_full()
        .max_w(400.0)
        .min_w(0.0)
        .padding(20.0)
        .gap(8.0)
        .radius(theme::depth::SHEET)
        .fill(i.raised)
        .border(1.0, i.edge)
        .clip_rounded(theme::depth::SHEET)
        .transition(rune::Transition::none())
        .instant_changes()
        .modal(true, |s: &mut S| s.send_quiet(Event::CloseOverlay))
        .modal_click_outside(true)
        .child(text(title).key(format!("{id}-title")).font(weight(ty::ROW, 620.0).lh(22.0)).color(i.text).wrap().max_lines(3).w_full().min_w(0.0))
        .child(text(body).key(format!("{id}-body")).font(ty::UI).color(i.muted).wrap().w_full().min_w(0.0))
        .child(
            row()
                .pt(12.0)
                .gap(8.0)
                .w_full()
                .justify_end()
                .child(action(&format!("{id}-cancel"), "Cancel", false, Event::CloseOverlay))
                .child(action(&format!("{id}-confirm"), yes, true, event).autofocus()),
        );
    let panel = k.elevate(panel, &k.elevation.overlay);
    layer.push(el().key(format!("{id}-scrim")).absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key(format!("{id}-layer")).absolute(0.0, 0.0).w_full().h_full().px(16.0).pt(top).items_center().transition(rune::Transition::none()).child(panel));
}

/// Signatures for each address the person writes from (shown on an account's detail page).
pub(super) fn signatures<S: Host>(k: &Kit, mail: &Mail, composer: &crate::compose::Composer, only: Option<&str>) -> Option<El> {
    let i = theme::ink(k.dark);
    let mut ids = crate::compose::identities(mail.directory(), only);
    if ids.is_empty() {
        return None;
    }
    let settings = mail.settings();
    let defaults: Vec<String> = mail
        .directory()
        .accounts
        .iter()
        // On an account's page, its own default alone: another account's may be the same address.
        .filter(|a| only.is_none_or(|x| x == a.info.id))
        .flat_map(|a| a.identities.iter().filter(|x| x.default).map(|x| x.address.to_lowercase()))
        .collect();
    let has_text = |addr: &str| settings.signatures.get(&addr.to_lowercase()).is_some_and(|s| !s.text.trim().is_empty());
    let used = |addr: &str| composer.outbox.sent_counts.get(&addr.to_lowercase()).copied().unwrap_or(0);
    ids.sort_by_key(|(_, addr, _)| (std::cmp::Reverse(used(addr)), !defaults.contains(&addr.to_lowercase()), !has_text(addr)));
    let mut out = col().key("signatures").w_full().gap(2.0).child(heading(k, "signatures-heading", "Addresses you send from"));
    let listed: Vec<String> = ids.iter().map(|(_, a, _)| a.to_lowercase()).collect();
    let all_named_alike = {
        let mut n: Vec<String> = mail
            .directory()
            .accounts
            .iter()
            .flat_map(|a| a.identities.iter().map(|x| x.name.trim().to_lowercase()))
            .filter(|n| !n.is_empty())
            .collect();
        n.sort();
        n.dedup();
        n.len() <= 1
    };
    for (account, address, _) in ids {
        let key = address.to_lowercase();
        let Some(edit) = composer.signatures.get(&key) else { continue };
        let open = composer.signature_open.as_deref() == Some(key.as_str());
        let first = edit.text.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned);
        let identity = mail
            .directory()
            .account(&account)
            .and_then(|a| a.identities.iter().find(|x| x.address.eq_ignore_ascii_case(&address)));
        let several = mail.directory().account(&account).is_some_and(|a| a.identities.len() > 1);
        let default = several && defaults.contains(&key);
        let name = identity.map(|x| x.name.trim().to_owned()).filter(|n| !n.is_empty() && !all_named_alike);
        let mut facts: Vec<String> = Vec::new();
        if default {
            facts.push("Default".to_owned());
        }
        if let Some(n) = name {
            facts.push(n);
        }
        let label = address.clone();
        let failed = mail
            .directory()
            .account(&account)
            .and_then(|a| a.identity_facts.iter().find(|f| f.address.eq_ignore_ascii_case(&address)))
            .filter(|f| f.passed == Some(false))
            .map(|f| crate::words::identity_check_failed(f.why.as_deref()));
        let k0 = key.clone();
        let line = row()
            .key(format!("signature-row-{key}"))
            .role("button")
            .label(format!("Signature for {address}"))
            .description({
                let mut d = facts.clone();
                d.push(failed.map_or_else(|| first.clone().unwrap_or_else(|| "No signature".to_owned()), str::to_owned));
                d.join(", ")
            })
            .expanded(open)
            .w_full()
            .min_h(48.0)
            .px(12.0)
            .py(6.0)
            .gap(12.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(label).font(ty::UI).color(i.text).truncate().a11y_hidden())
                    .child({
                        let lead = if facts.is_empty() { String::new() } else { format!("{}  ·  ", facts.join("  ·  ")) };
                        match &first {
                            _ if let Some(why) = failed => text(format!("{lead}{why}")).font(ty::META).color(k.c.danger.fg).wrap().a11y_hidden(),
                            Some(l) => text(format!("{lead}{l}")).font(ty::META).color(i.muted).truncate().a11y_hidden(),
                            None => text(format!("{lead}No signature")).font(ty::META).color(i.faint).a11y_hidden(),
                        }
                    }),
            )
            .child(icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 12.0).color(i.faint).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.signature_open((!open).then(|| k0.clone()), tx))
            .on_key({
                let k3 = key.clone();
                move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if ev.key == rune::Key::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift {
                        s.signature_open((!open).then(|| k3.clone()), tx);
                        return true;
                    }
                    false
                }
            });
        let mut item = col().key(format!("signature-item-{key}")).w_full().px(12.0).child(k.interactive(line));
        if open {
            let (k1, k2, k4, k5) = (key.clone(), key.clone(), key.clone(), key.clone());
            let field = rune::text_input(edit, ty::ROW)
                .key(format!("signature-{key}"))
                .w_full()
                .min_h(2.0 * ty::ROW.line_px())
                .color(i.text)
                .placeholder("No signature", i.faint)
                .caret(i.text, k.selection())
                .label(format!("Signature for {address}"))
                .spellcheck(settings.spellcheck)
                .on_edit(move |s: &mut S| s.signature_edit(&k1))
                .on_input_change(move |s: &mut S, tx: &mut Tx| s.signature_changed(&k2, tx))
                .on_submit(move |s: &mut S, tx: &mut Tx| {
                    s.signature_edit(&k4).insert("\n");
                    s.signature_changed(&k4, tx);
                })
                .dir_by_paragraph();
            let boxed = col().w_full().px(12.0).py(12.0).radius(theme::craft::KEY).craft_well(k.dark).child(field);
            let done = row()
                .key(format!("signature-done-{key}"))
                .role("button")
                .label("Done")
                .h(30.0)
                .px(12.0)
                .center()
                .radius(8.0)
                .craft_key(k.dark)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(text("Done").font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    s.signature_open(None, tx);
                    tx.focus(format!("signature-row-{k5}"), true);
                });
            let make = (several && !default).then(|| {
                let (acc, addr) = (account.clone(), address.clone());
                k.interactive(
                    row()
                        .key(format!("signature-default-{key}"))
                        .role("button")
                        .label(crate::words::MAKE_DEFAULT)
                        .h(30.0)
                        .px(12.0)
                        .center()
                        .radius(8.0)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(text(crate::words::MAKE_DEFAULT).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.set_default_from(&acc, &addr, tx)),
                )
            });
            let remove = mail.directory().account(&account).filter(|a| super::own_addresses::can_remove(a, &address)).map(|_| super::own_addresses::remove::<S>(k, &account, &address));
            item = item.child(
                col()
                    .w_full()
                    .px(12.0)
                    .pt(4.0)
                    .pb(10.0)
                    .gap(8.0)
                    .child(boxed)
                    .child(row().w_full().gap(6.0).children(make).children(remove).child(el().grow(1.0)).child(k.interactive(done))),
            );
        }
        out = out.child(item);
    }
    for a in mail
        .directory()
        .accounts
        .iter()
        .filter(|a| crate::compose::can_account(a) == crate::compose::Can::Yes && only.is_none_or(|x| x == a.info.id))
    {
        let gone: Vec<(String, crate::words::IdentityWhy)> = a
            .identity_facts
            .iter()
            .filter(|f| f.unusable == Some("goneFromAccount"))
            .map(|f| (f.address.clone(), crate::words::IdentityWhy::Gone))
            .collect();
        let unverified: Vec<(String, crate::words::IdentityWhy)> = a
            .identities
            .iter()
            .filter(|x| !x.verified)
            .map(|x| (x.address.clone(), crate::words::IdentityWhy::NotVerified))
            .collect();
        for (address, reason) in unverified.into_iter().chain(gone).filter(|(x, _)| !listed.contains(&x.to_lowercase())) {
            let why = crate::words::identity_unusable(reason);
            out = out.child(
                col().key(format!("identity-unusable-{}", address.to_lowercase())).w_full().px(12.0).child(
                    col()
                        .w_full()
                        .min_h(48.0)
                        .px(12.0)
                        .py(6.0)
                        .gap(1.0)
                        .role("group")
                        .label(format!("{address}: {why}"))
                        .child(text(address.clone()).font(ty::UI).color(i.muted).truncate().a11y_hidden())
                        .child(text(why).font(ty::META).color(i.faint).wrap().w_full().a11y_hidden()),
                ),
            );
        }
    }
    Some(out)
}

/// Close button for compact secondary sheets.
pub(crate) fn close_button<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("sheet-close")
        .role("button")
        .label("Close")
        .help("Close")
        .shortcut_hint("Esc")
        .size(30.0, 30.0)
        .mr(-6.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::CLOSE, 15.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press(|s: &mut S| close_sheet(s));
    k.interactive(b)
}

/// Escape, a click outside, or Close: steps back from sub-pages or confirmations first, then closes.
fn close_sheet<S: Host>(s: &mut S) {
    if matches!(s.mail().overlay(), Overlay::Rule { .. }) && s.mail().rules().sheet.as_ref().is_some_and(|x| x.confirm) {
        s.send_quiet(Event::Rule(crate::mail::rules::Act::AskDelete(false)));
        return;
    }
    if !s.cancel_remove() && !s.remote_back() {
        s.send_quiet(Event::CloseOverlay);
    }
}

/// Compact single-column sheet for Add Account and Rule editor.
#[allow(clippy::too_many_arguments)]
fn sheet<S: Host>(k: &Kit, title: &str, body: El, settings: bool, page: bool, height: f32, tint: Option<Color>, layer: &mut Vec<El>) {
    let i = theme::ink(k.dark);
    let (fill, edge) = tint.map_or((i.raised, i.edge), |c| crate::parts::mark::tinted(i.raised, i.edge, c));
    let head = row()
        .key("header")
        .w_full()
        .h(56.0)
        .px(24.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(6.0)
                .center_y()
                .children(page.then(|| {
                    let grow = if theme::frame::touch() { theme::frame::target() - 30.0 } else { 0.0 };
                    let back = row()
                        .key("settings-back")
                        .role("button")
                        .label("Back")
                        .size(30.0 + grow, 30.0 + grow)
                        .ml(-10.0 - grow / 2.0)
                        .mr(-grow / 2.0)
                        .center()
                        .radius(8.0)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(icon(&icons::BACK, 16.0).color(i.muted).a11y_hidden())
                        .on_press(|s: &mut S| {
                            s.remote_back();
                        });
                    k.interactive(back)
                }))
                .child(text(title.to_owned()).key("title").font(weight(ty::ROW, 620.0).lh(22.0)).color(i.text).a11y_hidden()),
        )
        .child(close_button::<S>(k));
    let safe = theme::frame::safe();
    let top = safe[0] + if height < 760.0 { 24.0 } else { 64.0 };
    let mut scroll = col()
        .key("settings-scroll")
        .w_full()
        .max_h((height - top - safe[2] - 24.0 - 57.0).max(200.0))
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(36.0)
        .scroll_margin(44.0)
        .child(body.transition(rune::Transition::none()));
    if settings {
        scroll = scroll.focusable(true).tab_index(-1).autofocus().no_focus_ring();
    }
    let panel = col()
        .key("settings-dialog")
        .role("dialog")
        .label(title.to_owned())
        .w_full()
        .max_w(SHEET_W)
        .radius(theme::depth::SHEET)
        .fill(fill)
        .border(1.0, edge)
        .clip_rounded(theme::depth::SHEET)
        .transition(rune::Transition::none())
        .token_motion(k.motion.disclosure)
        .modal(true, close_sheet::<S>)
        .modal_click_outside(true)
        .child(head.transition(rune::Transition::none()).instant_changes())
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden().transition(rune::Transition::none()))
        .child(k.scroll_bar(scroll.transition(rune::Transition::none()).instant_changes()));
    let panel = k.elevate(panel, &k.elevation.overlay);
    layer.push(el().key("settings-scrim").absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("settings-layer").absolute(0.0, 0.0).w_full().h_full().px(16.0).pt(top).items_center().transition(rune::Transition::none()).child(panel));
}

#[cfg(target_os = "macos")]
fn mail_links<S: Host>(k: &Kit, links: &inbox_mac::MailLinks) -> Option<El> {
    use inbox_mac::MailLinks;
    let i = theme::ink(k.dark);
    let (line, other) = match links {
        MailLinks::Unknown => return None,
        MailLinks::Inbox => ("Aplos Mail".to_owned(), false),
        MailLinks::Other(app) => (app.clone(), true),
    };
    let mut r = row()
        .role("group")
        .label("Email links".to_owned())
        .gap(10.0)
        .center_y()
        .child(text(line).font(ty::UI).color(i.muted));
    if other {
        let label = "Use Aplos";
        let b = row()
            .key("mail-links-use")
            .role("button")
            .label(label.to_owned())
            .h(30.0)
            .px(12.0)
            .center_y()
            .radius(8.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(label.to_owned()).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.set_mac(MacChange::UseForMailLinks, tx));
        r = r.child(k.interactive(b));
    }
    Some(r)
}

/// Settings › Appearance › Sidebar: two visual layout cards (Drawer vs Docked).
fn sidebar_setting<S: Host>(k: &Kit, docked: bool, content_w: f32) -> El {
    let i = theme::ink(k.dark);
    let gap = 10.0;
    let inner_w = (content_w - 32.0).max(200.0);
    let w = if theme::frame::phone() { inner_w } else { ((inner_w - gap) / 2.0).floor() };
    let options = [
        (false, "Drawer", "Slides over your mail from ☰"),
        (true, "Docked", "Beside your mail, with search and tabs"),
    ];
    let mut cards = row()
        .key("sidebar-choices")
        .w_full()
        .gap(gap)
        .role("radiogroup")
        .label("Sidebar")
        .focus_group();
    for (at, (value, name, about)) in options.into_iter().enumerate() {
        let on = docked == value;
        let (font, color) = chosen_style(on);
        let picture = if value { docked_picture(k, w - 16.0) } else { drawer_picture(k, w - 16.0) };
        let mut c = col()
            .key(format!("sidebar-{name}"))
            .role("radio")
            .label(format!("{name}: {about}"))
            .checked(on)
            .position_in_set(at + 1, 2)
            .w(w)
            .padding(8.0)
            .gap(8.0)
            .radius(10.0)
            .border(1.0, i.rule)
            .focusable(true)
            .focus_selected(on)
            .focus_ring(2.0, 0.0, i.accent)
            .hover(i.hover)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(picture)
            .child(
                col()
                    .px(2.0)
                    .gap(2.0)
                    .child(text(name).font(font).color(color).a11y_hidden())
                    .child(text(about).font(ty::META).color(i.muted).wrap().w_full().a11y_hidden()),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::SetSidebarDocked(value), tx));
        if on {
            c = c.fill(i.chosen).border(1.5, i.accent);
        }
        cards = cards.child(k.interactive(c));
    }
    col()
        .key("sidebar-setting")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .child(text("Sidebar").font(ty::CONTROL).color(i.text).a11y_hidden())
        .child(cards)
}

fn mini_window(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    el()
        .w(w)
        .h((w * 0.56).round())
        .radius(7.0)
        .fill(i.canvas)
        .border(1.0, i.edge)
        .clip_rounded(7.0)
        .a11y_hidden()
}

fn mini_line(k: &Kit, x: f32, y: f32, w: f32, strong: bool) -> El {
    let i = theme::ink(k.dark);
    el().absolute(x, y).w(w).h(3.0).radius(1.5).fill(if strong { i.muted } else { i.rule })
}

fn mini_lights(k: &Kit) -> Vec<El> {
    let _ = k;
    ["#FF5F57", "#FEBC2E", "#28C840"]
        .into_iter()
        .filter_map(rune::color::hex)
        .enumerate()
        .map(|(n, c)| el().absolute(6.0 + n as f32 * 6.0, 6.0).size(4.0, 4.0).radius(2.0).fill(c))
        .collect()
}

fn drawer_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.56).round();
    let tray = el().absolute(5.0, 17.0).w(w - 10.0).h(h - 22.0).radius(5.0).fill(i.page).border(1.0, i.tray_edge);
    let mut rows = Vec::new();
    for n in 0..5 {
        let y = 26.0 + n as f32 * 11.0;
        rows.push(mini_line(k, w * 0.36, y, w * 0.22, true));
        rows.push(mini_line(k, w * 0.36, y + 4.5, w * 0.48, false));
    }
    let band = vec![
        el().absolute(26.0, 6.0).w(7.0).h(1.5).fill(i.muted),
        el().absolute(26.0, 9.0).w(7.0).h(1.5).fill(i.muted),
        el().absolute(26.0, 12.0).w(7.0).h(1.5).fill(i.muted),
        el().absolute(w / 2.0 - 18.0, 5.0).w(36.0).h(8.0).radius(4.0).fill(i.well),
        el().absolute(w / 2.0 - 17.0, 6.0).w(12.0).h(6.0).radius(3.0).fill(i.raised),
        el().absolute(w - 34.0, 5.0).w(28.0).h(8.0).radius(4.0).fill(i.well),
    ];
    let sheet = el()
        .absolute(7.0, 19.0)
        .w(w * 0.3)
        .h(h - 26.0)
        .radius(5.0)
        .fill(i.raised)
        .border(1.0, i.edge)
        .shadow(2.0, 8.0, Color::BLACK.alpha(0.18));
    let sheet_rows: Vec<El> = (0..5)
        .map(|n| mini_line(k, 13.0, 27.0 + n as f32 * 8.0, w * 0.16 - if n % 2 == 1 { 6.0 } else { 0.0 }, n == 0))
        .collect();
    mini_window(k, w)
        .children(mini_lights(k))
        .children(band)
        .child(tray)
        .children(rows)
        .child(sheet)
        .children(sheet_rows)
}

fn docked_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.56).round();
    let side = (w * 0.3).round();
    let tray = el().absolute(side, 5.0).w(w - side - 5.0).h(h - 10.0).radius(5.0).fill(i.page).border(1.0, i.tray_edge);
    let mut rows = Vec::new();
    for n in 0..6 {
        let y = 12.0 + n as f32 * 11.0;
        rows.push(mini_line(k, side + 8.0, y, w * 0.2, true));
        rows.push(mini_line(k, side + 8.0, y + 4.5, w * 0.42, false));
    }
    let mut nav = vec![
        el().absolute(6.0, 16.0).w(side - 12.0).h(8.0).radius(4.0).fill(i.well),
        mini_line(k, 8.0, 30.0, side * 0.42, true),
        el().absolute(9.5, 35.0).w(1.0).h(17.0).fill(i.rule),
        el().absolute(12.0, 35.0).w(side - 18.0).h(6.0).radius(3.0).fill(i.hover),
    ];
    for (n, wd) in [0.34, 0.24, 0.28].iter().enumerate() {
        nav.push(mini_line(k, 15.0, 36.5 + n as f32 * 6.0, side * wd, n == 0));
    }
    for n in 0..3 {
        nav.push(mini_line(k, 8.0, 58.0 + n as f32 * 8.0, side * (0.4 - n as f32 * 0.05), false));
    }
    mini_window(k, w)
        .children(mini_lights(k))
        .children(nav)
        .child(tray)
        .children(rows)
}

/// Settings › Appearance › Inbox view: two visual layout cards (Split vs Always Zen).
fn view_layout_setting<S: Host>(k: &Kit, layout: ViewLayout, content_w: f32) -> El {
    let i = theme::ink(k.dark);
    let gap = 10.0;
    let inner_w = (content_w - 32.0).max(200.0);
    let w = if theme::frame::phone() { inner_w } else { ((inner_w - gap) / 2.0).floor() };
    let options = [
        (ViewLayout::Split, "Split", "List & email side by side · auto Zen when narrow"),
        (ViewLayout::Zen, "Always Zen", "Full-width list and conversation, never splits"),
    ];
    let mut cards = row()
        .key("view-layout-choices")
        .w_full()
        .gap(gap)
        .role("radiogroup")
        .label("Inbox view")
        .focus_group();
    for (at, (value, name, about)) in options.into_iter().enumerate() {
        let on = layout == value;
        let (font, color) = chosen_style(on);
        let picture = match value {
            ViewLayout::Split => split_picture(k, w - 16.0),
            ViewLayout::Zen => zen_picture(k, w - 16.0),
        };
        let mut c = col()
            .key(format!("view-layout-{}", value.name()))
            .role("radio")
            .label(format!("{name}: {about}"))
            .checked(on)
            .position_in_set(at + 1, 2)
            .w(w)
            .padding(8.0)
            .gap(8.0)
            .radius(10.0)
            .border(1.0, i.rule)
            .focusable(true)
            .focus_selected(on)
            .focus_ring(2.0, 0.0, i.accent)
            .hover(i.hover)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(picture)
            .child(
                col()
                    .px(2.0)
                    .gap(2.0)
                    .child(text(name).font(font).color(color).a11y_hidden())
                    .child(text(about).font(ty::META).color(i.muted).wrap().w_full().a11y_hidden()),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::SetViewLayout(value), tx));
        if on {
            c = c.fill(i.chosen).border(1.5, i.accent);
        }
        cards = cards.child(k.interactive(c));
    }
    col()
        .key("view-layout-setting")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .child(text("Inbox view").font(ty::CONTROL).color(i.text).a11y_hidden())
        .child(cards)
}

pub(crate) fn split_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.56).round();
    let band = vec![
        el().absolute(w / 2.0 - 18.0, 5.0).w(36.0).h(8.0).radius(4.0).fill(i.well),
        el().absolute(w / 2.0 - 17.0, 6.0).w(12.0).h(6.0).radius(3.0).fill(i.raised),
        el().absolute(w - 34.0, 5.0).w(28.0).h(8.0).radius(4.0).fill(i.well),
    ];
    let inner_w = w - 10.0;
    let pane_h = h - 22.0;
    let list_w = (inner_w * 0.37).round();
    let gap = 3.0;
    let reader_x = 5.0 + list_w + gap;
    let reader_w = (inner_w - list_w - gap).max(20.0);

    let list_pane = el().absolute(5.0, 17.0).w(list_w).h(pane_h).radius(5.0).fill(i.page).border(1.0, i.tray_edge);
    let reader_pane = el().absolute(reader_x, 17.0).w(reader_w).h(pane_h).radius(5.0).fill(i.page).border(1.0, i.tray_edge);

    let mut list_rows = Vec::new();
    for n in 0..5 {
        let y = 23.0 + n as f32 * 11.5;
        if n == 1 {
            list_rows.push(el().absolute(8.0, y - 2.0).w(list_w - 6.0).h(10.0).radius(3.0).fill(i.chosen));
            list_rows.push(el().absolute(8.0, y - 1.0).w(1.5).h(8.0).radius(1.0).fill(i.accent));
        }
        list_rows.push(mini_line(k, 12.0, y, (list_w - 18.0) * if n % 2 == 0 { 0.56 } else { 0.68 }, n == 1));
        list_rows.push(mini_line(k, 12.0, y + 4.0, (list_w - 18.0) * 0.88, false));
    }

    let rx = reader_x + 8.0;
    let rw = (reader_w - 16.0).max(16.0);
    let reader_content = vec![
        el().absolute(rx, 24.0).size(8.0, 8.0).radius(4.0).fill(i.well).border(1.0, i.edge),
        mini_line(k, rx + 11.0, 24.5, rw * 0.55, true),
        mini_line(k, rx + 11.0, 29.0, rw * 0.34, false),
        el().absolute(rx, 37.0).w(rw).h(1.0).fill(i.rule),
        mini_line(k, rx, 42.5, rw * 0.92, false),
        mini_line(k, rx, 48.0, rw * 0.84, false),
        mini_line(k, rx, 53.5, rw * 0.9, false),
        mini_line(k, rx, 59.0, rw * 0.62, false),
        mini_line(k, rx, 67.0, rw * 0.86, false),
        mini_line(k, rx, 72.5, rw * 0.54, false),
    ];

    mini_window(k, w)
        .children(mini_lights(k))
        .children(band)
        .child(list_pane)
        .child(reader_pane)
        .children(list_rows)
        .children(reader_content)
}

pub(crate) fn zen_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.56).round();
    let band = vec![
        el().absolute(w / 2.0 - 18.0, 5.0).w(36.0).h(8.0).radius(4.0).fill(i.well),
        el().absolute(w / 2.0 - 17.0, 6.0).w(12.0).h(6.0).radius(3.0).fill(i.raised),
        el().absolute(w - 34.0, 5.0).w(28.0).h(8.0).radius(4.0).fill(i.well),
    ];
    let tray = el().absolute(5.0, 17.0).w(w - 10.0).h(h - 22.0).radius(5.0).fill(i.page).border(1.0, i.tray_edge);

    // Centered single-column Zen reading view (full-width canvas, no list beside it).
    let col_w = ((w - 10.0) * 0.58).round();
    let cx = ((w - col_w) / 2.0).round();
    let content = vec![
        mini_line(k, cx, 24.5, col_w * 0.62, true),
        el().absolute(cx, 31.5).size(7.0, 7.0).radius(3.5).fill(i.well).border(1.0, i.edge),
        mini_line(k, cx + 10.0, 33.5, col_w * 0.36, false),
        el().absolute(cx, 42.0).w(col_w).h(1.0).fill(i.rule),
        mini_line(k, cx, 47.5, col_w * 0.96, false),
        mini_line(k, cx, 53.0, col_w * 0.9, false),
        mini_line(k, cx, 58.5, col_w * 0.94, false),
        mini_line(k, cx, 64.0, col_w * 0.68, false),
        mini_line(k, cx, 72.0, col_w * 0.88, false),
    ];

    mini_window(k, w)
        .children(mini_lights(k))
        .children(band)
        .child(tray)
        .children(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_routing_maps_all_known_keys() {
        assert_eq!(section_for_key("mac-heading"), Section::General);
        assert_eq!(section_for_key("quiet-hours"), Section::General);
        assert_eq!(section_for_key("appearance-heading"), Section::Appearance);
        assert_eq!(section_for_key("accounts-heading"), Section::Accounts);
        assert_eq!(section_for_key("signatures"), Section::Accounts);
        assert_eq!(section_for_key("inbox-heading"), Section::Inbox);
        assert_eq!(section_for_key("codes-done"), Section::Inbox);
        assert_eq!(section_for_key("snippets-heading"), Section::Snippets);
        assert_eq!(section_for_key(crate::mail::rules::SECTION), Section::Rules);
        assert_eq!(section_for_key("keyboard-heading"), Section::Keyboard);
        assert_eq!(section_for_key("images"), Section::Privacy);
        assert_eq!(section_for_key("ai-heading"), Section::Ai);
        assert_eq!(section_for_key("ai-provider"), Section::Ai);
        assert_eq!(section_for_key("opencode-row"), Section::Ai);
        assert_eq!(section_for_key("agents-heading"), Section::Advanced);
    }

    #[test]
    fn search_matches_across_sections_and_respects_visibility() {
        let all = Section::ALL.to_vec();
        let hits = search_matches("dark mode", &all);
        assert!(hits.iter().any(|e| e.target_key == "mode"));

        let ai_hits = search_matches("gemini api key", &all);
        assert!(ai_hits.iter().any(|e| e.section == Section::Ai));
        // What a page calls a setting finds it.
        for title in ["one row per sender", "model for sorting", "model for questions and drafts", "row summaries", "row action buttons", "inbox tabs", "thinking when sorting", "tracking", "delete account", "start with windows", "taskbar", "mark expired"] {
            assert!(!search_matches(title, &all).is_empty(), "{title}");
        }
        assert_eq!(search_matches("mailto", &all).is_empty(), !cfg!(target_os = "macos"));
        let key_hits = search_matches("keychain", &all);
        assert!(key_hits.iter().any(|e| e.target_key == "ai-key"));

        let no_inbox: Vec<Section> = Section::ALL.into_iter().filter(|&s| s != Section::Inbox).collect();
        assert!(search_matches("bundles", &no_inbox).is_empty());
        assert!(!search_matches("bundles", &all).is_empty());

        let reasoning_hits = search_matches("reasoning thinking", &all);
        assert!(reasoning_hits.iter().any(|e| e.target_key == "ai-triage-reasoning"));

        let motion_hits = search_matches("reduce motion", &all);
        assert!(motion_hits.iter().any(|e| e.target_key == "reduce-motion" && e.section == Section::Appearance));
        assert_eq!(section_for_key("reduce-motion"), Section::Appearance);

        let view_hits = search_matches("split view", &all);
        assert!(view_hits.iter().any(|e| e.target_key == "view-layout-setting" && e.section == Section::Appearance));
        let zen_hits = search_matches("zen mode", &all);
        assert!(zen_hits.iter().any(|e| e.target_key == "view-layout-setting" && e.section == Section::Appearance));
        assert_eq!(section_for_key("view-layout-setting"), Section::Appearance);

        let row_hits = search_matches("row layout", &all);
        assert!(row_hits.iter().any(|e| e.target_key == "row-lines" && e.section == Section::Appearance));
        let line_hits = search_matches("1 line", &all);
        assert!(line_hits.iter().any(|e| e.target_key == "row-lines" && e.section == Section::Appearance));
        assert_eq!(section_for_key("row-lines"), Section::Appearance);

        let quiet_hits = search_matches("quiet hours", &all);
        assert!(quiet_hits.iter().any(|e| e.target_key == "quiet-hours" && e.section == Section::General));
        let dnd_hits = search_matches("do not disturb", &all);
        assert!(dnd_hits.iter().any(|e| e.target_key == "quiet-hours" && e.section == Section::General));
    }

    #[test]
    fn view_layout_cards_render_and_dispatch_set_view_layout() {
        struct SettingsHost {
            mail: Mail,
            dispatched: Vec<Event>,
        }
        impl Host for SettingsHost {
            fn mail(&self) -> &Mail { &self.mail }
            fn send(&mut self, event: Event, _tx: &mut Tx) {
                self.dispatched.push(event.clone());
                let _ = self.mail.step(event, 0.0);
            }
            fn send_quiet(&mut self, event: Event) {
                self.dispatched.push(event.clone());
                let _ = self.mail.step(event, 0.0);
            }
            fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
            fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
            fn accounts(&self) -> &crate::accounts::Accounts { unreachable!() }
            fn mac(&self) -> crate::native::MacState { unreachable!() }
            fn send_when_read(&mut self, _: inbox_api::Key, _: Event, _: &mut Tx) {}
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
            fn settings_section(&self) -> Section { Section::Appearance }
            fn set_settings_section(&mut self, _: Section) {}
            fn settings_search(&self) -> &rune::TextEdit { unreachable!() }
            fn settings_search_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        }

        fn build_appearance(s: &SettingsHost, cx: &mut rune::Cx<SettingsHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            appearance_section::<SettingsHost>(&k, &s.mail, 640.0)
        }

        let mail = Mail::new(
            inbox_core::Settings::default(),
            inbox_core::time::LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        let mut rt = rune::Runtime::new(
            SettingsHost { mail, dispatched: Vec::new() },
            build_appearance,
            (720.0, 1200.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let click_key = |rt: &mut rune::Runtime<SettingsHost>, key: &str| {
            let el = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("expected element with key `{key}` to render"));
            let cx = el.rect[0] + el.rect[2] * 0.5;
            let cy = el.rect[1] + el.rect[3] * 0.5;
            rt.pointer_move(cx, cy);
            rt.pointer_down(cx, cy);
            rt.pointer_up(cx, cy);
            rt.frame(0.0);
        };

        assert!(
            rt.elements().iter().any(|e| e.key.as_deref() == Some("view-layout-Split")),
            "Split layout card should render in Appearance"
        );
        assert!(
            rt.elements().iter().any(|e| e.key.as_deref() == Some("view-layout-Zen")),
            "Always Zen layout card should render in Appearance"
        );

        click_key(&mut rt, "view-layout-Zen");
        assert_eq!(rt.state.mail.settings().view_layout, ViewLayout::Zen);
        assert!(matches!(rt.state.dispatched.last(), Some(Event::SetViewLayout(ViewLayout::Zen))));

        click_key(&mut rt, "view-layout-Split");
        assert_eq!(rt.state.mail.settings().view_layout, ViewLayout::Split);
        assert!(matches!(rt.state.dispatched.last(), Some(Event::SetViewLayout(ViewLayout::Split))));

        // Row layout segmented control: renders Auto / 2 lines / 1 line and dispatches SetRowLines.
        let click_radio = |rt: &mut rune::Runtime<SettingsHost>, label: &str| {
            let el = rt
                .elements()
                .into_iter()
                .find(|e| e.role == "radio" && e.label.as_deref() == Some(label))
                .unwrap_or_else(|| panic!("expected radio `{label}` to render"));
            let cx = el.rect[0] + el.rect[2] * 0.5;
            let cy = el.rect[1] + el.rect[3] * 0.5;
            rt.pointer_move(cx, cy);
            rt.pointer_down(cx, cy);
            rt.pointer_up(cx, cy);
            rt.frame(0.0);
        };

        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("row-lines")), "Row layout row should render in Appearance");
        for label in ["Auto", "2 lines", "1 line"] {
            assert!(
                rt.elements().iter().any(|e| e.role == "radio" && e.label.as_deref() == Some(label)),
                "Row layout option `{label}` should render"
            );
        }
        assert_eq!(rt.state.mail.settings().row_lines, RowLines::TwoLine);

        click_radio(&mut rt, "Auto");
        assert_eq!(rt.state.mail.settings().row_lines, RowLines::Auto);
        assert!(matches!(rt.state.dispatched.last(), Some(Event::SetRowLines(RowLines::Auto))));

        click_radio(&mut rt, "1 line");
        assert_eq!(rt.state.mail.settings().row_lines, RowLines::OneLine);
        assert!(matches!(rt.state.dispatched.last(), Some(Event::SetRowLines(RowLines::OneLine))));

        click_radio(&mut rt, "2 lines");
        assert_eq!(rt.state.mail.settings().row_lines, RowLines::TwoLine);
        assert!(matches!(rt.state.dispatched.last(), Some(Event::SetRowLines(RowLines::TwoLine))));
    }

    #[test]
    fn model_picker_curates_latest_per_family_and_offers_show_more() {
        let mk = |id: &str, name: &str| AiModelInfo {
            id: id.to_owned(),
            display_name: Some(name.to_owned()),
            created_at: None,
            recommended_triage: false,
            recommended_chat: false,
            sorts_only: false,
        };
        let models = vec![
            mk("claude-opus-4-7", "Claude Opus 4.7"),
            mk("claude-opus-4-1", "Claude Opus 4.1"),
            mk("claude-sonnet-4-6", "Claude Sonnet 4.6"),
            mk("claude-sonnet-4-5-20250929", "Claude Sonnet 4.5"),
            mk("claude-haiku-4-5", "Claude Haiku 4.5"),
            mk("claude-3-5-haiku-20241022", "Claude 3.5 Haiku"),
            mk("claude-fable-4-5", "Claude Fable 4.5"),
            mk("claude-fable-4-1", "Claude Fable 4.1"),
        ];

        // Collapsed (default): shows strictly 4 latest-per-family + separator + Show more (+4) + Custom.
        let (shown, entries, hidden) = model_picker_items(
            AiProviderId::Anthropic,
            &models,
            "claude-haiku-4-5",
            false,
            false,
        );
        assert_eq!(shown, "Claude Haiku 4.5");
        assert_eq!(hidden, 4);
        let item_ids: Vec<&str> = entries
            .iter()
            .filter_map(|e| match e {
                AiMenuEntry::Item(id, _, _) => Some(id.as_str()),
                AiMenuEntry::Separator => None,
            })
            .collect();
        assert_eq!(
            item_ids,
            vec![
                "claude-opus-4-7",
                "claude-sonnet-4-6",
                "claude-haiku-4-5",
                "claude-fable-4-5",
                TOGGLE_ALL_MODELS_SENTINEL,
                CUSTOM_MODEL_SENTINEL,
            ]
        );

        // Expanded: shows all 8 models + toggle back + Custom.
        let (_, expanded_entries, expanded_hidden) = model_picker_items(
            AiProviderId::Anthropic,
            &models,
            "claude-haiku-4-5",
            false,
            true,
        );
        assert_eq!(expanded_hidden, 4);
        let expanded_ids: Vec<&str> = expanded_entries
            .iter()
            .filter_map(|e| match e {
                AiMenuEntry::Item(id, _, _) => Some(id.as_str()),
                AiMenuEntry::Separator => None,
            })
            .collect();
        assert_eq!(expanded_ids.len(), 10);
        assert!(expanded_ids.contains(&"claude-3-5-haiku-20241022"));
    }

    #[test]
    fn modal_geometry_scales_reactively_across_window_sizes() {
        let safe_top = 28.0;
        let compact = modal_geometry(800.0, 600.0, safe_top, 0.0);
        let standard = modal_geometry(1216.0, 808.0, safe_top, 0.0);
        let large = modal_geometry(1920.0, 1200.0, safe_top, 0.0);

        // Modal dimensions grow smoothly from compact -> standard -> large within ergonomic bounds.
        assert!(compact.modal_w < standard.modal_w);
        assert!(standard.modal_w < large.modal_w);
        assert!(compact.modal_h < standard.modal_h);
        assert!(standard.modal_h < large.modal_h);

        // Ergonomic bounds & two-pane activation on desktop sizes.
        assert!(compact.two_pane);
        assert!(standard.two_pane);
        assert!(large.two_pane);
        assert!(compact.modal_w >= TWO_PANE_MIN_W && compact.modal_w <= MODAL_MAX_W);
        assert_eq!(large.modal_w, MODAL_MAX_W);
        assert_eq!(large.modal_h, MODAL_MAX_H);

        // Outer margins breathe with window size instead of staying rigidly constant.
        let compact_margin_x = (800.0 - compact.modal_w) * 0.5;
        let standard_margin_x = (1216.0 - standard.modal_w) * 0.5;
        let large_margin_x = (1920.0 - large.modal_w) * 0.5;
        assert!(compact_margin_x >= compact.pad_x);
        assert!(compact_margin_x < standard_margin_x);
        assert!(standard_margin_x < large_margin_x);

        let compact_margin_y = ((600.0 - safe_top) - compact.modal_h) * 0.5;
        let standard_margin_y = ((808.0 - safe_top) - standard.modal_h) * 0.5;
        let large_margin_y = ((1200.0 - safe_top) - large.modal_h) * 0.5;
        assert!(compact_margin_y >= compact.pad_y);
        assert!(compact_margin_y < standard_margin_y);
        assert!(standard_margin_y < large_margin_y);

        // Internal pane geometry scales cleanly with modal width.
        assert!(compact.sidebar_w < standard.sidebar_w);
        assert!(standard.sidebar_w < large.sidebar_w);
        assert!(compact.content_w < standard.content_w);
        assert!(standard.content_w < large.content_w);
    }

    #[test]
    fn modal_geometry_never_overflows_narrow_or_tiny_windows() {
        for (w, h) in [(320.0, 400.0), (500.0, 520.0), (680.0, 580.0), (900.0, 640.0)] {
            let safe_top = 28.0;
            let geo = modal_geometry(w, h, safe_top, 0.0);
            assert!(geo.modal_w <= w - geo.pad_x * 2.0 + 0.01, "width overflow at {w}x{h}");
            assert!(
                geo.modal_h <= (h - safe_top) - geo.pad_y * 2.0 + 0.01,
                "height overflow at {w}x{h}"
            );
            assert!(geo.modal_w > 0.0 && geo.modal_h > 0.0);
        }
        // Narrow window collapses to single-pane compact layout.
        let narrow = modal_geometry(560.0, 560.0, 28.0, 0.0);
        assert!(!narrow.two_pane);
        assert_eq!(narrow.sidebar_w, 0.0);
    }

    #[test]
    #[allow(clippy::expect_used, clippy::unwrap_used)]
    fn quiet_hours_controls_render_toggle_and_dispatch_schedule_changes() {
        struct GeneralHost {
            mail: Mail,
            mac: MacState,
            remote: crate::remote::Remote,
            dispatched: Vec<Event>,
        }
        impl Host for GeneralHost {
            fn mail(&self) -> &Mail { &self.mail }
            fn send(&mut self, event: Event, _tx: &mut Tx) {
                self.dispatched.push(event.clone());
                let _ = self.mail.step(event, 0.0);
            }
            fn send_quiet(&mut self, event: Event) {
                self.dispatched.push(event.clone());
                let _ = self.mail.step(event, 0.0);
            }
            fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
            fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
            fn accounts(&self) -> &crate::accounts::Accounts { unreachable!() }
            fn mac(&self) -> crate::native::MacState { self.mac.clone() }
            fn send_when_read(&mut self, _: inbox_api::Key, _: Event, _: &mut Tx) {}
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
            fn settings_section(&self) -> Section { Section::General }
            fn set_settings_section(&mut self, _: Section) {}
            fn settings_search(&self) -> &rune::TextEdit { unreachable!() }
            fn settings_search_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        }

        fn build_general(s: &GeneralHost, cx: &mut rune::Cx<GeneralHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, false, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            general_section::<GeneralHost>(&k, &s.mail, &s.mac, &s.remote, 640.0)
        }

        let mail = Mail::new(
            inbox_core::Settings::default(),
            inbox_core::time::LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        let mac = MacState {
            prefs: crate::native::Prefs::default(),
            permission: inbox_mac::Permission::Allowed,
            login: inbox_mac::LoginItem::Off,
            login_error: None,
            mail_links: inbox_mac::MailLinks::Unknown,
            update: crate::native::Update::Off,
        };
        let mut rt = rune::Runtime::new(
            GeneralHost { mail, mac, remote: crate::remote::Remote::default(), dispatched: Vec::new() },
            build_general,
            (720.0, 900.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);

        // Off by default: toggle renders, schedule rows are hidden.
        assert!(!rt.state.mail.settings().quiet_hours.enabled);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("quiet-hours-switch")));
        assert!(!rt.elements().iter().any(|e| e.key.as_deref() == Some("quiet-hours-start")));

        // Clicking the switch enables Quiet hours and reveals Hours + Days controls.
        let sw = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("quiet-hours-switch"))
            .expect("quiet-hours-switch");
        let (cx, cy) = (sw.rect[0] + sw.rect[2] * 0.5, sw.rect[1] + sw.rect[3] * 0.5);
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);

        assert!(rt.state.mail.settings().quiet_hours.enabled);
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("quiet-hours-start")));
        assert!(rt.elements().iter().any(|e| e.key.as_deref() == Some("quiet-hours-end")));

        // The new rows fade in where they stand; until then there's nothing drawn to click, and at
        // `frame(0.0)` no time passes for them to.
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }

        // Clicking Weekdays updates QuietHours.days via Event::SetQuietHours.
        let wd = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "radio" && e.label.as_deref() == Some("Weekdays"))
            .expect("Weekdays radio");
        let (wx, wy) = (wd.rect[0] + wd.rect[2] * 0.5, wd.rect[1] + wd.rect[3] * 0.5);
        rt.pointer_move(wx, wy);
        rt.pointer_down(wx, wy);
        rt.pointer_up(wx, wy);
        rt.frame(0.0);

        assert_eq!(rt.state.mail.settings().quiet_hours.days, QuietDays::Weekdays);
        assert!(matches!(
            rt.state.dispatched.last(),
            Some(Event::SetQuietHours(q)) if q.enabled && q.days == QuietDays::Weekdays
        ));
    }
}
