//! What the app does at launch when its mail store can't be opened or read, by what the engine
//! says (round 8: `start_failure`, the repair subscription, `profile_facts`), never guessed:
//! - the disk is full: say so, and how to free space;
//! - its folder can't be written (the engine's repair failed on a file it couldn't write): say
//!   which folder, and how to fix it;
//! - the store is damaged beyond repair: say so, keep the damaged file, and offer Start Again,
//!   which moves the damaged folder aside under a dated name (never deleting it) and reopens the
//!   app fresh, so the mail downloads again;
//! - a newer Inbox has opened this mail: say which version is needed, and Quit (never Start
//!   Again);
//! - the engine is repairing the store (at start, or after a read failed): "Checking your
//!   mail…" in place of the mail until it says Repaired (go on) or Refused (the window above).
//!
//! Each is one plain window. Not in headless runs, where the in-app fault view says it.

use std::path::{Path, PathBuf};
use rune::time::Instant;

use inbox_api::{RepairProgress, StartFailure};
use rune::Tx;

use crate::app::App;
use crate::words as w;

#[derive(Default)]
pub(crate) enum MailUpgrade {
    #[default]
    None,
    Waiting(Instant),
    Showing,
}

impl MailUpgrade {
    pub(super) fn poll(&mut self, finished: bool, tx: &mut Tx) -> bool {
        if matches!(self, Self::None) {
            return false;
        }
        if finished {
            *self = Self::None;
            return true;
        }
        if let Self::Waiting(started) = self {
            let delay = std::time::Duration::from_secs(1).saturating_sub(started.elapsed());
            if delay.is_zero() {
                *self = Self::Showing;
                return true;
            }
            tx.wake_at(tx.clock() + delay.as_secs_f64());
        }
        false
    }
}

#[derive(Default)]
pub(crate) struct Launch {
    /// A window has been shown: nothing more from here this run.
    said: bool,
    /// Holding on "Checking your mail…" since (the engine is repairing).
    checking: Option<Instant>,
    /// The empty-directory-with-accounts-on-disk mismatch has been logged.
    noted: bool,
}

/// Why the store couldn't be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Cannot {
    DiskFull,
    /// The folder (or the store file) the app can't write to.
    NotWritable(PathBuf),
    Damaged,
    NewerVersion { schema: i32, supported: i32 },
}

/// The launch is holding while the engine repairs the store (the window shows "Checking your
/// mail…" in place of the mail).
pub(crate) fn checking(s: &App) -> bool {
    s.native.launch.checking.is_some()
}

pub(super) fn tend(s: &mut App, tx: &mut Tx) {
    // A debug build may hold headless too (INBOX_TEST_CHECKING_HEADLESS), to capture the view.
    let headless_hold = cfg!(debug_assertions) && inbox_api::lab_var_os!("INBOX_TEST_CHECKING_HEADLESS").is_some();
    if (s.native.headless && !headless_hold) || s.native.launch.said {
        return;
    }
    if s.fault.is_some() && !s.mail.ready() && !s.native.headless {
        s.native.launch.checking = None;
        // Linux has no native modal alert; leave the in-app fault view on screen instead of quitting silently.
        #[cfg(not(target_os = "linux"))]
        if let Some(why) = forced().or_else(|| cannot(s.profile_path())) {
            s.native.launch.said = true;
            say(s, tx, &why);
        }
        return;
    }
    repairs(s, tx);
}

/// A debug build's way to see each window: INBOX_TEST_CANNOT=full, unwritable or damaged
/// (INBOX_TEST_UNREPAIRABLE=1, as before, is damaged), whenever the engine fails to start.
#[cfg(not(target_os = "linux"))]
fn forced() -> Option<Cannot> {
    if !cfg!(debug_assertions) {
        return None;
    }
    if inbox_api::lab_var_os!("INBOX_TEST_UNREPAIRABLE").is_some() {
        return Some(Cannot::Damaged);
    }
    match inbox_api::lab_var!("INBOX_TEST_CANNOT").ok()?.as_str() {
        "full" => Some(Cannot::DiskFull),
        "unwritable" => Some(Cannot::NotWritable(PathBuf::from("/Users/you/Library/Application Support/me.kainoa.aplos/data/me.kainoa.aplos/profile"))),
        "damaged" => Some(Cannot::Damaged),
        _ => None,
    }
}

