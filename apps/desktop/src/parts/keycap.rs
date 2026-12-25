//! Keys shown where the eye already is: a keycap chip, and a hint (a keycap and what it does).
//! Drawn for the eye only; the control they sit on carries the shortcut for screen readers.

use inbox_core::Hotkey;
use rune::{El, row, text};
use rune_kit::Kit;

use crate::keys;
use crate::theme::{self, ty, weight};

/// A keycap chip: "E", "⌘K", "Esc".
pub fn chip(k: &Kit, label: &str) -> El {
    let i = theme::ink(k.dark);
    // A key at the size of a letter (theme::craft).
    theme::craft::keycap(row().min_w(19.0).h(19.0).px(5.0).center().radius(theme::craft::KEYCAP), k.dark).child(text(label.to_owned()).font(ty::KEY).color(i.muted)).a11y_hidden()
}

/// Keys as quiet words at a row's end: "E", "⌘K", "G I".
pub fn words(k: &Kit, label: &str) -> El {
    // A phone or a touch screen has no keys to show.
    if theme::frame::touch() {
        return rune::el();
    }
    text(label.to_owned()).font(ty::META).color(theme::ink(k.dark).faint).a11y_hidden()
}

pub fn words_for(k: &Kit, key: &Hotkey) -> El {
    words(k, &keys::keycaps(key).join(if keys::mac() { "" } else { "+" }))
}

/// A keycap and a word: "E Archive". Quiet, for the row under the cursor.
pub fn hint(k: &Kit, key: &str, word: &str) -> El {
    let i = theme::ink(k.dark);
    let mut r = row().gap(6.0).center_y().child(chip(k, key));
    if !word.is_empty() {
        r = r.child(text(word.to_owned()).font(weight(ty::META, 450.0)).color(i.faint));
    }
    r.a11y_hidden()
}
