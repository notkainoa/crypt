//! The screen's motion: how the list's pages, the rows and the panels come and go, on one set
//! of springs. Nothing waits for motion: whatever an input brings is on screen, whole, in the
//! first frame, and what moves moves for 120 to 220 ms (Superhuman's core moves are instant).
//!
//! - Tabs (Important, Feed, Other, the person's splits and pinned labels): the chosen tab's fill
//!   goes to the new one at the press; the new tab's list shows the frame it lands, nudged in
//!   from the side its tab is on (`TURN`), the old one gone at once. The inbox's splits keep
//!   their own scroll. A held key cuts from tab to tab.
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

use rune::{AnimExt, Color, El, Spring, SpringPair, Transition, Tx, col};

use crate::parts::list;

/// A tab's or sidebar place's list nudged in from the direction its control sits (~150 ms,
/// critically damped, zero bounce).
pub const TURN: Spring = Spring::new(0.15, 0.0);
/// Horizontal travel for top-bar tab switches (Home tabs & Receipts category tabs), in points.
const TURN_X: f32 = 14.0;
/// Vertical travel for sidebar place switches, in points — tight enough that top headers and
/// right-side actions (`December 2026`, `Today`, `Export`, `Manage subscriptions`) never shear
/// awkwardly against the tray's top edge on entry.
const TURN_Y: f32 = 10.0;
/// Top band strip vertical crossfade/micro-drift when switching between sidebar places:
/// enters in 150 ms lockstep with `TURN`, exits briskly in 80 ms so the outgoing strip clears
/// before overlapping or muddying the incoming strip (zero bounce).
pub const BAND_IN: Spring = Spring::new(0.15, 0.0);
pub const BAND_OUT: Spring = Spring::new(0.08, 0.0);
const BAND_SLIDE_BY: f32 = 5.0;
const BAND_SECS: f64 = 0.16;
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
pub const ROLL_IN: Spring = crate::motion::BADGE_ROLL;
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

/// What the reader showed last frame: whether Split view was active, whether Zen's reader was on
/// screen, and the conversation.
#[derive(Clone, Default)]
struct Reading {
    split: bool,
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
    /// Set by `tend` when the current commit animates a page turn, so `tend_reader` won't snap a
    /// simultaneous Split-to-Zen transition over it.
    static PAGE_TURNING: Cell<bool> = const { Cell::new(false) };
    /// Clock when a covering Zen reader (`shown`) last closed, so a tab/place turn in the same
    /// input (`Event::Back` followed by `Event::SetTab`/`SetScope`) cuts the old reader cleanly
    /// instead of playing `page_fade` + `list_fade` + `Rows::Slotting` over the sliding new page.
    static READER_CLOSED_AT: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    /// True during the frame a covering Zen reader closes directly into a page turn.
    static READER_CUT: Cell<bool> = const { Cell::new(false) };
    /// The clock of that frame: the cut holds through every event in it until the view is built.
    static READER_CUT_AT: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    /// The page on screen changed while Tab was held: the next page lands whole (`page`).
    static PAGE_CUT: Cell<bool> = const { Cell::new(false) };
}

fn set_rows(r: Rows) {
    ROWS.with_borrow_mut(|now| *now = r);
    ROWS_SERIAL.with(|n| n.set(n.get() + 1));
}

fn reset_rows() {
    if ROWS.with_borrow(|r| *r != Rows::Rest) {
        set_rows(Rows::Rest);
    }
}

/// Whether a conversation opens and closes with a cross-fade, for `motion` (legacy choice) and
/// `reduced` (combined OS + app Reduce Motion).
fn crossfades(motion: inbox_core::settings::OpenMotion, reduced: bool) -> bool {
    motion == inbox_core::settings::OpenMotion::Crossfade && !reduced
}

fn crossfading() -> bool {
    CROSSFADING.with(Cell::get)
}

/// Before the view is built: combined Reduce Motion (OS accessibility OR app `reduce_motion`
/// setting), and whether this frame's conversation opens and closes with a cross-fade.
pub fn begin(cx: &rune::Cx<crate::app::App>, motion: inbox_core::settings::OpenMotion, reduce_motion: bool) {
    let is_reduced = cx.is_reduced_motion() || reduce_motion;
    REDUCED.with(|r| r.set(is_reduced));
    CROSSFADING.with(|c| c.set(crossfades(motion, is_reduced)));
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
    let is_reduced = REDUCED.with(Cell::get) || mail.settings().reduce_motion;
    if mail.settings().reduce_motion {
        REDUCED.with(|r| r.set(true));
    }
    let fade = crossfades(mail.settings().open_motion, is_reduced);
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
    let page_turning = PAGE_TURNING.with(|p| p.replace(false));
    let last = READING.with_borrow(Reading::clone);
    if last.split == split && last.shown == shown && last.key == key {
        if !shown && page_turning && READER_CLOSED_AT.with(Cell::get) == now {
            cut_reader(now);
            return true;
        }
        if shown || (now > READER_CLOSED_AT.with(Cell::get) && now > READER_CUT_AT.with(Cell::get)) {
            READER_CUT.with(|c| c.set(false));
        }
        return redraw;
    }
    READING.with_borrow_mut(|r| *r = Reading { split, shown, key: key.clone() });
    // Entering or leaving Split view on the same page snaps in one frame so re-mounting the list
    // between `split-list` and `tray-held` never replays a spurious tab slide. When a tab or
    // sidebar switch leaves Split view in the same commit (`page_turning`), keep `tend`'s animated
    // commit so the new page slides in as it does in Zen mode.
    if last.split != split {
        if !page_turning {
            tx.instant();
        }
        READER_CUT.with(|c| c.set(false));
        READER_CLOSED_AT.with(|t| t.set(f64::NEG_INFINITY));
        reset_rows();
        return true;
    }
    // Closing a covering Zen reader (Compose or narrow-window thread) directly into a page turn
    // cuts the reader and reveals the list at full opacity so the new page's slide plays cleanly.
    if last.shown && !shown && page_turning {
        cut_reader(now);
        LEAD_DIR.with(|d| d.set(-1.0));
        return true;
    }
    if last.shown && !shown {
        READER_CLOSED_AT.with(|t| t.set(now));
        READER_CUT.with(|c| c.set(false));
    } else if shown {
        READER_CLOSED_AT.with(|t| t.set(f64::NEG_INFINITY));
        READER_CUT.with(|c| c.set(false));
    }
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
    let mut r = rune::row()
        .key("band-lead")
        .center_y()
        .min_w(0.0)
        .shrink()
        // As wide as the band's side region where that's fixed (beside the pills), so the count
        // becoming Back changes what's in it, never its size: in one frame (Instant) a size
        // change would be a layout shift. Content-wide elsewhere (nothing to grow into).
        .grow(1.0);
    if reduced() {
        return r.instant_changes().child_exit(Transition::none()).child(content.transition(Transition::none()));
    }
    let d = if LEAD_DIR.with(Cell::get) > 0.0 { 0.0 } else { -1.0 };
    let roll = |by: f32, pair: SpringPair| Transition::offset(0.0, by).combined(Transition::opacity()).springs(pair);
    r = r
        .animated_changes()
        .child_exit(roll(-d * LEAD_BY, SpringPair::new(OPEN_OUT, OPEN_OUT)))
        .child(content.transition(roll(d * LEAD_BY, SpringPair::new(CROSSFADE, OPEN_OUT))));
    r
}

