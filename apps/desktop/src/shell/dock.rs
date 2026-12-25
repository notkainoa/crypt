//! The floating bar at the list's foot: the way into the command menu, and what's done to the
//! conversations picked (Ryan, 2026-12-02: "our actions bar should be a floating thing down
//! here, and when you press ⌘K it floats up and expands into the ⌘K workflow").
//!
//! At rest it asks "Search or run a command", with ⌘K, and the agents' commands (OpenCode) for
//! the conversation under the keys; with conversations picked it's the selection's actions
//! (places.rs `selection_bar`). ⌘K, or a press on it, opens the command palette at the window's
//! top (parts/commands.rs); the bar is the hint, not the palette's own shape (Ryan, 2026-12-02).
//! Flat, edged, a shadow under it, nothing else.

use rune::{El, Tx, col, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::app::App;
use crate::host::Host;
use crate::mail::{Event, Item, Mail, Overlay};
use crate::parts::keycap;
use crate::theme::{self, frame as f, ty};

/// The bar's height, and how far it floats over the window's foot.
const HEIGHT: f32 = 32.0 + 2.0 * INSET;
/// From the window's foot: the canvas's gutter and the bar's own corner over the tray's edge.
const FOOT: f32 = theme::depth::GUTTER + RADIUS;
/// Its inset round what's in it, and its corners: its keys' and that inset (theme::depth).
const INSET: f32 = theme::depth::FLOAT_INSET;
const RADIUS: f32 = theme::depth::FLOAT;

/// How the bar and what's in it come and go: the calm curve of Rune's default fade (Kit's
/// SETTLE: critically damped, no bounce, the exit a fifth shorter), quicker. SETTLE's 0.3 s
/// settled in 33 frames (275 ms), over the 250 ms motion budget, as ⌘K closed, picks cleared and
/// a conversation went back to the list (polish gate `motion`: cmdk, select, open-thread). These
/// settle in about 22 frames and 18 (the ⌘K palette's swoop, which the bar gives way to, runs
/// the same).
pub const FADE: rune::Spring = rune::Spring::new(0.2, 0.0);
pub const FADE_EXIT: rune::Spring = rune::Spring::new(0.16, 0.0);

/// The fade every part of the bar that comes or goes takes: the bar, its rest and picks
/// contents as they take each other's place, the agents' commands, and the picks' buttons that
/// depend on what's picked.
pub fn fade() -> rune::Transition {
    rune::Transition::opacity().springs(rune::SpringPair::new(FADE, FADE_EXIT))
}

/// Whether the bar is out: over the list (not a conversation, which ends in its reply, nor a new
/// message), with nothing over the window.
pub fn shown(mail: &Mail) -> bool {
    // (Split view keeps the list, and the bar at its foot, beside a conversation.)
    *mail.overlay() == Overlay::None && (mail.split_on() || !super::zen::reading(mail)) && !mail.directory().none() && !mail.browsing()
}

/// Where a notice sits from the window's foot: centred on the line the floating search bar's
/// middle was on.
pub fn notice_foot() -> f32 {
    FOOT + f::safe()[2] + ((HEIGHT - crate::parts::notice::HEIGHT) / 2.0).max(0.0)
}

/// How far the bar and the room round it reach up from the window's foot, for what else stands
/// there (the notice) to keep clear of it.
pub fn reach(mail: &Mail) -> f32 {
    // Only the picks' actions float there now; search moved to the band's end (search_bar).
    if shown(mail) && mail.picking() { HEIGHT + FOOT } else { 0.0 }
}

/// The bar, centred over `region` (left edge, width) at the window's foot, for the window's top
/// layer; None while it isn't out.
pub fn layer(s: &App, region: (f32, f32)) -> Option<El> {
    let mail = &s.mail;
    // It waits for the first run's hand-off to land (onboard::Onboard::dock_may), but never for the
    // picks' actions: something picked is something to act on.
    let visible = *mail.overlay() == Overlay::None && !mail.directory().none() && !mail.browsing() && (mail.picking() || s.onboard.dock_may());
    if !visible {
        return None;
    }
    // Under an open conversation it goes with the list, faded and sunk behind it, and comes
    // back with the list's last rows (turn::dock_fade).
    // (Never in Split view, whose list keeps its place beside the conversation.)
    let covered = super::list_covered(s);
    // In the window's own look: the same tier-2 surface in light and dark (theme::depth), never
    // the dark look's in a light window.
    let kit = crate::parts::commands::look_kit();
    let k = &kit;
    let content = match super::places::selection_bar(s, k) {
        Some(picks) => picks,
        // At rest nothing floats at the foot (search is the band's, top right; notices take this
        // place), unless a new version is ready to restart into.
        None => {
            if crate::native::update_state(s) != crate::native::Update::Ready {
                return None;
            }
            row().key("dock-rest").gap(4.0).center_y().transition(fade()).child(restart(k))
        }
    };
    let bar = row()
        .key("dock")
        .role("toolbar")
        .label("Actions")
        .h(HEIGHT)
        .padding(INSET)
        .center_y()
        .animated_changes()
        // Its width follows what's in it (the agents' commands, Restart to update) on the fade's
        // curve, inside the motion budget.
        .motion(FADE)
        .transition(rune::Transition::none())
        .child(content);
    let bar = theme::depth::float(bar, k.dark, RADIUS).transition(fade());
    let (x, w) = region;
    // The layer itself takes no presses: only the bar in it does.
    let layer = col().key("dock-layer").w_full().h_full().justify_end().items_center().pb(FOOT + f::safe()[2]).transition(rune::Transition::none()).instant_changes().child(bar);
    let room = super::turn::dock_fade(col().key("dock-room").absolute(x, 0.0).w(w).h_full().transition(rune::Transition::none()).child(layer), covered);
    Some(if covered { room.inert().a11y_hidden() } else { room })
}

/// Search's field's width at the band's end (`search_bar`).
pub fn search_wide(compact: bool) -> f32 {
    if compact { 150.0 } else { 220.0 }
}

/// What the five tabs take with their counts (537 pt), with Compose and the gaps round it all.
const TABS_ROOM: f32 = 610.0;

/// Responsive width for the top-bar `Ask ⌘K` well given the available mail pane width (with Ask
/// closed): its full `220pt` on roomy panes (`>= 830pt`), and smoothly down to a crisp `124pt`
/// compact pill on narrower ones (`<= 734pt`). It only holds a word and a key, so it gives way
/// before the inbox's five tabs lose any of their names (`TABS_ROOM`).
pub fn band_search_wide(avail_mail_w: f32) -> f32 {
    if avail_mail_w <= 0.0 {
        return search_wide(false);
    }
    (avail_mail_w - TABS_ROOM).clamp(124.0, search_wide(false)).round()
}

/// Under this much of the band the pill's word would cut the last of the inbox's tabs, which have none but
/// their words to go by; Ask has its sign, its name under the pointer and its key.
const GLYPH_UNDER: f32 = 624.0;

/// Ask as its glyph alone.
pub const ASK_GLYPH_W: f32 = 32.0;

thread_local! {
    /// The window's caption buttons' room at the band's end (Windows), this frame.
    static CAPTION: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
    /// The room a Mac's traffic lights take of the pane's band, this frame.
    static LIGHTS: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// The caption buttons' room this frame (`shell::view` sets it as it reads the window's chrome).
pub fn set_caption(w: f32, lights: f32) {
    CAPTION.set(w.max(0.0));
    LIGHTS.set(lights.max(0.0));
}

/// The caption buttons' room at the window's end, this frame: 0 where the window has none there.
pub fn caption() -> f32 {
    CAPTION.get()
}

/// [`band_search_wide`] in what the caption buttons leave of the pane, so the tabs keep the same
/// room on Windows as beside a Mac's traffic lights; its glyph alone where they'd have none.
pub fn band_search_fit(avail_mail_w: f32) -> f32 {
    let room = avail_mail_w - CAPTION.get();
    if avail_mail_w > 0.0 && room - LIGHTS.get() < GLYPH_UNDER { ASK_GLYPH_W.max(f::target()) } else { band_search_wide(room) }
}

/// Ask at the band's end, after Compose: a well ("Ask" and a quiet ⌘K in it), a press opening the
/// Ask sidebar as ⌘K does. `compact`: a conversation's actions stand before it, so it gives them
/// room.
pub fn search_bar(k: &Kit, compact: bool) -> El {
    search_bar_width(k, search_wide(compact))
}

/// Same as [`search_bar`], sized to an explicit width `width`.
pub fn search_bar_width(k: &Kit, width: f32) -> El {
    let i = theme::ink(k.dark);
    let words = "Ask or run a command";
    let hotkey = inbox_core::Hotkey::primary(inbox_core::Key::Char('k'));
    // Its keys as quiet words, as a row's end has them: the field's word stays what's read
    // first (raised keycaps were the loudest thing in the band).
    let caps = keycap::words_for(k, &hotkey);
    let glyph_only = width <= ASK_GLYPH_W.max(f::target());
    let b = row()
        .key("band-search")
        .transition(rune::Transition::none())
        .instant_changes()
        .role("button")
        .label(words)
        // It shows its name and its keys: no tooltip, but for its glyph alone.
        .help(if glyph_only && !f::finger() { "Ask".to_owned() } else { String::new() })
        .shortcut_hint(crate::keys::label(&hotkey))
        .h(f::target())
        .w(width)
        .pl(if glyph_only { (width - 18.0) / 2.0 } else { 9.0 })
        .pr(if glyph_only { (width - 18.0) / 2.0 } else { 10.0 })
        .gap(8.0)
        .center_y()
        // With no keys in it the field has the band's corners (8 pt), not a well round keys'.
        .radius(theme::craft::KEY)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&glyphs::SEARCH, 16.0).color(i.muted).a11y_hidden())
        .children((!glyph_only).then(|| text("Ask").font(ty::UI).color(i.muted).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden()))
        .children((!glyph_only).then_some(caps))
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::OpenUnifiedSearch, tx));
    k.interactive(theme::craft::well(b, k.dark))
}

