//! The screen's motion: how the list's pages, the rows and the panels come and go, on one set
//! of springs. Nothing waits for motion: whatever an input brings is on screen, whole, in the
//! first frame, and what moves moves for 120 to 220 ms (Superhuman's core moves are instant).
//!
//! - Tabs (Important, Feed, Other, the person's splits and pinned labels): the raised pill under
//!   the tab travels to the new one at the press (`MARK`) and counts roll; the new tab's list
//!   shows the frame it lands, nudged in from the side its tab is on (`TURN`), the old one gone
//!   at once. The inbox's splits keep their own scroll. A press mid-flight retargets: the pill
//!   flies on from where it is; a held key cuts from tab to tab.
//! - ⌘K: the floating bar at the list's foot rises and opens into the command menu, and sinks
//!   back into the bar as it closes (`LIFT`, dock.rs).
//! - Opening a conversation keeps the band where it is (Ryan, 2026-12-02: "we lose this up
//!   here… it feels like we're in an entirely different app now"): the pills stay on the split
//!   it came from, the unread count becomes Back ("‹ Important") in its place, and the
//!   conversation's actions come in at the band's end. How the page comes and goes is the
//!   person's choice (Settings › Appearance › Opening a conversation): Instant, a cut both ways
//!   (the default), or Crossfade, the page fading in over the list in place and, on Back, fading
//!   and dropping a few points before the rows slot up into their places and fade in, the row
//!   just read first, then from the top of what's in sight down (`slot`), all of it settled
//!   inside 250 ms of the press. The rows move by their own offset and opacity, never their
//!   layout, and the list keeps its scroll and its cursor. The open waits, whole, for its page
//!   (up to 150 ms, `thread::ready_to_show`); J and K cut from one conversation to the next;
//!   Reduce Motion makes it Instant.
//! - Rows done, deleted or put off slide out to the left and fade (`ROW_OUT`), then their room
//!   closes quickly (`GAP`); a heading over a row that goes stays where it is; Undo puts the row
//!   back whole, in the key's frame.
//! - The folders drawer comes out of the leading edge its glyph is on (`DRAWER_IN`); menus and
//!   search open whole the next frame; the drawer (its scrim too), menus and search go at once
//!   as they close: nothing of them fades over what comes next.
//!
//! Springs have no bounce and are chosen by duration; what leaves is quicker than what comes.
//! Under Reduce Motion Rune drops the travel and scale and keeps a short fade.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use rune::{AnimExt, Color, El, Spring, SpringPair, Transition, Tx, col, el};

use crate::parts::list;

/// A tab's list nudged in from the side its tab is on.
pub const TURN: Spring = Spring::new(0.18, 0.0);
/// How far it comes from (points).
const TURN_BY: f32 = 24.0;
/// The tab pill's travel.
pub const MARK: Spring = crate::theme::craft::DETENT;
/// How the command palette comes in at the window's top (Ryan, 2026-12-02: "a generic ⌘K
/// palette at the top, maybe with a nice animation where it swoops down or morphs from another
/// component"): a short fall into place (`Swoop`), or growing out of the split pills' track
/// (`Morph`). The shipped one is `PALETTE`; a debug build can draw the other for comparison
/// (INBOX_PALETTE_MOTION=swoop|morph).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaletteMotion {
    Swoop,
    Morph,
}
pub const PALETTE: PaletteMotion = PaletteMotion::Swoop;

pub fn palette_motion() -> PaletteMotion {
    thread_local! {
        static PICK: PaletteMotion = match inbox_api::lab_var_os!("INBOX_PALETTE_MOTION").filter(|_| cfg!(debug_assertions)) {
            Some(v) if v == "morph" => PaletteMotion::Morph,
            Some(v) if v == "swoop" => PaletteMotion::Swoop,
            _ => PALETTE,
        };
    }
    PICK.with(|p| *p)
}

/// The shape the split pills' track and the palette share when the palette morphs out of it.
pub const PALETTE_SURFACE: &str = "palette-surface";
/// The swoop: in over 200 ms, no bounce; out a touch quicker.
pub const SWOOP_IN: Spring = Spring::new(0.20, 0.0);
pub const SWOOP_OUT: Spring = Spring::new(0.16, 0.0);
/// How far above its place it starts, and how small.
const SWOOP_BY: f32 = -14.0;
const SWOOP_SCALE: f32 = 0.97;

