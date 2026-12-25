//! The keyboard shortcuts sheet (?): every key Crypt has, wherever it acts, grouped as
//! Superhuman's sheet is (`mail::commands::sheet`, which reads each line's keys from the keys
//! the commands bind, so what it says is what works), each line its words and its keys at the
//! right as keycaps, "then" inside a pair and "or" between choices, as Superhuman's sheet draws
//! them; two columns where the window has room. The Settings sheet's treatment: raised, over
//! the scrim, shown whole in one frame.
//!
//! Keys: it opens on its body, which takes them: J, K and the arrows scroll a row, Space and
//! Shift-Space a page; Escape or ? closes it; letters never reach the mailbox behind.

use std::cell::Cell;

use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::mail::{Event, Mail, Overlay};
use crate::parts::keycap;
use crate::theme::{self, ty, weight};

/// The sheet's scroll viewport.
const KEY: &str = "shortcuts-scroll";
/// The same width as Settings, in one column.
const SHEET_W: f32 = 560.0;
/// Two columns, from a window this wide.
const WIDE_W: f32 = 880.0;
const TWO_W: f32 = 840.0;
/// A row, and a group's heading; J and K scroll by one. Everything in the body is on this grid,
/// in both columns, and the keys scroll by it: at rest no line is cut under the title.
const ROW_H: f32 = 32.0;

thread_local! {
    /// Where the body is scrolled: (offset, end, viewport height).
    static SCROLL: Cell<Option<(f32, f32, f32)>> = const { Cell::new(None) };
    /// A scene's ask: open scrolled to the end.
    static TO_END: Cell<bool> = const { Cell::new(false) };
}

/// For a scene: the sheet open now is shown scrolled to its end.
pub fn open_at_end() {
    TO_END.set(true);
}

/// A key's caps: on a Mac its modifiers one by one and the key ("⌘", "⇧", "A"); elsewhere
/// the parts of "Ctrl+Shift+A".
fn split_caps(key: &str) -> Vec<String> {
    if !crate::keys::mac() && key.len() > 1 && key.contains('+') {
        return key.split('+').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    }
    let mut caps = Vec::new();
    let mut rest = key;
    while let Some(c) = rest.chars().next().filter(|c| matches!(c, '⌘' | '⇧' | '⌥' | '⌃')).filter(|_| rest.chars().count() > 1) {
        caps.push(c.to_string());
        rest = &rest[c.len_utf8()..];
    }
    caps.push(rest.to_owned());
    caps
}

/// A key of a list without the comma after it ("1,"); the comma key itself keeps its own ("Ctrl+,").
fn listed(key: &str) -> &str {
    match key.strip_suffix(',') {
        Some(k) if !k.is_empty() && !k.ends_with(['+', '\u{2318}', '\u{21e7}', '\u{2325}', '\u{2303}']) => k,
        _ => key,
    }
}

/// The keys as keycaps: "then" between a pair's keys ("G then I"), "or" between choices.
fn caps(k: &Kit, keys: &str) -> El {
    // A narrow window (or a large text size) still has a keyboard: only a finger hides them.
    if theme::frame::finger() {
        return el();
    }
    let i = theme::ink(k.dark);
    let word = |w: &str| text(w.to_owned()).font(ty::META).color(i.faint);
    let mut r = row().gap(4.0).center_y().a11y_hidden();
    for (n, choice) in keys.split(" or ").enumerate() {
        if n > 0 {
            r = r.child(word("or"));
        }
        for (m, key) in choice.split(' ').filter(|p| !p.is_empty()).enumerate() {
            // "1, 2, 3": keys side by side.
            let key = listed(key);
            if m > 0 && !choice.contains(',') {
                r = r.child(word("then"));
            }
            for cap in split_caps(key) {
                r = r.child(keycap::chip(k, &cap));
            }
        }
    }
    r
}

/// A line: its words, then its keys as keycaps; spoken "words, keys".
fn shortcut_row(k: &Kit, key: String, words: &str, keys: &str) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key)
        .role("listitem")
        .label(format!("{words}, {keys}"))
        .w_full()
        .h(ROW_H)
        .px(24.0)
        .gap(16.0)
        .center_y()
        .child(text(words.to_owned()).font(ty::CONTROL).color(i.text).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden())
        .child(caps(k, keys))
}

/// A group's heading, one row tall (Settings' is 36: off the grid).
fn heading(k: &Kit, key: String, name: &str) -> El {
    let i = theme::ink(k.dark);
    row().key(key).w_full().h(ROW_H).px(24.0).pt(10.0).pb(4.0).child(text(name.to_owned()).font(ty::HEADING).color(i.muted).role("heading"))
}

/// A column of groups, each a heading and its lines.
fn column(k: &Kit, groups: &[(usize, crate::mail::commands::SheetGroup)]) -> El {
    let mut c = col().w_full().grow(1.0).shrink().min_w(0.0);
    for (n, (name, lines)) in groups {
        let mut list = col().key(format!("shortcuts-list-{n}")).role("list").label(*name).w_full();
        for (m, (words, keys)) in lines.iter().enumerate() {
            list = list.child(shortcut_row(k, format!("shortcut-{n}-{m}"), words, keys));
        }
        c = c.child(heading(k, format!("shortcuts-group-{n}"), name)).child(list);
    }
    c
}

