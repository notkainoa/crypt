//! Theme files: a person's own themes, one JSON file each in the `themes` folder beside the profile
//! ([`folder`]). A file names a built-in it `extends` and sets any of its tokens for light and
//! dark; the rest come from the built-in. docs/themes.md is the person's reference; [`Token`] lists
//! every token with what it colours.
//!
//! This module is pure: it checks a file's contents once something has parsed its JSON (the
//! app and the service each use their own JSON reader, through [`read`]). Comments (`//` and
//! `/* */`) are allowed and kept out of the parse with their line breaks, so a reported line is
//! the file's own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::settings::{Accent, Theme};

/// The largest theme file read, and the most files in the folder that are.
pub const FILE_LIMIT: u64 = 64 * 1024;
pub const MAX_FILES: usize = 64;
/// The longest a theme's name may be.
pub const NAME_LIMIT: usize = 40;

/// The themes folder for a profile: beside it (`~/Library/Application Support/me.kainoa.aplos/themes`
/// for the usual profile on macOS, `%APPDATA%\me.kainoa.aplos\themes` on Windows,
/// `$XDG_DATA_HOME/me.kainoa.aplos/themes` on Linux).
pub fn folder(profile: &Path) -> PathBuf {
    profile.parent().map_or_else(|| profile.join("themes"), |p| p.join("themes"))
}

/// A user theme's id: its file's name without `.json`, in lowercase letters, digits and dashes, at
/// most 48 characters, never a built-in's id.
pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 48
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && Theme::from_id(id).is_none()
}

/// The JSON pattern [`valid_id`] checks (less the built-ins), for schemas.
pub const ID_PATTERN: &str = "^[a-z0-9][a-z0-9-]{0,47}$";

/// What a theme sets: the app's colour roles, by the names `theme.rs`'s `Ink` gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Token {
    Page,
    Sidebar,
    Raised,
    Text,
    Body,
    Muted,
    Faint,
    Accent,
    Rule,
    Edge,
    Hover,
    Selected,
    ListCursor,
    Cursor,
    Selection,
    Pressed,
    Chip,
    Tray,
    Avatar,
    AvatarText,
    TurnTint,
    Track,
    Chosen,
    ChosenEdge,
    Primary,
    OnPrimary,
    PrimaryEdge,
}

impl Token {
    pub const ALL: [Token; 27] = [
        Token::Page,
        Token::Sidebar,
        Token::Raised,
        Token::Text,
        Token::Body,
        Token::Muted,
        Token::Faint,
        Token::Accent,
        Token::Rule,
        Token::Edge,
        Token::Hover,
        Token::Selected,
        Token::ListCursor,
        Token::Cursor,
        Token::Selection,
        Token::Pressed,
        Token::Chip,
        Token::Tray,
        Token::Avatar,
        Token::AvatarText,
        Token::TurnTint,
        Token::Track,
        Token::Chosen,
        Token::ChosenEdge,
        Token::Primary,
        Token::OnPrimary,
        Token::PrimaryEdge,
    ];

