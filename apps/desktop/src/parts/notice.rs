//! The notice: one small sheet at the foot of the pane it's about, on the left, saying in a
//! sentence what happened or what's wrong, with at most one thing to do (Undo, Next, Allow
//! changes, Try again, Sign in again). Others that wait behind it come by themselves, so it doesn't
//! say how many. A move of one mail also offers the sender's rule, on a line of its own. A 2 point bar
//! along its foot empties over the time it stays (linearly); the pointer over it or the keys on
//! its button hold it. It floats over the list and moves nothing: the list keeps room at its foot
//! (`LIST_ROOM`) whether a notice is up or not. The rule for which shows when is Mail::present.
//!
//! On the left, not where the pointer last was at the right: the row under the pointer shows its
//! own buttons (Done, Remind me, an agent's) at its right end, and the scroll bar runs down the
//! right edge, so a notice there would cover them. At the left it covers a row's dot and sender,
//! which hold nothing to press; it ends `RESERVE` short of the pane's right edge so it never
//! reaches those buttons.

use std::time::Duration;

use crate::mail::{Event, Mail, Notice, NoticeKind, UndoRef};
use rune::{El, SpringPair, Spring, Transition, Tween, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::icons;
use crate::parts::keycap;
use crate::theme::{self, frame as f, ty, weight};

/// The sheet's height on one line.
pub const HEIGHT: f32 = 40.0;
/// As wide as this at most (a long sentence); a short one is as wide as its words (`width_for`).
const WIDTH: f32 = 400.0;
/// One about a sender's rule, which names them and a place, takes this much where it's needed, also
/// in a pane that leaves less beside a row's buttons.
const RULE_WIDTH: f32 = 420.0;
/// Where a notice's words start in it: past its padding, its glyph and the gap after that.
const WORDS_X: f32 = 14.0 + 15.0 + 10.0;
/// What it leaves at the pane's right: the room a row's buttons under the pointer take at its
/// end (an agent's, Copy code, Done, Remind me) and the scroll bar beside them.
const RESERVE: f32 = 210.0;
/// In a pane this narrow a little less, or the notice had no room to say which mail it's about.
const NARROW: f32 = 600.0;
const RESERVE_NARROW: f32 = 170.0;
/// The bar's inset from the sheet's sides, clear of its rounded corners.
const BAR_INSET: f32 = 12.0;
const LAYER: &str = "notice-layer";
/// The key of the sender's rule it offers.
pub const ALWAYS: &str = "notice-always-file";
/// Back to a message put away with words in it.
const REOPEN: &str = "Keep writing";
/// Everything a run of keys changed that read as words. (Z takes back one, as ever, so it isn't shown.)
const UNDO_ALL: &str = "Undo all";

/// Room the list and the attachment browser keep at their foot, always, so their last row can be
/// scrolled clear of a notice (of two lines, or one that offers a sender's rule) and a notice coming
/// or going moves nothing.
pub const LIST_ROOM: f32 = 104.0;

/// Its left edge in its pane: on the rows' fill.
fn left() -> f32 {
    f::inset()
}

/// The room the reader and the composer leave at their foot while a notice is up.
pub fn room(mail: &Mail) -> f32 {
    match mail.notice() {
        Notice::Shown { .. } => LIST_ROOM - 8.0,
        _ => 0.0,
    }
}

/// The notice's width in its pane (`region`: left edge and width): its own, less where the pane
/// leaves less beside a row's buttons, the whole pane less its margins under a finger (no
/// buttons show under the pointer there).
pub fn sheet_width(region: (f32, f32)) -> f32 {
    let room = region.1 - 2.0 * left();
    let room = if f::touch() { room } else { (region.1 - left() - if region.1 < NARROW { RESERVE_NARROW } else { RESERVE }).max(room.min(240.0)) };
    WIDTH.min(room).max(160.0)
}

/// The narrowest a notice is.
const MIN_WIDTH: f32 = 200.0;

/// What making it the sender's rule would do, whole: whose mail goes where, and how much of it now.
/// `rest`: part of the list isn't loaded, so it doesn't sound as if that were all of theirs.
fn always_words(sender: &str, place: &str, more: usize, rest: bool) -> String {
    let now = match more {
        0 => String::new(),
        n => format!(" (moves {} more now{})", crate::mail::dir::grouped(n), if rest { ", any others stay" } else { "" }),
    };
    format!("Always put {sender}'s mail in {place}{now}")
}

/// The most lines the rule takes: one or two, and a third only for the longest in a narrow pane.
const ALWAYS_LINES: usize = 3;

/// `always_words` within `ALWAYS_LINES` of `room` points: a long name gives way, never the place.
fn always_fitted(sender: &str, place: &str, more: usize, rest: bool, room: f32) -> String {
    let font = always_font();
    let fits = |said: &str| rune::text::measure(said, &[], font, Some(room.max(1.0))).1 <= ALWAYS_LINES as f32 * font.line_height + 0.5;
    let mut said = always_words(sender, place, more, rest);
    let mut left = sender.chars().count();
    while !fits(&said) && left > 3 {
        left -= 1;
        let name: String = sender.chars().take(left).collect();
        said = always_words(&format!("{}\u{2026}", name.trim_end().trim_end_matches('\u{2026}')), place, more, rest);
    }
    said
}

fn always_font() -> rune::TextStyle {
    weight(ty::CONTROL, 450.0)
}

/// Its button's words, and whether a key goes beside them (for its width).
fn button_words(undo: &UndoRef, what: &str) -> Option<(std::borrow::Cow<'static, str>, bool)> {
    use std::borrow::Cow;
    match undo {
        UndoRef::Pending(_) | UndoRef::Ready(_) | UndoRef::Send(_) | UndoRef::Discard | UndoRef::DiscardQuiet | UndoRef::Removal | UndoRef::Label(_) | UndoRef::Split(_) | UndoRef::Unfold(_) | UndoRef::Promise(_) => Some((Cow::Borrowed("Undo"), true)),
        UndoRef::GoOn(_) => Some((Cow::Borrowed("Next"), false)),
        UndoRef::Reopen(_) => Some((Cow::Borrowed(REOPEN), false)),
        UndoRef::Run(_) => Some((Cow::Borrowed(UNDO_ALL), false)),
        UndoRef::Allow(_) if what == crate::words::NO_ARCHIVE_FOLDER || what == crate::words::NO_TRASH_FOLDER => Some((Cow::Borrowed(crate::words::CHOOSE_FOLDER), false)),
        UndoRef::Allow(_) => Some((Cow::Borrowed(crate::words::ALLOW_CHANGES), false)),
        UndoRef::Retry(_) => Some((Cow::Borrowed("Try again"), false)),
        UndoRef::SignIn(_) => Some((Cow::Borrowed("Sign in again"), false)),
        UndoRef::Filed(_) | UndoRef::AlwaysFile { .. } => Some((Cow::Borrowed("Undo"), true)),
        UndoRef::None | UndoRef::Elsewhere { .. } => None,
    }
}

/// The sentence's type, and the width it's given: a hold's countdown ("Sends in 8 s") in tabular
/// figures and as wide as its widest count, so the notice keeps one width from 10 to 1 and Undo
/// stays under the pointer (N2); any other sentence as wide as its words.
fn said_room(what: &str) -> (rune::TextStyle, f32) {
    let font = weight(ty::CONTROL, 560.0);
    if !crate::words::is_sends_in(what) {
        return (font, rune::text::measure(what, &[], font, None).0);
    }
    let font = rune::TextStyle { features: "'tnum' 1", ..font };
    let widest = crate::words::sends_in(crate::compose::HOLD_SECS.ceil() as u64);
    (font, rune::text::measure(&widest, &[], font, None).0.max(rune::text::measure(what, &[], font, None).0))
}

/// Whether the subject goes beside the sentence in a notice `room` wide (one squeezed to a letter
/// or two reads as broken: under 80 points it's left out).
fn keeps_subject(room: f32, what: &str, has_button: bool) -> bool {
    let said = said_room(what).1;
    room - WORDS_X - said - 10.0 - if has_button { 78.0 } else { 14.0 } >= 80.0
}

/// The notice's width: what its words, subject and button take, within the pane's room
/// (`sheet_width`) and never under MIN_WIDTH: compact, so it covers as little of the rows under
/// it as it can (Superhuman's toasts are 180 to 250 wide). The timer's track is as wide.
pub fn width_for(mail: &Mail, region: (f32, f32)) -> f32 {
    let base_room = sheet_width(region);
    let Notice::Shown { text: what, subject, undo, .. } = mail.notice() else { return base_room };
    let room = if matches!(undo, UndoRef::AlwaysFile { .. } | UndoRef::Filed(_)) {
        RULE_WIDTH.min(region.1 - 2.0 * left()).max(base_room)
    } else {
        base_room
    };
    let button = button_words(undo, what);
    let measure = |t: &str, f: rune::TextStyle| rune::text::measure(t, &[], f, None).0.ceil();
    let said = said_room(what).1.ceil();
    let subject = subject.as_deref().filter(|_| keeps_subject(room, what, button.is_some())).map_or(0.0, |s| 10.0 + measure(s, ty::CONTROL));
    let action = action_wide(undo, what);
    let first = WORDS_X + said + subject + action;
    // The sender's rule on the line under it.
    let second = if let UndoRef::AlwaysFile { sender, label, more, rest, .. } = undo { WORDS_X + measure(&always_words(sender, label, *more, *rest), always_font()) + 14.0 } else { 0.0 };
    let content = first.max(second);
    content.ceil().clamp(MIN_WIDTH.min(room), room)
}

/// What its button takes at the end of its line, the gap before it and the notice's own edge with it.
fn action_wide(undo: &UndoRef, what: &str) -> f32 {
    let wide = |t: &str| rune::text::measure(t, &[], weight(ty::CONTROL, 520.0), None).0.ceil();
    button_words(undo, what).map_or(14.0, |(words, key)| 10.0 + 10.0 + wide(&words) + if key && !f::touch() { 8.0 + 22.0 + 6.0 } else { 10.0 } + 6.0)
}

/// The notice's height in its pane, for what stands on it: one line, a long sentence's two or three,
/// or the sentence and the sender's rule under it.
pub fn height_for(mail: &Mail, region: (f32, f32)) -> f32 {
    let Notice::Shown { text: what, subject, undo, .. } = mail.notice() else { return 0.0 };
    let width = width_for(mail, region);
    let tall = |t: &str, f: rune::TextStyle, room: f32, most: usize| rune::text::measure(t, &[], f, Some(room.max(1.0))).1.min(most as f32 * f.line_height);
    let alone = !subject.as_deref().is_some_and(|_| keeps_subject(width, what, button_words(undo, what).is_some()));
    let said = if alone { tall(what, said_room(what).0, width - WORDS_X - action_wide(undo, what), said_lines(undo)) } else { 0.0 };
    let rule = if let UndoRef::AlwaysFile { sender, label, more, rest, .. } = undo {
        let room = width - WORDS_X - 14.0;
        2.0 + (tall(&always_fitted(sender, label, *more, *rest, room), always_font(), room, ALWAYS_LINES) + 8.0).max(28.0)
    } else {
        0.0
    };
    (said.max(HEIGHT - 12.0) + rule + 12.0).ceil()
}

/// The most lines its sentence takes: a sender's rule names them and a place.
fn said_lines(undo: &UndoRef) -> usize {
    match undo {
        UndoRef::Run(_) => 4,
        UndoRef::Filed(_) => 3,
        _ => 2,
    }
}

/// The bar that empties while the notice stays, in its track: from `left` of the whole (1 full)
/// to nothing over `secs`, linearly; standing still at `left` while `held`. `width`: the
/// notice's (`width_for`).
pub fn timer(left: f32, secs: f64, held: bool, width: f32) -> Tween<[f32; 4]> {
    let w = width - 2.0 * BAR_INSET;
    let from = [0.0, 0.0, w * left.clamp(0.0, 1.0), 2.0];
    if held {
        Tween::linear(from, from, Duration::from_millis(1))
    } else {
        Tween::linear(from, [0.0, 0.0, 0.0, 2.0], Duration::from_secs_f64(secs.max(0.01)))
    }
}

/// How serious it is, said by its glyph's colour alone: plain, a problem that lasts (an
/// account not syncing, offline), or one only the person can fix (what didn't happen, signing in).
fn tone(k: &Kit, kind: NoticeKind, undo: &UndoRef) -> rune::Color {
    let i = theme::ink(k.dark);
    match (kind, undo) {
        (NoticeKind::Failed, _) | (NoticeKind::Trouble, UndoRef::SignIn(_)) => k.c.danger.icon,
        (NoticeKind::Trouble, _) => k.c.warning.icon,
        _ => i.muted,
    }
}

/// The key of the notice's button, if it has one: where F6 takes the keys.
pub fn action_key(mail: &Mail) -> Option<&'static str> {
    if mail.notice_covered() {
        return None;
    }
    let Notice::Shown { undo, .. } = mail.notice() else { return None };
    match undo {
        UndoRef::Pending(_) | UndoRef::Ready(_) | UndoRef::Send(_) | UndoRef::Discard | UndoRef::DiscardQuiet | UndoRef::Removal | UndoRef::Label(_) | UndoRef::Split(_) | UndoRef::Filed(_) | UndoRef::Unfold(_) | UndoRef::Promise(_) => Some("undo"),
        UndoRef::GoOn(_) => Some("go-on"),
        UndoRef::Reopen(_) => Some("notice-reopen"),
        UndoRef::Run(_) => Some("undo-all"),
        UndoRef::Allow(_) => Some("allow-changes"),
        UndoRef::Retry(_) => Some("notice-retry"),
        UndoRef::SignIn(_) => Some("notice-sign-in"),
        // Undo, not the lasting rule offered under it.
        UndoRef::AlwaysFile { .. } => Some("undo"),
        UndoRef::None | UndoRef::Elsewhere { .. } => None,
    }
}

