//! The coach's bar: a small bar at the foot of the list in the person's first minutes, teaching
//! the keys one lesson at a time on their own mail, with Skip at its end, then (once, where
//! another app opens email links) the offer to open them in Crypt. It floats over the
//! list in a layer as the notice does, a little higher while one is up; a lesson's sentence
//! takes the last one's place in a frame and rises in, and a counted press fills its keycap. The lessons, and how
//! far the person is, live in `crate::coach`; this file only draws them.

use rune::{El, Spring, SpringPair, Transition, Tx, col, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::app::App;
use crate::coach::{Coach, Offer};
use crate::parts::reveal::{REVEAL, SWAP, swap};
use crate::theme::{self, ty, weight};

/// As wide as this at most.
const WIDTH: f32 = 520.0;
/// And this at least: a sentence, its keycaps and Skip still read in it.
const MIN_WIDTH: f32 = 280.0;
/// What it leaves of its region either side.
const MARGIN: f32 = 16.0;
/// Its height on one line.
const HEIGHT: f32 = 44.0;
/// What comes in with a lesson's sentence (its keys, the last card's answers): a fade on the
/// sentence's spring, the last lesson's gone in that frame.
fn with_words() -> Transition {
    Transition::opacity().springs(SpringPair::new(SWAP, Spring::NONE))
}

/// A keycap the lesson asks for: a chip while its press waits, the accent at 22% and its key in
/// full ink once it's done. Drawn here rather than with `keycap::chip` so the fill can follow
/// the press.
fn cap(k: &Kit, key: String, label: &str, pressed: bool) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key)
        .min_w(18.0)
        .h(18.0)
        .px(5.0)
        .center()
        .radius(5.0)
        .fill(if pressed { k.alpha(i.accent, 0.22) } else { i.chip })
        // A counted press changes the fill on the controls' spring; the bar's instant changes
        // leave colours to theirs.
        .motion(theme::motion::FAST)
        .a11y_hidden()
        .child(text(label.to_owned()).font(ty::KEY).color(if pressed { i.text } else { i.muted }))
}

/// A quiet button at the bar's end, as the notice's is, without a key of its own: Skip on a
/// lesson's bar, "Use Crypt" and "Not now" on the last card.
fn quiet(k: &Kit, key: &'static str, words: &'static str, press: fn(&mut App, &mut Tx)) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key)
        .role("button")
        .label(words)
        .h(28.0)
        .px(10.0)
        .center_y()
        .radius(7.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(words.to_owned()).font(weight(ty::CONTROL, 520.0)).color(i.text).a11y_hidden())
        .on_press_tx(press)
}

/// The coach's layer over the list region (x, width), its bar `lift` points higher than the
/// notice's foot (the coordinator passes the floating bar's reach, and a notice's room while one
/// is up, so none of them overlap). The layer stays when there's no bar, so the bar leaves with its fade.
pub fn bar(k: &Kit, coach: Option<&Coach>, region: (f32, f32), lift: f32) -> Option<El> {
    let (x, w) = region;
    // Where a notice stands, then `lift`: the floating bar's reach and a notice's room, so the bar's
    // tip stands over them, never on them.
    let foot = crate::shell::dock::notice_foot();
    let layer = col().key("coach-layer").absolute(x, 0.0).w(w).h_full().justify_end().items_center().pb(foot + lift);
    let Some(coach) = coach else { return Some(layer) };
    let i = theme::ink(k.dark);
    // Once the closing line has gone, the last card: the offer to open email links in Crypt, in
    // place of the lesson or the closing line.
    let offering = coach.offering;
    let lesson = if offering.is_some() { None } else { coach.current() };
    let said = match offering {
        Some(Offer::Links) => crate::words::COACH_LINKS,
        Some(Offer::Phone) => crate::words::COACH_PHONE,
        None => lesson.map_or(crate::words::COACH_END, |l| l.words),
    };
    // The sentence swaps from one lesson to the next (the last one gone in the frame the next
    // rises in, never over it); the rest of the bar lands in a frame.
    let sentence = text(said.to_owned())
        .key(match offering {
            Some(offer) => format!("coach-words-{offer:?}").to_lowercase(),
            None => format!("coach-words-{}", coach.lesson),
        })
        .font(weight(ty::CONTROL, 560.0))
        .color(i.text)
        .wrap()
        .max_lines(2)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .animated_changes()
        .transition(swap())
        .a11y_hidden();
    // Up to WIDTH, clear of its region's margins, and at least MIN_WIDTH where the region has it.
    let width = WIDTH.min(w - 2.0 * MARGIN).max(MIN_WIDTH);
    let mut sheet = row()
        .key("coach")
        .role("status")
        .label(said)
        .w(width)
        .min_h(HEIGHT)
        .py(6.0)
        .pl(14.0)
        .pr(if lesson.is_some() || offering.is_some() { 6.0 } else { 14.0 })
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .fill(i.raised)
        .border(1.0, i.edge)
        // In with a short fade and a few points up from the foot, out the same way, as the notice
        // comes and goes.
        .transition(Transition::offset(0.0, 6.0).combined(Transition::opacity()).springs(SpringPair::new(Spring::new(0.18, 0.0), Spring::new(0.14, 0.0))))
        .instant_changes()
        .child(sentence);
    match lesson {
        Some(lesson) => {
            // The keys come and go as one row, keyed by lesson, on the sentence's own springs:
            // they and the words change together, never a frame apart. Skip stays out of it, so
            // it doesn't fade with them.
            let mut keys = row()
                .key(format!("coach-keys-{}", coach.lesson))
                .gap(12.0)
                .center_y()
                .animated_changes()
                .transition(with_words());
            for (n, press) in lesson.presses.iter().enumerate() {
                keys = keys.child(cap(k, format!("coach-key-{}-{n}", coach.lesson), press.cap(), n < coach.pressed));
            }
            sheet = sheet.child(keys);
            sheet = sheet.child(quiet(k, "coach-skip", crate::words::COACH_SKIP, App::coach_skip));
        }
        // The last card's two answers, where the keys and Skip were: one row fading on the
        // sentence's springs, so they come with its words, not a frame before them.
        None if offering.is_some() => {
            let yes = if offering == Some(Offer::Phone) { quiet(k, "coach-use-phone", crate::words::COACH_USE_PHONE, App::coach_use_phone) } else { quiet(k, "coach-use-crypt", crate::words::COACH_USE_CRYPT, App::coach_use_crypt) };
            let answers = row()
                .key(format!("coach-answers-{offering:?}"))
                .gap(12.0)
                .center_y()
                .animated_changes()
                .transition(with_words())
                .child(yes)
                .child(quiet(k, "coach-skip", crate::words::COACH_NOT_NOW, App::coach_next));
            sheet = sheet.child(answers);
        }
        // All done: the closing line, and a check where the keys and Skip were.
        None => {
            sheet = sheet.child(icon(&glyphs::CHECK, 15.0).key("coach-check").color(i.accent).animated_changes().transition(Transition::scale(0.6).allow_small_scale().springs(SpringPair::new(REVEAL, Spring::NONE))).a11y_hidden());
        }
    }
    // Lifted over a notice and back on a short spring, the bar whole (its own changes inside stay
    // instant): it moves with the notice's rise, never jumps.
    Some(layer.child(row().key("coach-lift").animated_changes().motion(Spring::new(0.22, 0.0)).child(k.elevate(sheet, &k.elevation.overlay))))
}