/// What the engine says of a store it refused at start. None for what the in-app view says
/// (another copy has it, a folder that isn't this app's mail, the password store).
pub(crate) fn cannot(dir: &Path) -> Option<Cannot> {
    let file = dir.join("inbox.sqlite");
    match crate::mailer::start_failure(dir)? {
        StartFailure::DiskFull => Some(Cannot::DiskFull),
        // "io": a file couldn't be written, opened or renamed. With room on the disk (the engine
        // checked that first), it's a folder or file the app can't write: say which.
        StartFailure::Unrepairable { kind } if kind == "io" => Some(not_writable(dir).map_or(Cannot::Damaged, Cannot::NotWritable)),
        StartFailure::Unrepairable { .. } => Some(Cannot::Damaged),
        StartFailure::NewerVersion { schema, supported } => Some(Cannot::NewerVersion { schema, supported }),
        // A store file that isn't a database at all (its first page overwritten) is this app's
        // damaged mail, not a stranger's folder.
        StartFailure::NotAStore if not_a_database(&file) => Some(Cannot::Damaged),
        StartFailure::NotAStore => None,
    }
}

/// A file that's there but doesn't start as every SQLite database does.
fn not_a_database(file: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(file) else { return false };
    let mut head = [0u8; 16];
    match f.read_exact(&mut head) {
        Ok(()) => &head != b"SQLite format 3\0",
        Err(_) => file.metadata().is_ok_and(|m| m.len() > 0),
    }
}

/// The folder (the profile's, then the one holding it) or store file the app can't write.
fn not_writable(dir: &Path) -> Option<PathBuf> {
    for at in [Some(dir), dir.parent()].into_iter().flatten() {
        if !at.is_dir() {
            continue;
        }
        let probe = at.join(format!(".inbox-write-check-{}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(_) => {
                let _removed = std::fs::remove_file(&probe);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Some(at.to_path_buf()),
        }
    }
    let file = dir.join("inbox.sqlite");
    file.metadata().is_ok_and(|m| m.permissions().readonly()).then_some(file)
}

fn log(what: &str) {
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: {what}");
    }
}

/// The alert with `buttons` (the first is the default), the Mac's own panel or the desktop's
/// dialog: which button was chosen.
fn ask_dialog(title: &str, detail: &str, buttons: &[&str]) -> Option<usize> {
    #[cfg(target_os = "macos")]
    return inbox_mac::ask(title, detail, buttons);
    #[cfg(not(target_os = "macos"))]
    inbox_platform::ask(title, detail, buttons)
}

/// Shows `path` selected in the Finder, Explorer or the desktop's file manager.
fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    let _shown = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).status();
    #[cfg(not(target_os = "macos"))]
    inbox_platform::reveal_file(path);
}

/// Opens System Settings where Apple Intelligence is switched on. (Rune opens only web and mail
/// addresses.)
pub fn open_apple_intelligence() {
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| std::process::Command::new("/usr/bin/open").arg("x-apple.systempreferences:com.apple.Siri-Settings.extension").status());
}

/// Opens the system's storage settings, where the person frees space.
fn open_storage(dir: &Path) {
    #[cfg(target_os = "macos")]
    let _ = dir;
    #[cfg(target_os = "macos")]
    let _shown = std::process::Command::new("/usr/bin/open").arg("x-apple.systempreferences:com.apple.settings.Storage").status();
    #[cfg(not(target_os = "macos"))]
    inbox_platform::open_storage_settings(dir);
}

/// The newer-version window (at launch, before the profile is touched, and if the engine says
/// it at start): which version opened it, which this is, and Quit. Never Start Again: the mail
/// is fine, for the newer version.
pub(crate) fn newer_version(dir: &Path) {
    // The composing agent's words (appearance 119): the version a person can act on, never a
    // build number or commit.
    let by = std::fs::read_to_string(dir.join(super::STAMP)).ok().map(|l| l.trim().trim_start_matches("Inbox ").to_owned()).filter(|l| !l.is_empty());
    let _chosen = ask_dialog(w::NEWER_VERSION, &w::newer_version_detail(by.as_deref()), &["Quit"]);
}

