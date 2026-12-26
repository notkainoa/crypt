//! Windows and Linux platform integration for Inbox.
//!
//! macOS continues to use `inbox-mac` and existing Unix paths untouched; every function in this
//! crate is either a portable helper or a clean no-op/fallback on macOS so macOS binaries and
//! behaviour remain identical.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(target_os = "windows")]
mod win_desktop;
#[cfg(windows)]
pub use win_desktop::extend_caption;
#[cfg(target_os = "windows")]
mod win_fs;
#[cfg(windows)]
pub use win_fs::roaming_app_data;
#[cfg(target_os = "windows")]
mod win_proc;
#[cfg(target_os = "windows")]
mod win_sys;
#[cfg(windows)]
mod win_dns;
#[cfg(windows)]
pub use win_dns::{MailDnsRecord, mail_dns};

#[cfg(target_os = "linux")]
mod linux_desktop;
#[cfg(target_os = "linux")]
mod linux_notify;
#[cfg(target_os = "linux")]
mod linux_sys;

/// Version of a Crypt executable, using the release stamp or the development checkout. The executable passes its own
/// stamp (scripts/build-stamp.rs): kept here, it would compile every crate above this one again at each commit.
pub fn build_version(package_version: &str, build: &str, commit: &str) -> String {
    let version = option_env!("CRYPT_RELEASE_VERSION").unwrap_or(package_version);
    let (sha, suffix) = commit.split_once('-').unwrap_or((commit, ""));
    let short: String = sha.chars().take(7).collect();
    let suffix = if suffix.is_empty() { String::new() } else { format!("-{suffix}") };
    format!("{version} ({build}) · {short}{suffix}")
}

/// Network reachability and cost state reported to `inbox-engine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkState {
    Unknown,
    Offline,
    Unmetered,
    Metered,
    Constrained,
}

/// Login-item / autostart state for Windows and Linux.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginState {
    Off,
    On,
    Unavailable,
}

/// Desktop notification permission/availability state on Linux/Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyPermission {
    Unknown,
    Allowed,
    Refused,
    Unavailable,
}

/// A desktop notification click event (used by Linux D-Bus notifications).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotifyClick {
    pub id: String,
    pub action: Option<String>,
    pub info: Vec<(String, String)>,
}

/// A desktop notification payload (used by Linux D-Bus notifications).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotifyMessage {
    pub id: String,
    pub title: String,
    pub body: String,
    pub info: Vec<(String, String)>,
    pub actions: Vec<(String, String)>,
}

/// Guard keeping a background network monitor alive until dropped.
pub struct NetworkGuard {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    _stop: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for NetworkGuard {
    fn drop(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if let Some(stop) = self._stop.take() {
            stop();
        }
    }
}

/// Guard keeping a background sleep/resume monitor alive until dropped.
pub struct SleepGuard {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    _stop: Option<Box<dyn FnOnce() + Send>>,
}

impl Drop for SleepGuard {
    fn drop(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if let Some(stop) = self._stop.take() {
            stop();
        }
    }
}

/// Handle used by the engine to tell the OS sleep monitor that pre-sleep cleanup is done
/// (e.g. dropping Linux's logind delay inhibitor lock).
pub struct SleepHandle {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    allow: Option<Box<dyn Fn() + Send + Sync>>,
}

impl SleepHandle {
    /// Signals that the engine has finished releasing leadership and the system may sleep.
    pub fn allow_sleep(&self) {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        if let Some(allow) = self.allow.as_ref() {
            allow();
        }
    }
}

// ---------------------------------------------------------------------------
// Filesystem security, ACLs, atomic replace, long paths, free space
// ---------------------------------------------------------------------------

/// Normalises a path for Windows extended-length support (`\\?\`) when >= 240 chars.
/// Returns the path unchanged on non-Windows platforms.
pub fn long_path(path: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    return win_fs::long_path(path);
    #[cfg(not(target_os = "windows"))]
    path.to_path_buf()
}

/// Restricts an existing file so only the current user can read or write it
/// (Unix mode 0600; Windows protected DACL granting FILE_ALL_ACCESS only to current user SID).
pub fn restrict_owner_file(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    return win_fs::restrict_owner_file(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = path;
        Ok(())
    }
}

/// Checks whether an existing regular file is restricted to the current user only
/// (Unix mode & 0o077 == 0; Windows DACL has no ACE granting access to other users/groups).
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    #[cfg(target_os = "windows")]
    return win_fs::is_owner_only(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = std::fs::metadata(path)?;
        Ok(meta.is_file() && meta.permissions().mode() & 0o077 == 0)
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = path;
        Ok(true)
    }
}

