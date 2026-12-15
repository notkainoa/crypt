//! The window's frame. The list takes the whole width, one line a conversation, under a band
//! with the folders' glyph and the inbox's splits, centred as inset pills; an open conversation
//! or a new message takes the list's place, whole, the frame it's asked for, with the list kept
//! as it was underneath. Nothing stands beside them: the window is the list's, or the
//! conversation's (Ryan, 2026-12-02: "get rid of this whole sidebar situation, make this full
//! width"). What's done to the list and ⌘K are in the floating bar at its foot (dock.rs). How
//! they move between each other is turn.rs's.

use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use super::places::{self, glyph_button};
use super::{Chrome, turn};
use crate::app::App;
use crate::host::Host;
use crate::layout::Layout;
use crate::mail::{Event, Mail, Overlay};
use crate::parts::{actions, compose, list, sidebar, thread};
use crate::theme::{self, frame as f, ty, weight};
use crate::{icons, keys};

/// The folders' glyph: the mailbox switcher (G) grows from under it.
pub const FOLDERS_KEY: &str = "open-folders";
/// Below this window height the band is one row and takes the conversation's subject.
pub const SHORT: f32 = 520.0;

/// Where the window puts things this frame.
#[derive(Clone, Copy, Debug)]
pub struct Arrangement {
    /// A column beside the list: none any more (the right column went, 2026-12-02). Kept so the
    /// bands' edges read as one rule wherever they're laid out.
    pub side: f32,
    /// The list, or what took its place: the window's whole width.
    pub main: f32,
}

pub fn arrange(_s: &App, width: f32) -> Arrangement {
    // The tray: the window less the canvas's gutter either side (theme::depth).
    Arrangement { side: 0.0, main: (width - 2.0 * theme::depth::gutter()).max(0.0) }
}

/// A conversation, a new message or a scheduled one takes the list's place.
pub fn reading(mail: &Mail) -> bool {
    mail.open_key().is_some() || mail.composing_new() || mail.sched_open()
}

/// Whether the reader pane should be visible this frame: holds off mounting over the list during
/// the brief cold-open window while the local page + HTML prepare finish, so a conversation swaps
/// in atomically in one complete frame with zero placeholder or blank-body flash.
pub fn reader_visible(s: &App) -> bool {
    let mail = &s.mail;
    if mail.composing_new() || mail.sched_open() {
        return true;
    }
    let Some(key) = mail.open_key() else { return false };
    let look = if mail.on_feed() { Layout::Column.feed() } else { Layout::Column.reader() };
    thread::ready_to_show(mail, &s.html, key, look)
}

/// Experiment: no band at all. The tray reaches the window's top; the sidebar's button stands
/// at its top left and search at its top right, on the traffic lights' line; the tabs are in the
/// sidebar (or the drawer). Searching and browsing files keep the band (their fields are in it).
/// false puts the band back as it was.
pub const NO_BAND: bool = false;

thread_local! {
    /// How much of the band shows: all of it (1), or none where the docked sidebar is out and
    /// holds what the band had (search, the tabs); between while the sidebar comes or goes.
    static BAND: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
    /// The tray's own top row's height where the band has gone, and how far in from the tray's
    /// edge the window's sidebar button reaches over it (0: it isn't over the tray).
    static TOP_ROW: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((40.0, 0.0)) };
}

/// The top row where the band has gone: centred on the band's line (the traffic lights'), from
/// the tray's top.
pub fn top_row_h(height: f32) -> f32 {
    let (h, top) = head(height);
    (2.0 * (top + (h - top) / 2.0 - theme::depth::gutter())).max(f::target() + 2.0).round()
}

pub fn set_top_row(h: f32, toggle_reach: f32) {
    TOP_ROW.set((h, toggle_reach));
}

/// Experiment (with NO_BAND): the inbox's tabs at the list's own top, over its first day's
/// heading and still as it scrolls, rather than in the sidebar. false puts them under Inbox.
pub const TABS_IN_LIST: bool = false;

/// The list's own top row where the band has gone: past the window's sidebar button, the tabs
/// (TABS_IN_LIST) or the place's name; search at its end while no sidebar is out. Outside the
/// list's scroll, so it stays as the rows scroll under it.
fn list_top(s: &App, k: &Kit) -> Option<El> {
    let mail = &s.mail;
    if band_shown() > 0.0 || mail.directory().none() {
        return None;
    }
    let sidebar_out = crate::parts::sidebar::shown_width(mail) > 0.0;
    let lead = if TABS_IN_LIST { Some(list_tabs(k, mail).unwrap_or_else(|| place(k, mail).ml(12.0))) } else { None };
    if sidebar_out && lead.is_none() {
        return None;
    }
    let (h, reach) = TOP_ROW.get();
    // Past the sidebar's button where it stands over the list; else the first tab's words on the
    // rows' text.
    let start = if reach > 0.0 { reach + 10.0 } else { (f::text_x() - f::inset() - 12.0).max(8.0) };
    let compact = super::split::active(s);
    let search = (!sidebar_out).then(|| if compact { search_glyph(k) } else { super::dock::search_bar(k, false) });
    Some(
        row()
            .key("list-top")
            .w_full()
            .h(h)
            .pl(start)
            .pr(8.0)
            .gap(8.0)
            .center_y()
            .transition(rune::Transition::none())
            .children(lead.map(|l| row().key("list-top-lead").grow(1.0).min_w(0.0).shrink().clip_rounded(0.0).child(l)))
            .children(search),
    )
}