/// The palette's entrance and exit when it swoops: falling the last few points into place while
/// it fades in and grows from 0.97 about its top centre, and the same back out on Escape. Set on
/// the palette's layer (the whole window, the palette at its top), so the exit plays too.
pub fn swoop() -> Transition {
    Transition::offset(0.0, SWOOP_BY).combined(Transition::scale_anchor(SWOOP_SCALE, rune::Vec2::new(0.5, 0.0))).springs(SpringPair::new(SWOOP_IN, SWOOP_OUT))
}

/// The floating bar rising into the command menu, and the menu sinking back into it: one shape
/// changing place, size and corners in under 200 ms, no bounce (Ryan, 2026-12-02: "a hundred
/// or two hundred milliseconds… morphs up into a thing up here").
pub const LIFT: Spring = Spring::new(0.18, 0.0);
/// What's in that shape: hidden while it travels, fading in as it arrives (a keyframed track on
/// the render clock: a delayed entrance doesn't hold inside a flying shape).
const LIFT_CONTENT: [rune::Beat; 3] = [rune::Beat::new(0.0).opacity(0.0), rune::Beat::new(0.11).opacity(0.0), rune::Beat::new(0.20).opacity(1.0).easing(rune::Easing::EASE_OUT)];

/// What's in the bar or the menu, each time it comes: hidden while the shape morphs, fading in
/// over its last moments. Gone at once as it leaves (the shape it's in flies on).
pub fn lift_content(e: El) -> El {
    e.sequence(rune::Sequence::new(&LIFT_CONTENT)).transition(Transition::none())
}
/// A count's number rolling in, and the old one out.
pub const ROLL_IN: Spring = Spring::new(0.18, 0.0);
pub const ROLL_OUT: Spring = Spring::new(0.12, 0.0);
/// A row leaving the list (Done, Delete, Remind me) by its whole width.
pub const ROW_OUT: Spring = Spring::new(0.125, 0.0);
/// A row's room closing after it has gone (the list's growth spring).
pub const GAP: Spring = Spring::new(0.12, 0.0);
/// The folders drawer coming out of the window's leading edge.
pub const DRAWER_IN: Spring = Spring::new(0.2, 0.0);
/// Opening a conversation (Settings › Appearance › Opening a conversation). Instant, the default:
/// the page takes the list's place in one frame, and the list takes the page's on Back, its scroll
/// and cursor as they were. Crossfade: the list fades out as the page fades in, in place, on one
/// 140 ms curve, nothing moving; on Back the page fades and drops a few points, then the rows slot
/// up into their places (`slot`). J and K cut from one conversation to the next either way, and
/// Reduce Motion makes both a cut (Ryan, 2026-12-03, choosing among six ways in: "Instant"
/// and "Crossfade", Instant by default; the row's words flying into the page was "too much
/// motion").
const CROSSFADE: Spring = Spring::new(0.14, 0.0);
/// What comes into the band and goes from it on Back, and how far the band's first words roll
/// as Back becomes the unread count again.
pub const OPEN_IN: Spring = Spring::new(0.2, 0.0);
pub const OPEN_OUT: Spring = Spring::new(0.12, 0.0);
const LEAD_BY: f32 = 6.0;
/// How far the list's rows sit below their places under an open conversation (put there unseen,
/// once the list has faded out), to rise from on Back.
pub const RECEDE_BY: f32 = 12.0;
/// Back: the page fading and dropping (90% gone by 62 ms, 98% by 93 ms).
const BACK_OUT: Spring = Spring::new(0.10, 0.0);
const BACK_DROP: f32 = 6.0;
/// Back: when the first row starts (the page is at 7% then), how much later each next one does,
/// and the latest any starts, and the curve they rise and fade in on (2% from rest at 111 ms).
/// The last is within 2% of its place at 70 + 48 + 111 = 229 ms of the press: the polish gate's
/// 250 ms, from the input, holds for every row.
const SLOT_AFTER: f32 = 0.07;
const SLOT_STEP: f32 = 0.014;
const SLOT_CAP: f32 = 0.048;
const SLOT_IN: Spring = Spring::new(0.12, 0.0);
/// How long the rows keep the curves they slot in on (they've settled well before).
const SLOT_SECS: f64 = 0.3;
/// Under an open conversation the rows' own opacity goes to 0, and they sink, once the list has
/// faded out with its pane, so Back starts them from nothing, below their places.
const HIDE_AFTER: f32 = 0.25;

