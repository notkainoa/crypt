//! Split view: the list keeps a column at the window's start and the conversation reads beside
//! it, as iCloud Mail and Outlook lay a window out, in Crypt's own flat surfaces. Zen
//! (shell/zen.rs) stays the default; Settings › Appearance › View, the \\ key, ⌘K and the
//! band's last button switch between them.
//!
//! - One band over both columns, Zen's own, on the canvas: the unread count, the inbox's splits
//!   centred on the window, and at its end the actions of the conversation beside the list and
//!   the view key. No second bar.
//! - One tray (`theme::depth`): both columns are in it, one hairline between them, so the frame
//!   is Zen's own and stands still as the arrangement changes.
//! - The list's column: two lines a conversation (parts/rows/split_row.rs), the days' headings
//!   held at its top, every key and the pointer as on the full-width list. Its width is the
//!   person's (the divider drags, `SPLIT_WIDTH_MIN..=SPLIT_WIDTH_MAX`; a double press puts it
//!   back), kept with their settings.
//! - The reader: the conversation a row's choice put there (mail/splitview.rs), cut to the next
//!   as the keys move, or one quiet line while nothing is chosen.
//! - A window narrower than `SPLIT_FROM` lays out as Zen and comes back to Split when it's wide
//!   again: nothing here is ever squeezed.
//!
//! Everything is drawn from the design system (`theme::ink`, `theme::ty`, `theme::frame`,
//! `theme::depth`'s tray and `theme::craft`'s keys), so a new look reaches it without a change
//! here.

use inbox_core::settings::{SPLIT_FROM, SPLIT_WIDTH, SPLIT_WIDTH_MAX, SPLIT_WIDTH_MIN};
use rune::{El, Tx, col, el, text};
use rune_kit::Kit;

use super::{Chrome, zen};
use crate::app::App;
use crate::host::Host as _;
use crate::layout::Layout;
use crate::mail::Event;
use crate::parts::{compose, thread};
use crate::theme::{self, frame as f, ty};

/// The divider's key (its handle takes the drag).
pub const DIVIDER_KEY: &str = "split-divider";
/// The straight vertical hairline inside the divider for floating-tray themes.
pub const RULE_KEY: &str = "split-rule";
/// The reader's column.
pub const READER_KEY: &str = "split-reader";
/// The reader pane's clipped interior (inset `1pt` on top and left inside the framed border,
/// mounted only for flush-canvas themes like `T3 Code`).
pub const READER_CONTENT_KEY: &str = "split-reader-content";
/// The reader pane's framed top+left border overlay with rounded top-left corner (mounted only
/// for flush-canvas themes like `T3 Code`).
pub const READER_FRAME_KEY: &str = "split-reader-frame";
/// The band's view button.
pub const TOGGLE_KEY: &str = "view-layout";
/// The most of the window the list's column takes, so the reader always has its measure.
const LIST_SHARE: f32 = 0.42;
/// How far to each side of the rule the divider takes the pointer.
const GRIP: f32 = 4.0;
/// A hairline: the tray's edge, and the rule (or reader frame border) between the two columns.
const EDGE: f32 = 1.0;
/// Top-left corner radius of Split View's framed reader pane in flush-canvas themes (`T3 Code`),
/// concentric with the reader's top-left `<` back button and matching `theme::depth::SHEET`.
pub const READER_CORNER: f32 = theme::depth::SHEET;

/// Styling spec for Split View's framed reader pane, strictly scoped to flush-canvas themes
/// (`Theme::T3Code`): `1pt` top + left border (`i.edge`), `0pt` right + bottom, rounded top-left
/// corner (`READER_CORNER`), concentric clipped interior. Floating-tray themes (`OpenCode`,
/// `Soft`, `Avec`) return `None` and keep the original floating tray + straight vertical
/// `split-rule` divider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ReaderFrameStyle {
    pub corners: [f32; 4],
    pub content_corners: [f32; 4],
    pub border_sides: [f32; 4],
    pub border_color: rune::Color,
}