/// Ensures `dir` exists and is restricted to the current user only
/// (Unix mode 0700; Windows protected DACL granting FILE_ALL_ACCESS with inheritance only to current user SID).
pub fn restrict_owner_dir(dir: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    return win_fs::restrict_owner_dir(dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        if let Ok(found) = std::fs::metadata(dir)
            && found.is_dir()
        {
            let mode = found.permissions().mode();
            if mode & 0o077 != 0 {
                let _ignored = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode & 0o7700));
            }
            return Ok(());
        }
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    std::fs::create_dir_all(dir)
}

/// Atomically replaces `dest` with `tmp`.
/// On Windows uses `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` with a
/// short retry loop for transient sharing violations when another reader has `dest` open.
pub fn atomic_replace(tmp: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    return win_fs::atomic_replace(tmp, dest);
    #[cfg(not(target_os = "windows"))]
    std::fs::rename(tmp, dest)
}

/// Available free bytes on the volume holding `path`.
/// Returns `None` on macOS (macOS uses `inbox_mac::free_bytes`).
pub fn free_bytes(path: &Path) -> Option<u64> {
    #[cfg(target_os = "windows")]
    return win_fs::free_bytes(path);
    #[cfg(target_os = "linux")]
    return linux_sys::free_bytes(path);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = path;
        None
    }
}

/// Marks a local copy of an email attachment or exported message as downloaded from the Internet
/// (`com.apple.quarantine` on macOS, NTFS `Zone.Identifier` ZoneId=3 ADS on Windows).
pub fn mark_downloaded(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _marked = std::process::Command::new("/usr/bin/xattr")
            .arg("-w")
            .arg("com.apple.quarantine")
            .arg(format!("0081;{stamp:x};Aplos Mail;"))
            .arg(path)
            .status();
    }
    #[cfg(target_os = "windows")]
    win_fs::mark_downloaded(path);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = path;
}

// ---------------------------------------------------------------------------
// Process lifecycle (background service management on Windows & Linux)
// ---------------------------------------------------------------------------

/// Whether a process with `pid` is alive and belongs to this user/session. Another user's is
/// "no" (the system refuses to say more of it), and so is 0, which would mean this whole group.
pub fn process_alive(pid: u32) -> bool {
    #[cfg(target_os = "windows")]
    return win_proc::process_alive(pid);
    #[cfg(unix)]
    return i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw).is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok());
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = pid;
        false
    }
}

