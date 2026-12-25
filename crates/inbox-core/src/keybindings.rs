//! Customizable keyboard shortcuts: built-in presets (`Superhuman`, `Gmail`) plus
//! per-command overrides stored in `<profile>/keys.json`. Pure data and parsing so every client
//! (desktop, web, server/MCP) agrees on command IDs, preset defaults and key notation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::commands::{Hotkey, Key};

/// Built-in keybinding presets offered in Settings › Keyboard and MCP/CLI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeymapPreset {
    /// Superhuman-style shortcuts (H remind, U read, Shift+M mute, Shift+U/S filters, Y remove label).
    /// Also what a file saved with the retired "crypt" preset opens as: the two differed only in
    /// B, which was a second key for Remind me.
    #[default]
    #[serde(alias = "crypt")]
    Superhuman,
    /// Gmail-style shortcuts (B snooze, Shift+U/Shift+I unread/read, M mute, U back).
    Gmail,
}

impl KeymapPreset {
    pub const ALL: [KeymapPreset; 2] = [
        KeymapPreset::Superhuman,
        KeymapPreset::Gmail,
    ];

    pub fn id(self) -> &'static str {
        match self {
            KeymapPreset::Gmail => "gmail",
            KeymapPreset::Superhuman => "superhuman",
        }
    }

    pub fn from_id(id: &str) -> Option<KeymapPreset> {
        KeymapPreset::ALL
            .into_iter()
            .find(|p| p.id().eq_ignore_ascii_case(id.trim()))
    }

    pub fn name(self) -> &'static str {
        match self {
            KeymapPreset::Gmail => "Gmail",
            KeymapPreset::Superhuman => "Superhuman",
        }
    }
}

/// Metadata for one customizable command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
}

/// Every command whose keyboard shortcut can be customized.
pub const CUSTOMIZABLE_COMMANDS: &[CommandSpec] = &[
    CommandSpec { id: "open", label: "Open conversation", category: "Conversation" },
    CommandSpec { id: "reply", label: "Reply", category: "Conversation" },
    CommandSpec { id: "reply_all", label: "Reply all", category: "Conversation" },
    CommandSpec { id: "forward", label: "Forward", category: "Conversation" },
    CommandSpec { id: "compose", label: "New message", category: "Conversation" },
    CommandSpec { id: "archive", label: "Archive / Done", category: "Actions" },
    CommandSpec { id: "unarchive", label: "Move to inbox", category: "Actions" },
    CommandSpec { id: "delete", label: "Delete", category: "Actions" },
    CommandSpec { id: "spam", label: "Report spam", category: "Actions" },
    CommandSpec { id: "star", label: "Star / Unstar", category: "Actions" },
    CommandSpec { id: "read", label: "Mark read / unread", category: "Actions" },
    CommandSpec { id: "pin", label: "Pin / Unpin", category: "Actions" },
    CommandSpec { id: "watch", label: "Watch / Stop watching", category: "Actions" },
    CommandSpec { id: "remind", label: "Remind me (Snooze)", category: "Actions" },
    CommandSpec { id: "mute", label: "Mute conversation", category: "Actions" },
    CommandSpec { id: "row_action", label: "Press the button of the row you moved to", category: "Actions" },
    CommandSpec { id: "not_needed", label: "Doesn't need me", category: "Actions" },
    CommandSpec { id: "label", label: "Label", category: "Actions" },
    CommandSpec { id: "move", label: "Move to folder", category: "Actions" },
    CommandSpec { id: "remove_label", label: "Remove current label", category: "Actions" },
    CommandSpec { id: "undo", label: "Undo", category: "Actions" },
    CommandSpec { id: "redo", label: "Redo", category: "Actions" },
    CommandSpec { id: "next", label: "Next conversation", category: "Navigation" },
    CommandSpec { id: "previous", label: "Previous conversation", category: "Navigation" },
    CommandSpec { id: "back", label: "Back to list", category: "Navigation" },
    CommandSpec { id: "find", label: "Search mail", category: "Navigation" },
    CommandSpec { id: "pick", label: "Select conversation", category: "Navigation" },
    CommandSpec { id: "filter_unread", label: "Filter unread", category: "Navigation" },
    CommandSpec { id: "filter_starred", label: "Filter starred", category: "Navigation" },
    CommandSpec { id: "next_message", label: "Next message in thread", category: "Reader" },
    CommandSpec { id: "previous_message", label: "Previous message in thread", category: "Reader" },
    CommandSpec { id: "fold_message", label: "Expand / collapse message", category: "Reader" },
    CommandSpec { id: "all_messages", label: "Expand / collapse all", category: "Reader" },
    CommandSpec { id: "open_files", label: "Open attachments", category: "Reader" },
    CommandSpec { id: "message_details", label: "Message details", category: "Reader" },
    CommandSpec { id: "quoted_text", label: "Toggle quoted text", category: "Reader" },
    CommandSpec { id: "copy_sender", label: "Copy sender address", category: "Reader" },
    CommandSpec { id: "find_here", label: "Find in conversation", category: "Reader" },
    CommandSpec { id: "unsubscribe", label: "Unsubscribe", category: "Reader" },
    CommandSpec { id: "settings", label: "Open settings", category: "App" },
    CommandSpec { id: "shortcuts", label: "Keyboard shortcuts", category: "App" },
    CommandSpec { id: "sidebar", label: "Toggle sidebar", category: "App" },
    CommandSpec { id: "check_mail", label: "Check for new mail", category: "App" },
];