/// The inbox's tabs at the list's top: their names, the one in view on a quiet pill (no well).
/// Pressed over an open conversation they go back to the list on that tab, as the band's did.
fn list_tabs(k: &Kit, mail: &Mail) -> Option<El> {
    let tabs = mail.tabs();
    if tabs.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut r = row().key("list-tabs").role("tablist").label("Inbox").gap(2.0).center_y();
    for t in tabs {
        // Writing a new message is on none of them.
        let active = t.active && !mail.composing_new();
        let event = t.event.clone();
        let label = if t.unread > 0 { format!("{}, {} unread", t.name, t.unread) } else { t.name.clone() };
        let b = row()
            .key(format!("list-{}", t.key))
            .role("tab")
            .label(label)
            .focus_selected(active)
            .h(30.0)
            .px(12.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(t.name).font(if active { weight(ty::UI, 560.0) } else { ty::UI }).color(if active { i.text } else { i.muted }).group_color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut App, tx: &mut Tx| {
                if reading(&s.mail) {
                    s.send(Event::Back, tx);
                    if active {
                        return;
                    }
                }
                s.send(event.clone(), tx);
            });
        let b = if active { b.fill(i.selected) } else { b };
        r = r.child(k.interactive(theme::craft::press(b)));
    }
    Some(r)
}

/// Search as its glyph alone, where the list's column is narrow (Split view).
fn search_glyph(k: &Kit) -> El {
    glyph_button(k, "list-search", &rune_kit::glyphs::SEARCH, "Search or run a command", Some(crate::keys::label(&inbox_core::Hotkey::primary(inbox_core::Key::Char('k')))), false, Event::ToggleCommands)
}

/// The window's sidebar button where the band has gone: the docked sidebar's toggle, or the
/// three lines that open the drawer.
pub fn sidebar_button(k: &Kit, mail: &Mail) -> El {
    if crate::parts::sidebar::docked(mail) { crate::parts::sidebar::toggle::<App>(k, mail) } else { unread_button(k, mail) }
}

/// How much of the band shows this frame (shell/mod.rs sets it).
pub fn set_band(shown: f32) {
    BAND.set(shown.clamp(0.0, 1.0));
}

pub fn band_shown() -> f32 {
    BAND.get()
}

/// Where the tray starts: under the band, or a gutter from the window's top where the band has
/// gone (the docked sidebar out), on the way between as it comes or goes.
pub fn tray_top(height: f32) -> f32 {
    let (h, _) = head(height);
    let g = theme::depth::gutter();
    (g + (h - g) * BAND.get()).round()
}

/// The band over the tray: as much of it as shows (`band_shown`), fading with it; none once
/// it's gone.
/// The band over the tray, set where it lands: while the docked sidebar comes or goes and the
/// band with it, at the place it has with the sidebar away, its words still as they fade (the
/// tray moving under them), not riding the tray's edge in from the side.
pub fn place_band(band: El, main: f32, mail: &Mail) -> El {
    let side = crate::parts::sidebar::shown_width(mail).round();
    let shown = band_shown();
    if side > 0.0 && shown > 0.0 && shown < 1.0 { band.absolute(-side, 0.0).w(main + side) } else { band.absolute(0.0, 0.0) }
}

pub fn band_over(band: El) -> Option<El> {
    let shown = BAND.get();
    (shown > 0.0).then(|| if shown < 1.0 { band.opacity(shown * shown) } else { band })
}

/// The band's height, and how far down its row of controls sits.
pub fn head(height: f32) -> (f32, f32) {
    // One row on the canvas, in a Mac's window, a browser's tab and full screen alike: a control
    // with the frame's gutter over and under it (theme::BAND). The traffic lights stand in it at
    // its start where the window has them, on the controls' own centre line, and nothing else
    // changes (theme::depth). A phone's page keeps its taller row.
    let (h, top) = if f::phone() && height >= SHORT { (56.0, 4.0) } else { (theme::BAND, 0.0) };
    // Under a phone's status bar.
    let safe = f::safe()[0];
    (h + safe, top + safe)
}

/// The band: its row of controls, set on the list's own edges; all of it drags the window.
fn band(key: &str, chrome: Chrome, last: bool) -> (El, f32) {
    let (h, top) = head(chrome.height);
    // On one row with the traffic lights the controls start past them.
    let lead = if top < 20.0 { lights_lead(chrome) } else { 0.0 };
    let trail = if top < 20.0 && last { caption_trail(chrome) } else { 0.0 };
    // The glyph stands over the rows' unread dots, the first word over their senders.
    let x = (f::dot_x() - f::target() / 2.0).max(lead);
    let b = row().key(key.to_owned()).transition(rune::Transition::none()).instant_changes().w_full().h(h).pt(top).pl(x).pr(f::end() - 8.0 + trail).center_y().window_drag();
    // How far the first word starts past the glyph.
    (b, (f::text_x().max(x + f::target()) - x - f::target()).max(0.0))
}

/// The traffic lights' room at the band's start, from the tray's edge (the band is laid out on
/// the tray's edges, a gutter in from the window's), with air after them.
pub(super) fn lights_lead(chrome: Chrome) -> f32 {
    if chrome.lights > 0.0 { (chrome.lights + LIGHTS_AIR - theme::depth::gutter()).max(0.0) } else { 0.0 }
}

/// Between the traffic lights and the band's first control: a hair over the 9 pt the lights keep
/// between themselves, so a well (search's field) stands off them as one more of the group. The
/// first words start a control's 8 pt padding further on, 18 pt from the lights: the same 18 pt
/// the lights keep from the window's top and side.
const LIGHTS_AIR: f32 = 10.0;

/// Whether the band's start is held off by the traffic lights (a Mac's window): its first words
/// then follow the lights, where in a browser's tab or full screen they stand on the rows' text.
fn lit(chrome: Chrome) -> bool {
    let (_, top) = head(chrome.height);
    top < 20.0 && lights_lead(chrome) > f::dot_x() - f::target() / 2.0
}

/// How far the band's first words start past its leading edge: on the rows' text column where
/// nothing holds the band off, at once where the traffic lights do (the old room before them was
/// the folders glyph's, and left the words stranded a glyph's width from the lights).
fn words_lead(chrome: Chrome, gap: f32) -> f32 {
    if lit(chrome) { 0.0 } else { (gap + f::target() - 8.0).max(0.0) }
}