/// One window for `why`, then the app ends (or, after Start Again, opens again fresh).
fn say(s: &mut App, tx: &mut Tx, why: &Cannot) {
    let dir = s.profile_path().to_path_buf();
    let file = dir.join("inbox.sqlite");
    match why {
        Cannot::DiskFull => {
            log("the store couldn't be opened: the disk is full");
            let detail = w::disk_full_detail(free_text(&dir).as_deref());
            if ask_dialog(w::DISK_FULL_TITLE, &detail, &["Quit", "Storage Settings…"]) == Some(1) {
                open_storage(&dir);
            }
        }
        Cannot::NotWritable(at) => {
            log(&format!("the store couldn't be opened: {} can't be written", at.display()));
            let detail = w::not_writable_detail(&at.display().to_string());
            if ask_dialog(w::NOT_WRITABLE_TITLE, &detail, &["Quit", w::SHOW_IN_FILES]) == Some(1) {
                reveal(at);
            }
        }
        Cannot::NewerVersion { schema, supported } => {
            log(&format!("the store is schema {schema}; this build reads up to {supported}"));
            newer_version(&dir);
        }
        Cannot::Damaged => {
            log(&format!("the profile couldn't be repaired; the damaged file is kept at {}", file.display()));
            damaged(s, &dir, &file);
        }
    }
    tx.quit();
}

/// The damaged-store window, with Start Again (asked once more, saying what is kept and where).
fn damaged(s: &mut App, dir: &Path, file: &Path) {
    let detail = format!("{} {}", w::damaged_detail(&file.display().to_string()), w::START_AGAIN_DETAIL);
    loop {
        match ask_dialog(w::CANNOT_OPEN, &detail, &["Start Again…", w::SHOW_IN_FILES, "Quit"]) {
            Some(0) => {
                let aside = aside(dir);
                let confirm = format!(
                    "Aplos Mail moves its damaged folder to {} and keeps it there; nothing is deleted. Then it opens with no accounts: add yours again and their mail downloads again.\n\nDrafts and messages waiting to send that were only on {} stay in that folder; they won't be in Aplos Mail.",
                    aside.display(),
                    w::THIS_COMPUTER
                );
                if ask_dialog("Start again with empty mail?", &confirm, &[w::START_AGAIN, "Cancel"]) != Some(0) {
                    continue;
                }
                // (The reader keeps two small files open in it.)
                #[cfg(not(target_arch = "wasm32"))]
                s.html.quits();
                match std::fs::rename(dir, &aside) {
                    Ok(()) => {
                        log(&format!("started again: the damaged folder is now {}", aside.display()));
                        // The place last open was in the store set aside.
                        s.save_session(&super::Session::default());
                        reopen();
                    }
                    Err(e) => {
                        log(&format!("couldn't set the damaged folder aside: {e}"));
                        let why = format!("Aplos Mail couldn't move {} ({e}). Nothing was changed. Move it somewhere else yourself, then open Aplos Mail again.", dir.display());
                        ask_dialog(w::CANNOT_OPEN, &why, &["Quit"]);
                    }
                }
                return;
            }
            Some(1) => {
                reveal(file);
            }
            _ => return,
        }
    }
}

/// Where Start Again sets the damaged folder: beside it, dated ("profile damaged 2026-11-26
/// 0412"), with a number after it if that's taken.
fn aside(dir: &Path) -> PathBuf {
    // macOS asks /bin/date, as it always has; Windows and Linux write the same stamp with jiff.
    #[cfg(target_os = "macos")]
    let stamp = std::process::Command::new("/bin/date").arg("+%Y-%m-%d %H%M%S").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| "earlier".to_owned());
    #[cfg(not(target_os = "macos"))]
    let stamp = jiff::Zoned::now().strftime("%Y-%m-%d %H%M%S").to_string();
    let name = dir.file_name().map_or_else(|| "profile".into(), |n| n.to_string_lossy().into_owned());
    let base = dir.with_file_name(format!("{name} damaged {stamp}"));
    let mut at = base.clone();
    let mut n = 2;
    while at.exists() {
        at = PathBuf::from(format!("{} {n}", base.display()));
        n += 1;
    }
    at
}