/// Where the list's rows are: in their places, under a conversation, or slotting back in after
/// Back (until when, and the conversation just read, which comes first).
#[derive(Clone, Default, PartialEq)]
enum Rows {
    #[default]
    Rest,
    Covered,
    Slotting(f64, Option<inbox_api::Key>),
}

/// What the reader showed last frame: whether it was on screen, and the conversation.
#[derive(Clone, Default)]
struct Reading {
    shown: bool,
    key: Option<inbox_api::Key>,
}

thread_local! {
    static READING: RefCell<Reading> = RefCell::new(Reading::default());
    /// Which way the band's first words last changed: to Back as a conversation opens (1, a
    /// cross-fade in place), to the unread count going back (-1, rolling down into place).
    static LEAD_DIR: Cell<f32> = const { Cell::new(1.0) };
    static ROWS: RefCell<Rows> = const { RefCell::new(Rows::Rest) };
    /// Changes as the rows' state does (the list's virtual rows are built again).
    static ROWS_SERIAL: Cell<u64> = const { Cell::new(0) };
    /// The system's (or a capture's) Reduce Motion, as the view last read it.
    static REDUCED: Cell<bool> = const { Cell::new(false) };
    /// Whether opening and closing a conversation cross-fade: the person's choice, never under
    /// Reduce Motion.
    static CROSSFADING: Cell<bool> = const { Cell::new(false) };
}

fn set_rows(r: Rows) {
    ROWS.with_borrow_mut(|now| *now = r);
    ROWS_SERIAL.with(|n| n.set(n.get() + 1));
}

/// Whether a conversation opens and closes with a cross-fade, for `motion` (the person's choice).
fn crossfades(motion: inbox_core::settings::OpenMotion) -> bool {
    motion == inbox_core::settings::OpenMotion::Crossfade && !REDUCED.with(Cell::get)
}

fn crossfading() -> bool {
    CROSSFADING.with(Cell::get)
}

/// Before the view is built: the system's Reduce Motion, and whether this frame's conversation
/// opens and closes with a cross-fade (`motion`, the person's choice).
pub fn begin(cx: &rune::Cx<crate::app::App>, motion: inbox_core::settings::OpenMotion) {
    REDUCED.with(|r| r.set(cx.is_reduced_motion()));
    CROSSFADING.with(|c| c.set(crossfades(motion)));
}

/// After every event and poll: the reader came on screen, or went. Instant lands the whole
/// change in one frame, the band's too; Crossfade asks for motion in the change that brings it
/// (an open often lands in a frame nothing in the window's input caused: its page was read), and
/// on Back sets the rows slotting back in. J and K change nothing here: the page cuts to the next
/// conversation in both. Whether the view needs drawing again.
pub fn tend_reader(s: &crate::app::App, tx: &mut Tx) -> bool {
    let mail = &s.mail;
    // Split view's reader stands beside the list and never covers it: nothing opens or closes.
    let split = super::split::active(s);
    let shown = !split && super::zen::reader_visible(s);
    let key = mail.open_key().filter(|_| !split && !mail.composing_new()).cloned();
    let now = tx.clock();
    let fade = crossfades(mail.settings().open_motion);
    CROSSFADING.with(|c| c.set(fade));
    let mut redraw = false;
    // The rows have slotted back in: they drop the curves they came on.
    let slotted = ROWS.with_borrow(|r| match r {
        Rows::Slotting(until, _) if now >= *until => true,
        Rows::Slotting(until, _) => {
            tx.wake_at(*until);
            false
        }
        _ => false,
    });
    if slotted {
        set_rows(Rows::Rest);
        redraw = true;
    }
    let last = READING.with_borrow(Reading::clone);
    if last.shown == shown && last.key == key {
        return redraw;
    }
    READING.with_borrow_mut(|r| *r = Reading { shown, key: key.clone() });
    match (last.shown, shown, fade) {
        (false, true, true) => {
            tx.animated();
            LEAD_DIR.with(|d| d.set(1.0));
            set_rows(Rows::Covered);
        }
        (true, false, true) => {
            tx.animated();
            LEAD_DIR.with(|d| d.set(-1.0));
            // The page goes, then the rows come.
            set_rows(Rows::Slotting(now + SLOT_SECS, last.key.clone()));
            tx.wake_at(now + SLOT_SECS);
        }
        (false, true, false) | (true, false, false) => {
            tx.instant();
            LEAD_DIR.with(|d| d.set(if shown { 1.0 } else { -1.0 }));
            set_rows(Rows::Rest);
        }
        _ => {}
    }
    true
}

