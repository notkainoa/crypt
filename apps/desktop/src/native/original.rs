//! File › Save Original…: a message as its provider sent it (an .eml file, the engine's
//! `ExportMessages`: Gmail's raw bytes or IMAP's BODY.PEEK[], nothing marked read), through the
//! system's Save panel. The message under the reader's cursor when the keys are on one,
//! otherwise the open conversation: one file for a single message, a folder named for the
//! conversation holding every message for several. The engine writes into a private temporary
//! folder; the files are moved to where the person chose once they're whole.

use std::path::{Path, PathBuf};

use inbox_api::{Answer, Command, Fault, Key};
use rune::Tx;

use crate::app::App;

/// An export the engine is writing.
pub struct Export {
    id: u64,
    dir: PathBuf,
    to: PathBuf,
    single: bool,
}

/// What Save Original… would save now: the conversation, the message (None for all of them),
/// a name for the file or folder, and whether it is a single file.
fn target(s: &App) -> Option<(Key, Option<String>, String, bool)> {
    let page = s.mail.reader().page.as_ref()?;
    // Demo mail has no original: nothing was ever sent, so there's nothing to save.
    if s.mail.directory().account(&page.key.account).is_none_or(|acc| acc.info.kind == "synthetic") {
        return None;
    }
    let subject = if page.title.trim().is_empty() { "No subject".to_owned() } else { page.title.clone() };
    if let Some(id) = s.mail.reader_at().filter(|id| page.messages.iter().any(|m| m.header.id == *id)) {
        return Some((page.key.clone(), Some(id.to_owned()), safe(&subject), true));
    }
    if s.mail.open_key() != Some(&page.key) || page.messages.is_empty() {
        return None;
    }
    match page.messages.as_slice() {
        [only] => Some((page.key.clone(), Some(only.header.id.clone()), safe(&subject), true)),
        _ => Some((page.key.clone(), None, safe(&subject), false)),
    }
}

/// A name the Finder takes: no slashes or colons, no leading dot, not too long. Windows keeps
/// some characters and device names for itself too.
pub(super) fn safe(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            #[cfg(windows)]
            let bad = matches!(c, '/' | ':' | '\\' | '<' | '>' | '"' | '|' | '?' | '*') || c.is_control();
            #[cfg(not(windows))]
            let bad = matches!(c, '/' | ':' | '\\') || c.is_control();
            if bad { '-' } else { c }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    let mut out: String = trimmed.chars().take(120).collect();
    if out.is_empty() {
        out = "Message".to_owned();
    }
    #[cfg(windows)]
    {
        out = out.trim_end_matches([' ', '.']).to_owned();
        if out.split('.').next().is_some_and(reserved) {
            out.insert(0, '_');
        }
    }
    out
}

/// A name Windows keeps for a device, which no file may take, with or without an extension.
#[cfg(windows)]
fn reserved(base: &str) -> bool {
    let base = base.to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let Some(n) = base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT")) else { return false };
    matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
}

/// An alert from the system: the Mac's own panel, the platform's elsewhere.
fn alert(title: &str, detail: &str) {
    #[cfg(target_os = "macos")]
    inbox_mac::alert(title, detail);
    #[cfg(not(target_os = "macos"))]
    inbox_platform::alert(title, detail);
}

/// Whether File › Save Original… can act.
pub(super) fn can(s: &App) -> bool {
    s.native.export.is_none() && target(s).is_some()
}

/// Asks where, then has the engine write the original there.
pub(super) fn start(s: &mut App, tx: &mut Tx) {
    if s.native.headless || !can(s) {
        return;
    }
    let Some((key, message, name, single)) = target(s) else { return };
    // A debug build's way to check this without the panel (a locked console can't press its
    // Save button): INBOX_TEST_SAVE_TO=/a/folder saves there under the name the panel offers.
    if cfg!(debug_assertions)
        && let Some(folder) = inbox_api::lab_var_os!("INBOX_TEST_SAVE_TO").map(PathBuf::from)
    {
        let to = folder.join(if single { format!("{name}.eml") } else { name });
        write(s, key, message, to, single);
        return;
    }
    // A debug build's way to aim the panel at a test folder (INBOX_TEST_SAVE_DIR).
    let directory = if cfg!(debug_assertions) { inbox_api::lab_var_os!("INBOX_TEST_SAVE_DIR").map(PathBuf::from) } else { None };
    let mut options = rune::FileDialogOptions { title: "Save Original".to_owned(), directory, file_name: Some(if single { format!("{name}.eml") } else { name }), filters: Vec::new() };
    if single {
        options = options.filter("Email message", &["eml"]);
    }
    tx.save_file(options, move |s: &mut App, result: rune::FileDialogResult, _tx: &mut Tx| match result {
        Ok(Some(to)) => write(s, key, message, to, single),
        Ok(None) => {}
        Err(e) => alert("The Save panel couldn't open.", &e.to_string()),
    });
}

