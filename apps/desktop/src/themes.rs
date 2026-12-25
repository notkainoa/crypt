//! A person's own themes: the JSON files in the themes folder beside the profile
//! (`inbox_core::themes` has the format, docs/themes.md the reference). They're read at launch and again
//! whenever one changes (a thread looks every 3/4 s while one could show: [`in_sight`]), so a saved
//! file shows at once. A file that
//! can't be read or isn't right is left out, with one line in Settings saying which and why; one
//! whose colours fall under WCAG AA loads anyway, with a line naming the pairs that do.
//!
//! The loaded set is shared ([`loaded`]): the view resolves the chosen theme against it each frame
//! ([`resolve`]), and a look names its theme by place and load ([`ThemeRef`]), so every memo keyed
//! on the look redraws when a file changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};

use inbox_core::themes::{self as files, Colour, Token};
use inbox_core::{Accent, Theme, ThemeId};
use rune::Color;

use crate::theme::{self, ThemeRef};

/// One theme file, loaded.
pub struct UserTheme {
    /// Its file's name without `.json`.
    pub id: String,
    pub name: String,
    pub file: String,
    pub extends: Theme,
    /// The accent it comes with.
    pub accent: Accent,
    light: BTreeMap<Token, Color>,
    dark: BTreeMap<Token, Color>,
    /// The pairs under WCAG AA, as a line for Settings, if any.
    pub warning: Option<String>,
}

impl UserTheme {
    /// The tokens it sets in a mode.
    pub fn tokens(&self, dark: bool) -> &BTreeMap<Token, Color> {
        if dark { &self.dark } else { &self.light }
    }
}

/// The themes folder as last read.
#[derive(Default)]
pub struct Loaded {
    /// Counts loads, so a look names the one it was resolved against.
    pub generation: u32,
    /// None where there are no user themes (the page, a throwaway profile).
    pub folder: Option<PathBuf>,
    pub themes: Vec<UserTheme>,
    /// Files left out: (file, why), one line each.
    pub problems: Vec<(String, String)>,
}

fn cell() -> &'static RwLock<Arc<Loaded>> {
    static CELL: OnceLock<RwLock<Arc<Loaded>>> = OnceLock::new();
    CELL.get_or_init(|| RwLock::new(Arc::new(Loaded::default())))
}

/// The themes as last read.
pub fn loaded() -> Arc<Loaded> {
    cell().read().map(|l| Arc::clone(&l)).unwrap_or_default()
}

fn publish(mut next: Loaded) {
    if let Ok(mut slot) = cell().write() {
        next.generation = slot.generation.wrapping_add(1);
        *slot = Arc::new(next);
    }
}

/// The chosen theme as a look draws it: a built-in, a loaded file's, or the default while the
/// file it names is missing or broken (the choice stays, for when it's back).
pub fn resolve(id: &ThemeId) -> ThemeRef {
    if let Some(t) = id.built_in() {
        return ThemeRef::built_in(t);
    }
    let l = loaded();
    match l.themes.iter().position(|t| t.id == id.as_str()) {
        Some(i) => ThemeRef { base: l.themes[i].extends, user: Some((i as u32, l.generation)) },
        None => ThemeRef::built_in(Theme::default()),
    }
}

/// `f` of the user theme a look names, while that load is the current one.
pub fn with_user<R>(r: ThemeRef, f: impl FnOnce(&UserTheme) -> R) -> Option<R> {
    let (at, generation) = r.user?;
    let l = loaded();
    if l.generation != generation {
        return None;
    }
    l.themes.get(at as usize).map(f)
}

/// The accent a theme comes with.
pub fn accent_of(id: &ThemeId) -> Accent {
    if let Some(t) = id.built_in() {
        return t.accent();
    }
    loaded().themes.iter().find(|t| t.id == id.as_str()).map_or_else(|| Theme::default().accent(), |t| t.accent)
}

/// A theme's name to show: a built-in's, a file's, or its id while the file isn't loaded.
pub fn name_of(id: &ThemeId) -> String {
    if let Some(t) = id.built_in() {
        return t.name().to_owned();
    }
    loaded().themes.iter().find(|t| t.id == id.as_str()).map_or_else(|| id.as_str().to_owned(), |t| t.name.clone())
}