/// The caption buttons' room at the band's end (Windows), from the tray's edge.
fn caption_trail(chrome: Chrome) -> f32 {
    (chrome.trailing - theme::depth::gutter()).max(0.0)
}

/// Where the folders' glyph was at the band's start, in the inbox: how many are unread there, in
/// the band's quiet words ("1,204 unread"), and an account's lasting problem after it in its own
/// words, the stronger tone where only the person can fix it. A press opens the folders drawer
/// as the glyph did (← and G still do), where each account's line has its action (Ryan,
/// 2026-12-02: "get rid of the two dots here… show like how many unread").

/// What starts the band: the sidebar's toggle while the sidebar is away (none while it's out:
/// its head has it), else the three lines that open the drawer.
fn lead_button(k: &Kit, mail: &Mail) -> Option<El> {
    if crate::parts::sidebar::docked(mail) {
        // Its room: the toggle itself stands over it, still, as the sidebar comes and goes
        // (shell/mod.rs).
        let _ = k;
        (!mail.sidebar_pinned()).then(|| el().key("sidebar-toggle-room").size(f::target(), f::target()).a11y_hidden())
    } else {
        Some(unread_button(k, mail))
    }
}

fn unread_button(k: &Kit, mail: &Mail) -> El {
    // Three lines, where the unread count was: the folders drawer, as ← and G open it. A bare
    // glyph in the band's muted ink, no key round it; only the pointer gives it a quiet fill.
    let i = theme::ink(k.dark);
    let open = matches!(mail.overlay(), Overlay::Switcher { .. });
    let b = row()
        .key(FOLDERS_KEY)
        .role("button")
        .label("Folders")
        .help(if open || f::touch() { String::new() } else { "Folders".to_owned() })
        .shortcut_hint(if open { "Esc".to_owned() } else { "←".to_owned() })
        .size(f::target(), f::target())
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::LINES, 16.0).color(if open { i.text } else { i.muted }).group_color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::ToggleSwitcher, tx));
    k.interactive(theme::craft::press(b))
}

/// Where the folders' sheet starts: under the band, on the tray's own top edge, so it floats over
/// the tray alone and its corners register with the tray's. The band, a Mac's traffic lights in
/// it, stays clear above it. (The sheet used to start a gutter from the window's top with a
/// glyph of its own in the band's row, a point under its top edge and beside the lights.)
pub fn drawer_top(chrome: Chrome) -> f32 {
    head(chrome.height).0
}

/// A place's name in the band, and how many in it are unread.
fn place(k: &Kit, mail: &Mail) -> El {
    let i = theme::ink(k.dark);
    let name = mail.title();
    let unread = mail.band_unread();
    row()
        .key("heading")
        .gap(8.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .child(text(name.clone()).key("title").font(ty::TAB_ON).color(i.text).truncate().shrink().role("heading").label(name))
        .children((unread > 0).then(|| text(crate::mail::dir::grouped(unread)).key("unread").font(ty::META).color(i.faint).mt(2.0).role("status").label(format!("{unread} unread"))))
}

/// Cached single-line text width measurement for band labels, tabs and counts (avoids repeated
/// HarfRust shaping on every 120 Hz animation and scroll frame).
fn measure_wide(words: &str, font: rune::TextStyle) -> f32 {
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<(String, u32, u32), f32>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let key = (words.to_owned(), font.size.to_bits(), font.weight.to_bits());
    CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if let Some(&w) = map.get(&key) {
            return w;
        }
        let w = rune::text::measure(words, &[], font, None).0.ceil();
        if map.len() > 256 {
            map.clear();
        }
        map.insert(key, w);
        w
    })
}

/// The pills' track: its inset round the pills, and a pill's height and side padding.
const TRACK_INSET: f32 = theme::craft::WELL_INSET;
const PILL_H: f32 = 28.0;
const PILL_GAP: f32 = 2.0;
fn pill_pad() -> f32 {
    if f::phone() { 10.0 } else { 14.0 }
}
/// Every pill's name, the one on screen too: one weight, so only the raised pill (and the name's
/// ink) says which is chosen (Ryan, 2026-12-02: "the bold stuff is an anti-signal").
const PILL_FONT: rune::TextStyle = ty::UI;

/// A pill's width: its name, its count and the padding round them.
fn pill_wide(name: &str) -> f32 {
    2.0 * pill_pad() + measure_wide(name, PILL_FONT)
}

/// The inbox's splits and the pinned labels as one centred control: a recessed track with a
/// pill a tab, the one on screen raised out of it (Ryan, 2026-12-02: "centered… like little
/// pods, like inset tabs"). The track is a well and the raised pill a key in it, as every
/// segmented control's are (`theme::craft`). Their names and unread counts as before;
/// where they're more than the band's room they scroll sideways.
///
/// The raised pill is one element in the track, under every name, that slides to the chosen
/// tab on a layout spring: a press mid-slide retargets it from where it is, at the speed it
/// has, and the names over it stay readable the whole way (a shared-element flight drew it
/// above the names, blanking them as it passed).
/// The tabs coming into the band: fading in over the page's time, as the band's end does.
const TABS_IN: [rune::Beat; 2] = [rune::Beat::new(0.0).opacity(0.0), rune::Beat::new(0.18).opacity(1.0).easing(rune::Easing::EASE_OUT)];

fn tabs(k: &Kit, mail: &Mail) -> Option<El> {
    // Their names, the one in view on a quiet pill (no well round them), as the list's own top
    // has them (list_tabs).
    let r = list_tabs(k, mail)?;
    // They come and go as the band's end does (its search, a conversation's actions): fading in
    // on the page's curve, out quicker, inside a band whose other changes land at once.
    // (A keyframed fade on the render clock: the tabs usually arrive with the inbox's rows, in a
    // frame that lands at once, where a transition wouldn't play.)
    Some(row().key("tabs").min_w(0.0).shrink().scroll_x().scroll_edge_fade(16.0).animated_changes().transition(turn::reader_actions()).child(r.sequence(rune::Sequence::new(&TABS_IN))))
}

