// A release Windows build (no `lab`) is a GUI program, so neither the app nor the background
// service started at login opens a console window. A development build stays a console program:
// its headless tooling prints.
#![cfg_attr(all(windows, not(feature = "lab")), windows_subsystem = "windows")]

fn main() {
    // A GUI program has no console of its own: a run from a terminal that prints and exits
    // (--version, --help, an option it refuses) writes to that terminal. A plain launch, a link
    // and `--serve` never attach, so closing the terminal can't end them.
    #[cfg(all(windows, not(feature = "lab")))]
    if std::env::args().skip(1).any(|a| a != "--serve" && !is_link(&a)) {
        inbox_platform::attach_parent_console();
    }
    // `--code-card`: a login code card alone. It opens no mailbox, so none of what follows is for it.
    if let Some(code) = inbox_desktop::code_card_alone() {
        std::process::exit(code);
    }
    // First: the options, and whether this binary may open the real profile (guard.rs). Before
    // any window, store or keychain call.
    inbox_desktop::guard::check();
    // Before anything allocates: run with malloc's large cache off (see `relaunch`).
    relaunch();
    // `--serve`: the background service, with no interface.
    if let Some(code) = inbox_desktop::guard::served() {
        std::process::exit(code);
    }
    // `--html-batch DIR`: a headless check of how the reader renders a profile's sender HTML.
    // (A development build's only: the guard refuses it in a build without the test mode.)
    #[cfg(feature = "lab")]
    if let Some(code) = inbox_desktop::html::batch() {
        std::process::exit(code);
    }
    inbox_desktop::run();
}

/// The `mailto:` or `inbox://` link a launch from Explorer passes (as guard.rs takes them).
#[cfg(all(windows, not(feature = "lab")))]
fn is_link(a: &str) -> bool {
    a.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")) || a.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("inbox://"))
}

/// macOS's allocator keeps freed large blocks resident for reuse: after reading through
/// formatted mail that is 90 to 100 MB of tile-sized blocks nobody will use again, and only
/// `MallocLargeCache=0` at launch gives them back (nothing can release them later). The
/// bundle's Info.plist sets it (`LSEnvironment`) for every launch through Launch Services. A
/// launch that didn't come that way (the binary run directly, a test, `cargo run`) is replaced
/// here, once, by the same program with the variable set: the same arguments, environment,
/// standard streams and process ID (`exec`). A value the person set themselves is left as
/// it is, and `INBOX_RELAUNCHED` stops a second relaunch should the first not take.
fn relaunch() {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::process::CommandExt as _;
        const CACHE: &str = "MallocLargeCache";
        const ONCE: &str = "INBOX_RELAUNCHED";
        if std::env::var_os(CACHE).is_some() || std::env::var_os(ONCE).is_some() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let mut args = std::env::args_os();
        let name = args.next().unwrap_or_else(|| exe.clone().into_os_string());
        let failed = std::process::Command::new(&exe).arg0(name).args(args).env(CACHE, "0").env(ONCE, "1").exec();
        // Only returns when exec failed: go on as launched.
        eprintln!("inbox: couldn't relaunch with {CACHE}=0: {failed}");
    }
}
