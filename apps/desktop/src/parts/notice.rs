//! The notice: one small sheet at the foot of the pane it's about, on the left, saying in a
//! sentence what happened or what's wrong, with at most one thing to do (Undo, Next, Allow
//! changes, Try again, Sign in again) and, when others wait behind it, how many. A 2 point bar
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
/// Actionable notices with a sender name ("Always file [Sender] here") may expand up to this.
const WIDE_ACTION_WIDTH: f32 = 520.0;
/// What it leaves at the pane's right: the room a row's buttons under the pointer take at its
/// end (an agent's, Copy code, Done, Remind me) and the scroll bar beside them.
const RESERVE: f32 = 210.0;
/// The bar's inset from the sheet's sides, clear of its rounded corners.
const BAR_INSET: f32 = 12.0;
/// The keys of the layer and of the button the keys go to (F6).
pub const LAYER: &str = "notice-layer";

/// Room the list and the attachment browser keep at their foot, always, so their last row can be
/// scrolled clear of a notice (of two lines) and a notice coming or going moves nothing.
pub const LIST_ROOM: f32 = 88.0;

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
    let room = if f::touch() { room } else { (region.1 - left() - RESERVE).max(room.min(240.0)) };
    WIDTH.min(room).max(160.0)
}

/// The narrowest a notice is.
const MIN_WIDTH: f32 = 200.0;