/// Whether the focused element, by its own key (`Tx::focused`, never its path), is one of the notice's
/// buttons.
pub fn holds(focused: &str) -> bool {
    matches!(focused, "undo" | "go-on" | "allow-changes" | "notice-retry" | "notice-sign-in" | "notice-reopen" | "undo-all" | ALWAYS)
}

/// F6: the keys go to the notice's button (Try again, Next…; Undo has Z too). Whether they did.
pub fn reach(mail: &Mail, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    if ev.key != rune::Key::Function(6) || m.cmd || m.alt || m.ctrl || m.shift {
        return false;
    }
    let Some(key) = action_key(mail) else { return false };
    tx.focus(key, true);
    true
}

/// Pure decision for `return_target` (also used in tests): returns `thread::KEY` when a
/// conversation is open and either not in Split View or Split View's reader holds focus.
fn return_target_for(open: bool, split: bool, selection: &crate::mail::Selection) -> &'static str {
    if open
        && (!split
            || matches!(
                selection,
                crate::mail::Selection::Reading { focus: crate::mail::Focus::Reader, .. }
            ))
    {
        crate::parts::thread::KEY
    } else {
        crate::parts::list::KEY
    }
}

/// Where F6 / Escape / dismissing a floating banner returns focus: back to the open reader
/// (in Zen, or in Split View while the reader holds focus), otherwise to the message list.
pub(crate) fn return_target(mail: &Mail) -> &'static str {
    return_target_for(mail.open_key().is_some(), theme::frame::split(), mail.selection())
}