/// The band's end, clipped to its region beside the pills so nothing in it runs under them. The
/// clip stands a gutter clear of the region above and below and 6 pt either side, in room the
/// band already has (the gutter over and under its controls, the pills' margin): a key's shadow
/// reaches past its edge, and a clip on the row's own box cut it off flat under the keys.
fn clip_side(end: El, side: f32) -> El {
    const AIR: f32 = 6.0;
    let g = theme::depth::GUTTER;
    end.w(side + 2.0 * AIR).mx(-AIR).px(AIR).h(f::target() + 2.0 * g).my(-g).py(g).min_w(0.0).clip_rounded(0.0)
}

/// Each side's region of the band beside the centred pills: half of what the pills and their
/// 12 pt margins leave of the band's inner width.
fn side_room(mail: &Mail, chrome: Chrome) -> f32 {
    let (_, top) = head(chrome.height);
    let (lead, trail) = if top < 20.0 { (lights_lead(chrome), caption_trail(chrome)) } else { (0.0, 0.0) };
    let x = (f::dot_x() - f::target() / 2.0).max(lead);
    let inner = f::width() - x - (f::end() - 8.0 + trail);
    ((inner - tabs_wide(mail)) / 2.0 - 12.0).floor().max(0.0)
}

/// The pills' whole width, as `tabs` lays them out.
fn tabs_wide(mail: &Mail) -> f32 {
    let tabs = mail.tabs();
    if tabs.is_empty() {
        return 0.0;
    }
    tabs.iter().map(|t| pill_wide(&t.name)).sum::<f32>() + PILL_GAP * (tabs.len() - 1) as f32 + 2.0 * TRACK_INSET
}

/// Mail that arrived above while the list is scrolled away from its top: the list holds what's
/// on screen, and "3 new" in the band goes there.
fn arrived(k: &Kit, mail: &Mail) -> Option<El> {
    let n = mail.arrived();
    if n == 0 || list::scrolled() <= 1.0 || mail.finder().is_some() {
        return None;
    }
    let i = theme::ink(k.dark);
    let words = if n == 1 { "1 new conversation".to_owned() } else { format!("{n} new conversations") };
    let b = row()
        .key("new-above")
        .role("button")
        .label(words)
        .help("Go to the top")
        .h(f::target())
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .cursor(rune::Cursor::Pointer)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .child(icon(&glyphs::CHEVRON_UP, 11.0).color(i.accent).a11y_hidden())
        .child(text(format!("{n} new")).font(weight(ty::META, 520.0)).color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| {
            s.send(Event::SeenTop, tx);
            tx.scroll_to(list::KEY, 0.0, 0.0);
        });
    Some(k.interactive(b))
}

/// Search and Compose, which end every band, and Settings where the right column that holds it
/// isn't shown. Nothing else (Superhuman's band is its tabs, search and compose): demo mail's
/// Add account is in the drawer's foot, the right column's and Settings.
fn band_end(s: &App, k: &Kit, a: Arrangement) -> El {
    let mail = &s.mail;
    let mut end = row().key("band-end").gap(4.0).center_y();
    end = end.child(glyph_button(k, "open-find", &glyphs::SEARCH, "Search", Some("/".into()), false, Event::FindOpen));
    if sidebar::can_compose(mail) {
        end = end.child(glyph_button(k, "compose", &icons::COMPOSE, "New message", Some("C".into()), mail.composing_new(), Event::Compose(crate::compose::Mode::New)));
    }
    // A phone's width keeps the band to what's used most: Settings is at the drawer's foot.
    if a.side == 0.0 && !f::phone() {
        end = end.child(settings_glyph(k, mail, crate::native::update_state(s) == crate::native::Update::Ready));
    }
    end
}

/// Settings' glyph; with a new version ready (and no line saying so beside it), an accent dot on
/// it, as the folders' glyph carries an account's mark.
pub fn settings_glyph(k: &Kit, mail: &Mail, update: bool) -> El {
    let open = *mail.overlay() == Overlay::Settings;
    let b = glyph_button(k, "open-settings", &icons::SLIDERS, "Settings", Some(keys::label(&inbox_core::Hotkey::primary(inbox_core::Key::Char(',')))), open, Event::OpenSettings);
    if !update || open {
        return b;
    }
    let i = theme::ink(k.dark);
    b.label(format!("Settings. {}", crate::words::UPDATE_READY))
        .help(format!("Settings · {}", crate::words::UPDATE_READY))
        .child(el().key("settings-mark").size(7.0, 7.0).radius(3.5).fill(i.accent).border(1.5, i.canvas).pin(None, Some(6.0), Some(5.0), None).transition(crate::parts::bar::update_fade()).a11y_hidden())
}

/// The service is away (more than 3 s): said in the band, before what ends it.
pub(super) fn away(s: &App, k: &Kit) -> Option<El> {
    let words = s.link_line()?;
    Some(text(words).key("link-line").font(ty::META).color(theme::ink(k.dark).muted).truncate().shrink().min_w(0.0).mr(10.0).role("status").label(words))
}