/// The band's first words, the unread count or Back. Crossfade: Back fades in over the count as
/// a conversation opens, in place, and going back the count rolls down into place as Back rolls
/// on out. Instant: they swap in one frame.
pub fn lead_slot(content: El) -> El {
    let d = if LEAD_DIR.with(Cell::get) > 0.0 { 0.0 } else { -1.0 };
    let roll = |by: f32, pair: SpringPair| Transition::offset(0.0, by).combined(Transition::opacity()).springs(pair);
    rune::row()
        .key("band-lead")
        .center_y()
        .min_w(0.0)
        .shrink()
        // As wide as the band's side region where that's fixed (beside the pills), so the count
        // becoming Back changes what's in it, never its size: in one frame (Instant) a size
        // change would be a layout shift. Content-wide elsewhere (nothing to grow into).
        .grow(1.0)
        .animated_changes()
        .child_exit(roll(-d * LEAD_BY, SpringPair::new(OPEN_OUT, OPEN_OUT)))
        .child(content.transition(roll(d * LEAD_BY, SpringPair::new(CROSSFADE, OPEN_OUT))))
}

/// The conversation's actions at the band's end: they fade in with the page, and out going back.
pub fn reader_actions() -> Transition {
    Transition::opacity().springs(SpringPair::new(CROSSFADE, OPEN_OUT))
}

/// The conversation's pane. Crossfade: it fades in over the list, in place; on Back it fades and
/// drops a few points before the rows come back (`slot`). Instant: whole, the frame it's ready,
/// and gone the frame Back is pressed (an instant change lands both: `tend_reader`).
pub fn page_fade(e: El) -> El {
    let out = Transition::offset(0.0, BACK_DROP).combined(Transition::opacity());
    e.transition(Transition::asymmetric(Transition::opacity(), out).springs(SpringPair::new(CROSSFADE, BACK_OUT)))
}

/// When the rows' state last changed (the list builds its rows again).
pub fn rows_version() -> u64 {
    ROWS_SERIAL.with(Cell::get)
}

/// Whether the rows are slotting back in after a cross-faded Back.
fn slotting() -> bool {
    crossfading() && ROWS.with_borrow(|r| matches!(r, Rows::Slotting(..)))
}

/// The list's pane under an open conversation: faded out as the page fades in; on Back it fades
/// in once the page has nearly gone, with its first row.
pub fn list_fade(e: El, covered: bool) -> El {
    let curve = if covered { rune::Anim::from(CROSSFADE) } else if slotting() { SLOT_IN.delay(SLOT_AFTER) } else { rune::Anim::from(OPEN_IN) };
    e.opacity(if covered { 0.0 } else { 1.0 }).opacity_motion(curve)
}

/// The floating bar under an open conversation: faded out with the list, and put `RECEDE_BY`
/// down once out of sight; on Back it rises back with the last rows.
pub fn dock_fade(e: El, covered: bool) -> El {
    let back = slotting();
    let late = SLOT_IN.delay(SLOT_AFTER + SLOT_CAP);
    let curve = if covered { rune::Anim::from(CROSSFADE) } else if back { late } else { rune::Anim::from(OPEN_IN) };
    let travel = if covered { rune::Anim::INSTANT.delay(HIDE_AFTER + 0.02) } else if back { late } else { rune::Anim::from(OPEN_IN) };
    e.opacity(if covered { 0.0 } else { 1.0 }).opacity_motion(curve).offset(0.0, if covered { RECEDE_BY } else { 0.0 }).offset_motion(travel)
}