pub fn is_known_command(id: &str) -> bool {
    CUSTOMIZABLE_COMMANDS.iter().any(|c| c.id == id)
}

/// Default key strings for a command under the given preset.
pub fn preset_defaults(preset: KeymapPreset, id: &str) -> &'static [&'static str] {
    match (preset, id) {
        // Shared across all presets unless overridden below
        (_, "open") => &["enter", "o"],
        (_, "reply") => &["r"],
        (_, "reply_all") => &["a"],
        (_, "forward") => &["f"],
        (_, "compose") => &["c"],
        (_, "archive") => &["e"],
        (_, "unarchive") => &["shift+e"],
        (KeymapPreset::Gmail, "delete") => &["#"],
        (_, "delete") => &["#", "delete", "backspace"],
        (_, "spam") => &["!"],
        (_, "star") => &["s"],
        (KeymapPreset::Gmail, "read") => &["shift+u", "shift+i"],
        (_, "read") => &["u"],
        (_, "pin") => &["p"],
        (_, "watch") => &["w"],
        (KeymapPreset::Gmail, "remind") => &["b"],
        (KeymapPreset::Superhuman, "remind") => &["h"],
        (KeymapPreset::Gmail, "mute") => &["m"],
        (_, "mute") => &["shift+m"],
        // Enter opens it; with Shift, it does what its button says.
        (_, "row_action") => &["shift+enter"],
        (_, "not_needed") => &["-"],
        (_, "label") => &["l"],
        (_, "move") => &["v"],
        (_, "remove_label") => &["y"],
        (_, "undo") => &["z", "cmd+z"],
        (_, "redo") => &["shift+z", "cmd+shift+z"],
        (_, "next") => &["j", "down"],
        (_, "previous") => &["k", "up"],
        (KeymapPreset::Gmail, "back") => &["esc", "u"],
        (_, "back") => &["esc"],
        (_, "find") => &["/"],
        (_, "pick") => &["x"],
        (KeymapPreset::Gmail, "filter_unread") => &[],
        (_, "filter_unread") => &["shift+u"],
        (KeymapPreset::Gmail, "filter_starred") => &[],
        (_, "filter_starred") => &["shift+s"],
        (_, "next_message") => &["n"],
        // In the reader, Shift+P steps to the previous message so plain P always pins/unpins cleanly,
        // while keeping `p` available if the user prefers overriding it.
        (_, "previous_message") => &["shift+p"],
        (_, "fold_message") => &["o"],
        (_, "all_messages") => &["shift+o"],
        (_, "open_files") => &["cmd+o"],
        (_, "message_details") => &["i"],
        (_, "quoted_text") => &["q"],
        (_, "copy_sender") => &["shift+c"],
        (_, "find_here") => &["cmd+f"],
        (_, "unsubscribe") => &["cmd+u"],
        (_, "settings") => &["cmd+,"],
        (_, "shortcuts") => &["?"],
        (_, "sidebar") => &["cmd+\\"],
        (_, "check_mail") => &["cmd+shift+n"],
        _ => &[],
    }
}

