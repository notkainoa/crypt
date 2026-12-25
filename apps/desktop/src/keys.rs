//! Keys between Rune and the core's keymap: a Rune key event as a core [`Hotkey`], and a
//! [`Hotkey`] as the keycaps the platform shows.

use inbox_core::{Hotkey, Key as K};
use rune::{Key, KeyEvent};

/// The key as the core's keymap names it, or None for keys it never binds (Option/Alt chords,
/// function keys, Tab).
pub fn hotkey(ev: &KeyEvent) -> Option<Hotkey> {
    let m = ev.mods;
    if m.alt {
        return None;
    }
    let named = |key| Some(Hotkey { key, shift: m.shift, primary: m.cmd });
    match &ev.key {
        Key::Text(t) => {
            let mut chars = t.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            // Shift counts only for letters: "#" is Shift-3, and binds as itself.
            let letter = c.is_alphabetic();
            Some(Hotkey { key: K::Char(c.to_lowercase().next().unwrap_or(c)), shift: m.shift && letter, primary: m.cmd })
        }
        Key::Command(c) => Some(Hotkey { key: K::Char(c.to_ascii_lowercase()), shift: m.shift, primary: true }),
        Key::Enter => named(K::Enter),
        Key::Escape => named(K::Escape),
        Key::Up => named(K::Up),
        Key::Down => named(K::Down),
        Key::Left => named(K::Left),
        Key::Right => named(K::Right),
        Key::Delete => named(K::Delete),
        Key::Backspace => named(K::Backspace),
        _ => None,
    }
}

/// Whether keys read as a Mac's: in a browser, as the person's own computer (or phone) has them.
pub fn mac() -> bool {
    rune::KeyPlatform::current() == rune::KeyPlatform::Mac
}

/// The keycaps for a key: "⌘", "K" on macOS; "Ctrl", "K" elsewhere.
pub fn keycaps(h: &Hotkey) -> Vec<String> {
    let mut caps = Vec::new();
    if h.primary {
        caps.push(if mac() { "⌘" } else { "Ctrl" }.to_owned());
    }
    if h.shift {
        caps.push(if mac() { "⇧" } else { "Shift" }.to_owned());
    }
    caps.push(match h.key {
        K::Char(c) => c.to_uppercase().to_string(),
        K::Enter => if mac() { "↩" } else { "Enter" }.to_owned(),
        K::Escape => "Esc".to_owned(),
        K::Up => "↑".to_owned(),
        K::Down => "↓".to_owned(),
        K::Left => "←".to_owned(),
        K::Right => "→".to_owned(),
        K::Delete => if mac() { "⌦" } else { "Del" }.to_owned(),
        K::Backspace => if mac() { "⌫" } else { "Backspace" }.to_owned(),
        K::Tab => if mac() { "⇥" } else { "Tab" }.to_owned(),
    });
    caps
}

/// The keycaps as one string, as the platform writes a shortcut: "⌘K", or "Ctrl+K".
pub fn label(h: &Hotkey) -> String {
    join(&keycaps(h))
}

/// The keycaps for the platform's command key and `c`: "⌘", "K", or "Ctrl", "K".
pub fn primary(c: char) -> Vec<String> {
    keycaps(&Hotkey::primary(inbox_core::Key::Char(c)))
}

/// The keycaps for a chord, in the platform's order: "⌥", "⇧", "⌘", "C" on macOS; "Ctrl",
/// "Shift", "Alt", "C" elsewhere. `key` is the key's own cap ("C", "↩", ",").
pub fn chord(primary: bool, shift: bool, alt: bool, key: &str) -> Vec<String> {
    let mut caps = Vec::new();
    if mac() {
        caps.extend(alt.then(|| "⌥".to_owned()));
        caps.extend(shift.then(|| "⇧".to_owned()));
        caps.extend(primary.then(|| "⌘".to_owned()));
    } else {
        caps.extend(primary.then(|| "Ctrl".to_owned()));
        caps.extend(shift.then(|| "Shift".to_owned()));
        caps.extend(alt.then(|| "Alt".to_owned()));
    }
    caps.push(key.to_owned());
    caps
}

/// Keys written the Mac's way, alone or in a sentence, as this computer writes them: "press ⌘J" is
/// "press Ctrl+J" off a Mac.
pub fn here(words: &str) -> String {
    if mac() { words.to_owned() } else { off_mac(words) }
}

fn off_mac(words: &str) -> String {
    let mut s = words.to_owned();
    // Ctrl leads, as `chord` has it; the Mac writes ⌘ last.
    for (mac, here) in [("⌥⇧⌘", "Ctrl+Shift+Alt+"), ("⇧⌘", "Ctrl+Shift+"), ("⌥⌘", "Ctrl+Alt+"), ("⌘", "Ctrl+"), ("⇧", "Shift+"), ("⌥", "Alt+"), ("↵", "Enter"), ("↩", "Enter")] {
        s = s.replace(mac, here);
    }
    s
}

/// Return's cap: "↩" on macOS, "Enter" elsewhere.
pub fn enter() -> &'static str {
    if mac() { "↩" } else { "Enter" }
}

/// Keycaps as one string, as the platform writes a shortcut: "⌘K", or "Ctrl+K".
pub fn join<K: AsRef<str>>(caps: &[K]) -> String {
    caps.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(if mac() { "" } else { "+" })
}

#[cfg(test)]
mod tests {
    /// No Mac key sign reaches a Windows or Linux screen.
    #[test]
    fn keys_in_words_are_this_computers() {
        for (mac, here) in [("press ⌘J.", "press Ctrl+J."), ("⇧⌘O", "Ctrl+Shift+O"), ("⌥⌘1", "Ctrl+Alt+1"), ("⇧W", "Shift+W"), ("⌘↵", "Ctrl+Enter"), ("In Sent", "In Sent")] {
            assert_eq!(super::off_mac(mac), here);
        }
    }
}