thread_local! {
    static SEEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether the files changed since the view last asked (the frame then draws them).
pub fn take_change() -> bool {
    let now = loaded().generation;
    SEEN.with(|s| s.replace(now) != now)
}

/// Whether the folder is worth looking at: its thread sleeps until it is.
struct Watch {
    on: std::sync::Mutex<bool>,
    turned: std::sync::Condvar,
}

static WATCH: Watch = Watch { on: std::sync::Mutex::new(false), turned: std::sync::Condvar::new() };

impl Watch {
    fn set(&self, on: bool) {
        let mut now = self.on.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *now != on {
            *now = on;
            self.turned.notify_all();
        }
    }

    /// Returns at once while it's on, else when it's turned on.
    fn wait(&self) {
        let on = self.on.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(self.turned.wait_while(on, |on| !*on).unwrap_or_else(std::sync::PoisonError::into_inner));
    }
}

/// Watches the folder only while a change to it could show (`in_sight`). Turning it on looks at
/// once. Otherwise the app would wake the disk for as long as it's open.
pub fn watch(on: bool) {
    WATCH.set(on);
}

/// Whether anything on screen could show a theme file: one of them is chosen, or something that
/// lists them is open. That is a sheet (Settings, the command menu) or the side panel, which is
/// where Cmd-K lists its commands and isn't a sheet.
pub fn in_sight(mail: &crate::mail::Mail) -> bool {
    mail.settings().theme.built_in().is_none() || *mail.overlay() != crate::mail::Overlay::None || mail.unified_chat.open
}

/// Reads the folder beside `profile` and keeps watching it (`watch`); `wake` asks for a frame when a file
/// changed. A throwaway profile (a headless run's own) has no themes.
pub fn start(profile: &Path, disposable: bool, wake: Arc<dyn Fn() + Send + Sync>) {
    #[cfg(target_arch = "wasm32")]
    let _ = (profile, disposable, wake);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if disposable {
            return;
        }
        let folder = files::folder(profile);
        let mut seen = stamp(&folder);
        publish(load(&folder));
        let spawned = std::thread::Builder::new().name("themes".into()).spawn(move || {
            loop {
                WATCH.wait();
                let now = stamp(&folder);
                if now != seen {
                    seen = now;
                    publish(load(&folder));
                    wake();
                }
                std::thread::sleep(std::time::Duration::from_millis(750));
            }
        });
        if let Err(e) = spawned {
            eprintln!("inbox: theme files won't reload by themselves: {e}");
        }
    }
}

/// What changes when a file in the folder does: each name, size and modification time.
#[cfg(not(target_arch = "wasm32"))]
fn stamp(folder: &Path) -> Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)> {
    let mut out: Vec<_> = std::fs::read_dir(folder)
        .map(|entries| entries.flatten().filter_map(|e| e.metadata().ok().map(|m| (e.file_name(), m.len(), m.modified().ok()))).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// Every `.json` file in the folder, read and checked, in name order.
#[cfg(not(target_arch = "wasm32"))]
fn load(folder: &Path) -> Loaded {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".json")).collect()
        })
        .unwrap_or_default();
    names.sort();
    let mut out = Loaded { folder: Some(folder.to_path_buf()), ..Loaded::default() };
    for (at, file) in names.into_iter().enumerate() {
        if at >= files::MAX_FILES {
            out.problems.push((file, format!("more than {} theme files; this one wasn't read.", files::MAX_FILES)));
            continue;
        }
        let id = file[..file.len() - 5].to_owned();
        if !files::valid_id(&id) {
            out.problems.push((file, format!("its name must be lowercase letters, digits and dashes, and not {}.", files::built_in_ids().replace(", ", " or "))));
            continue;
        }
        let path = folder.join(&file);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > files::FILE_LIMIT) {
            out.problems.push((file, format!("larger than {} KB.", files::FILE_LIMIT / 1024)));
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                out.problems.push((file, format!("couldn't be read ({e}).")));
                continue;
            }
        };
        match files::read(&text, |s| serde_json::from_str::<files::Raw>(s).map_err(|e| e.to_string())) {
            Ok(f) => {
                let colours = |m: &BTreeMap<Token, Colour>| m.iter().map(|(t, c)| (*t, colour(*c))).collect::<BTreeMap<_, _>>();
                let mut theme = UserTheme { id, name: f.name, file, extends: f.extends, accent: f.accent, light: colours(&f.light), dark: colours(&f.dark), warning: None };
                theme.warning = warning(&theme);
                out.themes.push(theme);
            }
            Err(why) => out.problems.push((file, why)),
        }
    }
    out
}

fn colour(c: Colour) -> Color {
    match c {
        Colour::Srgb { r, g, b, a } => Color { r: rune::color::srgb_decode(r), g: rune::color::srgb_decode(g), b: rune::color::srgb_decode(b), a },
        Colour::Oklch { l, c, h, a } => rune::oklcha(l, c, h, a),
    }
}

/// The pairs a theme's palette has under WCAG AA (4.5:1 for words, 3:1 for the accent as the
/// unread dot), as one line: words on each tier (the canvas, the page, floats and raised sheets:
/// theme::depth), on a key and in a well (theme::craft), on the side column and on the list's
/// cursor row; the accent as text on the page and as the dot on the cursor row; the solid
/// button's words. Fills blend in sRGB, as the app draws them.
fn warning(t: &UserTheme) -> Option<String> {
    let mut fails = Vec::new();
    for dark in [false, true] {
        let i = theme::file_ink(t.extends, t.tokens(dark), t.accent, dark);
        let cursor = blend(i.list_cursor, i.page);
        let grounds = [("canvas", i.canvas), ("page", i.page), ("sidebar", i.sidebar), ("float", i.float), ("raised", i.raised), ("key", blend(i.chosen, i.page)), ("well", blend(i.well, i.page)), ("list_cursor", cursor)];
        let mut check = |what: &str, fg: Color, on: &str, bg: Color, need: f32| {
            let r = ratio(blend(fg, bg), bg);
            if r < need {
                fails.push(format!("{what} on {on} {r:.1}:1 ({})", if dark { "dark" } else { "light" }));
            }
        };
        for (name, c) in [("text", i.text), ("body", i.body), ("muted", i.muted), ("faint", i.faint)] {
            for (on, g) in grounds {
                check(name, c, on, g, 4.5);
            }
        }
        check("accent", i.accent, "page", i.page, 4.5);
        check("accent", i.accent, "list_cursor", cursor, 3.0);
        check("on_primary", i.on_primary, "primary", blend(i.primary, i.page), 4.5);
    }
    if fails.is_empty() {
        return None;
    }
    let more = fails.len().saturating_sub(4);
    let mut line = format!("under WCAG AA: {}", fails[..fails.len().min(4)].join(", "));
    if more > 0 {
        line.push_str(&format!(" and {more} more"));
    }
    Some(line)
}