pub(crate) fn reader_frame_style(dark: bool) -> Option<ReaderFrameStyle> {
    if !theme::depth::flush_canvas() {
        return None;
    }
    let i = theme::ink(dark);
    Some(ReaderFrameStyle {
        corners: [READER_CORNER, 0.0, 0.0, 0.0],
        content_corners: [(READER_CORNER - EDGE).max(0.0), 0.0, 0.0, 0.0],
        border_sides: [EDGE, 0.0, 0.0, EDGE],
        border_color: i.edge,
    })
}

/// Split view is what the window shows this frame.
/// Only while a conversation is shown: with nothing chosen the window is Zen's full-width list.
pub fn active(s: &App) -> bool {
    s.mail.split_on() && s.mail.split_key().is_some()
}

/// The window is wide enough for Split view (the frame's width, text size counted).
pub fn fits(width: f32) -> bool {
    width >= SPLIT_FROM
}

/// The window was laid out `width` wide: where that crosses Split view's width while Split is
/// chosen, the other arrangement takes the window in one frame, nothing in it fading or
/// springing across. Returns `true` when `split_fits` changed.
pub fn resized(s: &mut App, width: f32, tx: &mut Tx) -> bool {
    let fits = fits(width);
    if s.split_fits.replace(Some(fits)) != Some(fits) {
        tx.instant();
        true
    } else {
        false
    }
}

/// What the tray holds, in a window this wide: the tray (zen::arrange) less its hairline
/// either side.
fn held_width(s: &App, window: f32) -> f32 {
    let inset = if theme::depth::flush_canvas() { 0.0 } else { EDGE };
    (zen::arrange(s, window).main - 2.0 * inset).max(0.0)
}

/// The list column's width in a window this wide: the person's (or where the divider is being
/// dragged to), never more of the tray than leaves the reader its room.
pub fn list_width(s: &App, window: f32) -> f32 {
    let chosen = s.split_drag.get().unwrap_or(f32::from(s.mail.settings().split_width));
    let most = (held_width(s, window) * LIST_SHARE).floor().clamp(f32::from(SPLIT_WIDTH_MIN), f32::from(SPLIT_WIDTH_MAX));
    chosen.clamp(f32::from(SPLIT_WIDTH_MIN), most).round()
}

/// The reader's width beside it: what the tray holds, less the list and the hairline between.
pub fn reader_width(s: &App, window: f32) -> f32 {
    (held_width(s, window) - list_width(s, window) - EDGE).max(1.0)
}

/// The band's view key: gone. Split shows itself whenever a conversation is open; the band's
/// last control is the search bar instead (dock::search_bar).
pub fn toggle(_s: &App, _k: &Kit) -> Option<El> {
    None
}

/// Returns `(slot_width, layer_opacity)` for the top-bar `Ask ⌘K` search pill at slide progress
/// `open_t` (`0.0` = Ask closed, `1.0` = Ask fully open), sized for `search_w`. Collapsing the
/// slot width linearly in sync with `open_t` makes `Compose` glide monotonically while fading the
/// pill out early so two `Ask` boxes never appear side-by-side during close.
pub(crate) fn ask_search_slot_metrics_for(open_t: f32, has_compose: bool, search_w: f32) -> (f32, f32) {
    let t = open_t.clamp(0.0, 1.0);
    let gap = if has_compose { 6.0 } else { 0.0 };
    let full_w = search_w + gap;
    if t <= 0.001 {
        (full_w, 1.0)
    } else if t >= 0.999 {
        (0.0, 0.0)
    } else {
        let shown_w = (full_w * (1.0 - t)).round();
        let opacity = (1.0 - t * 1.45).clamp(0.0, 1.0);
        (shown_w, opacity)
    }
}

