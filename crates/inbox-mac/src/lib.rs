//! The AppKit calls the desktop app needs that Rune doesn't make for it (see `docs/packaging.md`,
//! "Mac behaviour"): the About panel with the build's commit, the Window menu AppKit keeps the
//! window list and tiling items in, Bring All to Front, and bringing a copy of the app that is
//! already running to the front. Every call is a no-op off macOS, and each must be made on the
//! main thread (a menu action, `poll`), except [`activate`] and [`info`], which any thread may.

pub mod notify;
pub mod print;
mod contacts;
mod cursor;
mod first_click;
mod keys;
mod quicklook;
mod status;
pub use cursor::cursor_follows_layout;
pub use first_click::{first_click_only_activates, set_first_click_strip};
pub use contacts::{ContactsAccess, ask_contacts_access, contact_picture, contacts_access};
pub use keys::{Chord, ChordKey, beep, on_key_equivalent, repost_key};
pub use quicklook::{QuickLook, quick_look, quick_look_safe, quick_look_close, quick_look_key_for_test, quick_look_report, quick_look_shown};
pub use status::{StatusKey, StatusLine, status_hide, status_on_pick, status_pick_for_test, status_report, status_show};

/// Shows the standard About panel with the app's name and `version` ("Version <version>"), and
/// `build` in parentheses after it (none when empty).
pub fn about(name: &str, version: &str, build: &str) {
    #[cfg(target_os = "macos")]
    mac::about(name, version, build);
    #[cfg(not(target_os = "macos"))]
    let _ = (name, version, build);
}

/// Puts the menu bar in the shape a Mac app's has, once its menus exist. Returns true once done
/// (call it again until then):
/// - winit's About and Quit items give way to the app's own, so they are hidden (Quit's key
///   with it);
/// - the Window menu becomes AppKit's windows menu, which lists the window by its title and gets
///   the system's tiling items;
/// - the standard Window › Close item goes, since File › Close Window ⌘W is the app's;
/// - the standard Edit › Undo and Redo hide behind the app's own, which name what they undo.
pub fn tidy_menus() -> bool {
    #[cfg(target_os = "macos")]
    return mac::tidy_menus();
    #[cfg(not(target_os = "macos"))]
    true
}

/// Names the process as people know the app, before AppKit builds the menu bar: winit titles
/// About, Hide and Quit with the process name, which is otherwise the executable's ("inbox").
pub fn set_process_name(name: &str) {
    #[cfg(target_os = "macos")]
    mac::set_process_name(name);
    #[cfg(not(target_os = "macos"))]
    let _ = name;
}

/// Takes every window off screen at once, for a quit that still has work to finish (the engine
/// stopping) so it doesn't look stuck.
pub fn hide_windows() {
    #[cfg(target_os = "macos")]
    mac::hide_windows();
}

/// The app's first window to a content size in points: debug builds' live-resize walks (the
/// frame's INBOX_DEBUG_NOTICES "resize:WxH").
pub fn resize_main_window(w: f64, h: f64) {
    #[cfg(target_os = "macos")]
    mac::resize_main_window(w, h);
    #[cfg(not(target_os = "macos"))]
    let _ = (w, h);
}

/// Where the app's window is, in points: its size, the room its own screen has (less the menu bar
/// and Dock), and whether it's still about where `center` puts it, so nobody has moved it. None
/// with no window yet, and off a Mac.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub size: (f64, f64),
    pub room: (f64, f64),
    pub centred: bool,
}

/// How far from the middle still counts as unmoved: the first run's steps grow from their top left.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const ABOUT: f64 = 60.0;

pub fn window_spot() -> Option<Spot> {
    #[cfg(target_os = "macos")]
    return mac::window_spot();
    #[cfg(not(target_os = "macos"))]
    None
}

/// `window` and its screen's `room`, each x, y (up), width, height.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn spot(window: [f64; 4], room: [f64; 4]) -> Spot {
    let [x, y, w, h] = window;
    let [rx, ry, rw, rh] = room;
    // AppKit's `center`: the middle across, a quarter of the height that's left above.
    let across = x - (rx + (rw - w) / 2.0);
    let down = (ry + rh - (y + h)) - (rh - h) / 4.0;
    Spot { size: (w, h), room: (rw, rh), centred: across.abs() <= ABOUT && down.abs() <= ABOUT }
}

/// Has AppKit keep the app's window frame under `name` from now on, starting with where the window
/// is now (whatever was kept before is replaced, so the window doesn't move); None stops keeping
/// it. For a window already on screen: at launch, `rune_mac::remember_frame` restores instead.
/// Whether there was a window to keep (always, off a Mac).
pub fn keep_frame(name: Option<&str>) -> bool {
    #[cfg(target_os = "macos")]
    return mac::keep_frame(name);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = name;
        true
    }
}

/// Window › Bring All to Front.
pub fn bring_all_to_front() {
    #[cfg(target_os = "macos")]
    mac::bring_all_to_front();
}

/// Brings the running app with this process id to the front, with all its windows. For a second
/// launch handing over to the first.
pub fn activate(pid: u32) {
    #[cfg(target_os = "macos")]
    mac::activate(pid);
    #[cfg(not(target_os = "macos"))]
    let _ = pid;
}

/// The room a new window has on the screen it opens on, less the menu bar and Dock, in points
/// (with two displays, what fits both the one in use and the first: macOS may place it on either).
pub fn visible_screen() -> Option<(f64, f64)> {
    #[cfg(target_os = "macos")]
    return mac::visible_screen();
    #[cfg(not(target_os = "macos"))]
    None
}

/// How much of the foot of the screen the pointer is on the Dock takes, in points: 0 with the Dock
/// hidden or at a side. None off macOS, or with no screen.
pub fn dock_height() -> Option<f64> {
    #[cfg(target_os = "macos")]
    return mac::dock_height();
    #[cfg(not(target_os = "macos"))]
    None
}

/// Where AppKit kept a window frame saved under `name` (`NSWindow` frame autosave): None when
/// none was saved, Some(false) when the display it was on is gone, which also forgets it, so the
/// window opens as on a first launch instead of where AppKit would squeeze it.
pub fn saved_frame_shows(name: &str) -> Option<bool> {
    #[cfg(target_os = "macos")]
    return mac::saved_frame_shows(name);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = name;
        None
    }
}

/// What the installed Aplos Mail.app is signed as: this app's identifier, and the Developer ID
/// team scripts/install-app.sh found on this Mac when it compiled the build (APLOS_TEAM_ID, never
/// in the repository). None for every other build, which therefore never opens the real profile.
/// Both mail binaries embed the common keychain DR; the app's launch check also requires the GUI
/// identifier, so the CLI and the network monitor cannot stand in for it.
fn app_requirement() -> Option<String> {
    let team = option_env!("APLOS_TEAM_ID").filter(|t| t.len() == 10 && t.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    let mail = include_str!("../../../scripts/aplos-mail.req").trim().replace("@TEAM@", team);
    Some(format!("identifier \"{APP_ID}\" and ({mail})"))
}

/// The bundle identifier of the installed app.
const APP_ID: &str = "me.kainoa.aplos";

/// Upstream Crypt's own updates require its identifier and signer. Aplos Mail has neither, so the
/// updater stays off here and can never replace this app with Crypt.
pub const DISTRIBUTION_REQUIREMENT: &str = concat!(
    "identifier \"ly.anoma.inbox\" and certificate leaf[subject.OU] = \"5NZ4Q7NXJ4\" and (",
    include_str!("../../../.github/release/macos-mail.req"), ")"
);

fn signed_app(requirement: &str) -> bool {
    #[cfg(target_os = "macos")]
    return !cfg!(debug_assertions) && mac::in_app_bundle() && mac::matches_requirement(requirement);
    #[cfg(not(target_os = "macos"))]
    { let _ = requirement; false }
}

pub fn release_signed() -> bool { app_requirement().is_some_and(|r| signed_app(&r)) }

pub fn distribution_signed() -> bool { signed_app(DISTRIBUTION_REQUIREMENT) }

/// The unsigned release's signature: what [`adhoc_release`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdHoc {
    /// The code directory hash, in lowercase hex (what `codesign -dvvv` prints as CDHash).
    pub cdhash: String,
    /// The bundle's folder (`…/Crypt.app`).
    pub bundle: std::path::PathBuf,
}