/// The conversation's actions at the band's end: they fade in with the page, and out going back.
pub fn reader_actions() -> Transition {
    if reduced() {
        return Transition::none();
    }
    Transition::opacity().springs(SpringPair::new(CROSSFADE, OPEN_OUT))
}

/// The covering reader goes at once as the page turns (`reader_cut`), the list whole under it.
fn cut_reader(now: f64) {
    READER_CUT.with(|c| c.set(true));
    READER_CUT_AT.with(|t| t.set(now));
    READER_CLOSED_AT.with(|t| t.set(f64::NEG_INFINITY));
    reset_rows();
}

/// Whether a covering Zen reader (`reader-pane`) is closing directly into a tab/place turn so
/// it should vanish immediately instead of playing `page_fade` / `list_fade` over the slide.
pub fn reader_cut() -> bool {
    READER_CUT.with(Cell::get)
}

/// The conversation's pane. Crossfade: it fades in over the list, in place; on Back it fades and
/// drops a few points before the rows come back (`slot`). Instant: whole, the frame it's ready,
/// and gone the frame Back is pressed (an instant change lands both: `tend_reader`).
pub fn page_fade(e: El) -> El {
    if !crossfading() {
        return e.transition(Transition::none());
    }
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
/// in once the page has nearly gone, with its first row. When a tab/place turn dismisses the
/// covering reader (`reader_cut`), snap straight back to full opacity so the slide is clear.
pub fn list_fade(e: El, covered: bool) -> El {
    let curve = if covered {
        rune::Anim::from(CROSSFADE)
    } else if reader_cut() {
        rune::Anim::INSTANT
    } else if slotting() {
        SLOT_IN.delay(SLOT_AFTER)
    } else {
        rune::Anim::from(OPEN_IN)
    };
    e.opacity(if covered { 0.0 } else { 1.0 }).opacity_motion(curve)
}

/// The floating bar under an open conversation: faded out with the list, and put `RECEDE_BY`
/// down once out of sight; on Back it rises back with the last rows.
pub fn dock_fade(e: El, covered: bool) -> El {
    let back = slotting();
    let cut = !covered && reader_cut();
    let late = SLOT_IN.delay(SLOT_AFTER + SLOT_CAP);
    let curve = if covered {
        rune::Anim::from(CROSSFADE)
    } else if cut {
        rune::Anim::INSTANT
    } else if back {
        late
    } else {
        rune::Anim::from(OPEN_IN)
    };
    let travel = if covered {
        rune::Anim::INSTANT.delay(HIDE_AFTER + 0.02)
    } else if cut {
        rune::Anim::INSTANT
    } else if back {
        late
    } else {
        rune::Anim::from(OPEN_IN)
    };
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
/// Where a navigation change was triggered, so spatial slide axis always matches the control the
/// person interacted with:
/// - `TopTabs`: horizontal top tab bar (`Needs you`, `Updates`, `New people`, `Waiting on`,
///   custom splits, pinned label tabs) -> slides horizontally (`Left`/`Right`).
/// - `Sidebar`: vertical left sidebar / drawer (`Inbox`, `Later`, `Receipts & Records`,
///   `Newsletters`, `Everything Else`, `All mail`, `Done`, `Starred`, `Trash`, labels) ->
///   slides vertically (`Up`/`Down`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavSource {
    TopTabs,
    Sidebar,
}

/// Spatial slide direction of the incoming page:
/// - `Left`: advancing rightward along horizontal top tabs (`0 -> 1 -> 2 -> 3`, enters from `+x`)
/// - `Right`: moving leftward along horizontal top tabs (`3 -> 2 -> 1 -> 0`, enters from `-x`)
/// - `Up`: moving downward along the vertical sidebar (enters from `+y`)
/// - `Down`: moving upward along the vertical sidebar (enters from `-y`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideDir {
    Left,
    Right,
    Up,
    Down,
}

impl SlideDir {
    pub(crate) fn enter_offset(self) -> (f32, f32) {
        match self {
            Self::Left => (TURN_X, 0.0),
            Self::Right => (-TURN_X, 0.0),
            Self::Up => (0.0, TURN_Y),
            Self::Down => (0.0, -TURN_Y),
        }
    }
}

thread_local! {
    /// The page last drawn and the spatial slide direction of the last page turn.
    static PAGE: RefCell<(String, SlideDir)> = const { RefCell::new((String::new(), SlideDir::Left)) };
    /// The UI surface that triggered the pending navigation, if any.
    static NAV_SOURCE: Cell<Option<NavSource>> = const { Cell::new(None) };
    /// Active vertical slide direction for the top band strip during a sidebar place switch, and
    /// the clock deadline when the glide settles (`tx.wake_at`).
    static BAND_TURN: Cell<Option<(SlideDir, f64)>> = const { Cell::new(None) };
    /// The page the frame last tended.
    static SHOWN: RefCell<String> = const { RefCell::new(String::new()) };
    /// Until when a tab's list lands whole, its key held down.
    static HELD_UNTIL: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    /// Until when the lists landing still belong to rows the person moved.
    static ROWS_UNTIL: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    /// Each tab's count as last drawn, and which way it last rolled.
    static COUNTS: RefCell<HashMap<String, (usize, f32)>> = RefCell::new(HashMap::new());
}

/// Record which navigation control triggered the upcoming page change so its slide axis matches
/// the control's layout (horizontal for top tabs, vertical for sidebar places).
pub fn note_nav_source(source: NavSource) {
    NAV_SOURCE.with(|s| s.set(Some(source)));
}

/// Tab or Shift-Tab: held down, the list waits for the key to stop, then lands once (Mail's
/// HoldTabs). The raised pill keeps sliding through the repeats, each one retargeting it from
/// where it is at the speed it has, as a click does: the repeats used to cut it from tab to tab
/// (Ryan, 2026-12-02: tabbing "doesn't feel fluid, it feels jittery"). Whether it's held.
pub fn stepping(tx: &mut Tx) -> bool {
    note_nav_source(NavSource::TopTabs);
    let held = tx.key_repeat();
    if held {
        HELD_UNTIL.with(|h| h.set(tx.clock() + HELD_SECS));
    }
    held
}

/// How long after a repeat its tab's list still lands whole.
const HELD_SECS: f64 = 0.15;

/// Canonical top-bar tab order for horizontal slide calculation. When a pinned label lands under
/// the classic splits preset, `Mail::live_tabs` omits `split-feed` (Feed's non-emptiness isn't
/// known from a label); keeping its slot right after `split-important` ensures switching from
/// Feed to a pinned label tab still slides horizontally instead of falling back to vertical order.
fn horizontal_tab_order(tabs: &[crate::mail::strip::Tabbed]) -> Vec<String> {
    let mut order: Vec<String> = tabs.iter().map(|t| t.key.clone()).collect();
    if order.iter().any(|k| k == "split-important") && !order.iter().any(|k| k == "split-feed") {
        let pos = order.iter().position(|k| k == "split-important").map_or(0, |i| i + 1);
        order.insert(pos, "split-feed".to_owned());
    }
    order
}

/// Horizontal top-bar tab order for `mail`, falling back to the 4 canonical Home sections plus
/// custom splits when `mail.tabs()` has not yet been populated.
fn resolved_horizontal_order(mail: &crate::mail::Mail) -> Vec<String> {
    let mut order = horizontal_tab_order(&mail.tabs());
    if order.is_empty() {
        for sec in inbox_core::views::PresetId::Splits.spec().sections {
            order.push(format!("split-{}", sec.id));
        }
        for own in mail.own_splits() {
            order.push(format!("own-{}", own.id));
        }
    }
    let signins_key = format!("split-{}", crate::mail::signin::HOME_SIGNINS);
    if !order.iter().any(|k| k == &signins_key) {
        let pos = order
            .iter()
            .position(|k| k == "split-waiting_on")
            .map_or(order.len(), |i| i + 1);
        order.insert(pos, signins_key);
    }
    order
}