#[cfg(test)]
pub(crate) fn ask_search_slot_metrics(open_t: f32, has_compose: bool) -> (f32, f32) {
    ask_search_slot_metrics_for(open_t, has_compose, super::dock::search_wide(false))
}

/// Rest mail pane width (full window width minus docked left sidebar) so the top-bar `Ask ⌘K`
/// pill adapts smoothly to narrow/compact windows without wobbling during Ask slide-over glides.
fn band_search_width(s: &App) -> f32 {
    let side = crate::parts::sidebar::shown_width(&s.mail).round();
    let avail_mail_w = (f::window_width() - side).max(0.0);
    super::dock::band_search_fit(avail_mail_w)
}

/// What ends the list's band: Compose and the Ask button (reader controls—icon-only Back and
/// Previous/Next steppers—live inside the Split view reader pane's own top row).
///
/// The Ask button collapses and fades in lockstep with `unified_sidebar::slide_progress` so
/// Compose glides monotonically (never teleporting rightward on frame 1) and two Ask boxes never
/// appear side-by-side while the sidebar closes.
pub fn band_tail(s: &App, k: &Kit) -> Vec<El> {
    let mut out = Vec::new();
    // A narrow window on a computer keeps both, whatever its text size: only a finger has none.
    if !f::finger() && !s.mail.directory().none() {
        let compose = crate::parts::sidebar::can_compose(&s.mail).then(|| compose_button(k));
        let has_compose = compose.is_some();
        let gap = if has_compose { 6.0 } else { 0.0 };
        let open_t = crate::parts::unified_sidebar::slide_progress(s.mail.unified_chat.open);
        let search_w = band_search_width(s);
        let (shown_w, opacity) = ask_search_slot_metrics_for(open_t, has_compose, search_w);
        if let Some(c) = compose {
            out.push(c);
        }
        if shown_w > 0.0 {
            let bar = super::dock::search_bar_width(k, search_w).ml(gap);
            let mut slot = rune::row()
                .key("band-search-slot")
                .w(shown_w)
                .h(f::target())
                .min_w(0.0)
                .center_y()
                .transition(rune::Transition::none())
                .instant_changes();
            if open_t > 0.001 {
                slot = slot.clip_rounded(0.0).layer_opacity(opacity).inert();
            }
            out.push(slot.child(bar));
        }
    }
    out
}

/// What `band_tail` takes at the band's end, near enough: Compose and the Ask button
/// (zen.rs `line_room` leaves the rest to the screener's line).
pub fn tail_wide(s: &App) -> f32 {
    if f::finger() || s.mail.directory().none() {
        return 0.0;
    }
    let has_compose = crate::parts::sidebar::can_compose(&s.mail);
    let open_t = crate::parts::unified_sidebar::slide_progress(s.mail.unified_chat.open);
    let compose = if has_compose { f::target() } else { 0.0 };
    let (ask, _) = ask_search_slot_metrics_for(open_t, has_compose, band_search_width(s));
    compose + ask
}

/// Nothing chosen: one quiet line on the reader's optical centre.
fn nothing(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let words = crate::words::NOTHING_CHOSEN;
    col()
        .key("split-empty")
        .w_full()
        .h_full()
        .center()
        .pb(80.0)
        .transition(rune::Transition::none())
        .child(text(words).font(ty::UI).color(i.faint).role("status").label(words))
}