/// What the list's band has left for the screener's line (parts/clean.rs) once everything else
/// in it has its room: beside the centred pills, the half of the band past them; beside a
/// place's name, what's left after it.
fn line_room(s: &App, a: Arrangement, chrome: Chrome) -> f32 {
    let mail = &s.mail;
    let wide = |words: &str, font: rune::TextStyle| measure_wide(words, font);
    let (_, top) = head(chrome.height);
    let (lead, trail) = if top < 20.0 { (lights_lead(chrome), if a.side == 0.0 { caption_trail(chrome) } else { 0.0 }) } else { (0.0, 0.0) };
    let x = (f::dot_x() - f::target() / 2.0).max(lead);
    let inner = f::width() - x - (f::end() - 8.0 + trail);
    let away = s.link_line().map_or(0.0, |w| wide(w, ty::META) + 10.0);
    // The pills stand where cleanup and the screener don't put their names (parts/clean.rs title).
    if !mail.sender_overlay() && !mail.tabs().is_empty() {
        return (inner - tabs_wide(mail)) / 2.0 - 12.0 - away;
    }
    let words = wide(&mail.title(), ty::TAB_ON) + if mail.band_unread() > 0 { 8.0 + wide(&crate::mail::dir::grouped(mail.band_unread()), ty::META) } else { 0.0 };
    let start = f::text_x().max(x + f::target()) - x;
    // "3 new" after the name, and the service's line, with the gaps between.
    let n = mail.arrived();
    let chip = if n > 0 && list::scrolled() > 1.0 { 14.0 + 16.0 + 11.0 + 5.0 + wide(&format!("{n} new"), weight(ty::META, 520.0)) } else { 0.0 };
    inner - start - words - chip - 12.0 - away
}

/// The list's band: the folders' glyph at its start, the inbox's splits centred on the window as
/// inset pills (a place without splits says its name after the glyph), and only what's
/// passing at its end (the screener's line, the service being away). Search, compose and
/// Settings aren't in it (Ryan, 2026-12-02: "nobody's going to click on this, so just hide
/// that"): they're keys (/, C, ⌘,), ⌘K, and the floating bar (dock.rs).
fn list_band(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    let (b, gap) = band("list-bar", chrome, a.side == 0.0);
    // The band's row height whether anything's in it or not: a conversation's actions leaving it
    // as one closes stay where they were drawn (an empty end was 0 high, and they dropped 16 pt
    // to its middle on their way out).
    let end = row()
        .key("band-end")
        .h(f::target())
        .center_y()
        .justify_end()
        .children(crate::parts::clean::new_senders(s, k, || line_room(s, a, chrome)))
        .children(away(s, k))
        // The first download, quietly, while the inbox is already in use (onboard::backfill: the
        // engine's numbers).
        .children(crate::onboard::backfill(s).map(|b| crate::onboard::kit::backfill(k, b)))
        // A scene's demo mail: what it is, and Add your mail.
        .children(s.onboard.demo.then(|| crate::onboard::kit::demo_band(k)))
        // Split view's conversation's actions, and the view button (shell/split.rs).
        .children(super::split::band_tail(s, k));
    let title = crate::parts::clean::title(k, mail);
    // The words at the band's start sit on the rows' text, as the glyph's first word did; past
    // a Mac's traffic lights they follow the lights.
    let lead = words_lead(chrome, gap);
    match tabs(k, mail).filter(|_| title.is_none()) {
        // The pills stand on the band's centre, on top. Each side has its own fixed region, the
        // half of the band the pills leave, and what's in it is clipped and truncated inside it:
        // nothing in the band runs under the pills at any width (Ryan, 2026-12-02: an account's
        // error ran under them).
        Some(tabs) => {
            // The tabs at the band's start, just after the sidebar's button (Ryan's reference:
            // left-aligned, not centred), then what's newly arrived.
            let start = row().key("band-start").min_w(0.0).shrink().center_y().clip_rounded(0.0).pl(lead).children(lead_button(k, mail).map(|b| turn::lead_slot(b.min_w(0.0)))).child(tabs.ml(6.0)).children(arrived(k, mail).map(|e| e.ml(14.0).shrink().min_w(0.0)));
            b.child(start).child(el().key("spacer").grow(1.0).min_w(12.0).a11y_hidden()).child(end)
        }
        // Elsewhere (Sent, a label, cleanup) the place's name opens the drawer, in the glyph's
        // place. Account problems are the drawer's account lines', never the band's.
        // The sidebar's button, then the place's name as words beside it (Starred, a label,
        // cleanup), as the inbox has its button and then its tabs.
        None => {
            let name = title.unwrap_or_else(|| place(k, mail));
            let start = row().key("band-place").h(f::target()).gap(4.0).min_w(0.0).center_y().children(lead_button(k, mail)).child(row().px(8.0).min_w(0.0).shrink().center_y().clip_rounded(0.0).child(name));
            b.child(row().key("band-start").center_y().min_w(0.0).shrink().pl(lead).child(turn::lead_slot(start)))
                .children(arrived(k, mail).map(|e| e.ml(14.0)))
                .child(el().key("spacer").grow(1.0).min_w(12.0).a11y_hidden())
                .child(end)
        }
    }
}

/// The band while searching: the field, on the rows' text, and close.
fn find_band(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    if s.mail.finder().is_none() {
        return el();
    }
    let i = theme::ink(k.dark);
    let (b, gap) = band("search-bar", chrome, a.side == 0.0);
    // It goes at once as search closes, with the results under it.
    // The field is a well in the canvas, as the splits' track is, at the same height and with
    // the same corners: its glyph over the rows' unread dots and its words on their text
    // (theme::craft).
    let well = theme::craft::well(row().key("search-well").h(PILL_H + 2.0 * TRACK_INSET).grow(1.0).min_w(0.0).center_y().radius(theme::craft::WELL).pr(14.0), k.dark)
        .child(row().size(f::target(), f::target()).center().child(icon(&glyphs::SEARCH, 16.0).color(i.muted)).a11y_hidden())
        .child(el().w(gap).a11y_hidden())
        .child(places::find_field(s, k));
    b.transition(rune::Transition::none())
        .child(well)
        .child(el().w(10.0).a11y_hidden())
        .children(away(s, k))
        .child(glyph_button(k, "find-close", &icons::CLOSE, "Close search", Some("Esc".into()), false, Event::FindClose))
}