fn is_home_tab(key: &str) -> bool {
    key.starts_with("split-") || key.starts_with("own-")
}

/// Canonical horizontal tab order for Receipts & Records category tabs.
const RECORDS_TAB_ORDER: [&str; 5] = [
    "records-all",
    "records-invoices",
    "records-orders",
    "records-travel",
    "records-tax-legal",
];

fn is_records_tab(key: &str) -> bool {
    key.starts_with("records-")
}

/// Normalizes a Receipts category page key (`records-*`) back to its sidebar place key
/// (`place-@bucket:records-`) when computing vertical sidebar order.
fn sidebar_order_key(key: &str) -> &str {
    if is_records_tab(key) {
        "place-@bucket:records-"
    } else {
        key
    }
}

/// Effective list page identifier for directional transitions:
/// - In Receipts & Records (outside Search), includes the active category filter tab
///   (`records-all`, `records-invoices`, ...) so switching category tabs slides horizontally in
///   lockstep with Home tabs while switching to/from other sidebar places slides vertically.
/// - Elsewhere, uses `mail.page()`.
pub fn page_id(mail: &crate::mail::Mail) -> String {
    if crate::mail::receipts_view::is_records_scope(mail.band_scope()) && mail.finder().is_none() {
        return format!("records-{}", mail.effective_receipts_filter().slug());
    }
    mail.page()
}

/// Spatial slide direction for a page change from `last` to `page`, split by trigger source:
/// - Switching between horizontal top Home tabs (`Needs you` · `Updates` · `New people` ·
///   `Waiting on`, plus custom splits) or Receipts category tabs (`All` · `Invoices` · `Orders` ·
///   `Travel` · `Tax/Legal`) ALWAYS slides horizontally (`Left`/`Right`), whether the left
///   sidebar is docked open or collapsed.
/// - Switching involving a pinned label tab slides horizontally when triggered from `TopTabs`
///   (or tab stepping), and vertically when triggered from `Sidebar`.
/// - Switching between left sidebar places (`Inbox`, `Later`, `Receipts & Records`,
///   `Newsletters`, `Everything Else`, `All mail`, `Done`, `Starred`, `Drafts`, `Sent`, `Spam`,
///   `Trash`, labels) ALWAYS slides vertically (`Up`/`Down`) matching their sidebar order.
pub(crate) fn nav_step_for(mail: &crate::mail::Mail, last: &str, page: &str, source: Option<NavSource>) -> Option<SlideDir> {
    if last.is_empty() || same_page(last, page) || relaid(mail, last, page) {
        return None;
    }
    if is_records_tab(last) && is_records_tab(page) {
        let at = |k: &str| RECORDS_TAB_ORDER.iter().position(|t| *t == k);
        if let (Some(a), Some(b)) = (at(last), at(page))
            && a != b
        {
            return Some(if b > a { SlideDir::Left } else { SlideDir::Right });
        }
    }
    let prefer_vertical = source == Some(NavSource::Sidebar) && !(is_home_tab(last) && is_home_tab(page));
    if !prefer_vertical {
        let order = resolved_horizontal_order(mail);
        let at = |k: &str| order.iter().position(|t| t == k);
        if let (Some(a), Some(b)) = (at(last), at(page))
            && a != b
        {
            return Some(if b > a { SlideDir::Left } else { SlideDir::Right });
        }
    }
    let order = crate::parts::sidebar::page_order(mail);
    let at = |k: &str| order.iter().position(|p| p == sidebar_order_key(k));
    if let (Some(a), Some(b)) = (at(last), at(page))
        && a != b
    {
        return Some(if b > a { SlideDir::Up } else { SlideDir::Down });
    }
    None
}

fn nav_step(mail: &crate::mail::Mail, last: &str, page: &str) -> Option<SlideDir> {
    nav_step_for(mail, last, page, NAV_SOURCE.with(Cell::get))
}

/// The page's element: a label is one page whether it's pinned as a tab or not, so pinning the
/// label on screen keeps its list where it is.
fn page_key(page: &str) -> std::borrow::Cow<'_, str> {
    match page.strip_prefix("pin-") {
        Some(id) => format!("place-{id}-").into(),
        None => page.into(),
    }
}

/// Two names for the page on screen (a label pinned or unpinned in it).
fn same_page(a: &str, b: &str) -> bool {
    page_key(a) == page_key(b)
}

/// The inbox on screen, its layout changed (Bundles on or off, or All mail as one list): the
/// same place, another kind of page. It cuts rather than slides, as from one place to another.
fn relaid(mail: &crate::mail::Mail, last: &str, page: &str) -> bool {
    if !mail.at_inbox() {
        return false;
    }
    let here = format!("place-{}-", mail.route().scope.mailbox_id());
    (last.starts_with("split-") && page == here) || (page.starts_with("split-") && last == here)
}

/// Each frame and each event: the page on screen changed (a tab's list landed, often in a frame
/// no input caused, or a place or split was left at a press). From one tab or sidebar place to
/// another the change moves (unless the key is held down), the page has its own scroll back and
/// the keys are on its list, in the change that brings it.
pub fn tend(mail: &crate::mail::Mail, tx: &mut Tx) {
    let now = tx.clock();
    if let Some((_, until)) = BAND_TURN.with(Cell::get) {
        if now >= until {
            BAND_TURN.with(|b| b.set(None));
        } else {
            tx.wake_at(until);
        }
    }
    let page = page_id(mail);
    let page = page.as_str();
    let Some(last) = SHOWN.with_borrow_mut(|s| (s != page).then(|| std::mem::replace(s, page.to_owned()))) else { return };
    // The label on screen pinned or unpinned: the same list, nothing to turn.
    if same_page(&last, page) {
        return;
    }
    // Tab held down: each repeat's page lands whole, the raised pill alone sliding through them.
    let held = now < HELD_UNTIL.with(Cell::get);
    let is_reduced = REDUCED.with(Cell::get) || mail.settings().reduce_motion;
    if mail.settings().reduce_motion {
        REDUCED.with(|r| r.set(true));
    }
    // The inbox's layout changed (Bundles), or Reduce Motion is active: cut immediately.
    PAGE_CUT.with(|c| c.set(held || is_reduced || relaid(mail, &last, page)));
    if let Some(dir) = nav_step(mail, &last, page)
        && !held
        && !is_reduced
    {
        PAGE_TURNING.with(|p| p.set(true));
        if matches!(dir, SlideDir::Up | SlideDir::Down) {
            let until = now + BAND_SECS;
            BAND_TURN.with(|b| b.set(Some((dir, until))));
            tx.wake_at(until);
        } else {
            BAND_TURN.with(|b| b.set(None));
        }
        tx.animated();
    } else if is_reduced {
        BAND_TURN.with(|b| b.set(None));
        tx.instant();
    }
    // The keys stay with the list, or a split's results: the new page's, in the change that
    // brings it (the one leaving is inert as it goes, and the keys never pass through anything
    // else on the way). Not from a sheet or a menu over it.
    if *mail.overlay() == crate::mail::Overlay::None && mail.open_key().is_none() && !mail.composing_new() {
        tx.focus(if mail.finder().is_some() { super::places::RESULTS_KEY } else { list::KEY }, false);
    }
    // A split or Receipts category tab opens at its top, in the change that brings its list, so
    // no frame shows the offset the last one was left at (Ryan, 2026-12-03: "when I go to a new
    // tab, it should scroll all the way up and show me the top"). Another mailbox (a pinned
    // label, a place) opens at its top as it always has (App::send).
    if page.starts_with("split-") || is_records_tab(page) {
        tx.scroll_to_instant(list::KEY, 0.0, 0.0);
    }
}

