//! Draft with OpenCode's line in the composer's foot (write.rs): one field to ask for a change,
//! "Writing…" while OpenCode writes, and what went wrong when it wrote nothing, with the one
//! thing to do about it. It sits where Send later's choices do, over Send.

use rune::{Anim, El, Key as RKey, KeyEvent, Tx, col, row, text};
use rune_kit::Kit;

use crate::compose::Composer;
use crate::host::Host;
use crate::mail::{Event, Mail};
use crate::theme::{self, ty};
use crate::words as w;
use crate::write::{Act, FIELD_KEY, ROW_KEY};

/// A quiet text button, as the foot's own.
fn button<S: Host>(k: &Kit, key: &str, label: &str, event: Event) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(28.0)
        .px(10.0)
        .center()
        .radius(7.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(ty::UI).color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx));
    k.interactive(b)
}

/// The line, for the open draft when ⌘J opened it; None otherwise.
pub fn line<S: Host>(k: &Kit, mail: &Mail, c: &Composer) -> Option<El> {
    let d = c.draft.as_ref()?;
    if !c.writer.shows(Some(&d.id)) {
        return None;
    }
    let i = theme::ink(k.dark);
    let writing = c.writer.writing(Some(&d.id));
    // A new message with nothing in it yet asks what to say; anything else, what to change.
    let placeholder = if d.thread.is_none() && !c.has_words() { w::WRITE_SAY } else { w::WRITE_ASK };
    let field = rune::text_input(&c.writer.field, ty::ROW)
        .key(FIELD_KEY)
        .single_line()
        .w_full()
        .min_w(0.0)
        .px(6.0)
        .color(i.text)
        .placeholder(placeholder, i.faint)
        .caret(i.text, k.selection())
        .label(placeholder)
        .on_edit(|s: &mut S| s.writer_edit())
        .on_input_key(|s: &mut S, k: &KeyEvent, tx: &mut Tx| {
            if s.writer_edit().is_composing() {
                return false;
            }
            match &k.key {
                RKey::Enter if !k.mods.cmd && !k.mods.alt => {
                    s.send(Event::Write(Act::Change), tx);
                    true
                }
                RKey::Escape => {
                    s.send(Event::Write(Act::Close), tx);
                    true
                }
                // ⌘J again here asks, as Return does.
                _ if k.is_command('j') && !k.mods.shift && !k.mods.alt => {
                    s.send(Event::Write(Act::Change), tx);
                    true
                }
                // With nothing typed here, ⌘Z and ⇧⌘Z go back and on through the message's
                // versions (each written one is one step of its undo).
                _ if k.is_command('z') && !k.mods.alt && s.writer_edit().text.is_empty() => {
                    s.send(Event::Write(Act::Step(k.mods.shift)), tx);
                    true
                }
                _ => false,
            }
        });
    // "Writing…" at the box's end, in a slot of its own width: the field keeps its size when it goes.
    let status = row().w(76.0).h(28.0).pr(8.0).center_y().justify_end().children(writing.then(|| text(w::WRITING).key("compose-write-status").font(ty::META).color(i.muted).role("status").label(w::WRITING)));
    let boxed = row().grow(1.0).min_w(0.0).max_w(480.0).h(28.0).ml(-6.0).radius(7.0).border(1.0, i.rule).center_y().child(col().grow(1.0).min_w(0.0).child(field)).child(status);
    let mut out = col().key(ROW_KEY).role("group").label(w::WRITE_DRAFT).w_full().gap(4.0).child(row().w_full().h(32.0).center_y().child(boxed));
    if let Some((problem, until)) = c.writer.problem {
        let words = w::write_problem(problem, until.map(|t| mail.clock().time(t)).as_deref());
        let act = match problem {
            inbox_api::WriteProblem::Off => Some(button::<S>(k, "compose-write-connect", w::WRITE_CONNECT, Event::OpenSettingsAt("opencode-row"))),
            inbox_api::WriteProblem::NoModel => Some(button::<S>(k, "compose-write-choose", w::WRITE_CHOOSE, Event::OpenSettingsAt("ai-heading"))),
            inbox_api::WriteProblem::Away | inbox_api::WriteProblem::Empty => Some(button::<S>(k, "compose-write-again", w::TRY_AGAIN, Event::Write(Act::Again))),
            inbox_api::WriteProblem::Limit | inbox_api::WriteProblem::AccountOff | inbox_api::WriteProblem::FreeModel => None,
        };
        out = out.child(row().key("compose-write-problem").w_full().gap(8.0).center_y().child(text(words.clone()).font(ty::UI).color(k.c.danger.fg).role("alert").label(words).wrap().shrink()).children(act));
    }
    Some(out)
}