    /// The token's name in a file.
    pub fn name(self) -> &'static str {
        match self {
            Token::Page => "page",
            Token::Sidebar => "sidebar",
            Token::Raised => "raised",
            Token::Text => "text",
            Token::Body => "body",
            Token::Muted => "muted",
            Token::Faint => "faint",
            Token::Accent => "accent",
            Token::Rule => "rule",
            Token::Edge => "edge",
            Token::Hover => "hover",
            Token::Selected => "selected",
            Token::ListCursor => "list_cursor",
            Token::Cursor => "cursor",
            Token::Selection => "selection",
            Token::Pressed => "pressed",
            Token::Chip => "chip",
            Token::Tray => "tray",
            Token::Avatar => "avatar",
            Token::AvatarText => "avatar_text",
            Token::TurnTint => "turn_tint",
            Token::Track => "track",
            Token::Chosen => "chosen",
            Token::ChosenEdge => "chosen_edge",
            Token::Primary => "primary",
            Token::OnPrimary => "on_primary",
            Token::PrimaryEdge => "primary_edge",
        }
    }

    /// What it colours (docs/themes.md has the same words).
    pub fn colours(self) -> &'static str {
        match self {
            Token::Page => "The page every list and conversation sits on. Track, chosen, avatar and (in dark) primary are worked out from it unless set.",
            Token::Sidebar => "The right column's ground, and the drawer's.",
            Token::Raised => "Overlays: Settings, menus, the notice; the command menu in its dark form.",
            Token::Text => "Names, subjects, titles and controls' words. Body and primary follow it unless set (on_primary too, in dark).",
            Token::Body => "Message text.",
            Token::Muted => "Secondary words: previews, row dates, labels.",
            Token::Faint => "The quietest words: placeholders, counts, hints.",
            Token::Accent => "This theme's accent: unread dots, keyboard focus rings, links and selected text. Used while the accent setting is the theme's own.",
            Token::Rule => "Hairlines between sections.",
            Token::Edge => "A raised surface's hairline edge.",
            Token::Hover => "A row or button under the pointer (usually translucent).",
            Token::Selected => "The cursor's row while the keys act elsewhere.",
            Token::ListCursor => "The mail list's cursor row while the keys act on the list.",
            Token::Cursor => "The cursor's row in menus and other lists.",
            Token::Selection => "The conversation open in the reader, in the list beside it.",
            Token::Pressed => "A row or button being pressed.",
            Token::Chip => "Keycaps and account chips.",
            Token::Tray => "An open bundle's tray.",
            Token::Avatar => "Initials avatars (including conversation turns) and bundle marks.",
            Token::AvatarText => "Their letters.",
            Token::TurnTint => "The fill behind your own conversation turns. Defaults to a translucent shade of your hue.",
            Token::Track => "A segmented control's track.",
            Token::Chosen => "Its chosen segment.",
            Token::ChosenEdge => "The chosen segment's edge.",
            Token::Primary => "The one solid button of a surface (Send, Open link).",
            Token::OnPrimary => "Its words.",
            Token::PrimaryEdge => "Its edge.",
        }
    }

    pub fn from_name(name: &str) -> Option<Token> {
        Token::ALL.into_iter().find(|t| t.name() == name)
    }
}

/// A colour as written: sRGB channels (0 to 1, as `#rrggbb` gives them) or OKLCH, each with alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Colour {
    Srgb { r: f32, g: f32, b: f32, a: f32 },
    Oklch { l: f32, c: f32, h: f32, a: f32 },
}

/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `oklch(L C H)` or `oklch(L C H / A)` (L 0 to 1 or a percentage, C 0 to
/// 0.5, H in degrees, A 0 to 1 or a percentage), or `transparent`.
pub fn parse_colour(s: &str) -> Option<Colour> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some(Colour::Srgb { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });
    }
    if let Some(h) = s.strip_prefix('#') {
        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let n = |i: usize, w: usize| u8::from_str_radix(&h[i..i + w], 16).ok().map(|v| if w == 1 { f32::from(v * 17) / 255.0 } else { f32::from(v) / 255.0 });
        let (r, g, b, a) = match h.len() {
            3 => (n(0, 1)?, n(1, 1)?, n(2, 1)?, 1.0),
            4 => (n(0, 1)?, n(1, 1)?, n(2, 1)?, n(3, 1)?),
            6 => (n(0, 2)?, n(2, 2)?, n(4, 2)?, 1.0),
            8 => (n(0, 2)?, n(2, 2)?, n(4, 2)?, n(6, 2)?),
            _ => return None,
        };
        return Some(Colour::Srgb { r, g, b, a });
    }
    let lower = s.to_ascii_lowercase();
    let inner = lower.strip_prefix("oklch(")?.strip_suffix(')')?;
    let (lch, alpha) = match inner.split_once('/') {
        Some((lch, a)) => (lch, Some(a.trim())),
        None => (inner, None),
    };
    let parts: Vec<&str> = lch.split(|c: char| c.is_whitespace() || c == ',').filter(|p| !p.is_empty()).collect();
    let [l, c, h] = parts[..] else { return None };
    let num = |p: &str| p.parse::<f32>().ok().filter(|v| v.is_finite());
    let share = |p: &str, whole: f32| match p.strip_suffix('%') {
        Some(n) => num(n).map(|v| v / 100.0 * whole),
        None => num(p),
    };
    let l = share(l, 1.0).filter(|v| (0.0..=1.0).contains(v))?;
    let c = share(c, 0.4).filter(|v| (0.0..=0.5).contains(v))?;
    let h = num(h.strip_suffix("deg").unwrap_or(h))?.rem_euclid(360.0);
    let a = match alpha {
        Some(a) => share(a, 1.0).filter(|v| (0.0..=1.0).contains(v))?,
        None => 1.0,
    };
    Some(Colour::Oklch { l, c, h, a })
}

