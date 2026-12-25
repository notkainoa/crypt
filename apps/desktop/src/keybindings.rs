//! Active customizable keyboard shortcuts for the desktop and web app, loaded from
//! `<profile>/keys.json` on native platforms and updated live from Settings › Keyboard or MCP.

use std::sync::RwLock;

use inbox_core::keybindings::{self, KeybindingsConfig, KeymapPreset};
use inbox_core::{Hotkey, Key};

#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

#[derive(Default)]
struct State {
    config: KeybindingsConfig,
    #[cfg(not(target_arch = "wasm32"))]
    profile: Option<PathBuf>,
}

static STATE: RwLock<State> = RwLock::new(State {
    config: KeybindingsConfig {
        preset: KeymapPreset::Superhuman,
        overrides: std::collections::BTreeMap::new(),
    },
    #[cfg(not(target_arch = "wasm32"))]
    profile: None,
});

/// Load `<profile>/keys.json` at app startup.
#[cfg(not(target_arch = "wasm32"))]
pub fn start(profile: &Path) {
    let loaded = load_from(profile);
    if let Ok(mut guard) = STATE.write() {
        guard.profile = Some(profile.to_path_buf());
        guard.config = loaded;
    }
}

/// Reload `<profile>/keys.json` after a remote/MCP preference change.
#[cfg(not(target_arch = "wasm32"))]
pub fn reload() {
    let profile = STATE
        .read()
        .ok()
        .and_then(|g| g.profile.clone());
    if let Some(dir) = profile {
        let loaded = load_from(&dir);
        if let Ok(mut guard) = STATE.write() {
            guard.config = loaded;
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub fn reload() {}

pub fn current() -> KeybindingsConfig {
    STATE
        .read()
        .map(|g| g.config.clone())
        .unwrap_or_default()
}

pub fn preset() -> KeymapPreset {
    STATE
        .read()
        .map(|g| g.config.preset)
        .unwrap_or_default()
}

pub fn keys_for(id: &str) -> Vec<Hotkey> {
    STATE
        .read()
        .map(|g| g.config.keys_for(id))
        .unwrap_or_else(|_| KeybindingsConfig::default().keys_for(id))
}

pub fn primary_key(id: &str, fallback: Hotkey) -> Hotkey {
    keys_for(id).into_iter().next().unwrap_or(fallback)
}

pub fn is_letter_command(key: Hotkey) -> bool {
    STATE
        .read()
        .map(|g| g.config.is_letter_command(key))
        .unwrap_or(false)
}

pub fn set_preset(preset: KeymapPreset) {
    let snapshot = if let Ok(mut guard) = STATE.write() {
        guard.config.preset = preset;
        Some((
            guard.config.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            guard.profile.clone(),
        ))
    } else {
        None
    };
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((cfg, Some(dir))) = snapshot {
        let _saved = save_to(&dir, &cfg);
    }
    #[cfg(target_arch = "wasm32")]
    let _unused = snapshot;
}

pub fn set_override(id: &str, keys: Option<Vec<String>>) -> bool {
    let snapshot = if let Ok(mut guard) = STATE.write() {
        if !guard.config.set_override(id, keys) {
            return false;
        }
        Some((
            guard.config.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            guard.profile.clone(),
        ))
    } else {
        return false;
    };
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((cfg, Some(dir))) = snapshot {
        let _saved = save_to(&dir, &cfg);
    }
    #[cfg(target_arch = "wasm32")]
    let _unused = snapshot;
    true
}

pub fn reset_overrides() {
    let snapshot = if let Ok(mut guard) = STATE.write() {
        guard.config.overrides.clear();
        Some((
            guard.config.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            guard.profile.clone(),
        ))
    } else {
        None
    };
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((cfg, Some(dir))) = snapshot {
        let _saved = save_to(&dir, &cfg);
    }
    #[cfg(target_arch = "wasm32")]
    let _unused = snapshot;
}

/// Format a command's resolved first hotkey as human-readable keycaps string (or "Unbound").
pub fn display_primary(id: &str) -> String {
    match keys_for(id).first() {
        Some(h) => crate::keys::label(h),
        None => "Off".to_owned(),
    }
}

/// Cycle through preset-safe alternative shortcuts for Settings › Keyboard quick editing.
pub fn cycle_override(id: &str) {
    let candidates: &[&str] = match id {
        "pin" => &["p", "shift+p", "cmd+shift+p"],
        "watch" => &["w", "shift+w", "cmd+shift+w"],
        "archive" => &["e", "y", "cmd+e"],
        "remind" => &["h", "b", "shift+h"],
        "read" => &["u", "shift+u", "m"],
        "mute" => &["shift+m", "m", "cmd+shift+m"],
        "star" => &["s", "shift+s", "cmd+s"],
        "delete" => &["#", "delete", "cmd+backspace"],
        _ => return,
    };
    let current = keys_for(id)
        .first()
        .map(|h| keybindings::format_hotkey(*h))
        .unwrap_or_default();
    let idx = candidates
        .iter()
        .position(|c| *c == current)
        .map_or(0, |i| (i + 1) % candidates.len());
    // The next one no other command has.
    let taken = |spec: &str| {
        keybindings::parse_hotkey(spec).is_some_and(|h| keybindings::CUSTOMIZABLE_COMMANDS.iter().any(|c| c.id != id && keys_for(c.id).contains(&h)))
    };
    let Some(next) = (0..candidates.len()).map(|n| candidates[(idx + n) % candidates.len()]).find(|c| !taken(c)) else { return };
    let _ok = set_override(id, Some(vec![next.to_owned()]));
}

/// Convenience shortcut for plain key fallback.
pub const fn ch(c: char) -> Hotkey {
    Hotkey::plain(Key::Char(c))
}

#[cfg(not(target_arch = "wasm32"))]
fn load_from(profile: &Path) -> KeybindingsConfig {
    let path = keybindings::file_path(profile);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<KeybindingsConfig>(&bytes)
            .map(keybindings::into_clean)
            .unwrap_or_default(),
        Err(_) => KeybindingsConfig::default(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn save_to(profile: &Path, cfg: &KeybindingsConfig) -> std::io::Result<()> {
    std::fs::create_dir_all(profile)?;
    let path = keybindings::file_path(profile);
    let tmp = profile.join(format!(".{}.tmp", keybindings::FILE_NAME));
    let bytes = serde_json::to_vec_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(&tmp, bytes)?;
    inbox_platform::atomic_replace(&tmp, &path)
}