/// Parse a portable shortcut string (e.g. `"p"`, `"shift+u"`, `"cmd+k"`, `"cmd+shift+c"`, `"enter"`,
/// `"esc"`, `"up"`, `"down"`, `"left"`, `"right"`, `"backspace"`, `"delete"`, `"tab"`, `"#"`, `"?"`)
/// into a [`Hotkey`].
pub fn parse_hotkey(spec: &str) -> Option<Hotkey> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Single-character symbol like "+" or "?" or "#"
    if trimmed.chars().count() == 1 {
        let c = trimmed.chars().next()?;
        if c.is_control() || c.is_whitespace() {
            return None;
        }
        return Some(Hotkey::plain(Key::Char(
            c.to_lowercase().next().unwrap_or(c),
        )));
    }
    let mut shift = false;
    let mut primary = false;
    let mut key_token: Option<&str> = None;
    for raw in trimmed.split('+') {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        match tok.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "ctrl" | "control" | "primary" | "meta" | "mod" => {
                primary = true;
            }
            "shift" => {
                shift = true;
            }
            _ => {
                if key_token.is_some() {
                    return None;
                }
                key_token = Some(tok);
            }
        }
    }
    let tok = key_token?;
    let key = match tok.to_ascii_lowercase().as_str() {
        "enter" | "return" => Key::Enter,
        "esc" | "escape" => Key::Escape,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "del" | "delete" => Key::Delete,
        "backspace" | "bksp" => Key::Backspace,
        "tab" => Key::Tab,
        "plus" => Key::Char('+'),
        _ => {
            let mut chars = tok.chars();
            let c = chars.next()?;
            if chars.next().is_some() || c.is_control() || c.is_whitespace() {
                return None;
            }
            Key::Char(c.to_lowercase().next().unwrap_or(c))
        }
    };
    // Shift only applies to letters or named keys (symbols like '#', '!', '?' bind as plain).
    let effective_shift = match key {
        Key::Char(c) => shift && c.is_alphabetic(),
        _ => shift,
    };
    Some(Hotkey {
        key,
        shift: effective_shift,
        primary,
    })
}

/// Format a [`Hotkey`] back into its canonical portable string representation.
pub fn format_hotkey(h: Hotkey) -> String {
    let mut parts: Vec<String> = Vec::new();
    if h.primary {
        parts.push("cmd".to_owned());
    }
    if h.shift {
        parts.push("shift".to_owned());
    }
    let k = match h.key {
        Key::Char('+') => "plus".to_owned(),
        Key::Char(c) => c.to_lowercase().to_string(),
        Key::Enter => "enter".to_owned(),
        Key::Escape => "esc".to_owned(),
        Key::Up => "up".to_owned(),
        Key::Down => "down".to_owned(),
        Key::Left => "left".to_owned(),
        Key::Right => "right".to_owned(),
        Key::Delete => "delete".to_owned(),
        Key::Backspace => "backspace".to_owned(),
        Key::Tab => "tab".to_owned(),
    };
    parts.push(k);
    parts.join("+")
}

/// Persisted user keybinding configuration (`<profile>/keys.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeybindingsConfig {
    #[serde(default)]
    pub preset: KeymapPreset,
    /// Per-command overrides: command id -> portable key strings (e.g. `["shift+p"]`).
    /// An empty list disables the command's shortcut.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, Vec<String>>,
}

impl KeybindingsConfig {
    /// Resolve the active hotkeys for `id`: user override if present, otherwise the preset's defaults.
    pub fn keys_for(&self, id: &str) -> Vec<Hotkey> {
        if let Some(custom) = self.overrides.get(id) {
            return custom.iter().filter_map(|s| parse_hotkey(s)).collect();
        }
        preset_defaults(self.preset, id)
            .iter()
            .filter_map(|s| parse_hotkey(s))
            .collect()
    }

    /// Resolve the active canonical shortcut strings for `id`.
    pub fn strings_for(&self, id: &str) -> Vec<String> {
        self.keys_for(id).into_iter().map(format_hotkey).collect()
    }

    /// Return a map of every customizable command to its resolved shortcut strings.
    pub fn resolved(&self) -> BTreeMap<String, Vec<String>> {
        CUSTOMIZABLE_COMMANDS
            .iter()
            .map(|c| (c.id.to_owned(), self.strings_for(c.id)))
            .collect()
    }

    /// Set or clear an override for one command. Returns `false` if the command id is unknown
    /// or any supplied shortcut string is invalid.
    pub fn set_override(&mut self, id: &str, keys: Option<Vec<String>>) -> bool {
        if !is_known_command(id) {
            return false;
        }
        match keys {
            None => {
                self.overrides.remove(id);
                true
            }
            Some(raw) => {
                let mut normalized = Vec::with_capacity(raw.len());
                for item in raw {
                    let Some(hk) = parse_hotkey(&item) else {
                        return false;
                    };
                    let fmt = format_hotkey(hk);
                    if !normalized.contains(&fmt) {
                        normalized.push(fmt);
                    }
                }
                let default: Vec<String> = preset_defaults(self.preset, id)
                    .iter()
                    .filter_map(|s| parse_hotkey(s))
                    .map(format_hotkey)
                    .collect();
                if normalized == default {
                    self.overrides.remove(id);
                } else {
                    self.overrides.insert(id.to_owned(), normalized);
                }
                true
            }
        }
    }

    /// Whether `key` is bound as a single-letter (non-primary) shortcut for any command.
    pub fn is_letter_command(&self, key: Hotkey) -> bool {
        if key.primary || !matches!(key.key, Key::Char(_)) {
            return false;
        }
        CUSTOMIZABLE_COMMANDS
            .iter()
            .any(|c| self.keys_for(c.id).contains(&key))
    }