/// Executable path of process `pid`, as reported by the OS.
pub fn process_exe(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    return win_proc::process_exe(pid);
    #[cfg(target_os = "linux")]
    return std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

/// Forcefully terminates a hung service process on Windows. Returns true if termination succeeded
/// or the process already exited.
pub fn terminate_process(pid: u32) -> bool {
    #[cfg(target_os = "windows")]
    return win_proc::terminate_process(pid);
    #[cfg(not(target_os = "windows"))]
    {
        let _ = pid;
        false
    }
}

/// Configures a `Command` to spawn the background service detached from the GUI process with no
/// console window and a safe working directory.
pub fn configure_detached(cmd: &mut std::process::Command) {
    #[cfg(target_os = "windows")]
    win_proc::configure_detached(cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.current_dir("/").process_group(0);
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    let _ = cmd;
}

/// For a GUI program run from a terminal to print and exit (`inbox --version`): attaches to the
/// console of the process that started it, so what it prints reaches that terminal. Output that
/// already goes to a pipe or a file is left as it is. A no-op off Windows, and with no such console.
pub fn attach_parent_console() {
    #[cfg(target_os = "windows")]
    win_proc::attach_parent_console();
}

/// Spawns a detached helper that waits for `wait_pid` to exit, then launches `exe`.
pub fn spawn_reopen(exe: &Path, wait_pid: u32) {
    #[cfg(target_os = "windows")]
    win_proc::spawn_reopen(exe, wait_pid);
    #[cfg(not(target_os = "windows"))]
    let _ = (exe, wait_pid);
}

/// Current process resident set size (working set on Windows) in KiB.
/// Returns `None` on macOS (macOS keeps its existing path).
pub fn process_rss_kib() -> Option<u64> {
    #[cfg(target_os = "windows")]
    return win_proc::process_rss_kib();
    #[cfg(target_os = "linux")]
    return linux_sys::process_rss_kib();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    None
}

/// Windows hardware machine id (MachineGuid), computer name, and whether a battery is present.
/// Returns `None` off Windows.
pub fn machine_id_and_name() -> Option<(Option<String>, String, bool)> {
    #[cfg(target_os = "windows")]
    return Some(win_proc::machine_id_and_name());
    #[cfg(not(target_os = "windows"))]
    None
}

/// Starts monitoring system sleep/resume events for the engine (`true` = about to sleep,
/// `false` = resumed). Returns a guard and a handle whose `allow_sleep()` releases any
/// pre-sleep delay lock once the engine finishes releasing leadership.
pub fn start_sleep_monitor(tx: impl Fn(bool) + Send + Sync + 'static) -> Option<(SleepGuard, SleepHandle)> {
    #[cfg(target_os = "windows")]
    return win_sys::start_sleep_monitor(tx);
    #[cfg(target_os = "linux")]
    return linux_sys::start_sleep_monitor(tx);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = tx;
        None
    }
}

/// Short human-readable OS version string for crash reports (e.g. "Windows 10.0.19045", "Ubuntu 24.04").
pub fn os_version() -> String {
    #[cfg(target_os = "windows")]
    return win_proc::os_version();
    #[cfg(target_os = "linux")]
    return linux_sys::os_version();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    String::new()
}

// ---------------------------------------------------------------------------
// Power, sleep/wake, network path & locale
// ---------------------------------------------------------------------------

/// Whether the system's power state allows background idle scrubbing (AC power, or battery >= 50%
/// and not in battery-saver / power-saver mode).
pub fn scrub_power_ok() -> bool {
    #[cfg(target_os = "windows")]
    return win_sys::scrub_power_ok();
    #[cfg(target_os = "linux")]
    return linux_sys::scrub_power_ok();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    true
}

/// Registers a callback invoked when the machine wakes from sleep.
pub fn on_wake(f: impl Fn() + Send + Sync + 'static) {
    #[cfg(target_os = "windows")]
    win_sys::on_wake(f);
    #[cfg(target_os = "linux")]
    linux_sys::on_wake(f);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let _ = f;
}

/// Starts monitoring network reachability and metered state, calling `tx` on initial reading and
/// on subsequent changes.
pub fn start_network_monitor(tx: impl Fn(NetworkState) + Send + Sync + 'static) -> Option<NetworkGuard> {
    #[cfg(target_os = "windows")]
    return win_sys::start_network_monitor(tx);
    #[cfg(target_os = "linux")]
    return linux_sys::start_network_monitor(tx);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = tx;
        None
    }
}

/// Whether the user's system locale uses a 12-hour clock.
pub fn hour12() -> Option<bool> {
    #[cfg(target_os = "windows")]
    return win_sys::hour12();
    #[cfg(target_os = "linux")]
    return linux_sys::hour12();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    None
}

/// The user's two-letter ISO 3166 region code (e.g. "US", "GB", "DE"), or extracted from `region`.
pub fn region(region: Option<&str>) -> Option<String> {
    if let Some(r) = region {
        return r
            .split('.')
            .next()
            .unwrap_or(r)
            .split('@')
            .next()
            .unwrap_or(r)
            .rsplit(['_', '-'])
            .next()
            .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
            .map(str::to_ascii_uppercase);
    }
    #[cfg(target_os = "windows")]
    return win_sys::region();
    #[cfg(target_os = "linux")]
    return linux_sys::region();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    None
}

/// First day of the week (1 = Sunday .. 7 = Saturday) for the system or the given region.
pub fn first_weekday(region: Option<&str>) -> Option<u32> {
    #[cfg(target_os = "windows")]
    return win_sys::first_weekday(region);
    #[cfg(target_os = "linux")]
    return linux_sys::first_weekday(region);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = region;
        None
    }
}

/// Date format pattern (CLDR-style tokens used by `inbox_core::time::Formats`) for `skeleton` and `region`.
pub fn date_pattern(skeleton: &str, region: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    return win_sys::date_pattern(skeleton, region);
    #[cfg(target_os = "linux")]
    return linux_sys::date_pattern(skeleton, region);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (skeleton, region);
        None
    }
}

// ---------------------------------------------------------------------------
// Desktop integration: login items, file reveal/open, settings links, alerts, badge, notifications
// ---------------------------------------------------------------------------

pub fn login_item() -> LoginState {
    #[cfg(target_os = "windows")]
    return win_desktop::login_item();
    #[cfg(target_os = "linux")]
    return linux_desktop::login_item();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    LoginState::Unavailable
}

pub fn set_login_item(on: bool) -> Result<LoginState, String> {
    #[cfg(target_os = "windows")]
    return win_desktop::set_login_item(on);
    #[cfg(target_os = "linux")]
    return linux_desktop::set_login_item(on);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = on;
        Err("not available on this system".to_owned())
    }
}

