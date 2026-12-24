//! Before anything else at launch: the options the program takes, and whether it may open the
//! person's real mail. An automated run (a test, a script, `cargo run`, an agent's worktree
//! build) once opened the real profile because nothing said it couldn't; now the program says
//! so itself, before any window, store or keychain call:
//! - `--version` and `--help` print and exit;
//! - an option this program doesn't take is an error, with a non-zero code;
//! - with no profile given (no INBOX_PROFILE, no RUNE_DIRS_ROOT, not a headless run, which gets a
//!   throwaway profile), only the released app (`inbox_mac::release_signed`: the bundle
//!   `me.kainoa.aplos`, signed by either transition Developer ID team without the lab feature) opens the real profile.
//!   The unsigned release (that bundle signed ad hoc, `inbox_mac::adhoc_release`) doesn't, and
//!   says it isn't signed yet (on stderr, and in a window with Quit when the system opened it).
//!   Anything else exits with one line saying to pass a profile. INBOX_REAL_PROFILE=1 is the one
//!   override, for a person at a terminal (docs/packaging.md); no script sets it.

/// The exit code when a run would have opened the real profile and may not (EX_NOPERM).
const NOT_ALLOWED: i32 = 77;
/// The exit code for an option this program doesn't take (EX_USAGE).
const USAGE: i32 = 64;

const HELP: &str = "usage: inbox [options]
  --version             the version, commit, profile schema, and whether this binary may open
                        the real profile, then exit
  --help                this, then exit
  --serve               run as the profile's background service, with no window (the app starts
                        it); with --profile-check, say what it would open and exit
  --html-batch ...      the reader's offline HTML check (see apps/desktop/src/html/batch.rs)
  Rune's tooling options run without a window (--snap, --script, --tree, --trace, --video, ...;
  --native with --script drives a real window); headless runs get a throwaway profile.

The profile: INBOX_PROFILE=FOLDER names one; RUNE_DIRS_ROOT=FOLDER isolates the whole run (settings
too). With neither, only a release build (on macOS, the Developer ID-signed Aplos Mail.app) opens your
real mail; an unsigned Aplos Mail.app (signed ad hoc) doesn't. INBOX_REAL_PROFILE=1 lets another build do
it, for a person at a terminal only.";

/// Why the unsigned release (the Crypt.app bundle signed ad hoc) won't open the real profile.
const UNSIGNED: &str = "this Aplos Mail.app isn't signed yet, so it can't open a mail profile";

fn unsigned(why: &str) -> bool {
    cfg!(target_os = "macos") && why == UNSIGNED
}

/// Opened by the system (the Finder, the Dock, `open`), not run from a terminal or a script.
#[cfg(target_os = "macos")]
fn opened_by_the_system() -> bool {
    use std::io::IsTerminal as _;
    std::os::unix::process::parent_id() == 1 && !std::io::stderr().is_terminal()
}

/// Whether this binary may open the real profile, and why.
pub fn real_profile_allowed() -> (bool, &'static str) {
    if std::env::var_os("INBOX_REAL_PROFILE").is_some_and(|v| v == "1") {
        return (true, "INBOX_REAL_PROFILE=1 is set");
    }
    #[cfg(target_os = "macos")]
    return if !crate::mailer::LAB && inbox_mac::release_signed() {
        (true, "this is the released, Developer ID-signed Aplos Mail.app")
    } else if !crate::mailer::LAB && inbox_mac::adhoc_release().is_some() {
        (false, UNSIGNED)
    } else {
        (false, "this isn't the released, Developer ID-signed Aplos Mail.app")
    };
    // Off a Mac there is no bundle to check: a release build (built without `lab`) opens the real
    // profile, and a development build still doesn't.
    #[cfg(not(target_os = "macos"))]
    return if crate::mailer::LAB {
        (false, "this is a development build")
    } else {
        (true, "this is a release build")
    };
}

use crate::mailer::SERVE;
const PROFILE_CHECK: &str = "--profile-check";

fn serving(args: &[String]) -> bool {
    args.iter().any(|a| a == SERVE)
}

/// `--serve`: runs the service and gives its exit code. After `check`.
pub fn served() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !serving(&args) {
        return None;
    }
    Some(if args.iter().any(|a| a == PROFILE_CHECK) { crate::serve::check() } else { crate::serve::run() })
}