/// The unsigned release: a release build running as the main executable of the bundle
/// `me.kainoa.aplos`, signed ad hoc (no certificate, so no team and no Developer ID) under the
/// identifier `me.kainoa.aplos`, its signature valid. None off macOS, in a debug build, outside the
/// bundle and for every other signature, the Developer ID one included.
pub fn adhoc_release() -> Option<AdHoc> {
    #[cfg(target_os = "macos")]
    return if !cfg!(debug_assertions) && mac::in_app_bundle() { mac::adhoc() } else { None };
    #[cfg(not(target_os = "macos"))]
    None
}

/// A string from the main bundle's Info.plist (`InboxGitCommit`), or None outside a bundle.
pub fn info(key: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    return mac::info(key);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = key;
        None
    }
}

/// Whether the person's locale and settings show times of day on a 12-hour clock ("2:05 PM"),
/// following the 24-hour switch in Date & Time; None where it can't be read. Any thread.
pub fn hour12() -> Option<bool> {
    #[cfg(target_os = "macos")]
    return mac::hour12();
    #[cfg(not(target_os = "macos"))]
    None
}

/// The person's region as the system has it ("US", "GB", "DE"), or the one `region` names
/// ("ja_JP" → "JP"); None where it can't be read. Any thread.
pub fn region(region: Option<&str>) -> Option<String> {
    if let Some(r) = region {
        return r.rsplit(['_', '-']).next().filter(|c| c.len() == 2).map(str::to_ascii_uppercase);
    }
    #[cfg(target_os = "macos")]
    return mac::region();
    #[cfg(not(target_os = "macos"))]
    None
}

/// The system's date pattern for a skeleton (`"dMMM"`, `"yMMMd"`, `"Hmm"`, `"hmma"`), as the
/// region writes it: its order of day, month and year, its separators and literals, in English
/// and the Gregorian calendar (the app isn't translated; see `inbox_core::time`). From
/// NSDateFormatter's `dateFormatFromTemplate` for the locale "en_<region>" (`region` above).
/// None where it can't be read. Any thread.
pub fn date_pattern(skeleton: &str, region: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    return mac::date_pattern(skeleton, region);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (skeleton, region);
        None
    }
}

/// The first day of the week, 1 for Sunday to 7 for Saturday: the person's setting (Language &
/// Region's "First day of week"), or the region's for a named `region`. None where it can't be
/// read. Any thread.
pub fn first_weekday(region: Option<&str>) -> Option<u32> {
    #[cfg(target_os = "macos")]
    return mac::first_weekday(region);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = region;
        None
    }
}

/// The Dock icon's badge: a number, or none (`None` and `Some(0)` clear it).
pub fn set_badge(count: Option<u32>) {
    #[cfg(target_os = "macos")]
    mac::set_badge(count.filter(|n| *n > 0));
    #[cfg(not(target_os = "macos"))]
    let _ = count;
}

/// Whether the person lets the app post notifications, as the system last said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// Not asked yet (or not known yet: `refresh_permission` hasn't answered).
    Unknown,
    Allowed,
    Refused,
    /// Not a bundled app: the system has no notifications for it.
    Unavailable,
}

/// The permission as last read (`refresh_permission`, `ask_permission`). Any thread.
pub fn permission() -> Permission {
    #[cfg(target_os = "macos")]
    return mac::permission();
    #[cfg(not(target_os = "macos"))]
    Permission::Unavailable
}

/// Reads the notification permission again, in the background; `permission` has it soon after.
pub fn refresh_permission() {
    #[cfg(target_os = "macos")]
    mac::refresh_permission();
}

/// Asks the person to allow notifications (the system shows its question once; later calls
/// only read the answer). `permission` follows the answer.
pub fn ask_permission() {
    #[cfg(target_os = "macos")]
    mac::ask_permission();
}

/// The space free on the volume holding `path`, in bytes, as the Finder counts it (space
/// macOS can free for an important need, such as purgeable files, included). None off a Mac or
/// when it can't be read.
pub fn free_bytes(path: &std::path::Path) -> Option<u64> {
    #[cfg(target_os = "macos")]
    return mac::free_bytes(path);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// For tests: posts the system's wake notification (NSWorkspaceDidWakeNotification) on
/// NSWorkspace's notification center, as macOS does when the Mac wakes, so whatever
/// [`on_wake`] installed runs. Main thread.
pub fn post_wake_for_test() {
    #[cfg(target_os = "macos")]
    mac::post_wake_for_test();
}

/// Calls `f` on the main thread each time the Mac wakes from sleep. Install it once.
pub fn on_wake(f: impl Fn() + 'static) {
    #[cfg(target_os = "macos")]
    mac::on_wake(f);
    #[cfg(not(target_os = "macos"))]
    let _ = f;
}

/// Opening at login, as the system's Login Items list shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginItem {
    Off,
    On,
    /// Asked for, but the person must allow it in System Settings › General › Login Items.
    NeedsApproval,
    /// Not possible here (not a bundled app, or an older system).
    Unavailable,
}

/// Whether the app opens at login (`SMAppService.mainApp`). Asks the system over XPC and waits: 57 ms
/// each time in the signed app (1260), so never on the interface's thread. Any thread.
pub fn login_item() -> LoginItem {
    #[cfg(target_os = "macos")]
    return mac::login_item();
    #[cfg(not(target_os = "macos"))]
    LoginItem::Unavailable
}

/// Turns opening at login on or off (over XPC, as `login_item`; any thread); the result is `login_item` afterwards. Err with the
/// system's reason when it refused.
pub fn set_login_item(on: bool) -> Result<LoginItem, String> {
    #[cfg(target_os = "macos")]
    return mac::set_login_item(on);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = on;
        Err("not available on this system".to_owned())
    }
}

/// Which app opens email links (mailto:), as the system says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MailLinks {
    /// Not known: off a Mac, not a bundled app, or the system didn't say.
    Unknown,
    /// This app.
    Inbox,
    /// Another app, by the name the Finder shows for it ("Mail", "Outlook").
    Other(String),
}

/// Which app opens email links now. Any thread.
pub fn mail_links() -> MailLinks {
    #[cfg(target_os = "macos")]
    return mac::mail_links();
    #[cfg(not(target_os = "macos"))]
    MailLinks::Unknown
}

/// Asks the system to open email links with this app. macOS asks the person to confirm; `done`
/// gets what is true afterwards (Inbox when they agreed, the other app when they didn't), on a
/// thread of the system's. Does nothing but call `done(MailLinks::Unknown)` off a Mac or outside
/// a bundled app.
pub fn use_for_mail_links(done: impl Fn(MailLinks) + Send + Sync + 'static) {
    #[cfg(target_os = "macos")]
    mac::use_for_mail_links(done);
    #[cfg(not(target_os = "macos"))]
    done(MailLinks::Unknown);
}

/// Opens System Settings at this app's notification settings, where the person allows them.
pub fn open_notification_settings() {
    #[cfg(target_os = "macos")]
    mac::open_notification_settings();
}