/// The body scrolled by the keys: a row for J, K and the arrows, a page less two rows for
/// Space (Shift-Space back), as the reader pages.
fn scroll_keys<S: Host>(_s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    let (y, max, view) = SCROLL.get().unwrap_or((0.0, f32::INFINITY, 400.0));
    let page = (view - 2.0 * ROW_H).max(ROW_H);
    let to = match &ev.key {
        rune::Key::Down => y + ROW_H,
        rune::Key::Up => y - ROW_H,
        rune::Key::Text(t) if t == " " => {
            if ev.mods.shift {
                y - page
            } else {
                y + page
            }
        }
        rune::Key::Text(t) if t == "j" && !ev.mods.shift => y + ROW_H,
        rune::Key::Text(t) if t == "k" && !ev.mods.shift => y - ROW_H,
        _ => return false,
    };
    // On the grid, whatever a trackpad left it at.
    let to = (to / ROW_H).round() * ROW_H;
    tx.scroll_to_instant(KEY, 0.0, to.clamp(0.0, max.max(0.0)));
    true
}

/// Mounts the sheet in `layer` while it's open; `height` is the window's.
pub fn sheet<S: Host>(k: &Kit, mail: &Mail, height: f32, layer: &mut Vec<El>) {
    if *mail.overlay() != Overlay::Shortcuts {
        // Each opening starts at the top.
        SCROLL.set(None);
        TO_END.set(false);
        return;
    }
    let i = theme::ink(k.dark);
    let title = crate::words::KEYBOARD_SHORTCUTS;
    let groups: Vec<_> = crate::mail::commands::sheet(mail).into_iter().enumerate().collect();
    // Two columns where the window has room: the groups in order, the second column starting
    // where the lines (a heading counting as two) are nearest half.
    let window = rune::memo::layout_size("window").map_or(1200.0, |[w, _]| w);
    let two = window >= WIDE_W && !theme::frame::touch();
    let lines_of = |g: &(usize, crate::mail::commands::SheetGroup)| g.1.1.len() + 2;
    let total: usize = groups.iter().map(lines_of).sum();
    let mut split = groups.len();
    if two {
        let mut run = 0;
        let mut best = usize::MAX;
        for (n, g) in groups.iter().enumerate() {
            run += lines_of(g);
            let off = run.abs_diff(total - run);
            if off < best {
                best = off;
                split = n + 1;
            }
        }
    }
    let body = if two {
        row().key("shortcuts-body").w_full().pb(ROW_H * 1.5).items_start().child(column(k, &groups[..split])).child(column(k, &groups[split..]))
    } else {
        row().key("shortcuts-body").w_full().pb(ROW_H * 1.5).child(column(k, &groups))
    };
    let head = row()
        .key("header")
        .w_full()
        .h(56.0)
        .px(24.0)
        .center_y()
        .justify_between()
        // The dialog carries the name; the title isn't said a second time.
        .child(text(title).key("title").font(weight(ty::ROW, 620.0).lh(22.0)).color(i.text).a11y_hidden())
        .child(crate::parts::settings::close_button::<S>(k));
    let safe = theme::frame::safe();
    let top = safe[0] + if height < 760.0 { 24.0 } else { 64.0 };
    // Opens on its body, as Settings does: the keys scroll it and nothing is armed.
    let scroll = col()
        .key(KEY)
        .w_full()
        // Whole rows and a half tall: the half row at its foot says there's more, and with the
        // body's half row of room at its end, its end is on the grid too.
        .max_h(((height - top - safe[2] - 24.0 - 57.0).max(200.0) / ROW_H - 0.5).floor() * ROW_H + ROW_H / 2.0)
        // A scene's (open_at_end): held at the end from its first frame.
        .scroll(rune::ScrollSpec { stick_bottom: TO_END.get() })
        // Only a row's own margin: lines at rest aren't faded, one a trackpad left cut is.
        .scroll_edge_fade(6.0)
        .focusable(true)
        .tab_index(-1)
        .autofocus()
        .no_focus_ring()
        .on_scroll_offset(|at: rune::ScrollPos| SCROLL.set(Some((at.offset[1], at.max[1], at.viewport[1]))))
        .on_key(scroll_keys::<S>)
        .child(body.transition(rune::Transition::none()));
    let panel = col()
        .key("shortcuts-dialog")
        .role("dialog")
        .label(title)
        .w_full()
        .max_w(if two { TWO_W } else { SHEET_W })
        .radius(theme::depth::SHEET)
        .fill(i.raised)
        .border(1.0, i.edge)
        .clip_rounded(theme::depth::SHEET)
        // Shown whole in one frame and gone in one; only the scrim under it fades.
        .transition(rune::Transition::none())
        .instant_changes()
        .modal(true, |s: &mut S| s.send_quiet(Event::CloseOverlay))
        .modal_click_outside(true)
        .child(head)
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
        .child(scroll.transition(rune::Transition::none()));
    let panel = k.elevate(panel, &k.elevation.overlay);
    layer.push(el().key("shortcuts-scrim").absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("shortcuts-layer").absolute(0.0, 0.0).w_full().h_full().px(16.0).pt(top).items_center().transition(rune::Transition::none()).child(panel));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_comma_key_keeps_its_comma() {
        assert_eq!(["1,", "2,", "3"].map(listed), ["1", "2", "3"]);
        assert_eq!(["Ctrl+,", "\u{2318},", ","].map(listed), ["Ctrl+,", "\u{2318},", ","]);
    }
}