/// The keys on the notice's buttons: F6 again goes back to the reader or list, and beside a
/// sender's rule Tab goes between Undo and the rule, never on into the window's own round.
fn keys<S: Host>(s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    if m.cmd || m.alt || m.ctrl {
        return false;
    }
    let Some(on) = tx.focused().filter(|f| holds(f)).map(str::to_owned) else { return false };
    match ev.key {
        rune::Key::Function(6) if !m.shift => {
            tx.focus(return_target(s.mail()), false);
            true
        }
        rune::Key::Tab if matches!(s.mail().notice(), Notice::Shown { undo: UndoRef::AlwaysFile { .. }, .. }) => {
            tx.focus(if on == ALWAYS { "undo" } else { ALWAYS }, true);
            true
        }
        _ => false,
    }
}

/// The notice's corners: a float's (theme::depth).
pub(super) const RADIUS: f32 = theme::depth::FLOAT;

/// `b` pressed by the pointer, Space or Return. A button hears only Space by itself: Return went on to
/// the list and opened the mail behind the notice.
pub(super) fn pressed<S: Host>(b: El, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let press = std::rc::Rc::new(press);
    let by_key = press.clone();
    b.on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.key != rune::Key::Enter || ev.mods != rune::Mods::default() {
            return false;
        }
        if !tx.key_repeat() {
            by_key(s, tx);
        }
        true
    })
    .on_press_tx(move |s: &mut S, tx: &mut Tx| press(s, tx))
}