/// Opens System Settings at Login Items, where the person approves or removes the app.
pub fn open_login_items() {
    #[cfg(target_os = "macos")]
    mac::open_login_items();
}

/// A modal alert with one line and a detail, for a problem the app can't go on from (a panic on
/// the main thread). Does nothing off the main thread or outside an app.
pub fn alert(message: &str, detail: &str) {
    #[cfg(target_os = "macos")]
    mac::alert(message, detail);
    #[cfg(not(target_os = "macos"))]
    let _ = (message, detail);
}

/// A modal alert with a message, a detail and buttons (the first is the default, Return), on the
/// main thread; returns the index of the button chosen, or None where no alert can show. Works
/// before the app's run loop starts too (the newer-profile window at launch): it makes the app a
/// regular one and brings it to the front first.
pub fn ask(message: &str, detail: &str, buttons: &[&str]) -> Option<usize> {
    #[cfg(target_os = "macos")]
    return mac::ask(message, detail, buttons);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (message, detail, buttons);
        None
    }
}

/// Presses and releases `key` with ⌘ (and ⇧) in the key window's focused view, as the keyboard
/// would: for a menu item picked with the mouse whose key the window handles (Undo, Redo).
/// Returns false when there is no window to take it.
pub fn press_command_key(key: char, key_code: u16, shift: bool) -> bool {
    #[cfg(target_os = "macos")]
    return mac::press_command_key(key, key_code, shift);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (key, key_code, shift);
        false
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use std::ffi::{CStr, CString, c_char};

    use objc2::runtime::{AnyObject, Sel};
    use objc2::{class, msg_send, sel};

    type Id = *mut AnyObject;

    /// An autoreleased NSString, or nil for a string with a NUL in it.
    fn ns(s: &str) -> Id {
        let Ok(c) = CString::new(s) else { return std::ptr::null_mut() };
        // SAFETY: a valid NUL-terminated UTF-8 C string, copied by NSString.
        unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
    }

    /// A Rust copy of an NSString (empty for nil).
    fn text(s: Id) -> String {
        if s.is_null() {
            return String::new();
        }
        // SAFETY: a live NSString; its UTF-8 bytes are copied before it can go.
        unsafe {
            let utf8: *const c_char = msg_send![s, UTF8String];
            if utf8.is_null() { String::new() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() }
        }
    }

    fn app() -> Id {
        // SAFETY: NSApplication's shared instance; created by winit before any menu exists.
        unsafe { msg_send![class!(NSApplication), sharedApplication] }
    }

    pub(super) fn about(name: &str, version: &str, build: &str) {
        let keys = [ns("ApplicationName"), ns("ApplicationVersion"), ns("Version")];
        let values = [ns(name), ns(version), ns(build)];
        if keys.iter().chain(&values).any(|o| o.is_null()) {
            return;
        }
        // SAFETY: two arrays of three live NSStrings; the dictionary copies them. The options
        // are the documented About panel keys. Main thread (a menu action).
        unsafe {
            let options: Id = msg_send![class!(NSDictionary), dictionaryWithObjects: values.as_ptr(), forKeys: keys.as_ptr(), count: 3usize];
            let app = app();
            let _: () = msg_send![app, orderFrontStandardAboutPanelWithOptions: options];
        }
    }

    /// The menu's items, in order.
    unsafe fn items(menu: Id) -> Vec<Id> {
        // SAFETY: `menu` is a live NSMenu; indices are below its count.
        unsafe {
            let n: isize = msg_send![menu, numberOfItems];
            (0..n).map(|i| msg_send![menu, itemAtIndex: i]).collect()
        }
    }

    unsafe fn action(item: Id) -> Option<Sel> {
        // SAFETY: a live NSMenuItem; a null selector is no action.
        let sel: Option<Sel> = unsafe { msg_send![item, action] };
        sel
    }

    unsafe fn title(item: Id) -> String {
        // SAFETY: a live NSMenuItem; its title is a live NSString whose UTF-8 buffer lives as long
        // as the string, and is copied straight away.
        unsafe {
            let t: Id = msg_send![item, title];
            if t.is_null() {
                return String::new();
            }
            let utf8: *const c_char = msg_send![t, UTF8String];
            if utf8.is_null() { String::new() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() }
        }
    }

    pub(super) fn tidy_menus() -> bool {
        // SAFETY: main thread; every object comes from the live menu bar and is used before
        // control returns to AppKit.
        unsafe {
            let app = app();
            let root: Id = msg_send![app, mainMenu];
            if root.is_null() {
                return false;
            }
            let tops = items(root);
            let Some(window) = tops.iter().map(|&t| -> Id { msg_send![t, submenu] }).find(|&m| !m.is_null() && title(m) == "Window") else { return false };
            if let Some(&first) = tops.first() {
                let menu: Id = msg_send![first, submenu];
                if !menu.is_null() {
                    let none = ns("");
                    let mut after_quit = false;
                    for item in items(menu) {
                        let a = action(item);
                        // Its ⌥ alternate ("Quit and Keep Windows") goes with it.
                        let alternate: bool = msg_send![item, isAlternate];
                        if after_quit && alternate {
                            let _: () = msg_send![item, setHidden: true];
                        }
                        after_quit = a == Some(sel!(terminate:)) || (after_quit && alternate);
                        if a == Some(sel!(orderFrontStandardAboutPanel:)) {
                            let _: () = msg_send![item, setHidden: true];
                        }
                        // The app's own Quit takes ⌘Q (through the window, after the keys typed
                        // before it); AppKit's stays for the Dock, logout and shutdown, which
                        // don't use the menu.
                        if a == Some(sel!(terminate:)) && !none.is_null() {
                            let _: () = msg_send![item, setKeyEquivalent: none];
                            let _: () = msg_send![item, setHidden: true];
                        }
                    }
                }
            }
            for item in items(window) {
                if action(item) == Some(sel!(performClose:)) {
                    let _: () = msg_send![window, removeItem: item];
                }
            }
            // The app's own Undo and Redo name what they take back; Rune's stay for their keys'
            // sake, hidden.
            if let Some(edit) = tops.iter().map(|&t| -> Id { msg_send![t, submenu] }).find(|&m| !m.is_null() && title(m) == "Edit") {
                for item in items(edit) {
                    let standard = matches!(action(item), Some(a) if a == sel!(undo:) || a == sel!(redo:));
                    if standard {
                        let _: () = msg_send![item, setHidden: true];
                    }
                }
            }
            let current: Id = msg_send![app, windowsMenu];
            if current != window {
                let _: () = msg_send![app, setWindowsMenu: window];
            }
            true
        }
    }

    pub(super) fn set_process_name(name: &str) {
        let name = ns(name);
        if name.is_null() {
            return;
        }
        // SAFETY: the process info singleton; the setter copies the string. Called first thing in
        // `main`, before any other thread reads the name.
        unsafe {
            let info: Id = msg_send![class!(NSProcessInfo), processInfo];
            let _: () = msg_send![info, setProcessName: name];
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Size {
        w: f64,
        h: f64,
    }
    // SAFETY: laid out as CGSize (two doubles).
    unsafe impl objc2::Encode for Size {
        const ENCODING: objc2::Encoding = objc2::Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
    }

    pub(super) fn resize_main_window(w: f64, h: f64) {
        // SAFETY: main thread (the app's poll); the app's first window, resized as a person would.
        unsafe {
            let windows: Id = msg_send![app(), windows];
            if windows.is_null() {
                return;
            }
            let n: usize = msg_send![windows, count];
            if n == 0 {
                return;
            }
            let win: Id = msg_send![windows, objectAtIndex: 0usize];
            let _: () = msg_send![win, setContentSize: Size { w, h }];
        }
    }

    pub(super) fn keep_frame(name: Option<&str>) -> bool {
        // NSWindowStyleMaskResizable: the app's own window, not the menu bar item's or a panel's.
        const RESIZABLE: usize = 1 << 3;
        let kept = ns(name.unwrap_or_default());
        if kept.is_null() {
            return false;
        }
        // SAFETY: main thread (the app's poll); the app's live windows, whose frame autosave takes
        // an NSString (empty: no longer saved) and saves nothing but the app's own defaults.
        unsafe {
            let windows: Id = msg_send![app(), windows];
            if windows.is_null() {
                return false;
            }
            let n: usize = msg_send![windows, count];
            for i in 0..n {
                let w: Id = msg_send![windows, objectAtIndex: i];
                let mask: usize = msg_send![w, styleMask];
                if mask & RESIZABLE == 0 {
                    continue;
                }
                if name.is_some() {
                    let _: () = msg_send![w, saveFrameUsingName: kept];
                }
                let _: bool = msg_send![w, setFrameAutosaveName: kept];
                return true;
            }
        }
        false
    }

    pub(super) fn hide_windows() {
        // SAFETY: main thread (the quit hook); the app's live windows, each ordered out.
        unsafe {
            let windows: Id = msg_send![app(), windows];
            if windows.is_null() {
                return;
            }
            let n: usize = msg_send![windows, count];
            for i in 0..n {
                let w: Id = msg_send![windows, objectAtIndex: i];
                let _: () = msg_send![w, orderOut: std::ptr::null_mut::<AnyObject>()];
            }
        }
    }

    pub(super) fn bring_all_to_front() {
        // SAFETY: main thread (a menu action); a nil sender is what a menu item without one sends.
        unsafe {
            let _: () = msg_send![app(), arrangeInFront: std::ptr::null_mut::<AnyObject>()];
        }
    }

    pub(super) fn activate(pid: u32) {
        let Ok(pid) = i32::try_from(pid) else { return };
        // SAFETY: NSRunningApplication may be used from any thread; nil when no such process.
        // NSApplicationActivateAllWindows (1) | NSApplicationActivateIgnoringOtherApps (2).
        unsafe {
            let running: Id = msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid];
            if !running.is_null() {
                let _: bool = msg_send![running, activateWithOptions: 3usize];
            }
        }
    }

    /// NSRect, as AppKit returns it.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    // SAFETY: the layout of CGRect: two CGPoint/CGSize structs of two doubles each.
    unsafe impl objc2::Encode for Rect {
        const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
            "CGRect",
            &[objc2::Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]), objc2::Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])],
        );
    }

    pub(super) fn window_spot() -> Option<super::Spot> {
        // NSWindowStyleMaskResizable: the app's own window, not the menu bar item's or a panel's.
        const RESIZABLE: usize = 1 << 3;
        // SAFETY: main thread (the app's poll); the app's live windows and the display each is on
        // (nil while it's off every display), whose frames are returned by value.
        unsafe {
            let windows: Id = msg_send![app(), windows];
            let n: usize = if windows.is_null() { 0 } else { msg_send![windows, count] };
            for i in 0..n {
                let w: Id = msg_send![windows, objectAtIndex: i];
                let mask: usize = msg_send![w, styleMask];
                let screen: Id = msg_send![w, screen];
                if mask & RESIZABLE == 0 || screen.is_null() {
                    continue;
                }
                let (at, room): (Rect, Rect) = (msg_send![w, frame], msg_send![screen, visibleFrame]);
                return Some(super::spot([at.x, at.y, at.w, at.h], [room.x, room.y, room.w, room.h]));
            }
        }
        None
    }

    pub(super) fn visible_screen() -> Option<(f64, f64)> {
        // The new window is made at the origin of the first display (the one with the menu bar
        // in Displays settings) and centred there (winit), while the main screen is the one in
        // use; with two displays they can differ, so the size is the smaller of the two and the
        // window is sized for the one it lands on.
        let room = |screen: Id| -> Option<(f64, f64)> {
            if screen.is_null() {
                return None;
            }
            // SAFETY: a display NSScreen gave (checked non-nil); visibleFrame returns an NSRect
            // by value.
            let r: Rect = unsafe { msg_send![screen, visibleFrame] };
            (r.w >= 1.0 && r.h >= 1.0).then_some((r.w, r.h))
        };
        // SAFETY: NSScreen's main screen and its list of displays, read on the main thread before
        // the window exists; nil or empty without a display, checked before use.
        let (main, first) = unsafe {
            let main: Id = msg_send![class!(NSScreen), mainScreen];
            let list: Id = msg_send![class!(NSScreen), screens];
            let n: usize = if list.is_null() { 0 } else { msg_send![list, count] };
            let first: Id = if n > 0 { msg_send![list, objectAtIndex: 0usize] } else { std::ptr::null_mut() };
            (room(main), room(first))
        };
        // The window lands on the first display (winit makes it at its origin and AppKit
        // centres it there): sized for that one, not the smaller of the two (a small first
        // display beside a big main one squeezed it; the main screen only when there's no list).
        first.or(main)
    }

    pub(super) fn dock_height() -> Option<f64> {
        // SAFETY: the pointer's place and NSScreen's list of displays with each one's frames, read
        // on the main thread; every one is returned by value, and the list is checked for nil.
        unsafe {
            let at: Point = msg_send![class!(NSEvent), mouseLocation];
            let list: Id = msg_send![class!(NSScreen), screens];
            if list.is_null() {
                return None;
            }
            let n: usize = msg_send![list, count];
            let foot = |i: usize| {
                let s: Id = msg_send![list, objectAtIndex: i];
                let (all, free): (Rect, Rect) = (msg_send![s, frame], msg_send![s, visibleFrame]);
                let here = at.x >= all.x && at.x < all.x + all.w && at.y >= all.y && at.y <= all.y + all.h;
                (here, (free.y - all.y).max(0.0))
            };
            let feet: Vec<(bool, f64)> = (0..n).map(foot).collect();
            feet.iter().find(|(here, _)| *here).or(feet.first()).map(|(_, foot)| *foot)
        }
    }

    /// Every display's frame, rounded to whole points.
    fn screens() -> Vec<[i64; 4]> {
        // SAFETY: NSScreen's list of displays and each one's frame, read on the main thread
        // before the app's window exists.
        unsafe {
            let list: Id = msg_send![class!(NSScreen), screens];
            if list.is_null() {
                return Vec::new();
            }
            let n: usize = msg_send![list, count];
            (0..n)
                .map(|i| {
                    let s: Id = msg_send![list, objectAtIndex: i];
                    let r: Rect = msg_send![s, frame];
                    [r.x, r.y, r.w, r.h].map(|v| v.round() as i64)
                })
                .collect()
        }
    }

    pub(super) fn saved_frame_shows(name: &str) -> Option<bool> {
        let key = ns(&format!("NSWindow Frame {name}"));
        if key.is_null() {
            return None;
        }
        // SAFETY: the standard user defaults; the value is an NSString or nil, copied at once.
        let saved = unsafe {
            let defaults: Id = msg_send![class!(NSUserDefaults), standardUserDefaults];
            let value: Id = msg_send![defaults, stringForKey: key];
            if value.is_null() {
                return None;
            }
            let utf8: *const c_char = msg_send![value, UTF8String];
            if utf8.is_null() {
                return None;
            }
            CStr::from_ptr(utf8).to_string_lossy().into_owned()
        };
        // "x y w h" of the window, then the display it was on: its frame less the menu bar (or
        // its whole frame), so a display matches by its origin and width and holds that rect.
        let n: Vec<i64> = saved.split_whitespace().filter_map(|v| v.parse::<f64>().ok()).map(|v| v.round() as i64).collect();
        let shows = n.len() >= 8 && screens().iter().any(|f| f[0] == n[4] && f[2] == n[6] && n[5] >= f[1] && n[5] + n[7] <= f[1] + f[3]);
        if !shows {
            // SAFETY: as above; removing a key from the app's own defaults.
            unsafe {
                let defaults: Id = msg_send![class!(NSUserDefaults), standardUserDefaults];
                let _: () = msg_send![defaults, removeObjectForKey: key];
            }
        }
        Some(shows)
    }

    pub(super) fn info(key: &str) -> Option<String> {
        let key = ns(key);
        if key.is_null() {
            return None;
        }
        // SAFETY: the main bundle and its Info.plist dictionary live for the process; the value
        // is checked to be an NSString before its UTF-8 buffer is read and copied.
        unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let value: Id = msg_send![bundle, objectForInfoDictionaryKey: key];
            if value.is_null() {
                return None;
            }
            let is_string: bool = msg_send![value, isKindOfClass: class!(NSString)];
            if !is_string {
                return None;
            }
            let utf8: *const c_char = msg_send![value, UTF8String];
            (!utf8.is_null()).then(|| CStr::from_ptr(utf8).to_string_lossy().into_owned())
        }
    }

    /// A live NSString's UTF-8 copy, or None for nil.
    unsafe fn string(s: Id) -> Option<String> {
        if s.is_null() {
            return None;
        }
        // SAFETY: a live NSString; its UTF-8 buffer lives as long as the string and is copied.
        unsafe {
            let utf8: *const c_char = msg_send![s, UTF8String];
            (!utf8.is_null()).then(|| CStr::from_ptr(utf8).to_string_lossy().into_owned())
        }
    }

    pub(super) fn region() -> Option<String> {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: the autoupdating locale is a live object; countryCode is an NSString or nil.
            unsafe {
                let locale: Id = msg_send![class!(NSLocale), autoupdatingCurrentLocale];
                let code: Id = msg_send![locale, countryCode];
                string(code)
            }
        })
    }

    pub(super) fn date_pattern(skeleton: &str, region: &str) -> Option<String> {
        objc2::rc::autoreleasepool(|_| {
            let (template, id) = (ns(skeleton), ns(&format!("en_{region}@calendar=gregorian;numbers=latn")));
            if template.is_null() || id.is_null() {
                return None;
            }
            // SAFETY: NSLocale and NSDateFormatter's class methods take and return live objects
            // (the pattern is checked for nil before it's read).
            unsafe {
                let locale: Id = msg_send![class!(NSLocale), localeWithLocaleIdentifier: id];
                let format: Id = msg_send![class!(NSDateFormatter), dateFormatFromTemplate: template, options: 0usize, locale: locale];
                string(format)
            }
        })
    }

    pub(super) fn first_weekday(region: Option<&str>) -> Option<u32> {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: NSCalendar's autoupdating calendar (it carries the person's "First day of
            // week"), or a Gregorian calendar given a locale; both live objects.
            unsafe {
                let calendar: Id = match region {
                    None => msg_send![class!(NSCalendar), autoupdatingCurrentCalendar],
                    Some(r) => {
                        let (gid, lid) = (ns("gregorian"), ns(r));
                        if gid.is_null() || lid.is_null() {
                            return None;
                        }
                        let c: Id = msg_send![class!(NSCalendar), calendarWithIdentifier: gid];
                        if c.is_null() {
                            return None;
                        }
                        let locale: Id = msg_send![class!(NSLocale), localeWithLocaleIdentifier: lid];
                        let _: () = msg_send![c, setLocale: locale];
                        c
                    }
                };
                if calendar.is_null() {
                    return None;
                }
                let n: usize = msg_send![calendar, firstWeekday];
                u32::try_from(n).ok().filter(|n| (1..=7).contains(n))
            }
        })
    }

    pub(super) fn hour12() -> Option<bool> {
        objc2::rc::autoreleasepool(|_| {
            let template = ns("j");
            if template.is_null() {
                return None;
            }
            // SAFETY: NSLocale's autoupdating locale and NSDateFormatter's class method take and
            // return live objects; the format is checked for nil before its UTF-8 buffer is read
            // and copied inside the pool that owns it. The skeleton "j" asks for the locale's
            // preferred hour, which follows the person's 24-hour setting.
            unsafe {
                let locale: Id = msg_send![class!(NSLocale), autoupdatingCurrentLocale];
                let format: Id = msg_send![class!(NSDateFormatter), dateFormatFromTemplate: template, options: 0usize, locale: locale];
                if format.is_null() {
                    return None;
                }
                let utf8: *const c_char = msg_send![format, UTF8String];
                if utf8.is_null() {
                    return None;
                }
                let f = CStr::from_ptr(utf8).to_string_lossy();
                Some(f.contains('h') || f.contains('K'))
            }
        })
    }

    #[link(name = "UserNotifications", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    pub(super) fn set_badge(count: Option<u32>) {
        let label = count.map(|n| ns(&n.to_string())).unwrap_or(std::ptr::null_mut());
        // SAFETY: main thread (`poll`); the Dock tile copies the label, nil clears it.
        unsafe {
            let tile: Id = msg_send![app(), dockTile];
            if !tile.is_null() {
                let _: () = msg_send![tile, setBadgeLabel: label];
            }
        }
    }

    use std::sync::atomic::{AtomicU8, Ordering};
    static PERMISSION: AtomicU8 = AtomicU8::new(0);

    fn store(p: super::Permission) {
        let n = match p {
            super::Permission::Unknown => 0,
            super::Permission::Allowed => 1,
            super::Permission::Refused => 2,
            super::Permission::Unavailable => 3,
        };
        PERMISSION.store(n, Ordering::Release);
    }

    pub(super) fn permission() -> super::Permission {
        if !bundled() {
            return super::Permission::Unavailable;
        }
        match PERMISSION.load(Ordering::Acquire) {
            1 => super::Permission::Allowed,
            2 => super::Permission::Refused,
            3 => super::Permission::Unavailable,
            _ => super::Permission::Unknown,
        }
    }

    /// A bundled app: UNUserNotificationCenter throws for any other process.
    fn bundled() -> bool {
        // SAFETY: the main bundle's identifier and path, read and copied.
        unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let id: Id = msg_send![bundle, bundleIdentifier];
            let path: Id = msg_send![bundle, bundlePath];
            if id.is_null() || path.is_null() {
                return false;
            }
            let utf8: *const c_char = msg_send![path, UTF8String];
            !utf8.is_null() && CStr::from_ptr(utf8).to_string_lossy().ends_with(".app")
        }
    }

    fn center() -> Id {
        // SAFETY: only called for a bundled app (`bundled`), where the center exists.
        unsafe { msg_send![class!(UNUserNotificationCenter), currentNotificationCenter] }
    }

    pub(super) fn refresh_permission() {
        if !bundled() {
            return;
        }
        let done = block2::RcBlock::new(|settings: Id| {
            if settings.is_null() {
                return;
            }
            // SAFETY: the UNNotificationSettings the center hands the block; authorizationStatus
            // is an NSInteger: 0 not determined, 1 denied, 2 authorized, 3 provisional, 4 ephemeral.
            let status: isize = unsafe { msg_send![settings, authorizationStatus] };
            store(match status {
                0 => super::Permission::Unknown,
                1 => super::Permission::Refused,
                _ => super::Permission::Allowed,
            });
        });
        // SAFETY: the center copies the block and calls it once, on a queue of its own.
        unsafe {
            let _: () = msg_send![center(), getNotificationSettingsWithCompletionHandler: &*done];
        }
    }

    pub(super) fn ask_permission() {
        if !bundled() {
            return;
        }
        let done = block2::RcBlock::new(|granted: objc2::runtime::Bool, error: Id| {
            store(if granted.as_bool() { super::Permission::Allowed } else { super::Permission::Refused });
            if !error.is_null() {
                // SAFETY: the NSError the center hands the block; its description is copied.
                let why = unsafe {
                    let text: Id = msg_send![error, localizedDescription];
                    let utf8: *const c_char = if text.is_null() { std::ptr::null() } else { msg_send![text, UTF8String] };
                    if utf8.is_null() { String::new() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() }
                };
                eprintln!("inbox: the system didn't allow notifications: {why}");
            }
        });
        // UNAuthorizationOptionAlert (1 << 2): banners, no sound or badge (the app sets its own
        // Dock badge). SAFETY: the center copies the block and calls it once.
        unsafe {
            let _: () = msg_send![center(), requestAuthorizationWithOptions: 1usize << 2, completionHandler: &*done];
        }
    }

    pub(super) fn free_bytes(path: &std::path::Path) -> Option<u64> {
        let p = ns(&path.to_string_lossy());
        if p.is_null() {
            return None;
        }
        // SAFETY: an autoreleased file URL for the path, and its resource value for
        // NSURLVolumeAvailableCapacityForImportantUsageKey (an NSNumber, or nil); the error
        // pointer may be null.
        unsafe {
            let url: Id = msg_send![class!(NSURL), fileURLWithPath: p];
            if url.is_null() {
                return None;
            }
            let keys = ["NSURLVolumeAvailableCapacityForImportantUsageKey", "NSURLVolumeAvailableCapacityKey"];
            for key in keys {
                let k = ns(key);
                let list: Id = msg_send![class!(NSArray), arrayWithObject: k];
                let values: Id = msg_send![url, resourceValuesForKeys: list, error: std::ptr::null_mut::<Id>()];
                if values.is_null() {
                    continue;
                }
                let n: Id = msg_send![values, objectForKey: k];
                if !n.is_null() {
                    let v: i64 = msg_send![n, longLongValue];
                    if v >= 0 {
                        return Some(v as u64);
                    }
                }
            }
            None
        }
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecCodeCopySelf(flags: u32, code: *mut *mut std::ffi::c_void) -> i32;
        fn SecRequirementCreateWithString(text: *const std::ffi::c_void, flags: u32, requirement: *mut *mut std::ffi::c_void) -> i32;
        fn SecCodeCheckValidity(code: *mut std::ffi::c_void, flags: u32, requirement: *mut std::ffi::c_void) -> i32;
        fn SecCodeCopySigningInformation(code: *mut std::ffi::c_void, flags: u32, information: *mut *const std::ffi::c_void) -> i32;
        static kSecCodeInfoFlags: *const std::ffi::c_void;
        static kSecCodeInfoIdentifier: *const std::ffi::c_void;
        static kSecCodeInfoTeamIdentifier: *const std::ffi::c_void;
        static kSecCodeInfoUnique: *const std::ffi::c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(o: *const std::ffi::c_void);
        fn CFStringCreateWithCString(alloc: *const std::ffi::c_void, text: *const c_char, encoding: u32) -> *const std::ffi::c_void;
    }

    /// The main bundle is an .app whose identifier is the release's.
    pub(super) fn in_app_bundle() -> bool {
        // SAFETY: the main bundle's identifier and path, read and copied.
        unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let id: Id = msg_send![bundle, bundleIdentifier];
            let path: Id = msg_send![bundle, bundlePath];
            if id.is_null() || path.is_null() {
                return false;
            }
            let id_utf8: *const c_char = msg_send![id, UTF8String];
            let path_utf8: *const c_char = msg_send![path, UTF8String];
            !id_utf8.is_null() && !path_utf8.is_null() && CStr::from_ptr(id_utf8).to_bytes() == super::APP_ID.as_bytes() && CStr::from_ptr(path_utf8).to_string_lossy().ends_with(".app")
        }
    }

    pub(super) fn matches_requirement(requirement: &str) -> bool {
        let Ok(text) = std::ffi::CString::new(requirement) else { return false };
        // SAFETY: the Security framework's documented calls; every object created here (the
        // string, the requirement, the code) is released before returning. kCFStringEncodingUTF8
        // is 0x08000100; kSecCSDefaultFlags is 0.
        unsafe {
            let string = CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), 0x0800_0100);
            if string.is_null() {
                return false;
            }
            let mut requirement = std::ptr::null_mut();
            let made = SecRequirementCreateWithString(string, 0, &mut requirement);
            CFRelease(string);
            if made != 0 || requirement.is_null() {
                return false;
            }
            let mut code = std::ptr::null_mut();
            let ok = SecCodeCopySelf(0, &mut code) == 0 && !code.is_null() && SecCodeCheckValidity(code, 0, requirement) == 0;
            if !code.is_null() {
                CFRelease(code);
            }
            CFRelease(requirement);
            ok
        }
    }

    /// The process's own signature when it is valid, ad hoc, has no team and is identified
    /// me.kainoa.aplos: its code directory hash and the main bundle's folder.
    pub(super) fn adhoc() -> Option<super::AdHoc> {
        // SAFETY: the Security framework's documented calls. The code and its information
        // dictionary are released before returning; the dictionary is toll-free bridged to
        // NSDictionary and its values to NSNumber, NSString and NSData, each read and copied while
        // the dictionary lives. kSecCSSigningInformation is 1 << 1 (the flags and the team come
        // with it; the identifier and the hash always do); kSecCodeSignatureAdhoc is 0x0002.
        unsafe {
            let mut code = std::ptr::null_mut();
            if SecCodeCopySelf(0, &mut code) != 0 || code.is_null() {
                return None;
            }
            let mut info: *const std::ffi::c_void = std::ptr::null();
            let read = SecCodeCheckValidity(code, 0, std::ptr::null_mut()) == 0 && SecCodeCopySigningInformation(code, 1 << 1, &mut info) == 0 && !info.is_null();
            CFRelease(code);
            if !read {
                return None;
            }
            let info = info as Id;
            let flags: Id = msg_send![info, objectForKey: kSecCodeInfoFlags as Id];
            let adhoc = !flags.is_null() && {
                let f: u32 = msg_send![flags, unsignedIntValue];
                f & 0x0002 != 0
            };
            let team: Id = msg_send![info, objectForKey: kSecCodeInfoTeamIdentifier as Id];
            let id: Id = msg_send![info, objectForKey: kSecCodeInfoIdentifier as Id];
            let identified = text(id) == super::APP_ID;
            let unique: Id = msg_send![info, objectForKey: kSecCodeInfoUnique as Id];
            let mut cdhash = String::new();
            if !unique.is_null() {
                let len: usize = msg_send![unique, length];
                let bytes: *const std::ffi::c_void = msg_send![unique, bytes];
                if !bytes.is_null() {
                    for b in std::slice::from_raw_parts(bytes.cast::<u8>(), len) {
                        cdhash.push_str(&format!("{b:02x}"));
                    }
                }
            }
            CFRelease(info.cast_const().cast());
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let path: Id = msg_send![bundle, bundlePath];
            let path = text(path);
            (adhoc && team.is_null() && identified && !cdhash.is_empty() && !path.is_empty()).then(|| super::AdHoc { cdhash, bundle: path.into() })
        }
    }

    pub(super) fn post_wake_for_test() {
        let name = ns("NSWorkspaceDidWakeNotification");
        if name.is_null() || !main_thread() {
            return;
        }
        // SAFETY: main thread; NSWorkspace's own notification center, a live name, no object.
        unsafe {
            let workspace: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let center: Id = msg_send![workspace, notificationCenter];
            let nil: Id = std::ptr::null_mut();
            let _: () = msg_send![center, postNotificationName: name, object: nil];
        }
    }

    pub(super) fn on_wake(f: impl Fn() + 'static) {
        let name = ns("NSWorkspaceDidWakeNotification");
        if name.is_null() {
            return;
        }
        let block = block2::RcBlock::new(move |_note: Id| f());
        // SAFETY: main thread; NSWorkspace's own notification center copies the block and calls
        // it on the main queue. The observer token it returns is kept for the process's life.
        unsafe {
            let workspace: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let center: Id = msg_send![workspace, notificationCenter];
            let queue: Id = msg_send![class!(NSOperationQueue), mainQueue];
            let token: Id = msg_send![center, addObserverForName: name, object: std::ptr::null_mut::<AnyObject>(), queue: queue, usingBlock: &*block];
            std::mem::forget(objc2::rc::Retained::retain(token));
        }
    }

    fn main_app_service() -> Id {
        if !bundled() {
            return std::ptr::null_mut();
        }
        let Some(class) = objc2::runtime::AnyClass::get("SMAppService") else { return std::ptr::null_mut() };
        // SAFETY: SMAppService (macOS 13) is linked; mainAppService is the app itself.
        unsafe { msg_send![class, mainAppService] }
    }

    pub(super) fn login_item() -> super::LoginItem {
        objc2::rc::autoreleasepool(|_| read_login_item())
    }

    fn read_login_item() -> super::LoginItem {
        let service = main_app_service();
        if service.is_null() {
            return super::LoginItem::Unavailable;
        }
        // SAFETY: SMAppServiceStatus is an NSInteger: 0 not registered, 1 enabled, 2 requires
        // approval, 3 not found.
        let status: isize = unsafe { msg_send![service, status] };
        match status {
            1 => super::LoginItem::On,
            2 => super::LoginItem::NeedsApproval,
            _ => super::LoginItem::Off,
        }
    }

    pub(super) fn set_login_item(on: bool) -> Result<super::LoginItem, String> {
        objc2::rc::autoreleasepool(|_| write_login_item(on))
    }

    fn write_login_item(on: bool) -> Result<super::LoginItem, String> {
        let service = main_app_service();
        if service.is_null() {
            return Err("Opening at login needs the app in its bundle.".to_owned());
        }
        let mut error: Id = std::ptr::null_mut();
        // SAFETY: the documented register/unregister calls with an NSError out-pointer; its
        // description is read and copied when the call failed.
        unsafe {
            let ok: bool = if on { msg_send![service, registerAndReturnError: &mut error] } else { msg_send![service, unregisterAndReturnError: &mut error] };
            if !ok && !error.is_null() {
                let text: Id = msg_send![error, localizedDescription];
                let utf8: *const c_char = if text.is_null() { std::ptr::null() } else { msg_send![text, UTF8String] };
                let why = if utf8.is_null() { "The system refused.".to_owned() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() };
                return Err(why);
            }
        }
        Ok(read_login_item())
    }

    /// An NSString path with symlinks resolved and `..`, `.` and duplicate slashes folded, so
    /// two paths to the same app compare equal.
    unsafe fn canonical(path: Id) -> Option<String> {
        if path.is_null() {
            return None;
        }
        // SAFETY: a live NSString path; the resolved copy is autoreleased and read within the
        // caller's pool.
        unsafe {
            let resolved: Id = msg_send![path, stringByResolvingSymlinksInPath];
            string(resolved)
        }
    }

    pub(super) fn mail_links() -> super::MailLinks {
        if !bundled() {
            return super::MailLinks::Unknown;
        }
        objc2::rc::autoreleasepool(|_| read_mail_links())
    }

    fn read_mail_links() -> super::MailLinks {
        let address = ns("mailto:someone@example.com");
        if address.is_null() {
            return super::MailLinks::Unknown;
        }
        // SAFETY: an NSURL for the link, the workspace's answer for the app that opens it (an NSURL
        // or nil), and that app's path, its name and the main bundle's path, all read and copied
        // inside the caller's pool.
        unsafe {
            let link: Id = msg_send![class!(NSURL), URLWithString: address];
            if link.is_null() {
                return super::MailLinks::Unknown;
            }
            let workspace: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let app: Id = msg_send![workspace, URLForApplicationToOpenURL: link];
            if app.is_null() {
                return super::MailLinks::Unknown;
            }
            let path: Id = msg_send![app, path];
            if path.is_null() {
                return super::MailLinks::Unknown;
            }
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let ours: Id = msg_send![bundle, bundlePath];
            if let (Some(path), Some(ours)) = (canonical(path), canonical(ours))
                && path == ours
            {
                return super::MailLinks::Inbox;
            }
            let manager: Id = msg_send![class!(NSFileManager), defaultManager];
            let Some(name) = string(msg_send![manager, displayNameAtPath: path]) else { return super::MailLinks::Unknown };
            let name = name.strip_suffix(".app").unwrap_or(&name);
            if name.is_empty() {
                return super::MailLinks::Unknown;
            }
            super::MailLinks::Other(name.to_owned())
        }
    }

    pub(super) fn use_for_mail_links(done: impl Fn(super::MailLinks) + Send + Sync + 'static) {
        objc2::rc::autoreleasepool(|_| write_mail_links(done))
    }

    fn write_mail_links(done: impl Fn(super::MailLinks) + Send + Sync + 'static) {
        if !bundled() {
            done(super::MailLinks::Unknown);
            return;
        }
        let scheme = ns("mailto");
        // SAFETY: the main bundle's URL and NSWorkspace's shared instance, both live; the selector
        // is the macOS 12 call that sets the app for a scheme.
        let (workspace, app, modern) = unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let app: Id = msg_send![bundle, bundleURL];
            let workspace: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let modern: bool = msg_send![workspace, respondsToSelector: sel!(setDefaultApplicationAtURL:toOpenURLsWithScheme:completionHandler:)];
            (workspace, app, modern)
        };
        if !modern || app.is_null() || scheme.is_null() {
            done(mail_links());
            return;
        }
        let block = block2::RcBlock::new(move |_error: Id| done(mail_links()));
        // SAFETY: the workspace copies the block and calls it once, on a queue of its own, with the
        // NSError (or nil); the body reads the system again from there.
        unsafe {
            let _: () = msg_send![workspace, setDefaultApplicationAtURL: app, toOpenURLsWithScheme: scheme, completionHandler: &*block];
        }
    }

    pub(super) fn open_notification_settings() {
        let id = info_bundle_id().unwrap_or_default();
        let url = ns(&format!("x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={id}"));
        if url.is_null() {
            return;
        }
        // SAFETY: an NSURL made from a valid string (or nil, checked), opened by the workspace.
        unsafe {
            let url: Id = msg_send![class!(NSURL), URLWithString: url];
            if url.is_null() {
                return;
            }
            let workspace: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let _: bool = msg_send![workspace, openURL: url];
        }
    }

    fn info_bundle_id() -> Option<String> {
        // SAFETY: the main bundle's identifier, copied.
        unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let id: Id = msg_send![bundle, bundleIdentifier];
            if id.is_null() {
                return None;
            }
            let utf8: *const c_char = msg_send![id, UTF8String];
            (!utf8.is_null()).then(|| CStr::from_ptr(utf8).to_string_lossy().into_owned())
        }
    }

    pub(super) fn open_login_items() {
        let Some(class) = objc2::runtime::AnyClass::get("SMAppService") else { return };
        // SAFETY: a class method that opens System Settings at Login Items.
        unsafe {
            let _: () = msg_send![class, openSystemSettingsLoginItems];
        }
    }

    fn main_thread() -> bool {
        // SAFETY: a class method readable from any thread.
        unsafe { msg_send![class!(NSThread), isMainThread] }
    }

    pub(super) fn alert(message: &str, detail: &str) {
        if !main_thread() {
            return;
        }
        let (message, detail) = (ns(message), ns(detail));
        if message.is_null() || detail.is_null() {
            return;
        }
        // SAFETY: main thread; a new alert, shown modally, released when `alert` drops.
        unsafe {
            let alert: objc2::rc::Retained<AnyObject> = objc2::msg_send_id![class!(NSAlert), new];
            let _: () = msg_send![&*alert, setMessageText: message];
            let _: () = msg_send![&*alert, setInformativeText: detail];
            let _: () = msg_send![app(), activateIgnoringOtherApps: true];
            let _: isize = msg_send![&*alert, runModal];
        }
    }

    pub(super) fn ask(message: &str, detail: &str, buttons: &[&str]) -> Option<usize> {
        if !main_thread() {
            return None;
        }
        let (message, detail) = (ns(message), ns(detail));
        if message.is_null() || detail.is_null() {
            return None;
        }
        // SAFETY: main thread; the shared application (made here if the run loop hasn't started),
        // a regular activation policy (0) so the alert can come to the front, and a new alert,
        // shown modally and released when `alert` drops. NSAlertFirstButtonReturn is 1000.
        unsafe {
            let app = app();
            let _: bool = msg_send![app, setActivationPolicy: 0isize];
            let _: () = msg_send![app, activateIgnoringOtherApps: true];
            let alert: objc2::rc::Retained<AnyObject> = objc2::msg_send_id![class!(NSAlert), new];
            let _: () = msg_send![&*alert, setMessageText: message];
            let _: () = msg_send![&*alert, setInformativeText: detail];
            for (i, b) in buttons.iter().enumerate() {
                let title = ns(b);
                if !title.is_null() {
                    let button: Id = msg_send![&*alert, addButtonWithTitle: title];
                    // Escape is Quit (or Cancel) where it isn't the default button.
                    if i > 0 && (*b == "Quit" || *b == "Cancel") && !button.is_null() {
                        let _: () = msg_send![button, setKeyEquivalent: ns("\u{1b}")];
                    }
                }
            }
            // A debug build's way to see the alert as drawn where the screen can't be captured
            // (a locked test Mac): INBOX_TEST_ALERT_PNG=path draws its window into a PNG there
            // ("{n}" in it: the alert's number, from 1), off screen, and answers without showing
            // it: the first button, or the next of INBOX_TEST_ALERT_ANSWERS (button numbers
            // from 0, by commas).
            if cfg!(debug_assertions)
                && let Some(path) = std::env::var("INBOX_TEST_ALERT_PNG").ok().filter(|p| !p.is_empty())
            {
                static SHOWN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let n = SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let path = path.replace("{n}", &(n + 1).to_string());
                let answer = std::env::var("INBOX_TEST_ALERT_ANSWERS").ok().and_then(|a| a.split(',').nth(n).and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                eprintln!("inbox: alert {}: {} [{}] -> {}", n + 1, text(message), buttons.join(" | "), buttons.get(answer).copied().unwrap_or("?"));
                let _: () = msg_send![&*alert, layout];
                let window: Id = msg_send![&*alert, window];
                let view: Id = if window.is_null() { std::ptr::null_mut() } else { msg_send![window, contentView] };
                if !view.is_null() {
                    let aqua: Id = msg_send![class!(NSAppearance), appearanceNamed: ns("NSAppearanceNameAqua")];
                    let _: () = msg_send![window, setAppearance: aqua];
                    let bounds: Rect = msg_send![view, bounds];
                    let rep: Id = msg_send![view, bitmapImageRepForCachingDisplayInRect: bounds];
                    if !rep.is_null() {
                        let _: () = msg_send![view, cacheDisplayInRect: bounds, toBitmapImageRep: rep];
                        let props: Id = msg_send![class!(NSDictionary), dictionary];
                        // NSBitmapImageFileTypePNG is 4.
                        let data: Id = msg_send![rep, representationUsingType: 4usize, properties: props];
                        let file = ns(&path);
                        if !data.is_null() && !file.is_null() {
                            let _: bool = msg_send![data, writeToFile: file, atomically: true];
                        }
                    }
                }
                return Some(answer);
            }
            let chosen: isize = msg_send![&*alert, runModal];
            usize::try_from(chosen - 1000).ok().filter(|i| *i < buttons.len().max(1))
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: f64,
        y: f64,
    }

    // SAFETY: the layout of CGPoint.
    unsafe impl objc2::Encode for Point {
        const ENCODING: objc2::Encoding = objc2::Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }

    pub(super) fn press_command_key(key: char, key_code: u16, shift: bool) -> bool {
        let typed = if shift { key.to_ascii_uppercase() } else { key };
        let chars = ns(&typed.to_string());
        if chars.is_null() {
            return false;
        }
        // NSEventModifierFlagCommand (1 << 20), Shift (1 << 17); NSEventTypeKeyDown 10, KeyUp 11.
        let flags: usize = (1 << 20) | if shift { 1 << 17 } else { 0 };
        // SAFETY: main thread (a menu action); the key window and its first responder are live;
        // the made-up events are autoreleased and used before control returns to AppKit.
        unsafe {
            let window: Id = msg_send![app(), keyWindow];
            if window.is_null() {
                return false;
            }
            let responder: Id = msg_send![window, firstResponder];
            if responder.is_null() {
                return false;
            }
            let number: isize = msg_send![window, windowNumber];
            let info: Id = msg_send![class!(NSProcessInfo), processInfo];
            let time: f64 = msg_send![info, systemUptime];
            let event = |kind: usize, flags: usize| -> Id {
                msg_send![class!(NSEvent), keyEventWithType: kind, location: Point { x: 0.0, y: 0.0 }, modifierFlags: flags, timestamp: time, windowNumber: number, context: std::ptr::null_mut::<AnyObject>(), characters: chars, charactersIgnoringModifiers: chars, isARepeat: false, keyCode: key_code]
            };
            let down = event(10, flags);
            let up = event(11, 0);
            if down.is_null() || up.is_null() {
                return false;
            }
            let _: () = msg_send![responder, keyDown: down];
            let _: () = msg_send![responder, keyUp: up];
            true
        }
    }
}

#[cfg(test)]
mod spot_tests {
    use super::*;

    /// A MacBook's screen less its menu bar (y goes up).
    const ROOM: [f64; 4] = [0.0, 0.0, 1512.0, 949.0];

    #[test]
    fn a_window_where_center_puts_it_is_unmoved_and_a_dragged_one_isnt() {
        // Measured: 256, 93 from the top, under a menu bar of 33.
        let centred = spot([256.0, 982.0 - 93.0 - 700.0, 1000.0, 700.0], ROOM);
        assert_eq!((centred.centred, centred.size, centred.room), (true, (1000.0, 700.0), (1512.0, 949.0)));
        // Grown from the first run's smaller steps, its top left kept.
        assert!(spot([296.0, 982.0 - 125.0 - 700.0, 1000.0, 700.0], ROOM).centred);
        assert!(!spot([20.0, 82.0, 1000.0, 700.0], ROOM).centred);
        assert!(!spot([256.0, 0.0, 1000.0, 700.0], ROOM).centred);
    }

    #[test]
    fn a_second_screen_is_measured_by_itself() {
        let second = [1512.0, -200.0, 1920.0, 1055.0];
        let on = spot([1512.0 + 460.0, -200.0 + 1055.0 - 88.75 - 700.0, 1000.0, 700.0], second);
        assert_eq!((on.centred, on.room), (true, (1920.0, 1055.0)));
    }
}