/// The reader's column: a new message while one is written, the conversation a row's choice
/// put beside the list, or the quiet line. Whatever comes takes the last one's place in one
/// frame; nothing in it fades or moves as the keys step through the list.
///
/// - Floating-tray themes (`OpenCode`, `Soft`, `Avec`, `frame == None`): plain column sitting
///   beside the straight vertical `split-rule` hairline inside the floating tray.
/// - Flush-canvas theme (`T3 Code`, `frame == Some(style)`): framed with a crisp `1pt` top + left
///   border and a `16pt` rounded top-left corner (`READER_CORNER`), with `0pt` right/bottom
///   border. The interior content clips concentrically `1pt` inside the frame and paints an opaque
///   `.fill(i.page)` so frosted sticky controls (`backdrop_blur`) inside the isolated clipped
///   layer never bloom.
fn reader(s: &App, k: &Kit, x: f32, width: f32, frame: Option<ReaderFrameStyle>) -> El {
    let mail = &s.mail;
    let look = if mail.on_feed() { Layout::Column.feed() } else { Layout::Column.reader() };
    let body = if mail.composing_new() {
        compose::new_page::<App>(k, mail, &s.composer, look)
    } else if let Some(key) = mail.split_key() {
        thread::thread_view::<App>(k, mail, &s.html, &s.composer, key, look)
    } else {
        nothing(k)
    };
    let top = zen::reader_top(s, k, true, None).filter(|_| mail.split_key().is_some() || mail.composing_new());
    let reader_body = col().key("reader-body").w_full().grow(1.0).min_h(0.0).child_exit(rune::Transition::none()).child(body);
    let Some(style) = frame else {
        return col()
            .key(READER_KEY)
            .role("region")
            .label("Conversation")
            .absolute(x, 0.0)
            .w(width)
            .h_full()
            .min_h(0.0)
            .transition(rune::Transition::none())
            .instant_changes()
            // Icon-only Back (`<`) on top-left and prev/next (`↑`/`↓`) steppers on top-right.
            .children(top)
            .child(reader_body);
    };
    let i = theme::ink(k.dark);
    let content = col()
        .key(READER_CONTENT_KEY)
        .pin(Some(EDGE), Some(EDGE), Some(0.0), Some(0.0))
        .min_h(0.0)
        .clip_corners(style.content_corners)
        .fill(i.page)
        .transition(rune::Transition::none())
        .instant_changes()
        // Icon-only Back (`<`) on top-left and prev/next (`↑`/`↓`) steppers on top-right.
        .children(top)
        .child(reader_body);
    let border = el()
        .key(READER_FRAME_KEY)
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .corners(style.corners)
        .border_sides(style.border_sides, style.border_color)
        .transition(rune::Transition::none())
        .instant_changes()
        .inert()
        .a11y_hidden();
    el().key(READER_KEY)
        .role("region")
        .label("Conversation")
        .absolute(x, 0.0)
        .w(width)
        .h_full()
        .min_h(0.0)
        .transition(rune::Transition::none())
        .instant_changes()
        .child(content)
        .child(border)
}

/// The divider between list and reader, and the strip round it that takes the drag:
/// the list's column follows the pointer, and its width is kept as the button comes up (Escape
/// puts it back). A double press puts the column back to the width it comes with.
///
/// - Floating-tray themes (`framed == false`): mounts the straight vertical `split-rule` hairline
///   (`i.tray_edge`) from `y = 0` to the tray bottom.
/// - Flush-canvas theme (`framed == true`, `T3 Code`): invisible drag strip along the framed
///   reader pane's straight left edge starting below the `16pt` top-left corner curve.
fn divider(k: &Kit, chrome: Chrome, x: f32, framed: bool) -> El {
    let window = chrome.width;
    let base = if framed {
        el().key(DIVIDER_KEY)
            .role("separator")
            .label("Resize the list")
            .pin(Some(x - GRIP), Some(READER_CORNER), None, Some(0.0))
            .w(2.0 * GRIP + EDGE)
    } else {
        let i = theme::ink(k.dark);
        el().key(DIVIDER_KEY)
            .role("separator")
            .label("Resize the list")
            .absolute(x - GRIP, 0.0)
            .w(2.0 * GRIP + EDGE)
            .h_full()
            .child(el().key(RULE_KEY).absolute(GRIP, 0.0).w(EDGE).h_full().fill(i.tray_edge).a11y_hidden())
    };
    base.cursor(rune::Cursor::ResizeColumn)
        .transition(rune::Transition::none())
        .instant_changes()
        .on_drag(move |s: &mut App, d: &mut rune::Drag, tx: &mut Tx| match d.phase {
            rune::Phase::Down => d.data = list_width(s, window),
            rune::Phase::Move => {
                s.split_drag.set(Some(d.data + d.dx));
                // The columns follow the pointer in its own frame.
                tx.instant();
            }
            rune::Phase::Up => {
                let dragged = s.split_drag.take();
                if let Some(to) = dragged.filter(|_| !d.cancelled()) {
                    s.split_drag.set(Some(to));
                    let points = list_width(s, window);
                    s.split_drag.set(None);
                    s.send(Event::SetSplitWidth(points as u16), tx);
                }
                tx.instant();
            }
        })
        .on_double_press_tx(|s: &mut App, tx: &mut Tx| {
            s.split_drag.set(None);
            s.send(Event::SetSplitWidth(SPLIT_WIDTH), tx);
            tx.instant();
        })
}