/// `top` over an opaque `bottom`, blended in sRGB.
fn blend(top: Color, bottom: Color) -> Color {
    use rune::color::{srgb_decode as dec, srgb_encode as enc};
    let a = top.a.clamp(0.0, 1.0);
    let mix = |t: f32, b: f32| dec(enc(t) * a + enc(b) * (1.0 - a));
    Color { r: mix(top.r, bottom.r), g: mix(top.g, bottom.g), b: mix(top.b, bottom.b), a: 1.0 }
}

fn ratio(a: Color, b: Color) -> f32 {
    let (x, y) = (a.luminance(), b.luminance());
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Writes a new theme file that extends Slate, its tokens to start from commented out, named
/// "My theme" (or "My theme 2", …), and reads the folder again: its id, or why not.
pub fn new_theme() -> Result<ThemeId, String> {
    #[cfg(target_arch = "wasm32")]
    return Err("Themes are kept on a computer.".to_owned());
    #[cfg(not(target_arch = "wasm32"))]
    {
        let folder = loaded().folder.clone().ok_or_else(|| "This profile has no themes folder.".to_owned())?;
        std::fs::create_dir_all(&folder).map_err(|e| format!("The themes folder couldn't be made ({e})."))?;
        for n in 1..100 {
            let (id, name) = if n == 1 { ("my-theme".to_owned(), "My theme".to_owned()) } else { (format!("my-theme-{n}"), format!("My theme {n}")) };
            let path = folder.join(format!("{id}.json"));
            let made = std::fs::OpenOptions::new().write(true).create_new(true).open(&path);
            match made {
                Ok(mut f) => {
                    use std::io::Write as _;
                    f.write_all(files::starter(&name).as_bytes()).map_err(|e| format!("{id}.json couldn't be written ({e})."))?;
                    publish(load(&folder));
                    reveal(&path);
                    return Ok(ThemeId(id));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("{id}.json couldn't be written ({e}).")),
            }
        }
        Err("There are already 99 copies of the starter theme.".to_owned())
    }
}

/// Opens the themes folder in the Finder (Explorer, the file manager), making it if it's missing.
pub fn open_folder() {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(folder) = loaded().folder.clone() {
        let _made = std::fs::create_dir_all(&folder);
        if rune::tooling::headless_run().is_some() {
            return;
        }
        #[cfg(target_os = "macos")]
        let _shown = std::process::Command::new("/usr/bin/open").arg(&folder).status();
        #[cfg(not(target_os = "macos"))]
        inbox_platform::reveal_file(&folder);
    }
}

/// Shows a new file selected in the Finder (Explorer, the file manager); not in headless runs.
#[cfg(not(target_arch = "wasm32"))]
fn reveal(path: &Path) {
    if rune::tooling::headless_run().is_some() {
        return;
    }
    #[cfg(target_os = "macos")]
    let _shown = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).status();
    #[cfg(not(target_os = "macos"))]
    inbox_platform::reveal_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{Event, Mail};

    #[test]
    fn theme_files_are_watched_wherever_they_can_be_seen() {
        let mail = || Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(1_700_000_000_000, 0), &std::collections::HashMap::new());
        assert!(!in_sight(&mail()), "the list alone, in a built-in theme");
        let mut m = mail();
        m.unified_chat.open = true;
        assert!(in_sight(&m), "Cmd-K's panel lists them");
        m.unified_chat.open = false;
        assert!(!in_sight(&m), "and closed, it doesn't");
        let mut m = mail();
        let _fx = m.step(Event::OpenSettings, 1.0);
        assert!(in_sight(&m), "Settings lists them");
        let own = inbox_core::Settings { theme: ThemeId("my-theme".to_owned()), ..Default::default() };
        let m = Mail::new(own, inbox_core::LocalClock::new(1_700_000_000_000, 0), &std::collections::HashMap::new());
        assert!(in_sight(&m), "the person's own theme is on");
    }

    #[test]
    fn a_theme_file_that_changed_is_drawn_once() {
        let _seen = take_change();
        publish(Loaded::default());
        assert!(take_change());
        assert!(!take_change());
    }
}