/// A row of the list (a conversation, a day's heading), `i` its place in the list and `top`
/// the first row clear of the day's heading held at the list's top (parts/list.rs
/// `first_in_sight`). Crossfade: under an open conversation, once the list has faded out with its
/// pane, its own opacity goes to 0 and it sinks `RECEDE_BY`, unseen. On Back it slots up into its
/// place and fades in, by its own offset and opacity (its layout never moves): the conversation
/// just read first, then from the top of what's in sight down, `SLOT_STEP` apart, none later
/// than `SLOT_CAP`. At rest, and in Instant, nothing.
pub fn slot(e: El, key: Option<&inbox_api::Key>, i: usize, top: usize) -> El {
    let read = ROWS.with_borrow(|r| matches!(r, Rows::Slotting(_, Some(read)) if key == Some(read)));
    // Above `top` (scrolled out, or under the day's heading held over the list's top) it comes
    // last, once that heading is whole over it.
    slot_at(e, if read { 0 } else if i < top { usize::MAX } else { i - top + 1 })
}

/// A day's heading held over the rows of its day (parts/list.rs held_copies): it slots in
/// first, so it's nearly whole before the row it covers shows through it.
pub fn slot_lead(e: El) -> El {
    slot_at(e, 0)
}

fn slot_at(e: El, order: usize) -> El {
    if !crossfading() {
        return e;
    }
    ROWS.with_borrow(|r| match r {
        Rows::Rest => e,
        Rows::Covered => e.offset(0.0, RECEDE_BY).offset_motion(rune::Anim::INSTANT.delay(HIDE_AFTER + 0.02)).opacity(0.0).opacity_motion(rune::Anim::INSTANT.delay(HIDE_AFTER)),
        Rows::Slotting(..) => {
            let curve = SLOT_IN.delay(SLOT_AFTER + (order as f32 * SLOT_STEP).min(SLOT_CAP));
            e.offset(0.0, 0.0).offset_motion(curve).opacity(1.0).opacity_motion(curve)
        }
    })
}
thread_local! {
    /// The page last drawn, the way the last turn went along the tabs or sidebar, and whether it
    /// moved vertically (sidebar order) or horizontally (top-bar tabs).
    static PAGE: RefCell<(String, i32, bool)> = const { RefCell::new((String::new(), 1, false)) };
    /// The page the frame last tended.
    static SHOWN: RefCell<String> = const { RefCell::new(String::new()) };
    /// Until when a tab's list lands whole, its key held down.
    static HELD_UNTIL: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    /// Until when the lists landing still belong to rows the person moved.
    static ROWS_UNTIL: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    /// Each tab's count as last drawn, and which way it last rolled.
    static COUNTS: RefCell<HashMap<String, (usize, f32)>> = RefCell::new(HashMap::new());
}

/// Tab or Shift-Tab: held down, the list waits for the key to stop, then lands once (Mail's
/// HoldTabs). The raised pill keeps sliding through the repeats, each one retargeting it from
/// where it is at the speed it has, as a click does: the repeats used to cut it from tab to tab
/// (Ryan, 2026-12-02: tabbing "doesn't feel fluid, it feels jittery"). Whether it's held.
pub fn stepping(tx: &mut Tx) -> bool {
    let held = tx.key_repeat();
    if held {
        HELD_UNTIL.with(|h| h.set(tx.clock() + HELD_SECS));
    }
    held
}

/// How long after a repeat its tab's list still lands whole.
const HELD_SECS: f64 = 0.15;

/// Direction and axis (`(dir, vertical)`) for a page change from `last` to `page`.
/// When the docked sidebar is open, navigation items are stacked top-to-bottom so every move
/// between them slides vertically (`vertical = true`). When the sidebar is closed, switching
/// between horizontal top-bar tabs slides horizontally (`vertical = false`), while switching
/// to/from sidebar places (Starred, Archive, Trash, etc.) slides vertically in sidebar order.
fn nav_step(mail: &crate::mail::Mail, last: &str, page: &str) -> Option<(i32, bool)> {
    if last.is_empty() || last == page {
        return None;
    }
    let sidebar_open = crate::parts::sidebar::docked(mail) && mail.sidebar_pinned();
    if !sidebar_open {
        let tabs = mail.tabs();
        let at = |k: &str| tabs.iter().position(|t| t.key == k);
        if let (Some(a), Some(b)) = (at(last), at(page))
            && a != b
        {
            return Some((if b > a { 1 } else { -1 }, false));
        }
    }
    let order = crate::parts::sidebar::page_order(mail);
    let at = |k: &str| order.iter().position(|p| p == k);
    if let (Some(a), Some(b)) = (at(last), at(page))
        && a != b
    {
        return Some((if b > a { 1 } else { -1 }, true));
    }
    None
}

