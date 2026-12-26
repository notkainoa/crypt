//! When the app fails: a panic writes a report to `~/Library/Logs/Inbox/` (what failed, where,
//! the thread, the version and commit, a backtrace) and, on the main thread, says so in one
//! calm line before the app closes. A panic in the window's event handling can't unwind out of
//! AppKit's callbacks, so Rust aborts right after; that second panic is added to the same report,
//! which keeps the first (the real) failure on top. The system's own crash report for the abort
//! is in `~/Library/Logs/DiagnosticReports/` (inbox-<date>.ips). A panic on one of the engine's
//! threads is written down too; the app goes on.

use std::collections::BTreeMap;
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
        let caught = caught(&name);
        let what = what(info.payload());
        // Caught one message at a time by the reader (mail::shield): written down, and the app
        // goes on, so no alert, and the report's first failure stays a real one.
        if caught {
            caught_report(&version, &name, &place, &what);
            return;
        }
        let (path, first) = write(&version, &name, &place, &what);
        // The alert waits for the person, and other apps get the login code card's keys back before that.
        // (Not where the keys themselves failed.)
        if name == "main" && !place.contains("shortcuts") {
            super::code_card::let_go_of_keys();
        }
        // The message being written, as last typed, for the next launch to put back: only where the app
        // goes, and whatever failed before. The app outlives a failure on any other thread, and a copy
        // written then came back over what was written later.
        let kept = name != "main" || super::session::write_unsaved();
        say(&previous, info, &name, &place, &what);
        // One alert, for the failure that started it, and only where AppKit can show one.
        static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if first && name == "main" && !SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
            // A full disk can stop both files; say what was kept, plainly.
            let report = path.as_deref().map_or_else(|| "A report couldn't be saved: the disk may be full.".to_owned(), |p| format!("A report was saved to {}.", p.display()));
            let draft = if kept { "" } else { " The message you were writing couldn't be saved." };
            let detail = format!(
                "Your mail is safe.{draft} {report} You can open a public GitHub issue in your browser: it fills in only the version, system, and crash place for you to review before submitting. Nothing is sent on its own."
            );
            #[cfg(target_os = "macos")]
            let chosen = inbox_mac::ask("Aplos Mail ran into a problem and has to close.", &detail, &["Close", "Open Public Issue…"]);
            #[cfg(not(target_os = "macos"))]
            let chosen = inbox_platform::ask("Aplos Mail ran into a problem and has to close.", &detail, &["Close", "Open Public Issue…"]);
            if chosen == Some(1) {
                report_on_github(&version);
            }
        }
    }));
}

/// Whether the app goes on after a panic on this thread: whoever reads there catches it. Asked once per panic.
fn caught(thread: &str) -> bool {
    inbox_core::caught::catching() || drawing(thread)
}

/// What a report says went wrong: the program's own fixed words. A message put together as it failed is
/// left out, as it can quote what it failed on, and that can be somebody's mail. The place says enough.
fn what(payload: &dyn std::any::Any) -> String {
    payload.downcast_ref::<&str>().map_or_else(|| "(its message isn't kept: it can quote a mail)".to_owned(), |s| (*s).to_owned())
}

/// The same in the program's log, in the form Rust gives it: the service's keeper finds there what ended a
/// service (`failed_thread`). While developing, Rust's own words with it: that mail is made up.
fn say(previous: &dyn Fn(&std::panic::PanicHookInfo<'_>), info: &std::panic::PanicHookInfo<'_>, thread: &str, place: &str, what: &str) {
    let column = info.location().map_or(0, std::panic::Location::column);
    if cfg!(debug_assertions) { previous(info) } else { eprintln!("{}", said(thread, &format!("{place}:{column}"), what)) }
}

fn said(thread: &str, place: &str, what: &str) -> String {
    format!("thread '{thread}' panicked at {place}:\n{what}")
}

/// The threads that draw formatted mail: they catch every failure themselves (inbox-html's worker),
/// one mail stays plain, and the app goes on.
fn drawing(thread: &str) -> bool {
    thread.starts_with("inbox-html-")
}

/// Prefilled public GitHub issue URL for a crash on `notkainoa/crypt` (version, system, and
/// sanitized crash places only).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn crash_issue_url(version: &str, folder: Option<&std::path::Path>) -> String {
    inbox_api::feedback::issue_url(&inbox_server::feedback::crash_facts(version.to_owned(), folder))
}