/// Its button's words, and whether a key goes beside them (for its width).
fn button_words(undo: &UndoRef, what: &str) -> Option<(std::borrow::Cow<'static, str>, bool)> {
    use std::borrow::Cow;
    match undo {
        UndoRef::Pending(_) | UndoRef::Ready(_) | UndoRef::Send(_) | UndoRef::Discard | UndoRef::DiscardQuiet | UndoRef::Removal | UndoRef::Label(_) | UndoRef::Split(_) => Some((Cow::Borrowed("Undo"), true)),
        UndoRef::GoOn(_) => Some((Cow::Borrowed("Next"), false)),
        UndoRef::Allow(_) if what == crate::words::NO_ARCHIVE_FOLDER || what == crate::words::NO_TRASH_FOLDER => Some((Cow::Borrowed(crate::words::CHOOSE_FOLDER), false)),
        UndoRef::Allow(_) => Some((Cow::Borrowed(crate::words::ALLOW_CHANGES), false)),
        UndoRef::Retry(_) => Some((Cow::Borrowed("Try again"), false)),
        UndoRef::SignIn(_) => Some((Cow::Borrowed("Sign in again"), false)),
        UndoRef::AlwaysFile { sender, .. } => Some((Cow::Owned(format!("Always file {sender} here")), false)),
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
fn keeps_subject(room: f32, what: &str, waiting: usize, has_button: bool) -> bool {
    let said = said_room(what).1;
    let count = if waiting > 0 { 34.0 } else { 0.0 };
    room - 14.0 - 15.0 - 10.0 - said - 10.0 - count - if has_button { 78.0 } else { 14.0 } >= 80.0
}

/// The notice's width: what its words, subject and button take, within the pane's room
/// (`sheet_width`) and never under MIN_WIDTH: compact, so it covers as little of the rows under
/// it as it can (Superhuman's toasts are 180 to 250 wide). The timer's track is as wide.
pub fn width_for(mail: &Mail, region: (f32, f32)) -> f32 {
    let base_room = sheet_width(region);
    let Notice::Shown { text: what, subject, undo, .. } = mail.notice() else { return base_room };
    let room = if matches!(undo, UndoRef::AlwaysFile { .. }) {
        let avail = region.1 - 2.0 * left();
        let cap = if f::touch() { avail } else { (region.1 - left() - RESERVE).max(avail.min(300.0)) };
        WIDE_ACTION_WIDTH.min(cap).max(base_room)
    } else {
        base_room
    };
    let waiting = mail.notices_waiting();
    let button = button_words(undo, what);
    let measure = |t: &str, f: rune::TextStyle| rune::text::measure(t, &[], f, None).0.ceil();
    let said = said_room(what).1.ceil();
    let subject = subject.as_deref().filter(|_| keeps_subject(room, what, waiting, button.is_some())).map_or(0.0, |s| 10.0 + measure(s, ty::CONTROL));
    let count = if waiting > 0 { 10.0 + 24.0 } else { 0.0 };
    let action = button.map_or(14.0, |(words, key)| 10.0 + 10.0 + measure(&words, weight(ty::CONTROL, 520.0)) + if key && !f::touch() { 8.0 + 22.0 + 6.0 } else { 10.0 } + 6.0);
    let content = 14.0 + 15.0 + 10.0 + said + subject + count + action;
    content.ceil().clamp(MIN_WIDTH.min(room), room)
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
        UndoRef::Pending(_) | UndoRef::Ready(_) | UndoRef::Send(_) | UndoRef::Discard | UndoRef::DiscardQuiet | UndoRef::Removal | UndoRef::Label(_) | UndoRef::Split(_) => Some("undo"),
        UndoRef::GoOn(_) => Some("go-on"),
        UndoRef::Allow(_) => Some("allow-changes"),
        UndoRef::Retry(_) => Some("notice-retry"),
        UndoRef::SignIn(_) => Some("notice-sign-in"),
        UndoRef::AlwaysFile { .. } => Some("notice-always-file"),
        UndoRef::None | UndoRef::Elsewhere { .. } => None,
    }
}

/// The notice's corners: a float's (theme::depth).
const RADIUS: f32 = theme::depth::FLOAT;

/// The notice's one button: its words, a key beside them where it has one, what it does.
fn button<S: Host>(k: &Kit, key: &'static str, words: &str, keycap: Option<&str>, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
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
        .children(keycap.filter(|_| !f::touch()).map(|c| keycap::chip(k, c)))
        .on_press_tx(press);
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
    let layer = col().key(LAYER).role("region").label("Notifications").absolute(x, 0.0).w(w).h_full().justify_end().items_center().pb(crate::shell::dock::notice_foot() + crate::shell::dock::reach(mail));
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
        NoticeKind::Failed => &icons::CLOSE,
        NoticeKind::Sent => &icons::ENVELOPE,
        NoticeKind::Undone => &icons::REPLY,
        NoticeKind::Elsewhere => &icons::ARCHIVE,
        NoticeKind::Starred => &rune_kit::glyphs::STAR,
        NoticeKind::Marked => &icons::ENVELOPE_OPEN,
        NoticeKind::Info => &icons::TRAY,
        NoticeKind::Trouble => &icons::RETRY,
    };
    let room = sheet_width(region);
    let width = width_for(mail, region);
    let subject = subject.clone();
    // Others waiting behind it: how many, quietly (said with it, not as news of its own).
    let waiting = mail.notices_waiting();
    let more = match waiting {
        0 => String::new(),
        1 => ", 1 more after it".to_owned(),
        n => format!(", {n} more after it"),
    };
    let label = match &subject {
        Some(s) => format!("{what}: {s}{more}"),
        None => format!("{what}{more}"),
    };
    // A subject squeezed to a letter or two reads as broken ("Reminder set for 8:00 AM Saturday
    // Lu"): where the sentence and the button leave it under 80 points, the sentence is said alone
    // (the subject stays in what VoiceOver reads).
    let has_button = !matches!(undo, UndoRef::None | UndoRef::Elsewhere { .. });
    let subject = subject.filter(|_| keeps_subject(room, &what, waiting, has_button));
    // One sentence; a long one (a server's reason, an account's trouble) wraps to a second line
    // rather than run out of its box; with a subject it keeps to one, the subject cut at its end.
    let (said_font, said_w) = said_room(&what);
    let mut what_el = text(what.clone()).font(said_font).color(i.text).shrink().min_w(0.0).a11y_hidden();
    // A countdown keeps its room as its count drops, so the subject beside it stays put too.
    let counting = crate::words::is_sends_in(&what);
    what_el = if subject.is_some() { what_el.truncate().min_w(if counting { said_w.ceil() } else { 0.0 }) } else { what_el.wrap().max_lines(2).grow(1.0) };
    // The rule: Undo only while what it describes can still be taken back (its UndoRef says so,
    // a late notice's op included: Mail::show_late_notice_about).
    let action = match undo {
        UndoRef::Pending(_) | UndoRef::Ready(_) | UndoRef::Send(_) | UndoRef::Discard | UndoRef::DiscardQuiet | UndoRef::Removal | UndoRef::Label(_) | UndoRef::Split(_) => {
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
        UndoRef::AlwaysFile { key, bucket, section, sender, label } => {
            let key = key.clone();
            let bucket = *bucket;
            let section = *section;
            let label = label.clone();
            let words = format!("Always file {sender} here");
            Some(button::<S>(k, "notice-always-file", &words, None, move |s: &mut S, tx: &mut Tx| {
                s.send(Event::DismissNotice, tx);
                s.send(
                    Event::AlwaysFileSender {
                        key: key.clone(),
                        bucket,
                        section,
                        label: label.clone(),
                    },
                    tx,
                );
            }))
        }
        UndoRef::None | UndoRef::Elsewhere { .. } => None,
    };
    let count = (waiting > 0).then(|| text(format!("+{waiting}")).key("notice-count").font(rune::TextStyle { features: "'tnum' 1", ..ty::META }).color(i.faint).help(if waiting == 1 { "1 more after this one".to_owned() } else { format!("{waiting} more after this one") }).a11y_hidden());
    let mut sheet = row()
        .key("notice")
        .role("status")
        .label(label)
        .w(width)
        .min_h(HEIGHT)
        .py(6.0)
        .pl(14.0)
        .pr(if action.is_some() { 6.0 } else { 14.0 })
        .gap(10.0)
        .center_y()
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
        .child(icon(glyph, 15.0).color(tone(k, kind, undo)).a11y_hidden())
        .child(what_el);
    if let Some(s) = subject {
        sheet = sheet.child(text(s).font(ty::CONTROL).color(i.muted).truncate_fade().grow(1.0).shrink().min_w(0.0).a11y_hidden());
    }
    sheet = sheet.children(count).children(action);
    // The time it has left, along its foot.
    if let Some(t) = timer {
        let bar = el().key("timer").fill(k.alpha(i.text, if k.dark { 0.28 } else { 0.18 })).radius(1.0).live_rect(t).a11y_hidden();
        sheet = sheet.child(el().key("timer-track").pin(Some(BAR_INSET), None, Some(BAR_INSET), Some(3.0)).h(2.0).a11y_hidden().child(bar));
    }
    // Tier 2: it floats over the tray as the bar at the foot does, and takes no keys.
    let sheet = k.elevate(sheet, &k.elevation.floating);
    Some(layer.child(sheet))
}