/// The band over the attachment browser: back to where it was opened, its name and how many.
fn files_band(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    let (b, gap) = band("files-bar", chrome, a.side == 0.0);
    // Back as the rest of the app has it ("‹ Inbox", no key round it), then the files' title;
    // at the end their search and Compose, bare and outlined as the list's band has them.
    let _ = (gap, a);
    b.child(back_named(k, mail.browse_back_name(), lit(chrome)))
        .child(crate::parts::browse::title(k, mail).ml(10.0))
        .child(el().key("spacer").grow(1.0).min_w(12.0).a11y_hidden())
        .children(away(s, k))
        .child(crate::parts::sidebar::bare_button::<App>(k, "open-find", &glyphs::SEARCH, "Search files", "/", Event::FindOpen))
        .children(sidebar::can_compose(mail).then(|| super::split::compose_button(k).ml(6.0)))
}

/// The list's band for what's on screen: search's field while searching, the attachment
/// browser's while it's open, else the list's own.
pub(super) fn list_band_for(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    if mail.browse_place().is_some() {
        files_band(s, k, a, chrome)
    } else if mail.finder().is_some() && mail.split_shown().is_none() {
        find_band(s, k, a, chrome)
    } else {
        list_band(s, k, a, chrome)
    }
}

/// The list, under the band. Under search's results, a conversation or a message being written
/// it stays as it was, out of reach of the keys, the pointer and assistive technology; under a
/// conversation it has faded out, its rows sunk a few points behind it (turn::list_fade, slot),
/// and they slot back up into their places once the conversation has gone.
pub(super) fn list_pane(s: &App, k: &Kit, chrome: Chrome, covered: bool) -> El {
    let mail = &s.mail;
    // A split of the person's own is a page of its own, its results over the whole of it: the
    // mailbox's list isn't built under them (it comes back with its own page).
    let page = mail.page();
    let own = mail.split_shown().is_some() && page.starts_with("own-");
    let mut room = col().key("list-room").w_full().h_full().min_h(0.0).children((!own).then(|| list::message_list::<App>(k, mail)));
    if mail.finder().is_some() || mail.browse_place().is_some() {
        room = room.a11y_hidden().inert();
    }
    // The store couldn't be read: that, where the mail would be, not an empty list (6B1).
    let room = if mail.directory().unreadable { places::unreadable(k, mail) } else { room };
    let mut body = col().key("list-body").w_full().grow(1.0).min_h(0.0).child(room);
    // Sent leads with what's on its way; Drafts is the drafts themselves.
    if mail.in_sent() && mail.finder().is_none() && let Some(strip) = places::sending_strip(s, k) {
        body = col().key("list-body-sent").w_full().grow(1.0).min_h(0.0).child(strip).child(body);
    }
    if mail.in_drafts() && mail.finder().is_none() {
        body = body.child(places::drafts_list(s, k));
    }
    if mail.in_scheduled() && mail.finder().is_none() {
        body = body.child(places::scheduled_list(s, k));
    }
    // Cleanup or the screener over the inbox (parts/clean.rs).
    if mail.sender_overlay() {
        body = body.child(crate::parts::clean::layer(s, k));
    }
    if mail.finder().is_some() {
        body = body.child(places::find_results(s, k));
    }
    // The attachment browser takes the list's place, search's too (parts/browse.rs).
    if mail.browse_place().is_some() {
        body = body.child(crate::parts::browse::layer(s, k));
    }
    // An account whose mail isn't coming in is a notice once, then its own line's (Mail::present,
    // app::tend_troubles): nothing between the band and the list moves it.
    // The tab's page: what's under the band that belongs to the list on screen, the brief with it.
    let tabs: Vec<String> = mail.tabs().into_iter().map(|t| t.key).collect();
    let page = turn::page(&page, &tabs, crate::parts::brief::page(s, k, body));
    // The main landmark: F6 goes from the list to the morning brief and the panes beside it, and
    // comes back to the list it left. The band stands over its top (view), in its own layer.
    let _ = chrome;
    let pane = col().key("list-pane").role("main").label("Mail").w_full().h_full().min_h(0.0).transition(rune::Transition::none()).children(list_top(s, k)).child(turn::pages(page));
    let pane = turn::list_fade(pane, covered);
    if covered { pane.inert().a11y_hidden() } else { pane }
}

/// Between the band's keys, and before the pair of steps at its end.
pub(super) const KEY_GAP: f32 = 6.0;
pub(super) const STEP_GAP: f32 = 14.0;

/// What the conversation's actions take at the band's end, near enough: its agents' commands
/// (OpenCode), Done, Remind me and More, a gap, and Previous and Next.
fn actions_wide(mail: &Mail) -> f32 {
    let t = f::target();
    let agents: f32 = crate::contributed::hovering(mail).iter().map(|e| measure_wide(e.hover.as_deref().unwrap_or(""), ty::META) + 16.0).sum();
    let agents = if agents > 0.0 { agents + 4.0 } else { 0.0 };
    // Keys, 6 pt apart (reader_actions), a wider gap, and the pair of steps; then the view key
    // after another (shell/split.rs).
    agents + t + STEP_GAP + 2.0 * t + KEY_GAP + STEP_GAP + t
}

/// Whether the band over a conversation keeps the pills, centred, with the conversation's actions
/// beside them: the list's band had them, and its end has room for the actions (a narrow window
/// gives the pills' place up to its actions, as it did before).
fn pills_stay(s: &App, chrome: Chrome) -> bool {
    let mail = &s.mail;
    !mail.tabs().is_empty() && mail.finder().is_none() && !mail.sender_overlay() && side_room(mail, chrome) >= actions_wide(mail)
}

/// Back, where the unread count was and in its words' type: "‹ Important", the list's name,
/// the chevron over the rows' unread dots and the name where the count's first figure stood.
fn back_button(k: &Kit, mail: &Mail, lit: bool) -> El {
    back_named(k, mail.list_name(), lit)
}