/// Each frame and each event: the page on screen changed (a tab's list landed, often in a frame
/// no input caused, or a place or split was left at a press). From one tab or sidebar place to
/// another the change moves (unless the key is held down), the page has its own scroll back and
/// the keys are on its list, in the change that brings it.
pub fn tend(mail: &crate::mail::Mail, tx: &mut Tx) {
    let page = mail.page();
    let page = page.as_str();
    let Some(last) = SHOWN.with_borrow_mut(|s| (s != page).then(|| std::mem::replace(s, page.to_owned()))) else { return };
    if nav_step(mail, &last, page).is_some() && tx.clock() >= HELD_UNTIL.with(Cell::get) {
        tx.animated();
    }
    // The keys stay with the list, or a split's results: the new page's, in the change that
    // brings it (the one leaving is inert as it goes, and the keys never pass through anything
    // else on the way). Not from a sheet or a menu over it.
    if *mail.overlay() == crate::mail::Overlay::None && mail.open_key().is_none() && !mail.composing_new() {
        tx.focus(if mail.finder().is_some() { super::places::RESULTS_KEY } else { list::KEY }, false);
    }
    // A split opens at its top, in the change that brings its list, so no frame shows the
    // offset the last one was left at (Ryan, 2026-12-03: "when I go to a new tab, it should scroll
    // all the way up and show me the top"). Splits used to keep their own scroll here. Another
    // mailbox (a pinned label, a place) opens at its top as it always has (App::send).
    if page.starts_with("split-") {
        tx.scroll_to_instant(list::KEY, 0.0, 0.0);
    }
}

/// A tab's or sidebar place's page: whole the frame it lands, nudged in horizontally from the
/// side its top-bar tab is on when the sidebar is closed, or vertically matching the sidebar's
/// top-to-bottom order when the sidebar is open or switching between sidebar places.
pub fn page(mail: &crate::mail::Mail, page: &str, content: El) -> El {
    let (d, vertical) = PAGE.with_borrow_mut(|(last, dir, vert)| {
        if last != page {
            if let Some((new_dir, new_vert)) = nav_step(mail, last, page) {
                *dir = new_dir;
                *vert = new_vert;
            }
            page.clone_into(last);
        }
        (*dir as f32, *vert)
    });
    let enter = if vertical { Transition::offset(0.0, d * TURN_BY) } else { Transition::offset(d * TURN_BY, 0.0) };
    content.key(format!("list-page-{page}")).transition(Transition::asymmetric(enter, Transition::none()).springs(SpringPair::new(TURN, Spring::NONE)))
}

/// Where the pages are: the one left is gone the frame the next one lands, so the two never
/// read through each other.
pub fn pages(page: El) -> El {
    col().key("list-pages").w_full().grow(1.0).min_h(0.0).child_exit(Transition::none()).child(page)
}

/// The raised pill in the tabs' track, at `rect` (x, y, width, height in the track): one element
/// under every tab's name that slides to the chosen one on a layout spring (`MARK`), so a press
/// mid-slide retargets it from where it is, at the speed it has, and the names stay drawn over
/// it, the keys' steps too. Going round the end of the tabs it slides back across them like any
/// other step (it used to jump there, acceptance O6, which read as a stutter when tabbing
/// through: Ryan, 2026-12-02). The segmented controls' chosen cell
/// (theme.rs `Segmented`): `chosen` edged with `chosen_edge`, a small flat shadow under it.
pub fn tab_pill(k: &rune_kit::Kit, rect: [f32; 4]) -> El {
    let [x, y, w, h] = rect;
    // A key in the splits' well: it slides to each tab's place and stops dead (theme::craft).
    crate::theme::craft::cell(el().key("tab-pill").absolute(x, y).w(w).h(h).radius(crate::theme::craft::CELL), k.dark)
        .motion(MARK)
        .transition(Transition::none())
        .a11y_hidden()
}