/// "Search or run a command", with ⌘K at its end: a press opens the command menu as the keys do.
#[allow(dead_code)]
fn ask(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let words = "Search or run a command";
    let hotkey = inbox_core::Hotkey::primary(inbox_core::Key::Char('k'));
    let mut caps = row().key("dock-caps").gap(4.0).center_y().a11y_hidden();
    if !f::touch() {
        for cap in crate::keys::keycaps(&hotkey) {
            caps = caps.child(keycap::chip(k, &cap));
        }
    }
    let b = row()
        .key("dock-ask")
        .transition(rune::Transition::none())
        .instant_changes()
        .role("button")
        .label(words)
        .shortcut_hint(crate::keys::label(&hotkey))
        .h(HEIGHT - 2.0 * INSET)
        .w(if f::phone() { 220.0 } else { 300.0 })
        .pl(11.0)
        .pr(6.0)
        .gap(9.0)
        .center_y()
        .radius(RADIUS - INSET)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&glyphs::SEARCH, 14.0).color(i.muted).a11y_hidden())
        .child(text(words).font(ty::UI).color(i.muted).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden())
        .child(caps)
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::ToggleCommands, tx));
    // The bar's field is a well in it: what's typed goes in, as search's and the reply's.
    k.interactive(theme::craft::well(b, k.dark))
}

