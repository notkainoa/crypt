//! Settings. Its pages, the first one and the search are in `pages.rs`; how the search understands
//! what is typed is in `finder.rs` and `words.rs`. Here is what they are built from: cards, switches
//! and choices, the AI's own rows (`ai_parts`), signatures, and the sheets below.
//!
//! Compact secondary dialogs (`Overlay::AddAccount`, `Overlay::Rule`, `Overlay::DeleteLabel`) keep
//! their focused single-column sheet in `sheet()` and `delete_dialog()`.

use inbox_api::{
    AiConfigPatch, AiConfigView, AiModelInfo, AiModelsSource, AiProviderId, AiTaskTier, AppleAiState, KeySource,
    ReasoningLevel, SidebarBucket, TriageCatchupScope, TriageRunMode, curated_latest_models,
    reasoning_description,
};
use inbox_core::settings::{RowLines, ThreadReadMode, ViewLayout};
use inbox_core::{Accent, Appearance, QuietDays, QuietHours, TextSize, Theme, ThemeId};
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

mod finder;
mod pages;
mod words;

use pages::ai_in_use;
pub(crate) use pages::sorting_sends;
pub use pages::{Section, section_for_key};
#[cfg(test)]
pub use pages::{not_everywhere, places};

/// Key for the Settings search input (recognized as a typing field in `app::typing`).
pub const SEARCH_KEY: &str = "settings-search";

/// Compact sheet width (Add account, Rule editor).
const SHEET_W: f32 = 560.0;
const ROW_H: f32 = 48.0;
/// Swatch press target: 32pt.
const TARGET: f32 = 32.0;

/// Host bridge for the AI's settings actions (`AiReq::*` + dedicated AI text fields),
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

#[derive(Default)]
struct AiSettingsUi {
    /// The AI chosen here that isn't ready yet: the list marks it and shows what it needs.
    setting_up: Option<AiProviderId>,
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
        u.setting_up = None;
    });
}

/// Surface fill for grouped setting cards inside the `i.page` content pane.
fn card_fill(dark: bool) -> Color {
    let i = theme::ink(dark);
    if dark { i.float } else { i.raised }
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

/// Quiet text button (Open themes folder, Reset shortcuts).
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
    let grid_w = content_w.max(200.0);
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
// Pieces of the pages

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
        .px(18.0)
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

/// Escape in a text field here goes one page back, as it does everywhere else in Settings. The page
/// doesn't hear a key while a field has it, and the dialog itself would close all of it.
pub fn field_escape<S: Host>(s: &mut S, ev: &rune::KeyEvent, _tx: &mut Tx) -> bool {
    ev.key == rune::Key::Escape && (s.cancel_remove() || s.remote_back())
}

/// The AI's rows, each for the page that shows it (`pages.rs`).
#[derive(Default)]
struct AiParts {
    /// The chosen provider's key or address.
    connection: Vec<El>,
    /// OpenCode's connection, which can also stand beside another provider.
    opencode: Option<El>,
    models: Vec<El>,
    /// How new the list of models is.
    status: Option<El>,
    /// How much it may do in a day.
    limit: Option<El>,
    /// How much is sorted, and sorting it again.
    again: Option<El>,
    accounts: Vec<El>,
    context: Option<El>,
    /// Where a sender's mail always goes, for the list of rules.
    learned: Vec<El>,
}

fn setting_up() -> Option<AiProviderId> {
    AI_UI.with(|u| u.borrow().setting_up)
}

/// What was being set up is over: Settings closed.
pub fn settings_closed() {
    AI_UI.with(|u| *u.borrow_mut() = AiSettingsUi::default());
}

/// Nothing half typed or said goes from one provider to the next.
fn fresh_ai_fields<S: AiSettingsHost>(s: &mut S, setting_up: Option<AiProviderId>) {
    *s.ai_key_input_edit() = TextEdit::new("").secure();
    *s.ai_custom_triage_model_edit() = TextEdit::new("");
    *s.ai_custom_chat_model_edit() = TextEdit::new("");
    s.ai_clear_status();
    AI_UI.with(|u| *u.borrow_mut() = AiSettingsUi { setting_up, ..AiSettingsUi::default() });
}

/// No AI at all: nothing asks one from now on. Its key and models are kept for when it is chosen again.
fn choose_no_ai<S: AiSettingsHost>(s: &mut S, tx: &mut Tx) {
    let marked = is_marked("opencode-row") || is_marked("ai-key");
    if marked {
        mark_section(None);
    }
    fresh_ai_fields(s, None);
    // (Kept also where nothing could be asked now: a key given later must not turn it round.)
    if s.mail().ai.config.as_ref().is_none_or(|c| !c.off) {
        s.ai_ask(AiReq::ConfigSet(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() }), tx);
        // It is disconnected with that.
        s.send(Event::OpenCodeLook, tx);
    }
}