    /// Remove any unknown commands or unparseable key strings.
    pub fn sanitize(mut self) -> Self {
        let mut clean = BTreeMap::new();
        for (id, list) in self.overrides {
            if !is_known_command(&id) {
                continue;
            }
            let parsed: Vec<String> = list
                .into_iter()
                .filter_map(|s| parse_hotkey(&s).map(format_hotkey))
                .collect();
            clean.insert(id, parsed);
        }
        self.overrides = clean;
        self
    }
}

/// Filename inside a Crypt profile directory.
pub const FILE_NAME: &str = "keys.json";

#[cfg(not(target_arch = "wasm32"))]
pub fn file_path(profile: &std::path::Path) -> std::path::PathBuf {
    profile.join(FILE_NAME)
}

/// Parse and sanitize a raw keybindings config (used by clients/servers after JSON decoding).
pub fn into_clean(cfg: KeybindingsConfig) -> KeybindingsConfig {
    cfg.sanitize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_switching_and_overrides_work() {
        let mut cfg = KeybindingsConfig::default();
        assert_eq!(cfg.preset, KeymapPreset::Superhuman);
        assert_eq!(cfg.keys_for("pin"), vec![Hotkey::plain(Key::Char('p'))]);
        assert_eq!(cfg.keys_for("watch"), vec![Hotkey::plain(Key::Char('w'))]);
        assert_eq!(cfg.keys_for("remind"), vec![Hotkey::plain(Key::Char('h'))]);

        cfg.preset = KeymapPreset::Gmail;
        assert_eq!(cfg.keys_for("remind"), vec![Hotkey::plain(Key::Char('b'))]);
        assert_eq!(cfg.keys_for("mute"), vec![Hotkey::plain(Key::Char('m'))]);
        assert_eq!(
            cfg.keys_for("read"),
            vec![Hotkey::shift(Key::Char('u')), Hotkey::shift(Key::Char('i'))]
        );

        cfg.preset = KeymapPreset::Superhuman;
        assert_eq!(cfg.keys_for("remind"), vec![Hotkey::plain(Key::Char('h'))]);
        assert_eq!(cfg.keys_for("mute"), vec![Hotkey::shift(Key::Char('m'))]);

        assert!(cfg.set_override("pin", Some(vec!["cmd+shift+p".into()])));
        assert_eq!(
            cfg.keys_for("pin"),
            vec![Hotkey { key: Key::Char('p'), shift: true, primary: true }]
        );
        assert!(!cfg.set_override("nonexistent", Some(vec!["x".into()])));
        assert!(!cfg.set_override("pin", Some(vec!["not-a-valid-key".into()])));

        // Clearing override falls back to preset
        assert!(cfg.set_override("pin", None));
        assert_eq!(cfg.keys_for("pin"), vec![Hotkey::plain(Key::Char('p'))]);
    }

    #[test]
    fn a_file_saved_with_the_retired_crypt_preset_opens_as_superhuman_with_its_own_keys() {
        let old: KeybindingsConfig = serde_json::from_str(r#"{"preset":"crypt","overrides":{"pin":["shift+p"]}}"#).expect("reads");
        assert_eq!(old.preset, KeymapPreset::Superhuman);
        assert_eq!(old.keys_for("pin"), vec![Hotkey::shift(Key::Char('p'))]);
        assert!(serde_json::to_string(&old).expect("writes").contains(r#""preset":"superhuman""#));
        // No longer offered by name.
        assert_eq!(KeymapPreset::from_id("crypt"), None);
    }

    #[test]
    fn parse_and_format_hotkey_round_trip() {
        for raw in ["p", "shift+u", "cmd+k", "cmd+shift+c", "enter", "esc", "up", "down", "tab", "shift+tab", "#", "?", "/"] {
            let hk = parse_hotkey(raw).expect("valid hotkey");
            assert_eq!(format_hotkey(hk), raw);
        }
        let mut cfg = KeybindingsConfig {
            preset: KeymapPreset::Gmail,
            overrides: BTreeMap::new(),
        };
        assert!(cfg.set_override("archive", Some(vec!["y".into(), "cmd+e".into()])));
        assert!(cfg.set_override("watch", Some(vec!["shift+w".into()])));
        let clean = into_clean(cfg.clone());
        assert_eq!(clean, cfg);
        assert_eq!(
            clean.keys_for("archive"),
            vec![Hotkey::plain(Key::Char('y')), Hotkey::primary(Key::Char('e'))]
        );
        assert_eq!(clean.keys_for("watch"), vec![Hotkey::shift(Key::Char('w'))]);
    }
}