pub fn open_login_items() {
    #[cfg(target_os = "windows")]
    win_desktop::open_login_items();
    #[cfg(target_os = "linux")]
    linux_desktop::open_login_items();
}

pub fn open_notification_settings() {
    #[cfg(target_os = "windows")]
    win_desktop::open_notification_settings();
    #[cfg(target_os = "linux")]
    linux_desktop::open_notification_settings();
}

pub fn open_storage_settings(dir: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = dir;
        win_desktop::open_storage_settings();
    }
    #[cfg(target_os = "linux")]
    linux_desktop::open_storage_settings(dir);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let _ = dir;
}

pub fn open_file(path: &Path) {
    #[cfg(target_os = "windows")]
    win_desktop::open_file(path);
    #[cfg(target_os = "linux")]
    linux_desktop::open_file(path);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let _ = path;
}

pub fn reveal_file(path: &Path) {
    #[cfg(target_os = "windows")]
    win_desktop::reveal_file(path);
    #[cfg(target_os = "linux")]
    linux_desktop::reveal_file(path);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let _ = path;
}

pub fn alert(message: &str, detail: &str) {
    #[cfg(target_os = "windows")]
    win_desktop::alert(message, detail);
    #[cfg(target_os = "linux")]
    linux_desktop::alert(message, detail);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let _ = (message, detail);
}

pub fn ask(message: &str, detail: &str, buttons: &[&str]) -> Option<usize> {
    #[cfg(target_os = "windows")]
    return win_desktop::ask(message, detail, buttons);
    #[cfg(target_os = "linux")]
    return linux_desktop::ask(message, detail, buttons);
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (message, detail, buttons);
        None
    }
}

pub fn visible_screen() -> Option<(f64, f64)> {
    #[cfg(target_os = "windows")]
    return win_desktop::visible_screen();
    #[cfg(not(target_os = "windows"))]
    None
}

/// Checks (read-only) whether the installer registered the `scheme` URL handler in HKCU.
pub fn has_url_scheme_registered(scheme: &str) -> bool {
    #[cfg(target_os = "windows")]
    return win_desktop::has_url_scheme_registered(scheme);
    #[cfg(not(target_os = "windows"))]
    {
        let _ = scheme;
        false
    }
}

/// Updates the Linux Unity LauncherEntry badge count over session D-Bus (no-op elsewhere).
pub fn set_linux_badge(count: Option<u32>) {
    #[cfg(target_os = "linux")]
    linux_desktop::set_badge(count);
    #[cfg(not(target_os = "linux"))]
    let _ = count;
}

/// Whether Linux D-Bus desktop notifications (`org.freedesktop.Notifications`) are available.
pub fn linux_notify_permission() -> NotifyPermission {
    #[cfg(target_os = "linux")]
    return linux_notify::permission();
    #[cfg(not(target_os = "linux"))]
    NotifyPermission::Unavailable
}

/// Refreshes Linux D-Bus notification availability asynchronously.
pub fn linux_notify_refresh() {
    #[cfg(target_os = "linux")]
    linux_notify::refresh();
}

/// Posts a Linux D-Bus notification. Returns true if sent to the daemon.
pub fn linux_notify_post(msg: &NotifyMessage) -> bool {
    #[cfg(target_os = "linux")]
    return linux_notify::post(msg);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = msg;
        false
    }
}

/// Closes previously posted Linux D-Bus notifications by Inbox notification id.
pub fn linux_notify_remove(ids: &[&str]) {
    #[cfg(target_os = "linux")]
    linux_notify::remove(ids);
    #[cfg(not(target_os = "linux"))]
    let _ = ids;
}

/// Registers a callback for Linux D-Bus notification clicks / action button presses.
pub fn linux_notify_on_click(f: impl Fn(NotifyClick) + Send + Sync + 'static) {
    #[cfg(target_os = "linux")]
    linux_notify::on_click(f);
    #[cfg(not(target_os = "linux"))]
    let _ = f;
}

#[cfg(test)]
mod process_tests {
    /// On every system: nothing that asks this may take "no" for "not built here".
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_process_is_alive_until_it_ends() {
        assert!(super::process_alive(std::process::id()));
        assert!(!super::process_alive(0));
        assert!(!super::process_alive(u32::MAX));
        assert!(!super::process_alive(i32::MAX as u32 + 1));
        // This program once more, with nothing to run.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", "no such test"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        drop(child);
        assert!(!super::process_alive(pid));
    }
}