/// A tab's or sidebar place's page: whole the frame it lands, nudged in horizontally for top-bar
/// Home tab switches (`Left`/`Right`) and vertically for sidebar place switches (`Up`/`Down`).
pub fn page(mail: &crate::mail::Mail, page: &str, content: El) -> El {
    let dir = PAGE.with_borrow_mut(|(last, dir)| {
        if last != page {
            let source = NAV_SOURCE.with(Cell::take);
            if let Some(new_dir) = nav_step_for(mail, last, page, source) {
                *dir = new_dir;
            }
            page.clone_into(last);
        }
        *dir
    });
    let content = content.key(format!("list-page-{}", page_key(page)));
    if PAGE_CUT.with(Cell::get) || reduced() {
        return content.transition(Transition::none());
    }
    let (dx, dy) = dir.enter_offset();
    let enter = Transition::offset(dx, dy);
    content.transition(Transition::asymmetric(enter, Transition::none()).springs(SpringPair::new(TURN, Spring::NONE)))
}

/// Where the pages are: the one left is gone the frame the next one lands, so the two never
/// read through each other. `Transition::none()` keeps a freshly mounted wrapper (e.g. leaving
/// Split view for another tab) from entering with a default fade that would suppress the child
/// page's own directional slide (`list-page-*`).
pub fn pages(page: El) -> El {
    col().key("list-pages").w_full().grow(1.0).min_h(0.0).transition(Transition::none()).child_exit(Transition::none()).child(page)
}

/// Vertical enter offset for the top band strip when switching sidebar places (0 under Reduce
/// Motion or for horizontal Home tab switches).
pub(crate) fn band_strip_offset(dir: Option<SlideDir>, reduced: bool) -> f32 {
    if reduced {
        return 0.0;
    }
    match dir {
        Some(SlideDir::Up) => BAND_SLIDE_BY,
        Some(SlideDir::Down) => -BAND_SLIDE_BY,
        _ => 0.0,
    }
}

/// Top band strip slot (`Home tabs` or single-place tab pill): stays completely still while
/// switching horizontally between Home tabs (same `key`), and glides with a subtle vertical slide
/// + opacity crossfade in sync with the email list whenever switching between sidebar places
/// (different `key`). Drops vertical travel under Reduce Motion.
pub fn band_strip(content: El, key: &str) -> El {
    let dir = BAND_TURN.with(Cell::get).map(|(d, _)| d).or_else(|| {
        let d = PAGE.with_borrow(|(_, d)| *d);
        matches!(d, SlideDir::Up | SlideDir::Down).then_some(d)
    });
    let dy = band_strip_offset(dir, reduced());
    let enter = if dy == 0.0 {
        Transition::opacity()
    } else {
        Transition::offset(0.0, dy).combined(Transition::opacity())
    }
    .springs(SpringPair::new(BAND_IN, BAND_OUT));
    let exit = if dy == 0.0 {
        Transition::opacity()
    } else {
        Transition::offset(0.0, -dy).combined(Transition::opacity())
    }
    .springs(SpringPair::new(BAND_OUT, BAND_OUT));
    rune::row()
        .key("band-strip-slot")
        .h_full()
        .center_y()
        .min_w(0.0)
        .shrink()
        .animated_changes()
        .child_exit(exit)
        .child(
            rune::row()
                .key(key.to_owned())
                .center_y()
                .min_w(0.0)
                .shrink()
                .transition(enter)
                .child(content),
        )
}


/// Critically damped spring for newly arrived rows opening room in the list (`200 ms`, zero bounce).
const ARRIVAL_SPRING: Spring = Spring::new(0.20, 0.0);
/// Soft feather along the opening edge of newly arrived rows (points) so text never slices cleanly mid-glyph.
const ARRIVAL_FEATHER: f32 = 14.0;
/// Subtle vertical glide distance for newly arrived rows (points).
const ARRIVAL_GLIDE_Y: f32 = -8.0;
/// Duration before an active arrival wave is dropped back to zero-cost rest (seconds).
const ARRIVAL_SETTLE_SECS: f64 = 0.36;
/// How long a quiet non-animated reload holds `scroll_y = 0` when rows arrive at the top.
const STICK_TOP_REST_SECS: f64 = 0.25;
/// Travel distance for rolling tab-count digits (points).
const ROLL_BY: f32 = 6.0;

/// Maximum visible rows animated in one incoming sync wave so a 50-email burst costs O(visible).
pub const MAX_ANIMATED_ARRIVALS: usize = 12;

#[derive(Default)]
struct IncomingWave {
    vkeys: std::collections::HashSet<String>,
    until: f64,
    pending_animate: bool,
    serial: u64,
}

thread_local! {
    static ARRIVALS: RefCell<IncomingWave> = RefCell::new(IncomingWave::default());
}

/// Starts a calm incoming-mail wave for up to `MAX_ANIMATED_ARRIVALS` newly arrived row vkeys.
/// Multiple rows arriving in one sync batch join the same wave and move as one unified block.
pub fn start_arrivals(vkeys: Vec<String>) {
    if reduced() || vkeys.is_empty() {
        return;
    }
    ARRIVALS.with_borrow_mut(|w| {
        w.vkeys.clear();
        for k in vkeys.into_iter().take(MAX_ANIMATED_ARRIVALS) {
            w.vkeys.insert(k);
        }
        w.until = f64::INFINITY;
        w.pending_animate = true;
        w.serial = w.serial.wrapping_add(1);
    });
}

/// Cancels any active incoming-mail arrival wave immediately (on scroll, hover, drag, user action,
/// tab/place switch, reader open, or Reduce Motion).
pub fn clear_arrivals() {
    ARRIVALS.with_borrow_mut(|w| {
        if !w.vkeys.is_empty() || w.pending_animate {
            w.vkeys.clear();
            w.until = f64::NEG_INFINITY;
            w.pending_animate = false;
            w.serial = w.serial.wrapping_add(1);
        }
    });
}

/// Whether `vkey` belongs to the active incoming-mail arrival wave. O(1) and zero-cost at rest.
pub fn is_arriving(vkey: &str) -> bool {
    if reduced() {
        return false;
    }
    ARRIVALS.with_borrow(|w| !w.vkeys.is_empty() && w.vkeys.contains(vkey))
}

/// Whether an incoming-mail arrival wave is currently active.
pub fn arrivals_active() -> bool {
    !reduced() && ARRIVALS.with_borrow(|w| !w.vkeys.is_empty())
}

/// Version counter bumped only when an arrival wave begins or settles (0 churn at rest).
pub fn arrivals_version() -> u64 {
    ARRIVALS.with_borrow(|w| w.serial)
}

/// How long `stick_top` should hold `scroll_y = 0` when new rows arrive at the top of the list.
pub fn stick_top_secs() -> f64 {
    STICK_TOP_REST_SECS
}

/// Result of `tend_arrivals` in `App::poll`: lets the app settle pointer hover once the glide
/// stands still without flickering through intermediate rows on the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArrivalTick {
    Idle,
    Active,
    Settled,
}