/// "Restart to update" at the bar's end once a new version is ready: out of the way but still
/// there (Ryan, 2026-12-02), where Settings' glyph and its dot were before the band let them go.
/// Quiet words in the bar's own muted ink and type, no dot or accent, after a rule as the agents'
/// commands are. A press restarts into the new version, as the app menu's Restart to Update does.
/// Not while picking: the bar is the picks' actions then.
fn restart(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("dock-update")
        .role("button")
        .label(format!("{} {}.", crate::words::UPDATE_READY, crate::words::RESTART_TO_UPDATE))
        .h(HEIGHT - 2.0 * INSET)
        .px(12.0)
        .center_y()
        .radius(RADIUS - INSET)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(crate::words::RESTART_TO_UPDATE).font(ty::UI).color(i.muted).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| crate::native::update_now(s, tx));
    row().key("dock-update-room").center_y().transition(fade()).child(rune::el().w(1.0).h(20.0).fill(i.rule).mx(4.0).a11y_hidden()).child(k.interactive(b))
}

/// The agents' commands (OpenCode) for the conversation under the keys, after a quiet rule: they
/// were laid over the row's time under the pointer (parts/agents.rs `hover_buttons`). None
/// while no row is under the keys, or no agent has a command for one.
#[allow(dead_code)]
fn agents(k: &Kit, mail: &Mail) -> Option<El> {
    if !mail.keys_driving() {
        return None;
    }
    let Some(Item::Thread(key)) = mail.cursor() else { return None };
    let buttons = crate::parts::agents::hover_buttons::<App>(k, mail, &key)?;
    let i = theme::ink(k.dark);
    Some(row().key("dock-agents").gap(4.0).center_y().transition(fade()).child(rune::el().w(1.0).h(20.0).fill(i.rule).mx(4.0).a11y_hidden()).child(buttons))
}