/// How far a count's digits roll (points).
const ROLL_BY: f32 = 7.0;

/// A number whose figures roll as it changes, each on its own: a figure that changes leaves
/// upward and the new one comes from below as the number grows (down as it falls), a figure that
/// stays doesn't move, and a figure gained or lost at the front fades in or out while what follows
/// slides with the width. A change mid-roll retargets from where each figure is. About 180 ms.
pub fn digits(key: &str, n: usize, font: rune::TextStyle, color: Color) -> El {
    let d = COUNTS.with_borrow_mut(|m| {
        let e = m.entry(key.to_owned()).or_insert((n, 1.0));
        if e.0 != n {
            *e = (n, if n > e.0 { 1.0 } else { -1.0 });
        }
        e.1
    });
    let roll = |by: f32| Transition::offset(0.0, by).combined(Transition::opacity()).springs(SpringPair::new(ROLL_IN, ROLL_OUT));
    let figures: Vec<char> = crate::mail::dir::grouped(n).chars().collect();
    let count = figures.len();
    let mut r = rune::row().key(key.to_owned()).center_y().role("none");
    for (at, c) in figures.into_iter().enumerate() {
        // Keyed by place from the right, so the units stay the units as the number grows.
        let place = count - at;
        r = r.child(
            rune::row()
                .key(format!("p{place}"))
                .center_y()
                .clip_rounded(0.0)
                .width_leads()
                .child_exit(roll(-d * ROLL_BY))
                .child(rune::text(c.to_string()).key(format!("f{c}")).font(font).color(color).transition(roll(d * ROLL_BY)))
                .transition(Transition::opacity().springs(SpringPair::new(ROLL_IN, ROLL_OUT))),
        );
    }
    r
}

/// A list row: it slides out to the left by its width and fades as it leaves (Superhuman's way
/// out), then its room closes (the growth stack holds it while it goes). A row that comes (Undo,
/// a tab's list) is there whole, its room with it.
pub fn row() -> Transition {
    Transition::asymmetric(Transition::identity(), Transition::move_edge(rune::Edge::Leading).combined(Transition::opacity())).springs(SpringPair::new(ROW_OUT, ROW_OUT))
}

/// The folders drawer: out of the leading edge its control is on, and gone at once as it closes
/// (a place chosen shows under it in the same frame: acceptance O9).
/// Reduce Motion is on: what slides lands at once.
pub fn reduced() -> bool {
    REDUCED.with(Cell::get)
}

pub fn drawer() -> Transition {
    // A floating sheet (theme::depth): it slides out of the leading edge and fades in on the same
    // curve, so its shadow never pops in ahead of it.
    Transition::asymmetric(Transition::move_edge(rune::Edge::Leading).combined(Transition::opacity()), Transition::none()).springs(SpringPair::new(DRAWER_IN, Spring::NONE))
}

/// The scrim under the drawer, coming with it and gone with it (acceptance O9).
pub fn drawer_scrim() -> Transition {
    Transition::asymmetric(Transition::opacity(), Transition::none()).springs(SpringPair::new(DRAWER_IN, Spring::NONE))
}

/// How long after Done, Delete, a move, Remind me or Undo the lists that land (the engine's answer
/// to it) still move, so a row leaving or coming back isn't cut short by its own answer.
const ROWS_SECS: f64 = 0.6;

/// An event that takes rows out of the list or brings them back.
pub fn note_rows(event: &crate::mail::Event, now: f64) {
    use crate::mail::Event as E;
    let moves = |e: &E| matches!(e, E::Archive | E::ArchiveItem(_) | E::Delete | E::MoveTo(_) | E::Undo | E::Unarchive | E::Spam(_) | E::Remind(_));
    let rows = match event {
        E::Bound(_, e) | E::Alone(_, e) => moves(e),
        e => moves(e),
    };
    if rows {
        ROWS_UNTIL.with(|u| u.set(now + ROWS_SECS));
    }
}

/// Whether rows the person moved are still settling.
pub fn rows_moving(now: f64) -> bool {
    now < ROWS_UNTIL.with(Cell::get)
}