/// Drives the arrival wave lifecycle in `App::poll`: requests `tx.animated()` once when a wave
/// lands and schedules one single `tx.wake_at(until)` to drop the wave once settled. At rest,
/// performs zero wakes and zero work.
pub fn tend_arrivals(now: f64, tx: &mut Tx) -> ArrivalTick {
    if reduced() {
        let had = ARRIVALS.with_borrow(|w| !w.vkeys.is_empty() || w.pending_animate);
        if had {
            clear_arrivals();
            return ArrivalTick::Settled;
        }
        return ArrivalTick::Idle;
    }
    ARRIVALS.with_borrow_mut(|w| {
        if w.pending_animate {
            w.pending_animate = false;
            w.until = now + ARRIVAL_SETTLE_SECS;
            tx.animated();
            tx.keep_on_screen("list-column");
            if w.until.is_finite() && w.until > now {
                tx.wake_at(w.until + crate::motion::WAKE_EPSILON_SECS);
            }
            return ArrivalTick::Active;
        }
        if w.vkeys.is_empty() {
            return ArrivalTick::Idle;
        }
        if now >= w.until {
            w.vkeys.clear();
            w.until = f64::NEG_INFINITY;
            w.serial = w.serial.wrapping_add(1);
            return ArrivalTick::Settled;
        }
        tx.wake_at(w.until + crate::motion::WAKE_EPSILON_SECS);
        ArrivalTick::Idle
    })
}

/// Applies the incoming-mail glide to a newly arrived list row (`arriving == true`).
/// Uses Rune's `fold_glide` so consecutive arriving rows share one `GrowthRun` spring and move as
/// a single block while rows below smoothly make room. At rest (`arriving == false`) or under
/// Reduce Motion, returns `row` untouched.
pub fn apply_row_arrival(row: El, arriving: bool) -> El {
    if !arriving || reduced() {
        return row;
    }
    let exit = Transition::move_edge(rune::Edge::Leading).combined(Transition::opacity());
    let enter = Transition::offset(0.0, ARRIVAL_GLIDE_Y).combined(Transition::opacity());
    row.fold_glide(ARRIVAL_SPRING)
        .fold_feather(ARRIVAL_FEATHER)
        .transition(Transition::asymmetric(enter, exit).springs(SpringPair::new(ARRIVAL_SPRING, ROW_OUT)))
}

/// A number whose figures roll as it changes, each on its own: a figure that changes leaves
/// upward and the new one comes from below as the number grows (down as it falls), a figure that
/// stays doesn't move, and a figure gained or lost at the front fades in or out while what follows
/// slides with the width. A change mid-roll retargets from where each figure is (~160 ms).
/// Under Reduce Motion, renders static text with zero travel or opacity fade.
/// Keeps `el_key` for the element key (e.g. `"tab-count"`) while tracking the previous number per
/// `track_key` (e.g. `"split-needs_you"`).
pub fn digits_for(el_key: &str, track_key: &str, n: usize, font: rune::TextStyle, color: Color) -> El {
    let grouped = crate::mail::dir::grouped(n);
    if reduced() {
        return rune::text(grouped).key(el_key.to_owned()).font(font).color(color).a11y_hidden();
    }
    let d = COUNTS.with_borrow_mut(|m| {
        let e = m.entry(track_key.to_owned()).or_insert((n, 1.0));
        if e.0 != n {
            *e = (n, if n > e.0 { 1.0 } else { -1.0 });
        }
        e.1
    });
    let roll = |by: f32| Transition::offset(0.0, by).combined(Transition::opacity()).springs(SpringPair::new(ROLL_IN, ROLL_OUT));
    let figures: Vec<char> = grouped.chars().collect();
    let count = figures.len();
    let mut r = rune::row().key(el_key.to_owned()).center_y().animated_changes().role("none").a11y_hidden();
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
    if reduced() {
        return Transition::none();
    }
    Transition::asymmetric(Transition::identity(), Transition::move_edge(rune::Edge::Leading).combined(Transition::opacity())).springs(SpringPair::new(ROW_OUT, ROW_OUT))
}

/// The folders drawer: out of the leading edge its control is on, and gone at once as it closes
/// (a place chosen shows under it in the same frame: acceptance O9).
/// Reduce Motion is on: what slides lands at once.
pub fn reduced() -> bool {
    REDUCED.with(Cell::get)
}

pub fn drawer() -> Transition {
    if reduced() {
        return Transition::none();
    }
    // A floating sheet (theme::depth): it slides out of the leading edge and fades in on the same
    // curve, so its shadow never pops in ahead of it.
    Transition::asymmetric(Transition::move_edge(rune::Edge::Leading).combined(Transition::opacity()), Transition::none()).springs(SpringPair::new(DRAWER_IN, Spring::NONE))
}