/// Options macOS itself may pass a launched app: a process serial number (old launches), and
/// user-defaults arguments (`-NSSomething value`, `-AppleSomething value`).
fn system_option(args: &[String], i: usize) -> usize {
    let a = &args[i];
    if a.starts_with("-psn_") {
        return 1;
    }
    if (a.starts_with("-NS") || a.starts_with("-Apple")) && !a.starts_with("--") {
        return if args.get(i + 1).is_some_and(|v| !v.starts_with('-')) { 2 } else { 1 };
    }
    0
}

/// Runs first in `main`. Returns only when the app may go on.
pub fn check() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        let (may, why) = real_profile_allowed();
        println!("Aplos Mail {}", crate::native::version());
        println!("profile schema {} (oldest readable profile: whatever its own oldest reader says)", crate::mailer::SCHEMA);
        let refused = if unsigned(why) { "won't open it" } else { "won't open it without INBOX_PROFILE, RUNE_DIRS_ROOT or a headless option" };
        println!("real profile: {} ({why})", if may { "may open it" } else { refused });
        // Which Google client adding a Gmail account signs in with (never its ID or secret).
        println!("Google client: {}", if crate::mailer::google_built_in() { "built in" } else { "none (each person adds their own)" });
        println!("test mode: {}", if crate::mailer::LAB { "yes (a development build: test profiles, INBOX_PROFILE, RUNE_DIRS_ROOT, headless runs)" } else { "no (a release build: its own profile only)" });
        std::process::exit(0);
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        std::process::exit(0);
    }
    // A build without the test mode (the release, built without the `lab` feature) opens its own
    // profile and nothing else: no other folder (INBOX_PROFILE), no isolated run (RUNE_DIRS_ROOT),
    // no headless or offline check. A second folder would be a second real profile sharing the
    // keychain's service with the first, which nothing needs (Mac round 16).
    if !crate::mailer::LAB {
        let headless = args.iter().any(|a| a == "--html-batch") || rune::tooling::is_headless();
        let named = ["INBOX_PROFILE", rune::dirs::ROOT_ENV].into_iter().find(|v| std::env::var_os(v).is_some());
        if headless || named.is_some() {
            let what = named.map_or_else(|| "a headless run".to_owned(), |v| v.to_owned());
            eprintln!("inbox: this is a release build: it has no test mode and opens only its own profile, so {what} is refused. Nothing was opened.");
            std::process::exit(USAGE);
        }
    }
    // The reader's offline HTML check reads its own options (html/batch.rs) and no profile.
    if args.iter().any(|a| a == "--html-batch") {
        return;
    }
    // Rune's tooling options are parsed by Rune; what it doesn't know is ours, and we take none.
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        // The service's own options; the rules for the profile below are the app's.
        if serving(&args) && (args[i] == SERVE || args[i] == PROFILE_CHECK) {
            i += 1;
            continue;
        }
        // Windows and Linux pass the `mailto:` or `inbox://` link a launch was for as an argument,
        // which Rune's tooling would take for an option it doesn't know. macOS delivers links as
        // Apple Events, never here.
        #[cfg(not(target_os = "macos"))]
        {
            let a = &args[i];
            if a.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:"))
                || a.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("inbox://"))
            {
                i += 1;
                continue;
            }
        }
        match system_option(&args, i) {
            0 => {
                rest.push(args[i].clone());
                i += 1;
            }
            n => i += n,
        }
    }
    let _parsed = rune::tooling::Args::parse_from(rest);
    let unknown = rune::tooling::extra_args();
    if let Some(first) = unknown.first() {
        eprintln!("inbox: unknown option {first:?} (inbox --help lists them); nothing was started");
        std::process::exit(USAGE);
    }
    let headless = rune::tooling::is_headless();
    if serving(&args) && headless {
        eprintln!("inbox: --serve has no interface, so it takes no tooling option; nothing was started");
        std::process::exit(USAGE);
    }
    let given = std::env::var_os("INBOX_PROFILE").is_some() || std::env::var_os(rune::dirs::ROOT_ENV).is_some() || headless;
    if !given {
        let (may, why) = real_profile_allowed();
        if !may && unsigned(why) {
            eprintln!("inbox: {why}. Nothing was opened.");
            #[cfg(target_os = "macos")]
            if !serving(&args) && opened_by_the_system() {
                let _quit = inbox_mac::ask("This copy of Aplos Mail isn't signed yet, so it can't open your mail.", "", &["Quit"]);
            }
            std::process::exit(NOT_ALLOWED);
        }
        if !may {
            eprintln!("inbox: {why}, so it won't open your real mail: pass a profile (INBOX_PROFILE=FOLDER, or RUNE_DIRS_ROOT=FOLDER for a whole isolated run). Nothing was opened.");
            std::process::exit(NOT_ALLOWED);
        }
    }
}