/// Opens the app again once this copy has ended: the bundle through Launch Services, or (a
/// test run with its own folders, or no bundle) this executable with this environment. The
/// debug switches that brought the window up are left out.
fn reopen() {
    let Ok(exe) = std::env::current_exe() else { return };
    #[cfg(target_os = "windows")]
    inbox_platform::spawn_reopen(&exe, std::process::id());
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.arg("-c").arg("while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; shift; exec \"$@\"").arg("sh").arg(std::process::id().to_string());
        #[cfg(target_os = "macos")]
        {
            let bundle = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf);
            let test = std::env::var_os("RUNE_DIRS_ROOT").is_some() || std::env::var_os("INBOX_PROFILE").is_some();
            match bundle.filter(|_| !test) {
                Some(app) => cmd.arg("/usr/bin/open").arg(app),
                None => cmd.arg(exe),
            };
        }
        #[cfg(not(target_os = "macos"))]
        cmd.arg(exe);
        // The debug switches don't exist in a release build (nor their names in its binary).
        #[cfg(debug_assertions)]
        for v in ["INBOX_TEST_UNREPAIRABLE", "INBOX_TEST_CANNOT", "INBOX_TEST_ALERT_PNG", "INBOX_TEST_ALERT_ANSWERS"] {
            cmd.env_remove(v);
        }
        let _started = cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).spawn();
    }
}

/// The engine's repairs: "Checking your mail…" from Repairing until Repaired (go on) or Refused
/// (the window for what the engine says now). And a directory with no accounts while the
/// profile holds some (`profile_facts`) is logged: it should come with a repair.
fn repairs(s: &mut App, tx: &mut Tx) {
    let mut events = Vec::new();
    if let Some(sub) = s.repairs.as_mut() {
        loop {
            match sub.try_recv() {
                Ok(e) => events.push(e),
                Err(crate::mailer::SubscriptionError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    }
    for e in events {
        match e {
            RepairProgress::Repairing => {
                log("the engine is repairing the mail on this Mac: Checking your mail…");
                s.native.launch.checking.get_or_insert_with(Instant::now);
            }
            RepairProgress::Repaired(report) => {
                let took = s.native.launch.checking.take().map_or(0, |t| t.elapsed().as_millis());
                log(&format!("the mail on this Mac was repaired ({}, after {took} ms); going on", report.kind));
            }
            RepairProgress::Refused { kind } => {
                s.native.launch.checking = None;
                log(&format!("the engine couldn't repair the mail on this Mac ({kind})"));
                let dir = s.profile_path().to_path_buf();
                let why = cannot(&dir).unwrap_or(if kind == "io" { not_writable(&dir).map_or(Cannot::Damaged, Cannot::NotWritable) } else { Cannot::Damaged });
                s.native.launch.said = true;
                say(s, tx, &why);
                return;
            }
        }
    }
    let dir = s.mail.directory();
    if !s.native.launch.noted && dir.ready && dir.accounts.is_empty() && !dir.demo() && crate::mailer::profile_facts(s.profile_path()).accounts > 0 {
        s.native.launch.noted = true;
        log("the directory has no accounts but the profile holds some");
    }
}

/// Bytes as the Finder says them ("1.2 GB", "48 MB").
/// The space free on the profile's volume, as the disk-full words say it.
pub(crate) fn free_text(dir: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    return inbox_mac::free_bytes(dir).map(size);
    #[cfg(not(target_os = "macos"))]
    inbox_platform::free_bytes(dir).map(size)
}

fn size(b: u64) -> String {
    const GB: f64 = 1_000_000_000.0;
    const MB: f64 = 1_000_000.0;
    let b = b as f64;
    if b >= GB { format!("{:.1} GB", b / GB) } else { format!("{:.0} MB", (b / MB).max(1.0)) }
}