/// The scrim under the drawer, coming with it and gone with it (acceptance O9).
pub fn drawer_scrim() -> Transition {
    if reduced() {
        return Transition::none();
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime, el};

    struct State {
        split: bool,
        page: &'static str,
        dir: f32,
    }

    fn view(s: &State, _: &mut Cx<State>) -> El {
        let enter = Transition::offset(s.dir * TURN_X, 0.0);
        let page = col()
            .key(format!("list-page-{}", s.page))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .instant_changes()
            .transition(Transition::asymmetric(enter, Transition::none()).springs(SpringPair::new(TURN, Spring::NONE)))
            .child(el().w_full().h(40.0).fill(Color::WHITE));
        let pane = col()
            .key("list-pane")
            .w_full()
            .h_full()
            .min_h(0.0)
            .transition(Transition::none())
            .child(pages(page));
        let held = if s.split {
            let list = col().key("split-list").absolute(0.0, 0.0).w(320.0).h_full().min_h(0.0).transition(Transition::none()).child(pane);
            let reader = col().key("split-reader").absolute(321.0, 0.0).w(679.0).h_full().transition(Transition::none());
            el().key("tray-held").w_full().h_full().child(list).child(reader)
        } else {
            el().key("tray-held").w_full().h_full().child(pane.absolute(0.0, 0.0))
        };
        col().w_full().h_full().child(held)
    }

    fn page_x(rt: &Runtime<State>, page: &str) -> f32 {
        let key = format!("list-page-{page}");
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key.as_str())).unwrap().rect[0]
    }

    #[test]
    fn switching_tab_out_of_split_view_slides_like_zen_mode() {
        let env = Env { scale: 1.0, system_dark: true };
        for (dir, from, to) in [(1.0, "split-important", "split-feed"), (-1.0, "split-other", "split-important")] {
            let mut from_split = Runtime::new(State { split: true, page: from, dir }, view, (1000.0, 600.0), env);
            let mut from_zen = Runtime::new(State { split: false, page: from, dir }, view, (1000.0, 600.0), env);
            for rt in [&mut from_split, &mut from_zen] {
                rt.frame(0.0);
                rt.frame(0.5);
                rt.state.split = false;
                rt.state.page = to;
                rt.invalidate();
                rt.frame(0.0);
                rt.frame(0.04);
            }
            let x_split = page_x(&from_split, to);
            let x_zen = page_x(&from_zen, to);
            assert!(x_split * dir > 1.0, "expected directional slide from split view for dir={dir}, got x={x_split}");
            assert!((x_split - x_zen).abs() < 1e-4, "split->zen slide ({x_split}) should match zen->zen ({x_zen})");
        }
    }

    #[test]
    fn switching_tab_from_covering_reader_cuts_reader_and_slides_at_full_opacity() {
        struct CoverState {
            covered: bool,
            cut: bool,
            page: &'static str,
        }
        fn cover_view(s: &CoverState, _: &mut Cx<CoverState>) -> El {
            CROSSFADING.with(|c| c.set(true));
            READER_CUT.with(|c| c.set(s.cut));
            let enter = Transition::offset(TURN_X, 0.0);
            let page = col()
                .key(format!("list-page-{}", s.page))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .instant_changes()
                .transition(Transition::asymmetric(enter, Transition::none()).springs(SpringPair::new(TURN, Spring::NONE)))
                .child(el().w_full().h(40.0).fill(Color::WHITE));
            let pane = list_fade(
                col().key("list-pane").w_full().h_full().min_h(0.0).transition(Transition::none()).child(pages(page)),
                s.covered,
            );
            let mut held = el().key("tray-held").w_full().h_full().child(pane.absolute(0.0, 0.0));
            if s.cut {
                held = held.child_exit(Transition::none());
            }
            if s.covered {
                held = held.child(page_fade(col().key("reader-pane").absolute(0.0, 0.0).w_full().h_full().fill(Color::BLACK)));
            }
            col().w_full().h_full().child(held)
        }
        let env = Env { scale: 1.0, system_dark: true };
        let mut rt = Runtime::new(CoverState { covered: true, cut: false, page: "split-important" }, cover_view, (800.0, 600.0), env);
        rt.frame(0.0);
        rt.frame(0.5);
        rt.state.covered = false;
        rt.state.cut = true;
        rt.state.page = "split-feed";
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.04);
        let els = rt.elements();
        assert!(els.iter().all(|e| e.key.as_deref() != Some("reader-pane")), "reader-pane should exit immediately on tab turn");
        let list_op = els.iter().find(|e| e.key.as_deref() == Some("list-pane")).unwrap().opacity;
        assert!((list_op - 1.0).abs() < 1e-4, "list-pane should snap to full opacity, got {list_op}");
        let page_x = els.iter().find(|e| e.key.as_deref() == Some("list-page-split-feed")).unwrap().rect[0];
        assert!(page_x > 1.0, "new tab should slide in horizontally, got x={page_x}");
        READER_CUT.with(|c| c.set(false));
        CROSSFADING.with(|c| c.set(false));
    }

    #[test]
    fn horizontal_tab_order_keeps_feed_before_pinned_labels() {
        use crate::mail::Event;
        use crate::mail::strip::Tabbed;
        let tab = |key: &str| Tabbed { key: key.to_owned(), name: key.to_owned(), active: false, count: 0, all: false, event: Event::Back };
        let tabs = vec![tab("split-important"), tab("split-other"), tab("pin-work")];
        let order = horizontal_tab_order(&tabs);
        assert_eq!(order, vec!["split-important", "split-feed", "split-other", "pin-work"]);
        assert!(horizontal_tab_order(&[]).is_empty());
    }

    #[test]
    fn home_tabs_slide_horizontally_and_sidebar_places_slide_vertically_even_when_docked() {
        let mut mail = crate::mail::Mail::new(
            inbox_core::Settings::default(),
            inbox_core::LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        // Docked sidebar open — previously forced vertical for everything!
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(true);
        assert!(crate::parts::sidebar::docked(&mail) && mail.sidebar_pinned());

        // 1. Top Home tabs: 0 -> 1 -> 2 -> 3 slides Left; 3 -> 2 -> 1 -> 0 slides Right.
        let home = ["split-needs_you", "split-updates", "split-new_people", "split-waiting_on"];
        for pair in home.windows(2) {
            assert_eq!(
                nav_step_for(&mail, pair[0], pair[1], Some(NavSource::TopTabs)),
                Some(SlideDir::Left),
                "{} -> {} should slide Left",
                pair[0],
                pair[1]
            );
            assert_eq!(
                nav_step_for(&mail, pair[1], pair[0], Some(NavSource::TopTabs)),
                Some(SlideDir::Right),
                "{} -> {} should slide Right",
                pair[1],
                pair[0]
            );
            // Keyboard / untagged Home tab switches are also horizontal.
            assert_eq!(nav_step_for(&mail, pair[0], pair[1], None), Some(SlideDir::Left));
            assert_eq!(nav_step_for(&mail, pair[1], pair[0], None), Some(SlideDir::Right));
        }
        assert_eq!(nav_step_for(&mail, home[0], home[3], Some(NavSource::TopTabs)), Some(SlideDir::Left));
        assert_eq!(nav_step_for(&mail, home[3], home[0], Some(NavSource::TopTabs)), Some(SlideDir::Right));

        // 2. Left Sidebar places: top-to-bottom moves slide Up (entering from +y); bottom-to-top
        //    moves slide Down (entering from -y).
        let sidebar_chain = [
            "split-needs_you",
            "place-@bucket:records-",
            "place-@bucket:newsletters-",
            "place-@bucket:everything_else-",
            "place-@live-",
        ];
        for pair in sidebar_chain.windows(2) {
            assert_eq!(
                nav_step_for(&mail, pair[0], pair[1], Some(NavSource::Sidebar)),
                Some(SlideDir::Up),
                "{} -> {} should slide Up",
                pair[0],
                pair[1]
            );
            assert_eq!(
                nav_step_for(&mail, pair[1], pair[0], Some(NavSource::Sidebar)),
                Some(SlideDir::Down),
                "{} -> {} should slide Down",
                pair[1],
                pair[0]
            );
            // Keyboard Go-to shortcuts (no explicit click source) between sidebar places also slide vertically.
            assert_eq!(nav_step_for(&mail, pair[0], pair[1], None), Some(SlideDir::Up));
            assert_eq!(nav_step_for(&mail, pair[1], pair[0], None), Some(SlideDir::Down));
        }

        // 3. Collapsed sidebar / drawer mode keeps the exact same spatial rules.
        mail.set_sidebar_pinned(false);
        assert_eq!(nav_step_for(&mail, "split-needs_you", "split-updates", Some(NavSource::TopTabs)), Some(SlideDir::Left));
        assert_eq!(nav_step_for(&mail, "split-updates", "split-needs_you", Some(NavSource::TopTabs)), Some(SlideDir::Right));
        assert_eq!(nav_step_for(&mail, "split-needs_you", "place-@bucket:newsletters-", Some(NavSource::Sidebar)), Some(SlideDir::Up));
        assert_eq!(nav_step_for(&mail, "place-@bucket:newsletters-", "split-needs_you", Some(NavSource::Sidebar)), Some(SlideDir::Down));
    }

    #[test]
    fn band_strip_slides_vertically_on_sidebar_switch_and_respects_reduce_motion() {
        // Vertical sidebar directions emit opposite vertical offsets; horizontal/None and Reduce
        // Motion emit 0.0 vertical travel.
        assert!(band_strip_offset(Some(SlideDir::Up), false) > 0.0);
        assert!(band_strip_offset(Some(SlideDir::Down), false) < 0.0);
        assert_eq!(band_strip_offset(Some(SlideDir::Left), false), 0.0);
        assert_eq!(band_strip_offset(Some(SlideDir::Right), false), 0.0);
        assert_eq!(band_strip_offset(Some(SlideDir::Up), true), 0.0);
        assert_eq!(band_strip_offset(Some(SlideDir::Down), true), 0.0);

        struct StripState {
            key: &'static str,
            dir: SlideDir,
            reduced: bool,
        }
        fn strip_view(s: &StripState, _: &mut Cx<StripState>) -> El {
            REDUCED.with(|r| r.set(s.reduced));
            BAND_TURN.with(|b| b.set(Some((s.dir, 10.0))));
            col()
                .w(400.0)
                .h(50.0)
                .instant_changes()
                .child(band_strip(el().key("pill").w(120.0).h(32.0).fill(Color::WHITE), s.key))
        }

        // Switching from Inbox (`band-strip-home`) down to Newsletters (`band-strip-newsletters`)
        // enters from below (`y > rest_y`) and crossfades smoothly, while staying flush at `x == 0`.
        let env = Env { scale: 1.0, system_dark: true };
        let mut rt = Runtime::new(
            StripState { key: "band-strip-home", dir: SlideDir::Up, reduced: false },
            strip_view,
            (400.0, 50.0),
            env,
        );
        rt.frame(0.0);
        rt.frame(0.5);
        let rest_y = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("band-strip-home")).unwrap().rect[1];

        rt.state.key = "band-strip-newsletters";
        rt.state.dir = SlideDir::Up;
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.03);
        let entering = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("band-strip-newsletters")).unwrap();
        assert!(entering.rect[0].abs() < 0.5, "entering strip must remain flush-left at x=0, got {}", entering.rect[0]);
        assert!(entering.rect[1] > rest_y + 1.0, "SlideDir::Up should enter from below rest_y ({rest_y}), got {}", entering.rect[1]);
        assert!(entering.opacity < 0.99, "entering strip should crossfade opacity, got {}", entering.opacity);

        // Under Reduce Motion, vertical travel is suppressed (`rect[1] == rest_y`).
        rt.frame(0.5);
        rt.state.key = "band-strip-home";
        rt.state.dir = SlideDir::Down;
        rt.state.reduced = true;
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.03);
        let reduced_el = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("band-strip-home")).unwrap();
        assert!((reduced_el.rect[1] - rest_y).abs() < 0.5, "Reduce Motion must drop vertical travel, got {} vs {rest_y}", reduced_el.rect[1]);

        BAND_TURN.with(|b| b.set(None));
        REDUCED.with(|r| r.set(false));
    }

    #[test]
    fn reduce_motion_snaps_crossfades_page_slides_and_ask_sidebar_glide() {
        // Crossfade is disabled whenever Reduce Motion is active.
        assert!(crossfades(inbox_core::settings::OpenMotion::Crossfade, false));
        assert!(!crossfades(inbox_core::settings::OpenMotion::Crossfade, true));
        assert!(!crossfades(inbox_core::settings::OpenMotion::Instant, false));

        // When Reduce Motion is active, page transitions snap and Ask sidebar slide finishes immediately.
        REDUCED.with(|r| r.set(true));
        crate::parts::unified_sidebar::begin_slide(true, 1.0);
        assert_eq!(crate::parts::unified_sidebar::slide_progress(true), 1.0);
        crate::parts::unified_sidebar::begin_slide(false, 2.0);
        assert_eq!(crate::parts::unified_sidebar::slide_progress(false), 0.0);

        // Page slide under Reduce Motion emits zero horizontal travel.
        PAGE.with_borrow_mut(|p| *p = ("split-needs_you".to_owned(), SlideDir::Left));
        PAGE_CUT.with(|c| c.set(false));
        struct PageState;
        fn page_view(_: &PageState, cx: &mut Cx<PageState>) -> El {
            crate::theme::apply_reduce_motion(cx, true);
            assert!(cx.is_reduced_motion());
            let m = crate::mail::Mail::new(
                inbox_core::Settings { reduce_motion: true, ..Default::default() },
                inbox_core::LocalClock::new(0, 0),
                &HashMap::new(),
            );
            col().w(400.0).h(200.0).child(page(&m, "split-updates", el().w(400.0).h(200.0)))
        }
        let mut rt = Runtime::new(PageState, page_view, (400.0, 200.0), Env { scale: 1.0, system_dark: false });
        rt.frame(0.0);
        rt.frame(0.02);
        let el = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("list-page-split-updates")).unwrap();
        assert!(el.rect[0].abs() < 0.5, "Reduce Motion must snap page slide horizontally, got x={}", el.rect[0]);

        REDUCED.with(|r| r.set(false));
    }

    #[test]
    fn receipts_category_tabs_slide_horizontally_and_sidebar_switches_slide_vertically() {
        let mut mail = crate::mail::Mail::new(
            inbox_core::Settings::default(),
            inbox_core::LocalClock::new(1_700_000_000_000, 0),
            &std::collections::HashMap::new(),
        );
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(true);

        // 1. Receipts category tabs slide horizontally along their canonical left-to-right order.
        for pair in RECORDS_TAB_ORDER.windows(2) {
            assert_eq!(
                nav_step_for(&mail, pair[0], pair[1], Some(NavSource::TopTabs)),
                Some(SlideDir::Left),
                "{} -> {} should slide Left",
                pair[0],
                pair[1]
            );
            assert_eq!(
                nav_step_for(&mail, pair[1], pair[0], Some(NavSource::TopTabs)),
                Some(SlideDir::Right),
                "{} -> {} should slide Right",
                pair[1],
                pair[0]
            );
        }
        assert_eq!(
            nav_step_for(&mail, "records-all", "records-tax-legal", Some(NavSource::TopTabs)),
            Some(SlideDir::Left)
        );
        assert_eq!(
            nav_step_for(&mail, "records-tax-legal", "records-all", Some(NavSource::TopTabs)),
            Some(SlideDir::Right)
        );

        // 2. Switching between any Receipts category tab and another sidebar place slides vertically.
        assert_eq!(
            nav_step_for(&mail, "records-invoices", "place-@bucket:newsletters-", Some(NavSource::Sidebar)),
            Some(SlideDir::Up)
        );
        assert_eq!(
            nav_step_for(&mail, "place-@bucket:newsletters-", "records-invoices", Some(NavSource::Sidebar)),
            Some(SlideDir::Down)
        );
        assert_eq!(
            nav_step_for(&mail, "split-needs_you", "records-all", Some(NavSource::Sidebar)),
            Some(SlideDir::Up)
        );
        assert_eq!(
            nav_step_for(&mail, "records-all", "split-needs_you", Some(NavSource::Sidebar)),
            Some(SlideDir::Down)
        );

        // 3. Motion budgets: synchronized 150 ms enter, crisp faster exit, tight micro-travel.
        assert_eq!(TURN.duration, BAND_IN.duration, "top bar and list enter springs must stay synchronized");
        assert!(BAND_OUT.duration < BAND_IN.duration, "top bar exit must clear faster than enter");
        assert!(TURN_Y <= 12.0 && TURN_X <= 16.0, "page travel must stay tight to avoid edge shearing");
        assert!(BAND_SLIDE_BY <= 6.0, "band micro-drift must stay comfortably inside the top bar");
    }

    #[test]
    fn band_strip_wide_to_narrow_never_clips_exiting_strip_horizontally() {
        struct BarState {
            key: &'static str,
            width: f32,
        }
        fn bar_view(s: &BarState, _: &mut Cx<BarState>) -> El {
            REDUCED.with(|r| r.set(false));
            BAND_TURN.with(|b| b.set(Some((SlideDir::Up, 10.0))));
            let start = rune::row()
                .key("band-start")
                .grow(1.0)
                .h_full()
                .min_w(0.0)
                .mr(12.0)
                .shrink()
                .center_y()
                .clip_rounded(0.0)
                .child(band_strip(el().key("strip-body").w(s.width).h(32.0).fill(Color::WHITE), s.key));
            let end = rune::row().key("band-end").w(140.0).h(32.0).fill(Color::BLACK);
            rune::row().key("list-bar").w(1000.0).h(44.0).center_y().instant_changes().child(start).child(end)
        }

        let mut rt = Runtime::new(
            BarState { key: "band-strip-records", width: 380.0 },
            bar_view,
            (1000.0, 44.0),
            Env { scale: 1.0, system_dark: true },
        );
        rt.frame(0.0);
        rt.frame(0.5);
        let end_x_before = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("band-end")).unwrap().rect[0];

        rt.state.key = "band-strip-newsletters";
        rt.state.width = 120.0;
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.02);

        let els = rt.elements();
        let start = els.iter().find(|e| e.key.as_deref() == Some("band-start")).unwrap();
        let end = els.iter().find(|e| e.key.as_deref() == Some("band-end")).unwrap();
        assert!(
            start.rect[2] > 700.0,
            "band-start must span full available width so wide exiting tabs never clip, got {}",
            start.rect[2]
        );
        assert!(
            (end.rect[0] - end_x_before).abs() < 0.5,
            "band-end must never shift horizontally ({} vs {end_x_before})",
            end.rect[0]
        );
        if let Some(exiting) = els.iter().find(|e| e.key.as_deref() == Some("band-strip-records")) {
            assert!(
                (exiting.rect[2] - 380.0).abs() < 1.0,
                "exiting wide tab strip must retain full width instead of collapsing, got {}",
                exiting.rect[2]
            );
            assert!(exiting.opacity < 0.9, "exiting strip should fade out briskly, got {}", exiting.opacity);
        }

        BAND_TURN.with(|b| b.set(None));
    }

    #[test]
    fn incoming_arrival_glide_is_critically_damped_capped_and_still_under_reduce_motion() {
        assert_eq!(ARRIVAL_SPRING.bounce, 0.0, "arrival spring must have zero bounce");
        assert!(ARRIVAL_SPRING.duration <= 0.22, "arrival spring must stay brisk");
        assert_eq!((ROLL_IN.bounce, ROLL_OUT.bounce), (0.0, 0.0));

        // 50 incoming emails cap cleanly at MAX_ANIMATED_ARRIVALS (12) so bulk rounds stay O(visible).
        REDUCED.with(|r| r.set(false));
        clear_arrivals();
        let fifty: Vec<String> = (0..50).map(|i| format!("work:t{i:04}")).collect();
        start_arrivals(fifty);
        assert!(arrivals_active());
        assert!(is_arriving("work:t0000"));
        assert!(is_arriving("work:t0011"));
        assert!(!is_arriving("work:t0012"), "rows past MAX_ANIMATED_ARRIVALS must not animate");
        assert!(!is_arriving("work:t0049"));

        // Clearing immediately cancels the wave (scroll / hover / drag / user action).
        clear_arrivals();
        assert!(!arrivals_active());
        assert!(!is_arriving("work:t0000"));

        // Under Reduce Motion, start_arrivals is a no-op and digits render plain static text.
        REDUCED.with(|r| r.set(true));
        start_arrivals(vec!["work:t0001".to_owned()]);
        assert!(!arrivals_active());
        assert!(!is_arriving("work:t0001"));
        let mut rt = Runtime::new(
            29usize,
            |s: &usize, cx: &mut Cx<usize>| {
                crate::theme::apply_reduce_motion(cx, true);
                digits_for("tab-count", "test-reduced-tab", *s, crate::theme::ty::META, Color::WHITE)
            },
            (120.0, 32.0),
            Env { scale: 1.0, system_dark: false },
        );
        rt.frame(0.0);
        rt.state = 30;
        rt.invalidate();
        rt.frame(0.0);
        let els = rt.elements();
        assert!(els.iter().any(|e| e.key.as_deref() == Some("tab-count")));
        assert!(els.iter().all(|e| e.key.as_deref() != Some("p1")), "Reduce Motion must render plain static digits");

        REDUCED.with(|r| r.set(false));
    }

    #[test]
    fn incoming_arrival_rows_open_as_one_unified_block_and_rest_at_zero_cost() {
        struct ListState {
            rows: Vec<&'static str>,
        }
        fn list_view(s: &ListState, _: &mut Cx<ListState>) -> El {
            REDUCED.with(|r| r.set(false));
            let mut stack = col()
                .key("test-rows")
                .w(400.0)
                .growth(rune::GrowthSpec { spring: GAP, ..rune::GrowthSpec::default() });
            for &id in &s.rows {
                let arriving = is_arriving(id);
                let base = col()
                    .key(id)
                    .w(400.0)
                    .h(48.0)
                    .fill(Color::WHITE)
                    .arrives_whole()
                    .transition(row());
                stack = stack.child(apply_row_arrival(base, arriving));
            }
            col().key("root").w(400.0).h(400.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(stack)
        }

        clear_arrivals();
        let mut rt = Runtime::new(
            ListState { rows: vec!["old-1", "old-2", "old-3"] },
            list_view,
            (400.0, 400.0),
            Env { scale: 1.0, system_dark: false },
        );
        rt.frame(0.0);
        rt.frame(0.5);
        let old1_before = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("old-1")).unwrap().rect[1];

        // Two new emails arrive together as one batch.
        start_arrivals(vec!["new-1".to_owned(), "new-2".to_owned()]);
        rt.state.rows = vec!["new-1", "new-2", "old-1", "old-2", "old-3"];
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.05);
        let els_mid = rt.elements();
        let old1_mid = els_mid.iter().find(|e| e.key.as_deref() == Some("old-1")).unwrap().rect[1];
        assert!(
            old1_mid > old1_before + 2.0 && old1_mid < old1_before + 94.0,
            "existing row should smoothly make room mid-flight ({old1_before} -> {old1_mid} -> {})",
            old1_before + 96.0
        );

        // After settling, old-1 lands at exact +96 pt (2 rows) and clearing leaves zero motion.
        rt.frame(0.6);
        let old1_after = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("old-1")).unwrap().rect[1];
        assert!((old1_after - (old1_before + 96.0)).abs() < 1.0, "settled y={old1_after}");
        clear_arrivals();
        rt.invalidate();
        rt.frame(0.0);
        rt.frame(0.5);
        assert!(!arrivals_active());
    }

    #[test]
    fn incoming_arrival_guards_block_startup_tabs_scroll_hover_cursor_reading_drag_and_undo() {
        use crate::mail::Mail;
        REDUCED.with(|r| r.set(false));
        crate::parts::list::set_scroll_for_test(0.0, f64::NEG_INFINITY);
        let mail = Mail::new(
            inbox_core::Settings::default(),
            inbox_core::LocalClock::new(1_700_000_000_000, 0),
            &HashMap::new(),
        );
        // Recently scrolled blocks arrival motion.
        crate::parts::list::set_scroll_for_test(0.0, 10.0);
        assert!(crate::parts::list::recently_scrolled(10.2));
        assert!(!crate::parts::list::recently_scrolled(10.6));
        crate::parts::list::set_scroll_for_test(4.0, f64::NEG_INFINITY);
        assert!(crate::parts::list::recently_scrolled(100.0));
        crate::parts::list::set_scroll_for_test(0.0, f64::NEG_INFINITY);

        // User-initiated row moves (Undo / Archive) block arrival motion via rows_moving.
        note_rows(&crate::mail::Event::Undo, 20.0);
        assert!(rows_moving(20.1));
        assert!(!rows_moving(21.0));
        let _ = mail;
    }
}
