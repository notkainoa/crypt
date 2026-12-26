//! When the app fails: a panic writes a report to `~/Library/Logs/Inbox/` (what failed, where,
//! the thread, the version and commit, a backtrace) and, on the main thread, says so in one
//! calm line before the app closes. A panic in the window's event handling can't unwind out of
//! AppKit's callbacks, so Rust aborts right after; that second panic is added to the same report,
//! which keeps the first (the real) failure on top. The system's own crash report for the abort
//! is in `~/Library/Logs/DiagnosticReports/` (inbox-<date>.ips). A panic on one of the engine's
//! threads is written down too; the app goes on.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;

/// This run's report, once something failed.
static REPORT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The folder reports go in.
pub fn folder() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    return std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Logs/Inbox"));
    #[cfg(not(target_os = "macos"))]
    rune::dirs::AppDirs::new(crate::app::APP_ID).map(|d| d.logs().to_path_buf())
}

pub fn install(version: String) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed").to_owned();
        let place = info.location().map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        let from_decode = inbox_engine::catching_decode();
        let caught = from_decode || crate::mail::shield::catching() || inbox_html_rune::catching() || drawing(&name);
        let what = if from_decode {
            "(caught while reading a message)".to_owned()
        } else {
            info.payload().downcast_ref::<&str>().map(|s| (*s).to_owned()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "(no message)".to_owned())
        };
        // Caught one message at a time by the reader (mail::shield) or decoder: written down,
        // and the app goes on, so no alert, and the report's first failure stays a real one.
        if caught {
            if !from_decode {
                eprintln!("inbox: caught on thread {name} at {place}: {what}");
            }
            caught_report(&version, &name, &place, &what);
            return;
        }
        let (path, first) = write(&version, &name, &place, &what);
        // The message being written, as last typed, for the next launch to put back: only where the app
        // goes, and whatever failed before. The app outlives a failure on any other thread, and a copy
        // written then came back over what was written later.
        let kept = name != "main" || super::session::write_unsaved();
        previous(info);
        // One alert, for the failure that started it, and only where AppKit can show one.
        static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if first && name == "main" && !SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
            // A full disk can stop both files; say what was kept, plainly.
            let report = path.as_deref().map_or_else(|| "A report couldn't be saved: the disk may be full.".to_owned(), |p| format!("A report was saved to {}.", p.display()));
            let draft = if kept { "" } else { " The message you were writing couldn't be saved." };
            let detail = format!("Your mail is safe.{draft} {report} You can report it on GitHub: the issue opens in your browser for you to check and submit.");
            #[cfg(target_os = "macos")]
            let chosen = inbox_mac::ask("Aplos Mail ran into a problem and has to close.", &detail, &["Close", "Report an Issue…"]);
            #[cfg(not(target_os = "macos"))]
            let chosen = inbox_platform::ask("Aplos Mail ran into a problem and has to close.", &detail, &["Close", "Report an Issue…"]);
            if chosen == Some(1) {
                report_on_github(&version);
            }
        }
    }));
}

/// The threads that draw formatted mail: they catch every failure themselves (inbox-html's worker),
/// one mail stays plain, and the app goes on.
fn drawing(thread: &str) -> bool {
    thread.starts_with("inbox-html-")
}

/// The alert's Report an Issue…: a new GitHub issue in the browser with what can be known as the
/// app closes (the version, system, chip and the crash reports, this one among them; no profile,
/// theme or accounts), by the system's own opener (no window is left to open it with).
fn report_on_github(version: &str) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let folder = folder();
        let url = inbox_api::feedback::issue_url(&inbox_server::feedback::crash_facts(version.to_owned(), folder.as_deref()));
        #[cfg(target_os = "macos")]
        let _opened = std::process::Command::new("/usr/bin/open").arg(&url).status();
        #[cfg(not(target_os = "macos"))]
        inbox_platform::open_file(std::path::Path::new(&url));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = version;
}

/// The service's: the same report, and the panic in its log; no alert and no draft to keep.
pub fn install_quiet(version: String) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let name = std::thread::current().name().unwrap_or("unnamed").to_owned();
        let place = info.location().map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        if inbox_engine::catching_decode() {
            caught_report(&version, &name, &place, "(caught while reading a message)");
            return;
        }
        let what = info.payload().downcast_ref::<&str>().map(|s| (*s).to_owned()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "(no message)".to_owned());
        let _written = write(&version, &name, &place, &what);
        previous(info);
    }));
}

/// A caught panic, in a report of its own (`inbox-<time>-<pid>-caught.log`), appended to.
fn caught_report(version: &str, thread: &str, place: &str, what: &str) {
    static CAUGHT: Mutex<Option<PathBuf>> = Mutex::new(None);
    let Ok(mut report) = CAUGHT.lock() else { return };
    if report.is_none() {
        let Some(dir) = folder() else { return };
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let stamp = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S").to_string();
        *report = Some(dir.join(format!("inbox-{stamp}-{}-caught.log", std::process::id())));
    }
    let Some(path) = report.clone() else { return };
    // A backtrace once per place: the same failure again is a line, not another capture.
    static PLACES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let first_here = PLACES.lock().is_ok_and(|mut p| if p.iter().any(|x| x == place) { false } else { p.push(place.to_owned()); true });
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        if !first_here {
            let _written = writeln!(f, "Again: caught on thread {thread} at {place}: {what}");
            return;
        }
        let backtrace = std::backtrace::Backtrace::force_capture();
        let _written = writeln!(f, "Aplos Mail {version}: caught on thread {thread} at {place}, the app went on:\n{what}\n\n{backtrace}\n");
    }
}

/// Writes the panic to this run's report, starting it if it's the first. Returns the report and
/// whether this was the first panic.
fn write(version: &str, thread: &str, place: &str, what: &str) -> (Option<PathBuf>, bool) {
    let Ok(mut report) = REPORT.lock() else { return (None, false) };
    let first = report.is_none();
    if first {
        let Some(dir) = folder() else { return (None, true) };
        if std::fs::create_dir_all(&dir).is_err() {
            return (None, true);
        }
        let stamp = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S").to_string();
        *report = Some(dir.join(format!("inbox-{stamp}-{}.log", std::process::id())));
    }
    let Some(path) = report.clone() else { return (None, first) };
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return (None, first) };
    let backtrace = std::backtrace::Backtrace::force_capture();
    if first {
        #[cfg(target_os = "macos")]
        let os = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
        #[cfg(not(target_os = "macos"))]
        let os = inbox_platform::os_version();
        // A full disk: a report that couldn't be written whole isn't offered as one.
        #[cfg(target_os = "macos")]
        let written = writeln!(f, "Aplos Mail {version}, macOS {os}\n\nPanicked on thread {thread} at {place}:\n{what}\n\n{backtrace}").and_then(|()| f.sync_all());
        #[cfg(not(target_os = "macos"))]
        let written = writeln!(f, "Aplos Mail {version}, {os}\n\nPanicked on thread {thread} at {place}:\n{what}\n\n{backtrace}").and_then(|()| f.sync_all());
        if written.is_err() {
            let _removed = std::fs::remove_file(&path);
            *report = None;
            return (None, first);
        }
    } else {
        let _written = writeln!(f, "\nThen, on thread {thread} at {place}:\n{what}\n\n{backtrace}");
    }
    (Some(path), first)
}