/// A file's contents as JSON gives them, before they're checked.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raw {
    pub name: String,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default)]
    pub light: BTreeMap<String, String>,
    #[serde(default)]
    pub dark: BTreeMap<String, String>,
    /// An editor's schema hint; ignored.
    #[serde(default, rename = "$schema")]
    pub schema: Option<String>,
}

/// A checked theme file.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeFile {
    pub name: String,
    pub extends: Theme,
    /// The accent it comes with (the built-in's unless named).
    pub accent: Accent,
    pub light: BTreeMap<Token, Colour>,
    pub dark: BTreeMap<Token, Colour>,
}

/// Checks a parsed file: its name, the built-in it extends, its accent and every token.
pub fn check(raw: Raw) -> Result<ThemeFile, String> {
    let name = raw.name.trim().to_owned();
    if name.is_empty() {
        return Err("\"name\" is empty.".to_owned());
    }
    if name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
        return Err(format!("\"name\" must be one line of at most {NAME_LIMIT} characters."));
    }
    let extends = match raw.extends.as_deref().map(str::trim) {
        None => Theme::default(),
        Some(e) => Theme::from_id(e).ok_or_else(|| format!("\"extends\": \"{e}\" isn't a built-in theme ({}).", built_in_ids()))?,
    };
    let accent = match raw.accent.as_deref().map(str::trim) {
        None => extends.accent(),
        Some(a) => Accent::ALL.into_iter().find(|x| x.name().eq_ignore_ascii_case(a)).ok_or_else(|| {
            format!("\"accent\": \"{a}\" isn't an accent ({}).", Accent::ALL.map(|x| x.name().to_lowercase()).join(", "))
        })?,
    };
    let tokens = |mode: &str, map: BTreeMap<String, String>| -> Result<BTreeMap<Token, Colour>, String> {
        let mut out = BTreeMap::new();
        for (key, value) in map {
            let token = Token::from_name(key.trim()).ok_or_else(|| format!("\"{mode}\": \"{key}\" isn't a token (docs/themes.md lists them)."))?;
            let colour = parse_colour(&value).ok_or_else(|| format!("\"{mode}.{key}\": \"{value}\" isn't a colour (use #rrggbb, #rrggbbaa or oklch(L C H))."))?;
            out.insert(token, colour);
        }
        Ok(out)
    };
    Ok(ThemeFile { name, extends, accent, light: tokens("light", raw.light)?, dark: tokens("dark", raw.dark)? })
}

/// Reads a file's text: comments out, JSON parsed by `json` (which reports line and column), then
/// [`check`]ed. The error is one line for the person.
pub fn read(text: &str, json: impl FnOnce(&str) -> Result<Raw, String>) -> Result<ThemeFile, String> {
    if text.len() as u64 > FILE_LIMIT {
        return Err(format!("larger than {} KB.", FILE_LIMIT / 1024));
    }
    check(json(&strip_comments(text))?)
}

/// The text with `//` and `/* */` comments blanked out (strings kept; line breaks kept, so the JSON
/// reader's line numbers are the file's).
pub fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let (mut string, mut escaped) = (false, false);
    while let Some(c) = chars.next() {
        if string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                string = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                string = true;
                out.push(c);
            }
            ('/', Some(&'/')) => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some(&'*')) => {
                chars.next();
                let mut last = ' ';
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                    }
                    if last == '*' && n == '/' {
                        break;
                    }
                    last = n;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// "opencode, soft, avec, t3code".
pub fn built_in_ids() -> String {
    Theme::ALL.map(Theme::id).join(", ")
}

/// A new theme's file: named `name`, extending OpenCode, with a few tokens to start from left
/// commented out (every token is in docs/themes.md).
pub fn starter(name: &str) -> String {
    let name = name.replace(['\\', '"'], "");
    format!(
        r##"// A Aplos Mail theme. It extends OpenCode: set only the tokens you want to change, in light and dark.
// Colours are #rrggbb, #rrggbbaa or oklch(L C H). Every token is listed in docs/themes.md.
// Saving this file changes Crypt at once; pick the theme in Settings > Appearance.
{{
  "name": "{name}",
  "extends": "opencode",
  // "accent": "blue",
  "light": {{
    // "page": "#fbfaf7",
    // "sidebar": "oklch(0.965 0.006 250)",
    // "accent": "#0b6bcb"
  }},
  "dark": {{
    // "page": "#23262b",
    // "sidebar": "#191b1e",
    // "accent": "oklch(0.8 0.1 235)"
  }}
}}
"##
    )
}