/// The window in Split view (zen::view hands over once the first run's pages are done): Zen's
/// frame exactly (the band on the canvas, the tray a gutter in from the window), with the tray
/// holding the list's column, a hairline and the reader instead of one or the other.
pub fn view(s: &App, k: &Kit, chrome: Chrome) -> El {
    let a = zen::arrange(s, chrome.width);
    let list_w = list_width(s, chrome.width);
    let reader_w = reader_width(s, chrome.width);
    // Both columns are laid out for the widths they have this frame.
    s.mail.set_list_pane_width(list_w);
    crate::parts::rows::split_row::set_pane_width(list_w);
    thread::set_pane_now(Some(reader_w));
    // Zen's band over both columns, first in the tree for the keys and painted over the panes.
    let band = zen::band_over(zen::list_band_for(s, k, a, chrome)).map(|b| zen::place_band(b, a.main, &s.mail).paint_order(1));
    let head = zen::tray_top(chrome.height);
    let flush = theme::depth::flush_canvas();
    let side_open = chrome.side > 0.0;
    let gutter = theme::depth::outer_gutter();
    // The tray (tier 1) and what it holds, matching `zen::view` (flush-canvas for T3 Code,
    // floating inset tray for OpenCode, Soft, and Avec).
    let ground = if flush {
        theme::depth::flush_tray(el().key("tray").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).transition(rune::Transition::none()).instant_changes(), k.dark, side_open).a11y_hidden()
    } else {
        theme::depth::tray(el().key("tray").pin(Some(0.0), Some(head), Some(0.0), Some(0.0)).transition(rune::Transition::none()).instant_changes(), k.dark).a11y_hidden()
    };
    let list = col().key("split-list").absolute(0.0, 0.0).w(list_w).h_full().min_h(0.0).transition(rune::Transition::none()).instant_changes().child(zen::list_pane(s, k, chrome, false));
    let frame_style = reader_frame_style(k.dark);
    let held = if let Some(style) = frame_style {
        el().key("tray-held")
            .pin(Some(0.0), Some(head), Some(0.0), Some(0.0))
            .clip_rounded(0.0)
            .transition(rune::Transition::none())
            .instant_changes()
            .child(list)
            .child(reader(s, k, list_w, reader_w + EDGE, Some(style)))
            .child(divider(k, chrome, list_w, true))
    } else {
        el().key("tray-held")
            .pin(Some(EDGE), Some(head + EDGE), Some(EDGE), Some(EDGE))
            .clip_rounded(theme::depth::TRAY - EDGE)
            .transition(rune::Transition::none())
            .instant_changes()
            .child(list)
            .child(reader(s, k, list_w + EDGE, reader_w, None))
            .child(divider(k, chrome, list_w, false))
    };
    let main = el().key("main").w(a.main).h_full().min_w(0.0).transition(rune::Transition::none()).instant_changes().children(band).child(ground).child(held);
    // The canvas (tier 0) is the window's own fill (shell/mod.rs).
    rune::row()
        .key("split")
        .w_full()
        .h_full()
        .px(gutter)
        .pb(if flush { f::safe()[2] } else { gutter + f::safe()[2].min(gutter) })
        .transition(rune::Transition::none())
        .instant_changes()
        .child(main)
}