/// An AI is chosen: it helps when asked, once it has what it needs. It never starts sorting by
/// itself here, whichever was on before: that is its own switch.
fn choose_ai<S: AiSettingsHost>(s: &mut S, next: AiProviderId, tx: &mut Tx) {
    if ai_in_use(s.mail()) == Some(next) && s.mail().ai.config.as_ref().is_some_and(|c| c.provider == next) {
        return fresh_ai_fields(s, None);
    }
    fresh_ai_fields(s, Some(next));
    // Models left out, so that those chosen for it before come back.
    s.ai_ask(AiReq::ConfigSet(AiConfigPatch { provider: Some(next), auto_triage: Some(false), ..AiConfigPatch::default() }), tx);
    s.ai_ask(AiReq::FetchModels { provider: next, force_refresh: false }, tx);
    if next == AiProviderId::OpenCode {
        // Whether it runs here wasn't looked at while no AI was chosen.
        s.send(Event::OpenCodeLook, tx);
    }
    if next.needs_key() {
        tx.focus_when_shown("ai-key-input", true);
    }
}

fn ai_parts<S: AiSettingsHost>(k: &Kit, mail: &Mail, content_w: f32) -> AiParts {
    let i = theme::ink(k.dark);
    let cfg = mail.ai.config.clone().unwrap_or_else(AiConfigView::default);
    let provider = cfg.provider;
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

    let mut parts = AiParts::default();

    // ── Card 1: Provider & Credentials ───────────────────────────────────────────────────────
    let mut provider_rows = Vec::new();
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
                        // (Nothing typed and nothing to go back to: the page's own Escape.)
                        rune::Key::Escape if s.ai_key_input_edit().text.is_empty() && !AI_UI.with(|u| u.borrow().editing_key) => field_escape(s, ev, tx),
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
                    rune::Key::Escape if s.ai_base_url_input_edit().text == saved_url_esc => field_escape(s, ev, tx),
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
        parts.opencode = Some(crate::parts::opencode::connection::<S>(k, mail, by_opencode));
    }
    parts.connection = provider_rows;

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
        let chosen_for = |id: &str, default: &str, else_say: &'static str| if id == default { "Chosen for you." } else { else_say };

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
        parts.status = Some(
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
            Some(if sorts_only { crate::words::OPENCODE_SORTS_ONLY } else { chosen_for(&triage_seed, provider.default_triage_model(), "Sorts mail and writes the short summaries.") }),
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
            Some(if free_only { crate::words::OPENCODE_FREE_ONLY } else if by_opencode && cfg.chat_model.is_empty() && !writers.is_empty() { crate::words::OPENCODE_PICK_WRITER } else { chosen_for(&chat_seed, provider.default_chat_model(), "Answers what you ask, sums up and drafts.") }),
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

        parts.models = model_rows;
    }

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

    let done = if triage_running {
        match (in_flight_total, pending_count) {
            (0, 0) => "Sorting…".to_owned(),
            (0, left) => format!("Sorting… {} left.", format_tokens(left)),
            (all, _) => format!("Sorting… {} of {}.", format_tokens(in_flight_done), format_tokens(all)),
        }
    } else if total_count > 0 && failed_count > 0 {
        format!("{} of {} sorted, {} failed. What you moved yourself stays.", format_tokens(triaged_count), format_tokens(total_count), format_tokens(failed_count))
    } else if total_count > 0 {
        format!("{} of {} sorted. What you moved yourself stays.", format_tokens(triaged_count), format_tokens(total_count))
    } else {
        "What you moved yourself stays.".to_owned()
    };
    let stopped = paused.then_some(pause_reason).flatten().filter(|r| *r != "off");
    let last = stopped.map(|r| match r {
        "budget" => "Stopped: it did as much as it may in a day.",
        "auth" => "Stopped: the AI's key isn't accepted.",
        "offline" => "Stopped while there is no connection.",
        "timeout" => "Stopped: the AI took too long to answer.",
        _ => "Stopped.",
    }).or(if triage_running { None } else { last_summary }).map(str::to_owned);
    let bar_w = (content_w - 36.0).max(120.0);
    let part = if in_flight_total > 0 { (in_flight_done as f32 / in_flight_total as f32).clamp(0.0, 1.0) } else { 0.0 };

    // One button, for as far back as "How far back" beside it says.
    let waiting = untriaged_count.saturating_add(failed_count);
    let again = ai_button::<S>(k, "ai-catchup-btn", if triage_running { "Sorting…" } else { "Sort…" }, false, false, triage_running, move |_s: &mut S, tx: &mut Tx| {
        let rest = if waiting > 0 { format!("Only what isn't sorted yet ({})", format_tokens(waiting)) } else { "Only what isn't sorted yet".to_owned() };
        let menu = PopupMenu::new().item(PopupItem::new("rest", rest)).item(PopupItem::new("all", "All of it again"));
        tx.popup_menu(menu, "ai-catchup-btn", move |s: &mut S, picked, tx| match picked {
            Some("rest") => s.send(Event::RunTriageInbox(TriageRunMode::CatchUp), tx),
            Some("all") => s.send(Event::RunTriageInbox(TriageRunMode::RetriageAll), tx),
            _ => {}
        });
    });
    parts.again = Some(
        col()
            .key("ai-catchup")
            .w_full()
            .px(18.0)
            .py(10.0)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(16.0)
                    .center_y()
                    .justify_between()
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(1.0)
                            .child(text("Sort older mail again").font(ty::CONTROL).color(if is_marked("ai-catchup") { i.accent } else { i.text }))
                            .child(text(done).key("ai-triage-headline").role("status").font(ty::META).color(i.muted).wrap().w_full())
                            .children(last.map(|l| text(l).key("ai-triage-subline").role(if stopped.is_some() { "alert" } else { "status" }).font(ty::META).color(if stopped.is_some() { k.c.danger.fg } else { i.muted }).wrap().w_full())),
                    )
                    .child(again),
            )
            .children(triage_running.then(|| meter(k, "ai-coverage", bar_w, part, false))),
    );

    // ── Daily Token Budget Row ───────────────────────────────────────────────────────────────
    let used = mail.ai.status.as_ref().map_or(cfg.daily_tokens_used, |st| st.daily_tokens_used);
    let cap = mail.ai.status.as_ref().map_or(cfg.daily_token_cap, |st| st.daily_token_cap).max(1);
    let frac = (used as f32 / cap as f32).clamp(0.0, 1.0);
    let cap_choices: [(u64, &str); 4] = [(50_000, "A little"), (150_000, "A normal amount"), (300_000, "A lot"), (500_000, "The most")];
    let mut cap_items: Vec<(String, String, bool)> = cap_choices.iter().map(|&(v, name)| (v.to_string(), name.to_owned(), v == cap)).collect();
    // A limit set another way (an agent's, an earlier version's) stays until another is chosen.
    if !cap_items.iter().any(|c| c.2) {
        cap_items.insert(0, (cap.to_string(), "As it is now".to_owned(), true));
    }
    let cap_shown = cap_items.iter().find(|c| c.2).map(|c| c.1.clone()).unwrap_or_default();
    let used_words = match (used, (frac * 100.0).floor() as u32) {
        (0, _) => "Nothing used today.".to_owned(),
        (_, 0) => "Under 1% used today.".to_owned(),
        (_, 100..) => "All of today's is used.".to_owned(),
        (_, n) => format!("{n}% used today."),
    };
    let cap_menu = ai_popup_button::<S>(
        k,
        "ai-token-cap-menu",
        "How much the AI may do in a day",
        cap_shown,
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
    // (Apple Intelligence is free and has none.)
    parts.limit = (provider != AiProviderId::AppleIntelligence).then(|| {
        col()
            .key("ai-usage-meter")
            .w_full()
            .px(18.0)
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
                            .gap(1.0)
                            .child(text("How much the AI may do in a day").font(ty::CONTROL).color(if is_marked("ai-usage-meter") { i.accent } else { i.text }))
                            .child(text(used_words).key("ai-usage-words").font(ty::META).color(i.muted)),
                    )
                    .child(cap_menu),
            )
            .child(meter(k, "ai-usage", bar_w, frac, frac >= 0.95))
    });

    // ── Card 5: Per-Account AI Toggle ────────────────────────────────────────────────────────
    if !mail.directory().accounts.is_empty() {
        let mut acct_rows = Vec::with_capacity(mail.directory().accounts.len());
        let sorts = |on: bool| match (on, cfg.auto_triage) {
            (false, _) => "The AI leaves it alone",
            _ if !provider.answers_questions() => "The AI reads it when you ask for a draft",
            _ if !provider.sorts_mail() => "The AI reads it when you ask",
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
                .children((enabled || pages::may_turn_on_account(mail)).then(|| toggle_switch::<S>(
                    k,
                    &format!("ai-account-{}", acct_id),
                    &if provider.sorts_mail() { format!("Sort {title} with AI") } else { format!("Let the AI read {title}") },
                    enabled,
                    move |s, next_enabled, tx| {
                        let patch = AiConfigPatch {
                            set_account_enabled: Some((acct_for_toggle.clone(), next_enabled)),
                            from_now: next_enabled && provider == AiProviderId::OpenCode,
                            ..AiConfigPatch::default()
                        };
                        let patch = pages::for_whom(s.mail(), patch);
                        s.ai_ask(AiReq::ConfigSet(patch), tx);
                        s.ai_ask(AiReq::Status, tx);
                    },
                )));
            acct_rows.push(card_row(
                k,
                &format!("ai-account-row-{}", acct_id),
                &title,
                Some(&desc),
                toggle_control,
                false,
            ));
        }
        parts.accounts = acct_rows;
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
            .label("What the AI knows about you")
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
                if ev.key == rune::Key::Escape && s.ai_personal_context_edit().text != saved_ctx_esc {
                    *s.ai_personal_context_edit() = TextEdit::new(&saved_ctx_esc);
                    return true;
                }
                field_escape(s, ev, tx)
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
                    .child(
                        text("Say who you are, which senders matter most, and how you like your mail sorted. The AI reads this with your mail.")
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
                        if saving_config { "Saving…" } else { "Save" },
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
        parts.context = Some(context_row);
    }

    for (idx, rule) in mail.ai.rules.iter().enumerate() {
        let dest = match (rule.bucket, rule.section) {
            (SidebarBucket::Home, Some(sec)) => sec.label().to_owned(),
            (SidebarBucket::Home, None) => "the inbox".to_owned(),
            (bucket, _) => bucket.label().to_owned(),
        };
        let some = !rule.shape.is_empty() && rule.shape != "*" && !rule.shape.eq_ignore_ascii_case("any");
        let what = if some { format!("{} (“{}”)", rule.sender, rule.shape) } else { rule.sender.clone() };
        let why = if rule.source.eq_ignore_ascii_case("user") { "You said so." } else { "Learned from what you do." };
        let (acct, sender, shape) = (rule.account.clone(), rule.sender.clone(), rule.shape.clone());
        let remove = ai_button::<S>(k, &format!("ai-rule-del-{idx}"), "Remove", false, false, false, move |s, tx| {
            s.ai_ask(AiReq::DeleteRule { account: acct.clone(), sender: sender.clone(), shape: shape.clone() }, tx);
        })
        .label(format!("Remove rule for {}", rule.sender));
        parts.learned.push(
            row()
                .key(format!("ai-rule-{idx}"))
                .role("listitem")
                .w_full()
                .min_h(48.0)
                .pl(12.0)
                .py(4.0)
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(format!("Mail from {what} always goes to {dest}")).font(ty::UI).color(i.text).wrap().w_full())
                        .child(text(why).font(ty::META).color(i.muted)),
                )
                .child(remove),
        );
    }

    parts
}

/// A thin bar, filled as far as `part` (0 to 1).
fn meter(k: &Kit, key: &str, w: f32, part: f32, full: bool) -> El {
    let i = theme::ink(k.dark);
    el()
        .key(format!("{key}-track"))
        .w(w)
        .h(5.0)
        .radius(2.5)
        .fill(i.well)
        .child(el().key(format!("{key}-fill")).w((w * part).round().max(if part > 0.0 { 4.0 } else { 0.0 })).h(5.0).radius(2.5).fill(if full { k.c.danger.fg } else { i.accent }))
        .a11y_hidden()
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

/// Whether there are Contacts to take senders' pictures from.
const HAS_CONTACTS: bool = cfg!(target_os = "macos");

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
        .on_press(|s: &mut S| pages::close(s));
    k.interactive(b)
}

/// All of Settings goes, from a sheet in its place (`parts::phone`).
pub(super) fn close_all<S: Host>(s: &mut S) {
    pages::close(s);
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
    phone: &crate::phone::Phone,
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
            pages::sheet::<S>(k, mail, accounts, mac, composer, remote, phone, servers, section, search, width, height, layer, agents);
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
                .on_input_key(field_escape::<S>)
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

#[cfg(test)]
mod tests {
    use super::*;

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

}
