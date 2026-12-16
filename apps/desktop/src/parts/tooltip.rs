//! Tooltips: our own look, drawn by Rune on every platform (macOS's AppKit tooltips included),
//! and what goes in them.
//!
//! A tooltip says only what the control doesn't already show. A control that shows its name and
//! its keys (search's field) has none; one that shows its name, or a glyph everyone reads (the
//! compose pencil), has only its keys; a glyph button has its name and its keys. Text cut short
//! shows its whole self, and a name shows the address behind it. Never a sentence that explains
//! what a click does.

use inbox_core::Hotkey;
use rune::{Color, HelpLook, Shadow, TextStyle};

use crate::theme;

/// Parts the words of a tooltip from each keycap after them (Rune's `El::help_keys`).
const KEY: char = '\u{1f}';
/// Parts a tooltip's rows (Rune's `El::help_row`).
const ROW: char = '\u{1e}';

/// The look every tooltip draws in, for a light or dark window: a quiet card a step off the page,
/// as the menus are, with a hairline edge, a soft shadow and flat keycaps after its words. With
/// the system's increased contrast on, the keycaps fill deeper and their keys read in full ink.
pub fn look(dark: bool, contrast: bool) -> HelpLook {
    let i = theme::ink(dark);
    let shade = |y: f32, blur: f32, a: f32| Shadow { y, blur, color: Color::BLACK.alpha(if dark { a } else { a * 0.35 }), ..Shadow::default() };
    HelpLook::system(dark)
        .fill(i.raised)
        .ink(i.text)
        .ring(1.0, i.edge)
        .radius(8.0)
        .padding(9.0, 6.0)
        .font(TextStyle::new(12.5, 450.0).lh(16.0))
        .keycaps(i.text.alpha(if contrast { 0.16 } else { 0.09 }), if contrast { i.text } else { i.muted }, TextStyle::new(11.0, 520.0).lh(12.0), false)
        .keycap_shape(18.0, 5.0, 4.0, 3.0, 8.0)
        .shadows([shade(1.0, 2.0, 0.4), shade(6.0, 16.0, 0.35)])
        .delay(0.5)
        // Along a toolbar, the next button's tooltip shows at once.
        .skip_delay(0.4)
        .fade(0.12, 0.08, 0.96)
        .max_width(Some(320.0))
        .margin(8.0)
        .gap(6.0)
        .row_gap(2.0)
}

/// A tooltip of keycaps alone, for a control that already shows what it is: "C".
pub fn keys<K: AsRef<str>>(caps: impl IntoIterator<Item = K>) -> String {
    with_keys("", caps)
}

/// A tooltip of words then keycaps: "Archive E".
pub fn with_keys<K: AsRef<str>>(words: &str, caps: impl IntoIterator<Item = K>) -> String {
    let mut s = words.to_owned();
    for c in caps {
        let c = c.as_ref();
        if !c.is_empty() {
            s.push(KEY);
            s.push_str(c);
        }
    }
    s
}

/// A tooltip of keycaps alone, for a core key ("⌘", "K").
pub fn hotkey(h: &Hotkey) -> String {
    keys(crate::keys::keycaps(h))
}

/// Words then a core key's keycaps: "Settings ⌘ ,".
pub fn with_hotkey(words: &str, h: &Hotkey) -> String {
    with_keys(words, crate::keys::keycaps(h))
}

/// Rows a line apart, each its own words and keys: a name over its address.
pub fn rows<R: AsRef<str>>(rows: impl IntoIterator<Item = R>) -> String {
    let mut s = String::new();
    for r in rows {
        let r = r.as_ref();
        if r.is_empty() {
            continue;
        }
        if !s.is_empty() {
            s.push(ROW);
        }
        s.push_str(r);
    }
    s
}

/// Nothing on a touch screen, which has no pointer to rest and no keys to show.
pub fn unless_touch(tip: String) -> String {
    if theme::frame::touch() { String::new() } else { tip }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_alone_start_with_a_keycap() {
        assert_eq!(keys(["C"]), "\u{1f}C");
        assert_eq!(with_keys("Archive", ["E"]), "Archive\u{1f}E");
        assert_eq!(with_keys("Archive", [""]), "Archive");
        assert_eq!(rows(["Ana", "", "ana@x.example"]), "Ana\u{1e}ana@x.example");
    }
}
