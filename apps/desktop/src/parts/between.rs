//! The head over everything with someone (mail/between.rs): their name and address, their files,
//! and what the person wrote to them that they'd do, as notes: when it was written, and the words.
//! Never that it's still to do, or how many: the mail can't know what was done outside it.

use inbox_api::know::Promise;
use inbox_core::time::LocalClock;
use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::host::Host;
use crate::mail::promises::Act;
use crate::mail::{Event, Mail, browse};
use crate::theme::{self, frame as f, ty};

/// Notes shown: past these, the mail under them says the rest.
const SHOWN: usize = 5;
/// In a short window, so the mail still shows.
const SHOWN_SHORT: usize = 3;

/// Where the head starts: on the edge the list's headings and pictures stand on.
fn edge() -> f32 {
    crate::parts::rows::heading_x(true)
}

pub fn head<S: Host>(k: &Kit, mail: &Mail) -> Option<El> {
    let b = mail.between()?;
    let i = theme::ink(k.dark);
    let named = !b.name.trim().is_empty() && !b.name.eq_ignore_ascii_case(&b.address);
    let title = if named { b.name.clone() } else { b.address.clone() };
    let files = (b.files > 0).then(|| {
        let words = crate::words::files_count(b.files, b.files_capped);
        let (name, address) = (title.clone(), b.address.clone());
        let btn = row()
            .key("between-files")
            .role("button")
            .label(format!("{words} from {title}"))
            .h(28.0)
            .px(8.0)
            .center_y()
            .radius(7.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(words).font(ty::UI).color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::Files(browse::Act::FromPerson { name: name.clone(), address: address.clone() }), tx));
        k.interactive(btn)
    });
    let who = row()
        .w_full()
        .min_h(34.0)
        .pl(edge())
        .pr((f::end() - 8.0).max(0.0))
        .gap(10.0)
        .center_y()
        .child(text(title.clone()).font(ty::HEADING).color(i.text).truncate().shrink().min_w(0.0).role("heading").label(title.clone()))
        .children(named.then(|| text(b.address.clone()).font(ty::UI).color(i.muted).truncate().shrink().min_w(0.0)))
        .child(el().grow(1.0).min_w(0.0).a11y_hidden())
        .children(files);
    let notes: Vec<El> = mail.wrote_them().into_iter().take(if f::body() < 560.0 { SHOWN_SHORT } else { SHOWN }).map(|p| note::<S>(k, mail.clock(), p)).collect();
    let any = !notes.is_empty();
    Some(
        col()
            .key("between")
            .role("region")
            .label(crate::words::everything_with(&title))
            .w_full()
            .pb(if any { 14.0 } else { 6.0 })
            .child(who)
            .children(any.then(|| col().key("between-notes").role("list").label(crate::words::YOU_WROTE).w_full().focus_group().children(notes))),
    )
}

/// "You wrote on Dec 12:", "You wrote yesterday:".
fn when(clock: &LocalClock, sent_ms: i64) -> String {
    let start = |n: i64| clock.day_start(clock.now_ms, n);
    if sent_ms >= start(0) {
        crate::words::YOU_WROTE_TODAY.to_owned()
    } else if sent_ms >= start(-1) {
        crate::words::YOU_WROTE_YESTERDAY.to_owned()
    } else {
        crate::words::you_wrote_on(&clock.day_month(sent_ms))
    }
}

/// One note. Return opens the conversation it was written in; E, or the cross under the pointer,
/// clears it.
fn note<S: Host>(k: &Kit, clock: &LocalClock, p: &Promise) -> El {
    let i = theme::ink(k.dark);
    let id = format!("note-{}-{:x}", p.key.row_key(), hash(&p.quote));
    let (lead, said) = (when(clock, p.sent_ms), format!("“{}”", p.quote));
    let (open, key, quote) = (p.key.clone(), p.key.clone(), p.quote.clone());
    let (clear_key, clear_quote) = (p.key.clone(), p.quote.clone());
    let clear = row()
        .key(format!("{id}-clear"))
        .role("button")
        .label(crate::words::CLEAR_NOTE)
        .help(crate::words::CLEAR_NOTE)
        .shortcut_hint("E")
        .size(28.0, 28.0)
        .center()
        .radius(7.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&glyphs::CLOSE, 12.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::Promise(Act::Clear(clear_key.clone(), clear_quote.clone())), tx));
    let clear = k.interactive(clear);
    let clear = if f::touch() { clear } else { clear.group_opacity(0.0, 1.0) };
    let lead_el = text(lead.clone()).font(ty::UI).color(i.muted).help(crate::words::YOU_WROTE_FROM);
    let said_el = text(said.clone()).font(ty::UI).color(i.text).truncate_fade().grow(1.0).shrink().min_w(0.0).help_when_truncated(p.quote.clone());
    let two = f::phone() || f::split() || f::width() < 640.0;
    let words = if two {
        col().grow(1.0).min_w(0.0).gap(1.0).child(lead_el).child(said_el)
    } else {
        row().grow(1.0).min_w(0.0).center_y().gap(6.0).child(lead_el).child(said_el)
    };
    let el = row()
        .key(id)
        .role("listitem")
        .label(format!("{lead} {said}"))
        .w_full()
        .h(if two { 50.0 } else { 34.0 })
        .pl(edge() - f::inset())
        .pr((f::end() - f::inset() - 6.0).max(0.0))
        .gap(6.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(words.a11y_hidden())
        .child(clear)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::Promise(Act::Open(open.clone())), tx))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl || ev.mods.shift);
            match &ev.key {
                rune::Key::Enter if tx.key_repeat() => {}
                rune::Key::Enter if plain => s.send(Event::Promise(Act::Open(key.clone())), tx),
                rune::Key::Text(t) if plain && t.eq_ignore_ascii_case("e") => {
                    if !tx.key_repeat() {
                        s.send(Event::Promise(Act::Clear(key.clone(), quote.clone())), tx);
                        tx.focus(crate::shell::places::RESULTS_KEY, false);
                    }
                }
                _ => return false,
            }
            true
        });
    row().w_full().px(f::inset()).child(k.interactive(el))
}

/// A name for a sentence's elements.
fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_says_when_it_was_written_and_nothing_more() {
        const DAY: i64 = 86_400_000;
        // Wednesday 9 December 2026, noon.
        let start = inbox_core::time::days_from_civil(2026, 12, 9) * DAY;
        let clock = LocalClock::new(start + DAY / 2, 0);
        assert_eq!(when(&clock, start + DAY / 4), "You wrote today:");
        assert_eq!(when(&clock, start - DAY / 4), "You wrote yesterday:");
        let earlier = when(&clock, start - 7 * DAY);
        assert!(earlier.starts_with("You wrote on ") && earlier.contains('2') && earlier.ends_with(':'), "{earlier}");
    }
}