/// The notice's one button: its words, a key beside them where it has one, what it does.
pub(super) fn button<S: Host>(k: &Kit, key: &'static str, words: &str, keycap: Option<&str>, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key)
        .role("button")
        .label(words.to_owned())
        .h(28.0)
        .pl(10.0)
        .pr(if keycap.is_some() && !f::touch() { 6.0 } else { 10.0 })
        .gap(8.0)
        .center_y()
        // Concentric with the notice: its corners less the inset the button keeps from its edge.
        .radius(theme::depth::inner(RADIUS, 6.0))
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(words.to_owned()).font(weight(ty::CONTROL, 520.0)).color(i.text).a11y_hidden())
        .children(keycap.filter(|_| !f::touch()).map(|c| keycap::chip(k, c)));
    let b = pressed(b, press);
    // A key in the notice: it gives under a press (theme::craft).
    let b = theme::craft::press(theme::craft::key(b, k.dark));
    if let Some(c) = keycap { b.shortcut_hint(c.to_owned()) } else { b }
}

/// The notice layer. `entering`: a notice just came where none was up; it's drawn from the next
/// frame, so it comes in with its fade and rise even when the change that raised it landed at
/// once (an archive settles the list; the composer's changes are instant).
pub fn notice<S: Host>(k: &Kit, mail: &Mail, timer: Option<&Tween<[f32; 4]>>, region: (f32, f32), entering: bool) -> Option<El> {
    let (x, w) = region;
    // Over the floating bar at the list's foot, never across it (shell/dock.rs).
    let layer = col().key(LAYER).role("region").label("Notifications").on_key(keys::<S>).absolute(x, 0.0).w(w).h_full().justify_end().items_center().pb(crate::shell::dock::notice_foot() + crate::shell::dock::reach(mail));
    // Under a sheet or the drawer it isn't drawn over their words (it waits: Mail::present).
    if mail.notice_covered() || entering {
        return Some(layer);
    }
    let Notice::Shown { kind, text: what, subject, undo, .. } = mail.notice() else { return Some(layer) };
    let (kind, what) = (*kind, what.clone());
    let i = theme::ink(k.dark);
    let glyph = match kind {
        NoticeKind::Archived => &icons::ARCHIVE,
        NoticeKind::Deleted => &icons::TRASH,
        NoticeKind::Reminded => &icons::CLOCK,
        NoticeKind::Moved => &rune_kit::glyphs::FOLDER,
        NoticeKind::Labeled => &icons::TAG,
        NoticeKind::Failed => &icons::ALERT,
        NoticeKind::Sent => &icons::SENT,
        NoticeKind::Kept => &icons::DRAFT,
        NoticeKind::Undone => &icons::UNDO,
        // Out of the inbox by another hand, wherever it went.
        NoticeKind::Elsewhere => &rune_kit::glyphs::FOLDER,
        NoticeKind::Starred => &rune_kit::glyphs::STAR,
        NoticeKind::Marked => &icons::ENVELOPE_OPEN,
        NoticeKind::Info => &icons::INFO,
        NoticeKind::Trouble => &icons::ALERT,
    };
    let room = sheet_width(region);
    let width = width_for(mail, region);
    let subject = subject.clone();
    let label = match &subject {
        Some(s) => format!("{what}: {s}"),
        None => what.clone(),
    };
    // A subject squeezed to a letter or two reads as broken ("Reminder set for 8:00 AM Saturday
    // Lu"): where the sentence and the button leave it under 80 points, the sentence is said alone
    // (the subject stays in what VoiceOver reads).
    let has_button = !matches!(undo, UndoRef::None | UndoRef::Elsewhere { .. });
    let subject = subject.filter(|_| keeps_subject(room, &what, has_button));
    // One sentence; a long one (a server's reason, an account's trouble) wraps to a second line
    // rather than run out of its box; with a subject it keeps to one, the subject cut at its end.
    let (said_font, said_w) = said_room(&what);
    let mut what_el = text(what.clone()).font(said_font).color(i.text).shrink().min_w(0.0).a11y_hidden();
    // A countdown keeps its room as its count drops, so the subject beside it stays put too.
    let counting = crate::words::is_sends_in(&what);
    what_el = if subject.is_some() { what_el.truncate().min_w(if counting { said_w.ceil() } else { 0.0 }) } else { what_el.wrap().max_lines(said_lines(undo)).grow(1.0) };
    // The rule: Undo only while what it describes can still be taken back (its UndoRef says so,
    // a late notice's op included: Mail::show_late_notice_about).
    let action = match undo {
        UndoRef::Pending(_) | UndoRef::Ready(_) | UndoRef::Send(_) | UndoRef::Discard | UndoRef::DiscardQuiet | UndoRef::Removal | UndoRef::Label(_) | UndoRef::Split(_) | UndoRef::Filed(_) | UndoRef::AlwaysFile { .. } | UndoRef::Unfold(_) | UndoRef::Promise(_) => {
            Some(button::<S>(k, "undo", "Undo", Some("Z"), |s: &mut S, tx: &mut Tx| s.send(Event::Undo, tx)))
        }
        // The open conversation left the mailbox elsewhere: go on to the next one.
        UndoRef::GoOn(next) => {
            let next = next.clone();
            Some(button::<S>(k, "go-on", "Next", None, move |s: &mut S, tx: &mut Tx| {
                s.send(Event::DismissNotice, tx);
                s.send(Event::Activate(next.clone()), tx);
            }))
        }
        UndoRef::Run(n) => {
            let n = *n;
            Some(button::<S>(k, "undo-all", UNDO_ALL, None, move |s: &mut S, tx: &mut Tx| s.send(Event::UndoRun(n), tx)))
        }
        UndoRef::Reopen(id) => {
            let id = id.clone();
            Some(button::<S>(k, "notice-reopen", REOPEN, None, move |s: &mut S, tx: &mut Tx| {
                s.send(Event::DismissNotice, tx);
                s.send(Event::OpenDraft(id.clone()), tx);
            }))
        }
        UndoRef::Allow(account) => {
            // No Archive folder known yet: its action chooses one (the same step).
            let words = if what == crate::words::NO_ARCHIVE_FOLDER || what == crate::words::NO_TRASH_FOLDER { crate::words::CHOOSE_FOLDER } else { crate::words::ALLOW_CHANGES };
            let account = account.clone();
            Some(button::<S>(k, "allow-changes", words, None, move |s: &mut S, tx: &mut Tx| s.send(Event::AllowChanges(account.clone()), tx)))
        }
        // A problem that lasts: its account's own action, as its line has it (the line keeps it
        // after the notice goes).
        UndoRef::Retry(account) => {
            let account = account.clone();
            Some(button::<S>(k, "notice-retry", "Try again", None, move |s: &mut S, tx: &mut Tx| {
                s.send(Event::DismissNotice, tx);
                s.account(crate::accounts::Action::Sync(account.clone()), tx);
            }))
        }
        UndoRef::SignIn(account) => {
            let account = account.clone();
            Some(button::<S>(k, "notice-sign-in", "Sign in again", None, move |s: &mut S, tx: &mut Tx| {
                s.send(Event::DismissNotice, tx);
                s.account(crate::accounts::Action::SignInAgain(account.clone()), tx);
            }))
        }
        UndoRef::None | UndoRef::Elsewhere { .. } => None,
    };
    // Making it the sender's rule lasts, so it says so whole, and stands away from Undo: on a line of
    // its own, under the sentence, where nothing else is.
    let always = if let UndoRef::AlwaysFile { key, bucket, section, sender, label, more, rest, .. } = undo {
        let (key, bucket, section, place) = (key.clone(), *bucket, *section, label.clone());
        let b = row()
            .key(ALWAYS)
            .role("button")
            .shrink()
            .min_w(0.0)
            .label(always_words(sender, label, *more, *rest))
            .min_h(28.0)
            .py(4.0)
            .px(8.0)
            .ml(WORDS_X - 14.0 - 8.0)
            .center_y()
            .radius(theme::depth::inner(RADIUS, 6.0))
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(always_fitted(sender, label, *more, *rest, width - WORDS_X - 14.0)).font(always_font()).color(i.muted).group_color(i.text).wrap().max_lines(ALWAYS_LINES).shrink().min_w(0.0).a11y_hidden());
        let b = pressed(b, move |s: &mut S, tx: &mut Tx| {
            s.send(Event::DismissNotice, tx);
            s.send(Event::AlwaysFileSender { key: key.clone(), bucket, section, label: place.clone() }, tx);
        });
        Some(row().w_full().min_w(0.0).child(k.interactive(b)))
    } else {
        None
    };
    let mut line = row().w_full().min_h(HEIGHT - 12.0).gap(10.0).center_y().child(icon(glyph, 15.0).color(tone(k, kind, undo)).a11y_hidden()).child(what_el);
    if let Some(s) = subject {
        line = line.child(text(s).font(ty::CONTROL).color(i.muted).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden());
    }
    let mut sheet = col()
        .key("notice")
        // A failure is said at once; the rest wait for a pause.
        .role(if kind == NoticeKind::Failed { "alert" } else { "status" })
        .label(label)
        .w(width)
        .min_h(HEIGHT)
        .py(6.0)
        .pl(14.0)
        .pr(if action.is_some() { 6.0 } else { 14.0 })
        .gap(2.0)
        .justify_center()
        .radius(RADIUS)
        .fill(i.float)
        .border(1.0, i.edge)
        // In at once in effect (a 120 ms fade, 4 points up from the foot), out on a slower fade
        // where it stands, as Superhuman's toasts fade over 250 to 450 ms: a 0.5 s spring, which
        // Rune runs about a fifth shorter for an exit and whose visible fade is its first ~300 ms.
        // A fade alone with Reduce Motion (Rune drops the travel). One notice taking another's
        // place changes in a frame, words never fading through words.
        .transition(Transition::asymmetric(Transition::offset(0.0, 4.0).combined(Transition::opacity()), Transition::opacity()).springs(SpringPair::new(Spring::new(0.12, 0.0), Spring::new(0.5, 0.0))))
        .instant_changes()
        .on_hover_change(|s: &mut S, inside: bool, tx: &mut Tx| s.send(Event::NoticeHover(inside), tx))
        .on_key(|s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key == rune::Key::Escape {
                s.send(Event::DismissNotice, tx);
                return true;
            }
            false
        })
        .child(line.children(action))
        .children(always);
    // The time it has left, along its foot.
    if let Some(t) = timer {
        let bar = el().key("timer").fill(k.alpha(i.text, if k.dark { 0.28 } else { 0.18 })).radius(1.0).live_rect(t).a11y_hidden();
        sheet = sheet.child(el().key("timer-track").pin(Some(BAR_INSET), None, Some(BAR_INSET), Some(3.0)).h(2.0).a11y_hidden().child(bar));
    }
    // Tier 2: it floats over the tray as the bar at the foot does, and takes no keys.
    let sheet = k.elevate(sheet, &k.elevation.floating);
    Some(layer.child(sheet))
}

