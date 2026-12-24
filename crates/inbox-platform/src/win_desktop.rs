//! The Windows desktop: the per-user Run key (opening at login) and the Settings pages for it,
//! ShellExecute's open and Explorer's select, alerts that never block a run with no desktop, the
//! room the primary display's work area leaves a window, and a read-only look at whether a URL
//! scheme is registered for this user.

use std::os::windows::process::CommandExt as _;
use std::path::Path;

use windows::core::{w, Error, HSTRING};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, POINT, WIN32_ERROR};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDCANCEL, IDNO, IDOK, IDYES, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_YESNO, MB_YESNOCANCEL, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, SW_SHOWNORMAL};
use windows_registry::CURRENT_USER;

use crate::LoginState;

/// Backport Rune #1767 through its per-window hook. The pinned custom frame keeps one
/// non-client pixel above a restored Windows 10 client; that makes DWM draw a whole
/// caption. Keep Rune's resize borders, maximize handling and non-client button hits.
pub fn extend_caption(window: std::num::NonZeroIsize) -> Result<(), String> {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsZoomed, NCCALCSIZE_PARAMS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowPos, WM_NCCALCSIZE, WM_NCDESTROY,
    };

    unsafe extern "system" fn frame(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, id: usize, _: usize) -> LRESULT {
        // SAFETY: Windows supplies NCCALCSIZE_PARAMS for this message with nonzero wParam.
        // The default chain computes all borders first; only Rune's 1 px top inset changes.
        unsafe {
            if msg == WM_NCCALCSIZE && w.0 != 0 && !IsZoomed(hwnd).as_bool() {
                let params = l.0 as *mut NCCALCSIZE_PARAMS;
                let top = (*params).rgrc[0].top;
                let result = DefSubclassProc(hwnd, msg, w, l);
                if (*params).rgrc[0].top == top + 1 {
                    (*params).rgrc[0].top = top;
                }
                return result;
            }
            if msg == WM_NCDESTROY {
                let _removed = RemoveWindowSubclass(hwnd, Some(frame), id);
            }
            DefSubclassProc(hwnd, msg, w, l)
        }
    }

    let hwnd = HWND(window.get() as *mut _);
    // SAFETY: called on Rune's window thread for the HWND it just created. The subclass
    // keeps no pointer or Rust state, and removes itself when that window is destroyed.
    unsafe {
        if !SetWindowSubclass(hwnd, Some(frame), 1, 0).as_bool() {
            return Err("could not extend the caption into the client area".into());
        }
        SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER).map_err(|e| e.to_string())
    }
}

/// The key login items live under for this user. A lab build whose `INBOX_TEST_REG_ROOT` is set
/// (`Software\Inbox-test`) reads and writes `<root>\Run` instead, so checks never touch the
/// machine's real startup list.
fn run_key_path() -> String {
    #[cfg(feature = "lab")]
    if let Ok(root) = std::env::var("INBOX_TEST_REG_ROOT")
        && !root.is_empty()
    {
        return format!("{root}\\Run");
    }
    "Software\\Microsoft\\Windows\\CurrentVersion\\Run".to_owned()
}

/// Whether Inbox opens at login: a non-empty `Inbox` value under the Run key. Read-only.
pub(crate) fn login_item() -> LoginState {
    let Ok(key) = CURRENT_USER.open(run_key_path()) else { return LoginState::Off };
    match key.get_string("Inbox") {
        Ok(value) if !value.is_empty() => LoginState::On,
        _ => LoginState::Off,
    }
}

/// Whether a registry error is the one for a key or value that isn't there.
fn is_missing(error: &Error) -> bool {
    WIN32_ERROR::from_error(error) == Some(ERROR_FILE_NOT_FOUND)
}

/// Turns opening at login on or off: sets the `Inbox` value to the quoted executable path, or
/// removes it (one that isn't there is already Off).
pub(crate) fn set_login_item(on: bool) -> Result<LoginState, String> {
    let path = run_key_path();
    if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let key = CURRENT_USER.create(&path).map_err(|e| e.to_string())?;
        key.set_string("Inbox", format!("\"{}\"", exe.display())).map_err(|e| e.to_string())?;
        return Ok(LoginState::On);
    }
    let key = match CURRENT_USER.options().write().open(&path) {
        Ok(key) => key,
        Err(e) if is_missing(&e) => return Ok(LoginState::Off),
        Err(e) => return Err(e.to_string()),
    };
    match key.remove_value("Inbox") {
        Ok(()) => Ok(LoginState::Off),
        Err(e) if is_missing(&e) => Ok(LoginState::Off),
        Err(e) => Err(e.to_string()),
    }
}

/// Opens a URI with its registered handler through ShellExecuteW: no console window flashes, and
/// wide text carries spaces and Unicode.
fn shell_open(target: &str) {
    let target = HSTRING::from(target);
    // SAFETY: ShellExecuteW is given a valid wide target and the standard "open" verb, and the
    // HINSTANCE it returns is only a status, dropped here.
    let _ = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
}

/// Opens Settings at Startup Apps, where the person turns the login item on or off.
pub(crate) fn open_login_items() {
    shell_open("ms-settings:startupapps");
}

/// Opens Settings at Notifications, where the person allows them.
pub(crate) fn open_notification_settings() {
    shell_open("ms-settings:notifications");
}