/// "‹ Place": Back, named for where it goes.
fn back_named(k: &Kit, place: String, lit: bool) -> El {
    let i = theme::ink(k.dark);
    // The chevron's room before the name, beyond the 8 pt the count's button has.
    const CHEVRON: f32 = 14.0;
    const GAP: f32 = 4.0;
    const PAD: f32 = 6.0;
    let b = row()
        .key("band-back")
        .role("button")
        .label(format!("Back to {place}"))
        .help(if f::touch() { String::new() } else { format!("Back to {place}") })
        .shortcut_hint("Esc".to_owned())
        .h(f::target())
        .pl(PAD)
        .pr(8.0)
        // The chevron hangs out over the rows' unread dots; past the traffic lights it has no
        // room to, and the button starts where the band does.
        .ml(if lit { 0.0 } else { 8.0 - PAD - CHEVRON - GAP })
        .gap(GAP)
        .min_w(0.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::BACK, CHEVRON).color(i.muted).group_color(i.text).a11y_hidden())
        .child(text(place).font(ty::UI).color(i.muted).group_color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::Back, tx));
    k.interactive(b)
}

/// The conversation's actions, at the band's end: the agents' commands (OpenCode), what's dealt
/// with at a glance (Done, Remind me), More, and Previous and Next. Keyed reader-bar, the bar
/// they had of their own before the band stayed (polish gate's opencode check).
fn reader_actions(s: &App, k: &Kit) -> Option<El> {
    let mail = &s.mail;
    let key = mail.open_key().or_else(|| mail.split_key()).filter(|_| !mail.composing_new())?;
    reader_actions_for(s, k, key, true)
}

/// The actions of conversation `key`, as the band ends with them. `steps`: Previous and Next
/// after them (not in Split view, where the list they step through is beside it).
pub(super) fn reader_actions_for(s: &App, k: &Kit, key: &inbox_api::Key, steps: bool) -> Option<El> {
    let mail = &s.mail;
    mail.summary(key)?;
    let mut b = row().key("reader-bar").role("toolbar").label("Conversation").gap(KEY_GAP).center_y().transition(turn::reader_actions());
    // The agents' commands for this conversation (OpenCode), where the list's rows laid them
    // over their time under the pointer.
    b = b.children(crate::parts::agents::hover_buttons::<App>(k, mail, key));
    // Done and More are at the conversation's foot now (parts/thread.rs `reply_box`), beside
    // Reply and Later; E, ⌘K and the keys still do them from anywhere.
    // A phone's width has room for Done alone (it has no E); the rest is in More.
    if f::width() >= 440.0 && mail.can_remind(key) {
        b = b.child(glyph_button(k, "reader-remind", &icons::CLOCK, crate::words::REMIND, Some("H".into()), false, Event::CommandsWith(crate::mail::commands::REMIND_VERB.into())));
    }

    // Previous and next; where it stands ("7 of 30") is in their names, not beside them.
    if steps {
        b = b.child(el().w(STEP_GAP - 2.0 * KEY_GAP).a11y_hidden());
        if let Some(p) = actions::step_buttons::<App>(k, mail) {
            b = b.child(p);
        }
    }
    Some(b)
}

/// The band over a conversation (or a new message): the list's band, kept. The pills stay
/// centred on the split it came from, the unread count's place is Back to it, and the
/// conversation's actions are at its end, where the list's passing lines were (Ryan, 2026-12-02:
/// "we lose this up here… no structure carries over"). A window too narrow for the pills and the
/// actions both gives the pills' place up, and a short one puts the subject there, as before.
fn reading_band(s: &App, k: &Kit, a: Arrangement, chrome: Chrome) -> El {
    let mail = &s.mail;
    let i = theme::ink(k.dark);
    let (b, gap) = band("list-bar", chrome, a.side == 0.0);
    let lead = words_lead(chrome, gap);
    let back = back_button(k, mail, lit(chrome));
    let end = row().key("band-end").center_y().justify_end().animated_changes().children(away(s, k)).children(reader_actions(s, k)).children(super::split::toggle(s, k).map(|b| b.ml(STEP_GAP)));
    match tabs(k, mail).filter(|_| pills_stay(s, chrome)) {
        Some(tabs) => {
            // Back, then the tabs beside it, as the list's band has them after its button.
            let start = row().key("band-start").min_w(0.0).shrink().center_y().clip_rounded(0.0).pl(lead).child(turn::lead_slot(back.min_w(0.0))).child(tabs.ml(6.0));
            b.child(start).child(el().key("spacer").grow(1.0).min_w(12.0).a11y_hidden()).child(end)
        }
        None => {
            let subject = mail.open_key().filter(|_| chrome.height < SHORT && !mail.composing_new()).map(|key| thread::conversation_title(mail, key, mail.summary(key)));
            b.child(row().key("band-start").center_y().min_w(0.0).shrink().pl(lead).child(turn::lead_slot(back)))
                .children(subject.map(|t| text(t.clone()).key("band-subject").font(weight(ty::UI, 600.0)).color(i.text).truncate().shrink().min_w(0.0).ml(6.0).role("heading").level(1).label(t.clone()).help(t)))
                .child(el().key("spacer").grow(1.0).min_w(8.0).a11y_hidden())
                .child(end)
        }
    }
}