#[cfg(test)]
mod room_tests {
    use super::*;

    /// What a sender's Done left is named whole within three lines, the longest names there are and
    /// the widest first half.
    #[test]
    fn what_stays_fits_a_notice() {
        let font = weight(ty::CONTROL, 560.0);
        let undo = 10.0 + 10.0 + rune::text::measure("Undo", &[], weight(ty::CONTROL, 520.0), None).0.ceil() + 8.0 + 22.0 + 6.0 + 6.0;
        let room = WIDTH - (14.0 + 15.0 + 10.0) - undo;
        let line = rune::text::measure("Undo", &[], font, Some(room)).1;
        let long = "Your confirmation and practical information for Wednesday the 29th of December at the Lantern Theatre".to_owned();
        for left in [1, 2, 3, 40] {
            let said = format!("Marked 1,204 conversations done{}", crate::words::and_stays(&vec![long.clone(); left]));
            let lines = (rune::text::measure(&said, &[], font, Some(room)).1 / line).round();
            assert!(lines <= 3.0, "{left} left takes {lines} lines in {room}: {said}");
            // Nothing done: no Undo beside it.
            let room = WIDTH - (14.0 + 15.0 + 10.0) - 14.0;
            let said = crate::words::all_stays(&vec![long.clone(); left], false);
            let lines = (rune::text::measure(&said, &[], font, Some(room)).1 / line).round();
            assert!(lines <= 3.0, "{left} stay takes {lines} lines in {room}: {said}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_says_whose_mail_goes_where() {
        assert_eq!(always_words("Ruta Balode", "Updates", 0, true), "Always put Ruta Balode's mail in Updates");
        assert_eq!(always_words("Ruta Balode", "Updates", 1, false), "Always put Ruta Balode's mail in Updates (moves 1 more now)");
        assert_eq!(always_words("Ruta Balode", "Updates", 1204, false), "Always put Ruta Balode's mail in Updates (moves 1,204 more now)");
        // Only what the list has loaded goes: it never sounds as if that were all of theirs.
        assert_eq!(always_words("Ruta Balode", "Updates", 3, true), "Always put Ruta Balode's mail in Updates (moves 3 more now, any others stay)");
    }

    /// The longest name (rule_sender cuts it to 24 letters) and the longest place, down to a narrow
    /// window: the name gives way, never the place or how much would move.
    #[test]
    fn a_long_name_gives_way_before_the_place() {
        let (name, place) = ("Bartholomew-Maximilian W\u{2026}", "Receipts & Records");
        for room in (250..=420).step_by(10) {
            let said = always_fitted(name, place, 1204, true, room as f32);
            assert!(said.starts_with("Always put Bar") && said.ends_with("'s mail in Receipts & Records (moves 1,204 more now, any others stay)"), "{room}: {said}");
            let tall = rune::text::measure(&said, &[], always_font(), Some(room as f32)).1;
            assert!(tall <= ALWAYS_LINES as f32 * always_font().line_height + 0.5, "{room}: {said} is {tall} tall");
            assert!(!said.contains("\u{2026}\u{2026}"), "{said}");
        }
        assert_eq!(always_fitted("Ruta Balode", "Updates", 0, false, 380.0), "Always put Ruta Balode's mail in Updates");
    }

    #[test]
    fn return_target_returns_to_reader_in_zen_and_split_reader_focus() {
        let key = inbox_api::Key::new("acct", "t-1");
        let reading_reader = crate::mail::Selection::Reading {
            thread: key.clone(),
            focus: crate::mail::Focus::Reader,
        };
        let reading_list = crate::mail::Selection::Reading {
            thread: key,
            focus: crate::mail::Focus::List,
        };
        // No open conversation -> list.
        assert_eq!(return_target_for(false, false, &crate::mail::Selection::Empty), crate::parts::list::KEY);
        // Zen mode (non-split) with open conversation -> reader.
        assert_eq!(return_target_for(true, false, &reading_list), crate::parts::thread::KEY);
        // Split View with Reader focus -> reader (used by both notice and own_addresses note).
        assert_eq!(return_target_for(true, true, &reading_reader), crate::parts::thread::KEY);
        // Split View with List focus -> list.
        assert_eq!(return_target_for(true, true, &reading_list), crate::parts::list::KEY);
    }
}