/// Opens Settings at Storage Sense, where the person frees space.
pub(crate) fn open_storage_settings() {
    shell_open("ms-settings:storagesense");
}

/// Opens `path` with its registered application.
pub(crate) fn open_file(path: &Path) {
    let path = HSTRING::from(path.as_os_str());
    // SAFETY: ShellExecuteW is given a valid wide path and the standard "open" verb, and the
    // HINSTANCE it returns is only a status, dropped here.
    let _ = unsafe { ShellExecuteW(None, w!("open"), &path, None, None, SW_SHOWNORMAL) };
}

/// Shows `path` selected in Explorer.
pub(crate) fn reveal_file(path: &Path) {
    // Explorer won't take the verbatim prefix a long path gains (`\\?\C:\...`), and spells a
    // verbatim network path `\\?\UNC\server\share`, which means `\\server\share` to it.
    let mut shown = path.display().to_string();
    if let Some(rest) = shown.strip_prefix(r"\\?\") {
        shown = match rest.strip_prefix(r"UNC\") {
            Some(unc) => format!(r"\\{unc}"),
            None => rest.to_owned(),
        };
    }
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{shown}\"")).spawn();
}

/// Whether a dialog can be shown and answered at all: a run with no desktop (`INBOX_NO_MODAL`)
/// says its alerts on stderr instead, so nothing waits on a dialog nobody can see.
fn is_interactive() -> bool {
    std::env::var_os("INBOX_NO_MODAL").is_none()
}

/// The words of a dialog: its message, then the detail under a blank line (the message alone when
/// there is none).
fn dialog_text(message: &str, detail: &str) -> String {
    if detail.is_empty() { message.to_owned() } else { format!("{message}\n\n{detail}") }
}

/// A modal alert for a problem the app can't go on from.
pub(crate) fn alert(message: &str, detail: &str) {
    if !is_interactive() {
        eprintln!("inbox: {message}: {detail}");
        return;
    }
    let body = HSTRING::from(dialog_text(message, detail));
    // SAFETY: MessageBoxW is handed valid wide text and a caption, and copies no pointer past the
    // call.
    let _ = unsafe { MessageBoxW(None, &body, w!("Aplos Mail"), MB_OK | MB_ICONERROR) };
}

/// A modal question with `buttons` (the first is the default). Returns the index of the one
/// chosen, or None when the box is dismissed or no dialog can be shown.
pub(crate) fn ask(message: &str, detail: &str, buttons: &[&str]) -> Option<usize> {
    if !is_interactive() || buttons.is_empty() {
        eprintln!("inbox: {message}: {detail}");
        return None;
    }
    // A message box's own buttons say Yes, No and Cancel whatever the caller calls them, so the
    // text names what each one does (past three, the first three are the ones offered).
    let (flags, answers): (MESSAGEBOX_STYLE, &[MESSAGEBOX_RESULT]) = match buttons.len() {
        1 => (MB_OK | MB_ICONWARNING, &[IDOK]),
        2 => (MB_YESNO | MB_ICONWARNING, &[IDYES, IDNO]),
        _ => (MB_YESNOCANCEL | MB_ICONWARNING, &[IDYES, IDNO, IDCANCEL]),
    };
    let text = if buttons.len() > 1 {
        let named: Vec<String> = buttons.iter().zip(["Yes", "No", "Cancel"]).map(|(label, name)| format!("{name}: {label}")).collect();
        format!("{}\n\n{}", dialog_text(message, detail), named.join("\n"))
    } else {
        dialog_text(message, detail)
    };
    let text = HSTRING::from(text);
    // SAFETY: MessageBoxW is handed valid wide text and a caption, and copies no pointer past the
    // call.
    let answer = unsafe { MessageBoxW(None, &text, w!("Aplos Mail"), flags) };
    answers.iter().position(|id| *id == answer)
}

/// The room a window has on the primary display's work area, less the taskbar, scaled to 96 DPI
/// (the display's own scaling divided out, as `inbox-mac` reports points).
pub(crate) fn visible_screen() -> Option<(f64, f64)> {
    // SAFETY: MonitorFromPoint takes a POINT by value and a flag, and returns the primary display
    // (or an invalid handle).
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if monitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: a live monitor handle and a MONITORINFO that says its own size.
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let (width, height) = (info.rcWork.right - info.rcWork.left, info.rcWork.bottom - info.rcWork.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    // SAFETY: GetDpiForMonitor reads the handle and writes the two DPI values it was given; the 96
    // it started with stays the fallback when the call fails.
    let (mut dx, mut dy) = (96u32, 96u32);
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    let dpi = if dx == 0 { 96.0 } else { dx as f64 };
    Some((width as f64 * 96.0 / dpi, height as f64 * 96.0 / dpi))
}

/// Whether this user has `scheme` registered as a URL handler (the installer's `mailto:`): the
/// command under `HKCU\Software\Classes\<scheme>\shell\open\command` has something to run.
/// Read-only: nothing is written even when it isn't registered.
pub(crate) fn has_url_scheme_registered(scheme: &str) -> bool {
    let Ok(key) = CURRENT_USER.open(format!("Software\\Classes\\{scheme}\\shell\\open\\command")) else { return false };
    key.get_string("").is_ok_and(|command| !command.is_empty())
}
