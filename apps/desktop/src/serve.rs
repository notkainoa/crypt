//! `inbox --serve`: this program as the background service of a profile, with no interface: no
//! AppKit application, no window, no Dock icon. It is the app's own binary, so its code
//! signature and its access to the keychain are the app's. guard.rs has already decided whether
//! it may open this profile, by the rules the app itself is held to.

use crate::backend::{Profile, options};

/// Runs the service until it is told to stop; the program's exit code. Started by anyone but its keeper,
/// this is the keeper, and the service a process of its own (`inbox_server::keeper`).
pub fn run() -> i32 {
    let profile = Profile::choose(crate::app::APP_ID, false);
    if let Err(e) = inbox_engine::private_folder(&profile.path) {
        inbox_server::say!("inbox: the profile's folder can't be made: {e}");
        return 73;
    }
    crate::native::log_panics();
    // (A test's rig that ends the process it started would leave the service running.)
    let alone = inbox_api::lab_var_os!("INBOX_TEST_NO_KEEPER").is_some();
    if std::env::var_os(inbox_server::keeper::KEPT_BY).is_none() && !alone {
        return keep(&profile);
    }
    // The engine's notes in service.log too, where Help › Send Feedback… reads them.
    inbox_engine::mirror_to_stderr();
    // While no copy of the app runs, the service tells of new mail itself (`native::away`).
    crate::native::away::start(profile.path.clone());
    // The service words the day headings: in this system's zone, clock and week, as the app does.
    let _clock = crate::clock::Ticker::start(true);
    let config = inbox_server::service::Config { options: options(&profile, false), version: crate::mailer::version(), quiet: if profile.fixture { None } else { quiet(&profile.path) } };
    // A test build's service can be given the port it asks for first (INBOX_TEST_SERVICE_PORT), so
    // several run side by side and none takes the person's own.
    match inbox_api::lab_var!("INBOX_TEST_SERVICE_PORT").ok().and_then(|p| p.parse().ok()).filter(|_| crate::mailer::LAB) {
        Some(port) => inbox_server::service::run_at(config, port),
        None => inbox_server::service::run(config),
    }
}

fn keep(profile: &Profile) -> i32 {
    use inbox_server::keeper;
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            inbox_server::say!("inbox: this program's file can't be found: {e}");
            return 1;
        }
    };
    let version = crate::mailer::version();
    let ended = |ends: &keeper::Ends| crate::native::service_ended(&version, &profile.path, ends);
    keeper::keep(&keeper::Keeping {
        profile: &profile.path,
        exe,
        args: vec![crate::mailer::SERVE.into()],
        version: version.clone(),
        wait: keeper::patiently,
        stood: keeper::STOOD,
        ended: &ended,
    })
}

/// The person's quiet hours, read fresh each time: Settings or an agent may have changed them. What the
/// service keeps goes first, as in its own watching. (A test's profile asks only the service: the app's
/// file is the person's own.)
#[cfg_attr(not(target_os = "macos"), allow(unused_variables, reason = "only the Mac app has quiet hours to ask for"))]
fn quiet(profile: &std::path::Path) -> Option<inbox_server::push::Quiet> {
    #[cfg(target_os = "macos")]
    {
        let profile = profile.to_path_buf();
        Some(std::sync::Arc::new(move || crate::native::quiet_hours(&profile)))
    }
    #[cfg(not(target_os = "macos"))]
    None
}
/// `inbox --serve --profile-check`: what it would open, opening nothing.
pub fn check() -> i32 {
    let profile = Profile::choose(crate::app::APP_ID, false);
    println!("{}: {:?}", profile.path.display(), inbox_engine::check_profile(&profile.path));
    0
}
