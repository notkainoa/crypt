//! The Linux desktop: opening at login (an autostart `.desktop` entry), opening and revealing
//! files, alerts, and the Unity launcher's unread badge.
//!
//! All of it is best effort and quiet: a container or a headless run has no session bus, no file
//! manager and no launcher, and each of these does nothing rather than fail loudly.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use crate::LoginState;

/// The app's desktop file, as the installer names it and as the launcher knows it.
const DESKTOP_FILE: &str = "me.kainoa.aplos.desktop";

/// Where the app's autostart entry lives: under `RUNE_DIRS_ROOT` for an isolated run, else in
/// `XDG_CONFIG_HOME`, else in `~/.config`. None when there is no home to keep it in.
fn autostart_path() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("RUNE_DIRS_ROOT").filter(|root| !root.is_empty()) {
        return Some(PathBuf::from(root).join("config/autostart").join(DESKTOP_FILE));
    }
    if let Some(config) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|config| config.is_absolute())
    {
        return Some(config.join("autostart").join(DESKTOP_FILE));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config/autostart").join(DESKTOP_FILE))
}

/// Opening at login, as the autostart entry has it.
pub(crate) fn login_item() -> LoginState {
    let Some(path) = autostart_path() else {
        return LoginState::Unavailable;
    };
    let Ok(entry) = std::fs::read_to_string(&path) else {
        return LoginState::Off;
    };
    if entry.contains("Hidden=true") || entry.contains("X-GNOME-Autostart-enabled=false") {
        LoginState::Off
    } else {
        LoginState::On
    }
}

/// Turns opening at login on or off, by writing or removing the autostart entry. Err with the
/// reason the entry couldn't be written or removed.
pub(crate) fn set_login_item(on: bool) -> Result<LoginState, String> {
    let path = autostart_path().ok_or("No config directory available.")?;
    if !on {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        return Ok(LoginState::Off);
    }
    if let Some(dir) = path.parent()
        && let Err(error) = std::fs::create_dir_all(dir)
    {
        return Err(error.to_string());
    }
    // An AppImage runs from a mount under /tmp that is gone by the next login, so the entry runs
    // the AppImage itself.
    let exec = match std::env::var_os("APPIMAGE").filter(|appimage| !appimage.is_empty()) {
        Some(appimage) => PathBuf::from(appimage),
        None => std::env::current_exe().map_err(|error| error.to_string())?,
    };
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Aplos Mail\n\
         Comment=Email client\n\
         Exec={}\n\
         Icon=me.kainoa.aplos\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        exec_value(&exec)
    );
    std::fs::write(&path, entry).map_err(|error| error.to_string())?;
    Ok(LoginState::On)
}

/// `path` as an `Exec` key value: in double quotes when it has a space in it, as the Desktop
/// Entry spec asks, with the characters a quoted argument reserves escaped.
fn exec_value(path: &Path) -> String {
    let path = path.to_string_lossy();
    if !path.contains(' ') {
        return path.into_owned();
    }
    let mut quoted = String::with_capacity(path.len() + 2);
    quoted.push('"');
    for c in path.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// Opens the folder holding the autostart entry, making it first when it isn't there yet, so the
/// entry can be seen or removed.
pub(crate) fn open_login_items() {
    let Some(dir) = autostart_path().and_then(|path| path.parent().map(Path::to_path_buf)) else {
        return;
    };
    let _created = std::fs::create_dir_all(&dir);
    open_with_desktop(&dir);
}

/// Nothing to open: Linux desktops have no single URI for their notification settings (GNOME,
/// KDE and XFCE each keep their own).
pub(crate) fn open_notification_settings() {}

/// Opens the folder holding the mail, or its parent when it isn't there yet, in the file manager.
pub(crate) fn open_storage_settings(dir: &Path) {
    let dir = if dir.is_dir() { dir } else { dir.parent().unwrap_or(dir) };
    open_with_desktop(dir);
}

/// Opens `path` in the app the desktop has for its kind.
pub(crate) fn open_file(path: &Path) {
    open_with_desktop(path);
}

/// Shows `path` in the desktop's file manager, selected. The asking is done on a thread of its
/// own, so this returns at once.
pub(crate) fn reveal_file(path: &Path) {
    let path = path.to_path_buf();
    let _started = thread::Builder::new()
        .name("inbox-linux-reveal".to_owned())
        .spawn(move || {
            if !show_in_file_manager(&path) {
                open_with_desktop(path.parent().unwrap_or(path.as_path()));
            }
        });
}

/// Asks the file manager for `path`, on a runtime of this thread's own: it has none, and
/// neither the connection nor the wait's timer can be made without one.
fn show_in_file_manager(path: &Path) -> bool {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return false;
    };
    runtime.block_on(show_items(path))
}