/// The conversation, or a new message, in the list's place, under the band: it fades in over
/// the list as it opens, whole and still, and out as it closes (turn::page_fade).
fn reader_pane(s: &App, k: &Kit, chrome: Chrome) -> El {
    let mail = &s.mail;
    // A short window's band carries the subject where the pills give way (reading_band).
    let short = chrome.height < SHORT && !mail.composing_new() && !pills_stay(s, chrome);
    let base = if mail.on_feed() { Layout::Column.feed() } else { Layout::Column.reader() };
    let look = crate::layout::ReaderLook { title_in_band: short, ..base };
    let body = if mail.composing_new() {
        compose::new_page::<App>(k, mail, &s.composer, look)
    } else if mail.sched_open() && !matches!(mail.selection(), crate::mail::Selection::Reading { .. }) {
        match places::sched_cursor(s) {
            Some(o) => compose::scheduled_page::<App>(k, mail, o, look),
            None => el(),
        }
    } else if let Some(key) = mail.open_key() {
        thread::thread_view::<App>(k, mail, &s.html, &s.composer, key, look)
    } else {
        el()
    };
    // It fades in whole as it comes, and out as it goes; inside it, the next conversation and
    // everything else are cuts (shell/turn.rs).
    turn::page_fade(col().key("reader-pane"))
        .instant_changes()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .min_h(0.0)
        .children(reader_top(s, k, false))
        .child(col().key("reader-body").w_full().grow(1.0).min_h(0.0).child(body))
}

/// Where the band has gone (the docked sidebar out): Back at the conversation's top left and its
/// actions (Remind me, the steps up and down) at its top right, still as it scrolls under them.
/// Close (×), bare: no key round it, a quiet fill under the pointer, as the sidebar's toggle.
fn close_button(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("reader-close")
        .role("button")
        .label("Close")
        .help(if f::touch() { String::new() } else { "Close".to_owned() })
        .shortcut_hint("Esc".to_owned())
        .size(f::target(), f::target())
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::CLOSE, 16.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut App, tx: &mut Tx| s.send(Event::Back, tx));
    k.interactive(theme::craft::press(b))
}

/// The air between the page's top row of controls (Back, ×, the steps) and the tray's edges.
const READER_TOP_IN: f32 = 10.0;

/// `beside`: the list is beside it (Split view): a close (×) rather than Back, and no steps, the
/// list they'd step through being there.
pub(super) fn reader_top(s: &App, k: &Kit, beside: bool) -> Option<El> {
    // In the list's place a conversation or a new message has its Back at its own top whether
    // the band shows or not; beside the list (Split view) only where the band has gone.
    if band_shown() > 0.0 && beside {
        return None;
    }
    let mail = &s.mail;
    let lead = if beside { close_button(k) } else { back_button(k, mail, true) };
    let actions = if beside {
        mail.split_key().filter(|_| !mail.composing_new()).and_then(|key| reader_actions_for(s, k, key, false))
    } else {
        reader_actions(s, k)
    };
    // The same air above, before and after its controls: Back in the page's top left corner and
    // the steps in its top right, each `READER_TOP_IN` from the tray's edges. Where the window's
    // sidebar button stands over the page (the band gone), Back comes after it.
    let (_, reach) = TOP_ROW.get();
    let start = if beside || reach == 0.0 { READER_TOP_IN } else { reach + 8.0 };
    Some(
        row()
            .key("reader-top")
            .w_full()
            .h(f::target() + 2.0 * READER_TOP_IN)
            .pl(start)
            .pr(READER_TOP_IN)
            .center_y()
            .transition(rune::Transition::none())
            .child(lead)
            .child(el().grow(1.0).min_w(12.0).a11y_hidden())
            .children(actions),
    )
}

pub fn view(s: &App, k: &Kit, chrome: Chrome) -> El {
    // The first run, until an account of the person's own is here (onboard/: its tick shows it
    // whenever the directory has none).
    if let Some(page) = crate::onboard::view(s, k, chrome) {
        return page;
    }
    // Split view: the list in a column, the conversation beside it (shell/split.rs).
    if super::split::active(s) {
        return super::split::view(s, k, chrome);
    }
    let a = arrange(s, chrome.width);
    // The reader is laid out for the width it has this frame, not the last one's.
    thread::set_pane_now(Some(a.main));
    let shown = reader_visible(s);
    // One band over the list and the conversation alike, so what's in it stays put as a
    // conversation opens and closes (reading_band). First in the tree, for the keys, and
    // painted over the panes.
    // Reading or writing in the list's place keeps the list's band (the sidebar's button, the
    // tabs, Compose and Search) where it was; Back and the steps are at the page's own top
    // (reader_top).
    let _ = reading_band;
    let band = list_band_for(s, k, a, chrome);
    let head = tray_top(chrome.height);
    let gutter = theme::depth::gutter();
    // The tray (tier 1): its ground and hairline, then what it holds, clipped a hair inside the
    // hairline so nothing in it (a day's heading held at the top, a designed message's own
    // ground) ever paints over the edge. The list and the conversation are both in it, so the
    // frame stays still as one takes the other's place.
    let ground = theme::depth::tray(el().key("tray").pin(Some(0.0), Some(head), Some(0.0), Some(0.0)), k.dark).a11y_hidden();
    let mut held = el().key("tray-held").pin(Some(1.0), Some(head + 1.0), Some(1.0), Some(1.0)).clip_rounded(theme::depth::TRAY - 1.0).child(list_pane(s, k, chrome, shown).absolute(0.0, 0.0));
    if shown {
        held = held.child(reader_pane(s, k, chrome));
    }
    let main = el().key("main").w(a.main).h_full().min_w(0.0).children(band_over(band).map(|b| place_band(b, a.main, &s.mail).paint_order(1))).child(ground).child(held);
    // The canvas (tier 0) is the window's own fill (shell/mod.rs): the tray stands a gutter in
    // from its sides and foot, under the band.
    let split = row().key("split").w_full().h_full().px(gutter).pb(gutter + f::safe()[2].min(gutter)).child(main);
    // Arriving from the first run's last step: the inbox rises in as the page lifts away.
    if s.onboard.arriving {
        return split.transition(rune::Transition::offset(0.0, 22.0).combined(rune::Transition::opacity()).springs(rune::SpringPair::new(rune::Spring::new(0.6, 0.0), rune::Spring::NONE))).enter_delay(0.2);
    }
    split
}