/// The alert's Open Public Issue…: a new public GitHub issue on `notkainoa/crypt` in the browser
/// with only the version, system, chip and sanitized crash places (no profile, theme, accounts,
/// addresses, names or mail logs), opened by the system's own opener.
fn report_on_github(version: &str) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let folder = folder();
        let url = crash_issue_url(version, folder.as_deref());
        #[cfg(target_os = "macos")]
        let _opened = std::process::Command::new("/usr/bin/open").arg(&url).status();
        #[cfg(not(target_os = "macos"))]
        inbox_platform::open_file(std::path::Path::new(&url));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = version;
}

/// The service's: the same report, and the panic in its log; no alert and no draft to keep. One that was
/// caught is a line of its own there, too.
pub fn install_quiet(version: String) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let name = std::thread::current().name().unwrap_or("unnamed").to_owned();
        let place = info.location().map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        let what = what(info.payload());
        if caught(&name) {
            caught_report(&version, &name, &place, &what);
            return;
        }
        let _written = write(&version, &name, &place, &what);
        say(&previous, info, &name, &place, &what);
    }));
}

/// The service's keeper's: a report of a service that a fault has ended. (A full stack, or an end by the
/// system, reaches no panic hook.) What ended it, never what it was reading.
#[cfg(not(target_arch = "wasm32"))]
pub fn service_ended(version: &str, profile: &std::path::Path, ends: &inbox_server::keeper::Ends) {
    const KEPT: usize = 10;
    let Some(dir) = folder().filter(|dir| std::fs::create_dir_all(dir).is_ok()) else { return };
    let log = String::from_utf8_lossy(&end_of(&profile.join("service.log")).unwrap_or_default()).into_owned();
    let stamp = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S").to_string();
    let _written = std::fs::write(dir.join(format!("inbox-{stamp}-{}-service.log", ends.count)), service_report(version, &log, ends));
    // One that ends at every start would fill the folder: the oldest go.
    let of_the_service = |path: &std::path::Path| path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("inbox-") && n.ends_with("-service.log"));
    let mut reports: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| of_the_service(p)).collect();
    reports.sort();
    for old in &reports[..reports.len().saturating_sub(KEPT)] {
        let _removed = std::fs::remove_file(old);
    }
}

/// The last 64 KB of a file.
#[cfg(not(target_arch = "wasm32"))]
fn end_of(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let from = file.metadata()?.len().saturating_sub(64 * 1024);
    file.seek(SeekFrom::Start(from))?;
    let mut end = Vec::new();
    file.take(64 * 1024).read_to_end(&mut end).map(|_| end)
}

#[cfg(not(target_arch = "wasm32"))]
fn service_report(version: &str, log: &str, ends: &inbox_server::keeper::Ends) -> String {
    let place = failed_thread(log, ends.code).unwrap_or_else(|| "the log doesn't say on which thread".to_owned());
    format!(
        "Aplos Mail {version}, {}\n\nThe mail service was ended by a fault ({}) after {} s, {} in a row: {place}\n",
        std::env::consts::OS,
        inbox_server::keeper::words(ends.code),
        ends.ran_s,
        ends.count,
    )
}