/// Asks `org.freedesktop.FileManager1` on the session bus to show and select `path`, waiting at
/// most a second for the answer. False when there is no bus, no file manager owning the name, or
/// when anything else went wrong: the folder opens with the desktop's opener instead.
async fn show_items(path: &Path) -> bool {
    tokio::time::timeout(Duration::from_secs(1), async {
        let connection = zbus::Connection::session().await?;
        let uri = file_uri(path);
        connection
            .call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &(vec![uri.as_str()], ""),
            )
            .await?;
        Ok::<(), zbus::Error>(())
    })
    .await
    .is_ok_and(|shown| shown.is_ok())
}

/// `path` as a `file://` URI, every byte but the unreserved characters and `/` percent-encoded.
fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt as _;

    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// Hands `what` to the desktop's opener, detached: nothing is waited for, and nothing it prints
/// comes back here.
fn open_with_desktop(what: &Path) {
    let _opened = Command::new("xdg-open")
        .arg(what)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Says what went wrong on stderr: there is no dialog to show it in.
pub(crate) fn alert(message: &str, detail: &str) {
    eprintln!("inbox: {message}: {detail}");
}

/// Asks with `buttons`, and returns none of them: a dialog would block a headless run and put an
/// X11 window over whatever desktop a container happens to share, so the question goes to the
/// log instead.
pub(crate) fn ask(message: &str, detail: &str, buttons: &[&str]) -> Option<usize> {
    eprintln!("inbox: {message}: {detail} [{}]", buttons.join(" | "));
    None
}

/// Sets the Unity launcher's unread badge, over the session bus: `None` and `Some(0)` clear it.
/// The first call starts the thread that keeps the bus connection and hands it every count.
pub(crate) fn set_badge(count: Option<u32>) {
    static BADGE: OnceLock<Sender<Option<u32>>> = OnceLock::new();
    let badge = BADGE.get_or_init(|| {
        let (send, counts) = channel();
        let _started = thread::Builder::new()
            .name("inbox-linux-badge".to_owned())
            .spawn(move || badge_worker(counts));
        send
    });
    let _sent = badge.send(count);
}

/// The badge worker: one session-bus connection for the life of the app, each count it is handed
/// emitted as a `LauncherEntry` `Update`. Without a session bus (a container, a headless run) it
/// ends quietly.
fn badge_worker(counts: Receiver<Option<u32>>) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return;
    };
    runtime.block_on(async {
        let Ok(connection) = zbus::Connection::session().await else {
            return;
        };
        while let Ok(count) = counts.recv() {
            let count = count.unwrap_or(0);
            let mut properties: HashMap<&str, zbus::Variant<'_>> = HashMap::new();
            properties.insert("count", zbus::Variant::from(i64::from(count)));
            properties.insert("count-visible", zbus::Variant::from(count > 0));
            let _emitted = connection
                .emit_signal(
                    None::<zbus::names::BusName<'_>>,
                    "/ly/anoma/inbox",
                    "com.canonical.Unity.LauncherEntry",
                    "Update",
                    &(format!("application://{DESKTOP_FILE}"), properties),
                )
                .await;
        }
    });
}