/// New message in the band, before search: the pencil bare, as the sidebar's button and the
/// folders' glyph are at the band's start, so search's field is the band's only box; a quiet
/// fill under the pointer.
pub(super) fn compose_button(k: &Kit) -> El {
    let i = crate::theme::ink(k.dark);
    let hotkey = crate::keybindings::primary_key("compose", inbox_core::Hotkey::plain(inbox_core::Key::Char('c')));
    let b = rune::row()
        .key("band-compose")
        .role("button")
        .label("New message")
        .help(crate::parts::tooltip::unless_touch(crate::parts::tooltip::with_hotkey("New message", &hotkey)))
        .shortcut_hint(crate::keys::label(&hotkey))
        .size(f::target(), f::target())
        .center()
        .radius(8.0)
        .hover(i.hover)
        .press(i.pressed)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(crate::theme::motion::HOVER_IN, crate::theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(rune::icon(&crate::icons::COMPOSE, 16.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::Compose(crate::compose::Mode::New), tx));
    k.interactive(crate::theme::craft::press(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_core::Theme;

    #[test]
    fn split_reader_frame_is_strictly_scoped_to_t3code() {
        // T3 Code (Dark & Light): flush canvas + 16pt rounded top-left framed reader border
        // (1pt top + left, 0pt right/bottom).
        for dark in [true, false] {
            theme::set(theme::Look { dark, theme: theme::ThemeRef::built_in(Theme::T3Code), accent: Theme::T3Code.accent(), contrast: false, dates: (0, 0) });
            assert!(theme::depth::flush_canvas(), "T3 Code must enable flush_canvas (dark={dark})");
            let style = reader_frame_style(dark).expect("T3 Code must use framed Split View reader border");
            assert_eq!(style.corners, [READER_CORNER, 0.0, 0.0, 0.0]);
            assert_eq!(style.content_corners, [READER_CORNER - EDGE, 0.0, 0.0, 0.0]);
            assert_eq!(style.border_sides, [EDGE, 0.0, 0.0, EDGE]);
            assert!(style.border_color.a > 0.0, "T3 Code reader border must be visible (dark={dark})");
        }

        // OpenCode, Soft, and Avec (Dark & Light): keep floating tray chrome and original
        // straight vertical Split View divider (NO framed rounded reader border).
        for base in [Theme::OpenCode, Theme::Soft, Theme::Avec] {
            for dark in [true, false] {
                theme::set(theme::Look { dark, theme: theme::ThemeRef::built_in(base), accent: base.accent(), contrast: false, dates: (0, 0) });
                assert!(!theme::depth::flush_canvas(), "{} must keep flush_canvas == false (dark={dark})", base.name());
                assert_eq!(reader_frame_style(dark), None, "{} (dark={dark}) must not mount framed rounded Split View reader border", base.name());
            }
        }

        theme::set(theme::Look::default());
    }

    #[test]
    fn split_layout_mounts_framed_border_only_for_t3code_and_straight_rule_for_existing_themes() {
        use rune::{Cx, Env, Runtime};

        struct SplitHost {
            base: Theme,
            dark: bool,
        }

        fn split_host_view(s: &SplitHost, _cx: &mut Cx<SplitHost>) -> El {
            theme::set(theme::Look { dark: s.dark, theme: theme::ThemeRef::built_in(s.base), accent: s.base.accent(), contrast: false, dates: (0, 0) });
            let i = theme::ink(s.dark);
            let list_w = 340.0;
            let reader_w = 1000.0 - list_w - EDGE;
            if let Some(style) = reader_frame_style(s.dark) {
                let content = col()
                    .key(READER_CONTENT_KEY)
                    .pin(Some(EDGE), Some(EDGE), Some(0.0), Some(0.0))
                    .clip_corners(style.content_corners)
                    .fill(i.page);
                let border = el()
                    .key(READER_FRAME_KEY)
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .corners(style.corners)
                    .border_sides(style.border_sides, style.border_color)
                    .inert()
                    .a11y_hidden();
                let reader = el()
                    .key(READER_KEY)
                    .absolute(list_w, 0.0)
                    .w(reader_w + EDGE)
                    .h_full()
                    .child(content)
                    .child(border);
                let div = el()
                    .key(DIVIDER_KEY)
                    .pin(Some(list_w - GRIP), Some(READER_CORNER), None, Some(0.0))
                    .w(2.0 * GRIP + EDGE);
                el().key("tray-held").w(1000.0).h(700.0).child(reader).child(div)
            } else {
                let reader = col().key(READER_KEY).absolute(list_w + EDGE, 0.0).w(reader_w).h_full();
                let div = el()
                    .key(DIVIDER_KEY)
                    .absolute(list_w - GRIP, 0.0)
                    .w(2.0 * GRIP + EDGE)
                    .h_full()
                    .child(el().key(RULE_KEY).absolute(GRIP, 0.0).w(EDGE).h_full().fill(i.tray_edge).a11y_hidden());
                el().key("tray-held").w(1000.0).h(700.0).child(reader).child(div)
            }
        }

        for base in Theme::ALL {
            for dark in [true, false] {
                let mut rt = Runtime::new(
                    SplitHost { base, dark },
                    split_host_view,
                    (1000.0, 700.0),
                    Env { scale: 2.0, system_dark: dark },
                );
                rt.frame(0.0);
                let elements = rt.elements();
                let find = |k: &str| elements.iter().find(|e| e.key.as_deref() == Some(k));
                let reader = find(READER_KEY).unwrap_or_else(|| panic!("missing reader for {}", base.name()));
                let div = find(DIVIDER_KEY).unwrap_or_else(|| panic!("missing divider for {}", base.name()));
                if base == Theme::T3Code {
                    let content = find(READER_CONTENT_KEY).expect("T3 Code must mount framed reader content");
                    let frame = find(READER_FRAME_KEY).expect("T3 Code must mount framed reader border");
                    assert!(find(RULE_KEY).is_none(), "T3 Code must not mount straight split-rule");
                    assert_eq!(frame.rect, reader.rect, "frame overlay must match reader bounds");
                    assert_eq!(content.rect[0], reader.rect[0] + EDGE, "content must inset 1pt inside left border");
                    assert_eq!(content.rect[1], reader.rect[1] + EDGE, "content must inset 1pt inside top border");
                    assert_eq!(content.rect[2], reader.rect[2] - EDGE);
                    assert_eq!(content.rect[3], reader.rect[3] - EDGE);
                    assert_eq!(div.rect[0], reader.rect[0] - GRIP);
                    assert_eq!(div.rect[1], READER_CORNER);
                } else {
                    assert!(find(READER_FRAME_KEY).is_none(), "{} must not mount framed reader border", base.name());
                    assert!(find(READER_CONTENT_KEY).is_none(), "{} must not mount framed reader content clip", base.name());
                    let rule = find(RULE_KEY).unwrap_or_else(|| panic!("{} must mount straight split-rule hairline", base.name()));
                    assert_eq!(div.rect[1], 0.0, "{} divider must start at y=0", base.name());
                    assert_eq!(div.rect[3], 700.0, "{} divider must span full height", base.name());
                    assert_eq!(rule.rect, [340.0, 0.0, EDGE, 700.0], "{} split-rule must span full height between list and reader", base.name());
                    assert_eq!(reader.rect[0], 340.0 + EDGE, "{} reader must start right after split-rule", base.name());
                }
            }
        }

        theme::set(theme::Look::default());
    }
}