/// The thread that failed last by the service's log, and the place in the program: nothing else of the line,
/// as what it says may be somebody's mail. Only a thread whose panic ends the service with this code: a job
/// that broke has its line too, and the service went on.
#[cfg(not(target_arch = "wasm32"))]
fn failed_thread(log: &str, code: Option<i32>) -> Option<String> {
    let ends_it = |name: &str| match code {
        Some(inbox_server::service::FAULT) => matches!(name, "inbox-owner" | "inbox-queries-ui" | "inbox-queries-bg" | "inbox-hub"),
        Some(101) => name == "main",
        _ => false,
    };
    let ended = |line: &&str| line.starts_with("inbox: a fault ended the service");
    // The keeper has written this end down already; what's before this service's own start is an older story.
    let older = |line: &&str| ended(line) || line.starts_with("inbox: serving on ");
    let mut lines = log.lines().rev().skip_while(|line| !ended(line)).skip(1).take_while(|line| !older(line));
    lines.find_map(|line| {
        let (name, rest) = line.strip_prefix("thread '")?.split_once('\'')?;
        // (A mail could hold a line like this one: only our own threads and places are taken.)
        let plain = |s: &str, more: &str| s.len() <= 120 && s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
        let ours = name == "main" || ["inbox-", "tokio-"].iter().any(|own| name.starts_with(own));
        let name = if ours && plain(name, "-_") { name } else { "unnamed" };
        if rest.contains("has overflowed its stack") {
            return Some(format!("thread {name}, its stack was full"));
        }
        if !ends_it(name) {
            return None;
        }
        let place = rest.split_once("panicked at ")?.1.trim_end_matches(':');
        let program = place.rsplit(':').nth(2).is_some_and(|file| file.ends_with(".rs"));
        Some(if program && plain(place, "-_./\\:") { format!("thread {name}, at {place}") } else { format!("thread {name}") })
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod service_tests {
    use super::*;

    #[test]
    fn a_report_of_the_service_holds_nothing_of_the_mail() {
        let ends = inbox_server::keeper::Ends { count: 2, first_ms: 1, last_ms: 2, code: Some(70), ran_s: 5, version: String::new() };
        let end = "inbox: a fault ended the service (code 70), 1 in a row: started again in 1 s\n";
        let older = format!("thread 'inbox-older' (7) panicked at old.rs:1:1:\nold words\n{end}");
        let log = format!("{older}inbox: serving on 127.0.0.1:1\ninbox: Dear Mira\nthread 'inbox-owner' (12) panicked at crates\\inbox-engine\\src\\ai\\glance.rs:10:5:\nbyte index 3 is not in 'Dear Mira, 482913'\nmira@example.com\n{end}");
        let report = service_report("0.1.0", &log, &ends);
        assert!(report.contains("thread inbox-owner, at crates\\inbox-engine\\src\\ai\\glance.rs:10:5") && report.contains("code 70") && report.contains("2 in a row"), "{report}");
        for word in ["Mira", "482913", "example.com", "old"] {
            assert!(!report.contains(word), "{word}: {report}");
        }
        let full = |line: &str| failed_thread(&format!("{older}{line}\n{end}"), Some(70));
        assert_eq!(full("thread 'inbox-owner' (3) has overflowed its stack").as_deref(), Some("thread inbox-owner, its stack was full"));
        // A place that isn't one of a program's; and a thread that isn't one of ours.
        assert_eq!(full("thread 'inbox-owner' (3) panicked at the bakery on Main St.:").as_deref(), Some("thread inbox-owner"));
        assert_eq!(full("thread 'to Mira Castell' (3) panicked at the bakery on Main St.:"), None);
        assert_eq!(full("thread 'mira-castell' (3) has overflowed its stack").as_deref(), Some("thread unnamed, its stack was full"));
        assert_eq!(full("inbox: nothing of the kind"), None, "nor one of an earlier end");
        // As a finished build writes it down itself.
        assert_eq!(full(&said("inbox-owner", "a.rs:1:2", "its words aren't kept")).as_deref(), Some("thread inbox-owner, at a.rs:1:2"));
        assert_eq!(full("thread 'inbox-owner' (3) panicked at a.rs:1:2:\ninbox: stopping (asked to)\ninbox: serving on 127.0.0.1:1"), None, "nor of an earlier service");
        // A job that broke while the service went on isn't what ended it later, whatever did.
        let job = format!("thread 'inbox-io' (9) panicked at crates/inbox-engine/src/worker/sure.rs:10:5:\nwords\n{end}");
        for code in [None, Some(70), Some(101), Some(-1_073_741_819)] {
            assert_eq!(failed_thread(&job, code), None, "{code:?}");
        }
    }
}

/// How often the same place's caught panics are written down in a run.
const TIMES: u32 = 3;

/// Which time it is that something is caught at `place`; None once it was written often enough.
fn again(place: &str) -> Option<u32> {
    static PLACES: Mutex<BTreeMap<String, u32>> = Mutex::new(BTreeMap::new());
    let mut places = PLACES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let n = places.entry(place.to_owned()).or_default();
    *n = n.saturating_add(1);
    (*n <= TIMES).then_some(*n)
}

/// A caught panic, in the program's log and in a report of its own (`inbox-<time>-<pid>-caught.log`),
/// appended to.
fn caught_report(version: &str, thread: &str, place: &str, what: &str) {
    let Some(time) = again(place) else { return };
    let last = if time == TIMES { " (not written again in this run)" } else { "" };
    eprintln!("inbox: caught on thread {thread} at {place}: {what}{last}");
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
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        if time > 1 {
            let _written = writeln!(f, "Again: caught on thread {thread} at {place}: {what}{last}");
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

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn crash_issue_url_points_to_notkainoa_crypt_and_strips_private_data() {
        let dir = std::env::temp_dir().join(format!("aplos-crash-issue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("inbox-2026-12-25-150000-7.log"),
            "Aplos Mail 0.1.0, macOS 26.1\n\n\
             Panicked on thread main at /Users/jordan.ellis/src/aplos/apps/desktop/src/parts/thread.rs:312:\n\
             failed rendering email from Nadia Park <nadia@oakbank.example> subject=\"Mortgage Closing\"\n",
        )
        .unwrap();

        let url = crash_issue_url("0.1.0 (343) · eb9ef36", Some(&dir));
        assert!(url.starts_with("https://github.com/notkainoa/crypt/issues/new?"), "{url}");
        assert!(!url.contains("anomalyco"));
        assert!(!url.contains("nightmail"));
        // Decoded check via raw percent-encoded absence & key markers
        assert!(url.contains("apps%2Fdesktop%2Fsrc%2Fparts%2Fthread.rs%3A312"), "{url}");
        for forbidden in ["jordan.ellis", "Nadia", "nadia", "oakbank", "Mortgage"] {
            assert!(!url.contains(forbidden), "leaked {forbidden:?} in {url}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_report_never_quotes_the_mail_it_failed_on() {
        let read: Result<(), String> = Err("no date in: Your account at Harbor".to_owned());
        let quotes = std::panic::catch_unwind(|| read.unwrap()).expect_err("panicked");
        assert!(quotes.downcast_ref::<String>().is_some_and(|m| m.contains("Harbor")), "Rust quotes it, or this tests nothing");
        assert!(!what(&*quotes).contains("Harbor"), "{}", what(&*quotes));
        let fixed = std::panic::catch_unwind(|| panic!("the list is empty")).expect_err("panicked");
        assert_eq!(what(&*fixed), "the list is empty");
        assert!(!caught("main"));
        assert_eq!(inbox_core::caught::caught(|| caught("main")), Some(true), "no alert says the app has to close");
    }

    /// A row's facts are read inside the reader's own net. A second panic before the first is caught ends the
    /// app: that one has a report, and the message being written is kept.
    #[test]
    fn a_second_failure_inside_two_nets_is_a_real_one() {
        let mut asked = Vec::new();
        crate::mail::shield::quietly("test", || {
            inbox_core::caught::caught(|| asked.extend([caught("main"), caught("main")]));
            // The first was caught in there. One in the reader now is caught as ever, with no alert.
            asked.push(caught("main"));
        });
        assert_eq!(asked, [true, false, true]);
    }

    #[test]
    fn a_place_that_breaks_again_and_again_is_written_a_few_times() {
        assert_eq!([1, 2, 3, 4, 5].map(|_| again("test:1")), [Some(1), Some(2), Some(3), None, None]);
        assert_eq!(again("test:2"), Some(1), "another place still is");
    }
}