/// A new private temporary folder for the engine to write originals into (Save Original…,
/// Forward as Attachment).
pub(super) fn private_dir() -> std::io::Result<PathBuf> {
    static RUN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("inbox-original-{}-{n}", std::process::id()));
    let _stale = std::fs::remove_dir_all(&dir);
    // Windows has no mode bits: the folder is made and given to this person alone.
    #[cfg(windows)]
    let made = inbox_platform::restrict_owner_dir(&dir);
    #[cfg(not(windows))]
    let made = {
        let mut made = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            made.mode(0o700);
        }
        made.create(&dir)
    };
    made.map(|()| dir)
}

fn write(s: &mut App, key: Key, message: Option<String>, to: PathBuf, single: bool) {
    let dir = match private_dir() {
        Ok(dir) => dir,
        Err(e) => {
            alert("Aplos Mail couldn't save the original.", &e.to_string());
            return;
        }
    };
    match s.submit_native(Command::ExportMessages { key, message, dir: dir.clone() }) {
        Some(id) => s.native.export = Some(Export { id, dir, to, single }),
        None => {
            let _removed = std::fs::remove_dir_all(&dir);
            alert("Aplos Mail couldn't save the original.", "Aplos Mail is busy. Try again in a moment.");
        }
    }
}

/// The engine's answer for an export in flight; false when `id` isn't one.
pub(super) fn answer(s: &mut App, id: u64, result: &Result<Answer, Fault>) -> bool {
    if s.native.export.as_ref().is_none_or(|e| e.id != id) {
        return false;
    }
    let Some(export) = s.native.export.take() else { return true };
    let done = match result {
        Ok(Answer::Files(files)) => place(files, &export.to, export.single),
        Ok(_) => Err("Try again in a moment.".to_owned()),
        Err(f) => Err(f.to_string()),
    };
    let _removed = std::fs::remove_dir_all(&export.dir);
    match done {
        Ok(n) => {
            if std::env::var_os("INBOX_METRICS").is_some() {
                eprintln!("inbox: saved {n} original message(s)");
            }
        }
        Err(why) => alert("Aplos Mail couldn't save the original.", &why),
    }
    true
}

/// Moves the written files to where the person chose: the one file as named, or every file
/// into a folder of that name.
fn place(files: &[PathBuf], to: &Path, single: bool) -> Result<usize, String> {
    let put = |from: &Path, at: &Path| -> Result<(), String> {
        #[cfg(not(windows))]
        let copied = {
            if at.exists() {
                // The Save panel asked before replacing.
                std::fs::remove_file(at).map_err(|e| e.to_string())?;
            }
            match std::fs::rename(from, at) {
                Ok(()) => false,
                Err(_) => {
                    std::fs::copy(from, at).map_err(|e| e.to_string())?;
                    true
                }
            }
        };
        // Windows won't rename over a file another process holds open; `atomic_replace` retries.
        #[cfg(windows)]
        let copied = match inbox_platform::atomic_replace(from, at) {
            Ok(()) => false,
            Err(_) => {
                std::fs::copy(from, at).map_err(|e| e.to_string())?;
                true
            }
        };
        if copied {
            inbox_platform::mark_downloaded(at);
        }
        Ok(())
    };
    match files {
        [] => Err("The message couldn't be downloaded. Try again in a moment.".to_owned()),
        [one] if single => put(one, to).map(|()| 1),
        many => {
            if to.is_file() {
                std::fs::remove_file(to).map_err(|e| e.to_string())?;
            }
            std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
            for f in many {
                let Some(name) = f.file_name() else { continue };
                put(f, &to.join(name))?;
            }
            Ok(many.len())
        }
    }
}
