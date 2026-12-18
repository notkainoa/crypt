//! macOS `UNUserNotificationCenter` notifications with explicit categories and background dropdown
//! actions for ordinary mail, sign-in verification codes, and verified magic sign-in links.
//!
//! All categories are registered together in a single `setNotificationCategories:` call so posting
//! one category never clobbers another across GCD threads. Action buttons use
//! `UNNotificationActionOptions = 0` (background — never yanking app focus):
//! - `signin_code`: **Copy code** (copies directly to `NSPasteboard`) + **Mark Done**
//! - `signin_link`: **Open sign-in link** (validates strict `https://` URL and opens via
//!   `NSWorkspace`) + **Mark Done**
//! - `mail`: **Mark Done** + **Mark as Read**
//!
//! macOS only permits `UNUserNotificationCenter` inside a bundled `.app` with a bundle identifier;
//! outside a bundle (e.g. raw `cargo run` binaries or tests), `available()` is `false` and posting
//! is a safe no-op.

use std::sync::{Mutex, OnceLock};

/// Notification category identifiers registered with `UNUserNotificationCenter`.
pub const CATEGORY_SIGNIN_CODE: &str = "signin_code";
pub const CATEGORY_SIGNIN_CODE_READ: &str = "signin_code_read";
pub const CATEGORY_SIGNIN_CODE_ONLY: &str = "signin_code_only";
pub const CATEGORY_SIGNIN_LINK: &str = "signin_link";
pub const CATEGORY_SIGNIN_LINK_READ: &str = "signin_link_read";
pub const CATEGORY_SIGNIN_LINK_ONLY: &str = "signin_link_only";
pub const CATEGORY_MAIL: &str = "mail";
pub const CATEGORY_MAIL_ARCHIVE: &str = "mail_archive";
pub const CATEGORY_MAIL_READ: &str = "mail_read";

/// Action identifiers delivered in `UNNotificationResponse.actionIdentifier`.
pub const ACTION_COPY_CODE: &str = "copy_code";
pub const ACTION_OPEN_SIGNIN_LINK: &str = "open_signin_link";
pub const ACTION_ARCHIVE: &str = "archive";
pub const ACTION_MARK_READ: &str = "read";

/// `userInfo` dictionary keys stored on `UNMutableNotificationContent`.
pub const INFO_ACCOUNT: &str = "account";
pub const INFO_THREAD: &str = "thread";
pub const INFO_SIGNIN_CODE: &str = "signin_code";
pub const INFO_SIGNIN_LINK: &str = "signin_link";

/// Maximum accepted URL length for a sign-in link.
const MAX_SIGNIN_URL_LEN: usize = 2048;

/// Category definitions registered with `UNUserNotificationCenter`: `(category_id, &[(action_id, title)])`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) const CATEGORY_DEFS: &[(&str, &[(&str, &str)])] = &[
    (CATEGORY_SIGNIN_CODE, &[(ACTION_COPY_CODE, "Copy code"), (ACTION_ARCHIVE, "Mark Done")]),
    (CATEGORY_SIGNIN_CODE_READ, &[(ACTION_COPY_CODE, "Copy code"), (ACTION_MARK_READ, "Mark as Read")]),
    (CATEGORY_SIGNIN_CODE_ONLY, &[(ACTION_COPY_CODE, "Copy code")]),
    (CATEGORY_SIGNIN_LINK, &[(ACTION_OPEN_SIGNIN_LINK, "Open sign-in link"), (ACTION_ARCHIVE, "Mark Done")]),
    (CATEGORY_SIGNIN_LINK_READ, &[(ACTION_OPEN_SIGNIN_LINK, "Open sign-in link"), (ACTION_MARK_READ, "Mark as Read")]),
    (CATEGORY_SIGNIN_LINK_ONLY, &[(ACTION_OPEN_SIGNIN_LINK, "Open sign-in link")]),
    (CATEGORY_MAIL, &[(ACTION_ARCHIVE, "Mark Done"), (ACTION_MARK_READ, "Mark as Read")]),
    (CATEGORY_MAIL_ARCHIVE, &[(ACTION_ARCHIVE, "Mark Done")]),
    (CATEGORY_MAIL_READ, &[(ACTION_MARK_READ, "Mark as Read")]),
];

/// Chooses the registered category identifier for an ordinary mail notification.
pub fn mail_category(can_archive: bool, can_read: bool) -> Option<&'static str> {
    match (can_archive, can_read) {
        (true, true) => Some(CATEGORY_MAIL),
        (true, false) => Some(CATEGORY_MAIL_ARCHIVE),
        (false, true) => Some(CATEGORY_MAIL_READ),
        (false, false) => None,
    }
}

/// Chooses the registered category identifier for a sign-in code notification.
pub fn signin_code_category(can_archive: bool, can_read: bool) -> &'static str {
    if can_archive {
        CATEGORY_SIGNIN_CODE
    } else if can_read {
        CATEGORY_SIGNIN_CODE_READ
    } else {
        CATEGORY_SIGNIN_CODE_ONLY
    }
}

/// Chooses the registered category identifier for a sign-in link notification.
pub fn signin_link_category(can_archive: bool, can_read: bool) -> &'static str {
    if can_archive {
        CATEGORY_SIGNIN_LINK
    } else if can_read {
        CATEGORY_SIGNIN_LINK_READ
    } else {
        CATEGORY_SIGNIN_LINK_ONLY
    }
}

/// One notification to post to `UNUserNotificationCenter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notification {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    pub category: Option<String>,
    pub info: Vec<(String, String)>,
}

impl Notification {
    /// Posting another notification with the same `id` replaces the existing one.
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self { id: id.into(), title: title.into(), ..Default::default() }
    }

    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        let s = subtitle.into();
        self.subtitle = (!s.is_empty()).then_some(s);
        self
    }

    pub fn body(mut self, body: impl Into<String>) -> Self {
        self.body = body.into();
        self
    }

    pub fn category(mut self, category: impl Into<String>) -> Self {
        let c = category.into();
        self.category = (!c.is_empty()).then_some(c);
        self
    }

    pub fn info(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.info.push((key.into(), value.into()));
        self
    }
}

/// A notification response delivered when the user clicks a banner or one of its dropdown actions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Click {
    pub id: String,
    pub category: Option<String>,
    pub action: Option<String>,
    pub info: Vec<(String, String)>,
    /// True when the macOS notification delegate already copied `signin_code` to `NSPasteboard`.
    pub copied_in_delegate: bool,
    /// True when the macOS notification delegate already opened the verified `signin_link` URL.
    pub opened_in_delegate: bool,
}

impl Click {
    /// Looks up a string value stored in `userInfo`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.info.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// The dropdown action identifier, or `None` for a default tap on the notification itself.
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }
}

/// Strict security guard for sign-in URLs before opening externally:
/// - Strictly `https://` scheme (no `http:`, `javascript:`, `file:`, `data:`, custom schemes)
/// - At most 2,048 bytes and no ASCII whitespace or control characters
/// - No embedded credentials or `@` spoofing in the authority
/// - No IPv4 / IPv6 literal hosts, no `localhost` / `.local` / `.internal`
/// - Valid DNS host labels with a public-style alphabetic TLD (or punycode `xn--...`)
pub fn is_safe_signin_url(url: &str) -> bool {
    if url.is_empty() || url.len() > MAX_SIGNIN_URL_LEN || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('[') || authority.contains(']') || authority.contains('\\') {
        return false;
    }
    let host = match authority.split_once(':') {
        Some((h, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            match port.parse::<u16>() {
                Ok(p) if p > 0 => h,
                _ => return false,
            }
        }
        None => authority,
    };
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.len() > 253 {
        return false;
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return false;
    }
    let low = host.to_ascii_lowercase();
    if low == "localhost" || low.ends_with(".localhost") || low.ends_with(".local") || low.ends_with(".internal") {
        return false;
    }
    let labels: Vec<&str> = low.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
            return false;
        }
        if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-') {
            return false;
        }
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    let ascii_tld = tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic());
    let punycode_tld = tld.starts_with("xn--") && tld.len() >= 6;
    ascii_tld || punycode_tld
}

/// Executes immediate background side effects for sign-in notification dropdown actions
/// (`copy_code` and `open_signin_link`) while enforcing [`is_safe_signin_url`].
pub(crate) fn apply_delegate_action(click: &mut Click, copy_fn: impl FnOnce(&str) -> bool, open_fn: impl FnOnce(&str) -> bool) {
    match click.action.as_deref() {
        Some(ACTION_COPY_CODE) => {
            if let Some(code) = click.get(INFO_SIGNIN_CODE).filter(|c| !c.is_empty()) {
                click.copied_in_delegate = copy_fn(code);
            }
        }
        Some(ACTION_OPEN_SIGNIN_LINK) => {
            if let Some(url) = click.get(INFO_SIGNIN_LINK).filter(|u| is_safe_signin_url(u)) {
                click.opened_in_delegate = open_fn(url);
            }
        }
        _ => {}
    }
}

type Handler = Box<dyn Fn(Click) + Send + Sync>;

fn handler() -> &'static Mutex<Option<Handler>> {
    static HANDLER: OnceLock<Mutex<Option<Handler>>> = OnceLock::new();
    HANDLER.get_or_init(|| Mutex::new(None))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn deliver(click: Click) {
    if let Some(f) = handler().lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        f(click);
    }
}

/// Whether this process can post macOS user notifications (runs inside a `.app` bundle with a
/// bundle identifier).
pub fn available() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::bundled()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Copies `text` directly to the macOS general pasteboard (`NSPasteboard`).
pub fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::copy_to_clipboard(text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = text;
        false
    }
}

/// Opens `url` in the default browser via `NSWorkspace` ONLY if it passes [`is_safe_signin_url`].
pub fn open_https_url(url: &str) -> bool {
    if !is_safe_signin_url(url) {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        mac::open_url(url)
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Registers notification categories and posts `n` to `UNUserNotificationCenter`.
/// Returns `false` when not running from a `.app` bundle.
pub fn post(n: &Notification) -> bool {
    if !available() {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        mac::post(n.clone());
        true
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = n;
        false
    }
}

/// Removes delivered and pending notifications with these identifiers from Notification Center.
pub fn remove(ids: &[&str]) {
    if ids.is_empty() || !available() {
        return;
    }
    #[cfg(target_os = "macos")]
    mac::remove(ids);
}

/// Installs the `UNUserNotificationCenterDelegate`, registers all notification categories, and
/// routes notification responses to `f`.
pub fn on_click(f: impl Fn(Click) + Send + Sync + 'static) {
    *handler().lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    #[cfg(target_os = "macos")]
    if available() {
        mac::install_delegate();
    }
}

/// Whether the app is currently active with a key window in front.
pub fn app_focused() -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::app_focused()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Brings the app's main window to the front and activates the application.
pub fn bring_to_front() {
    #[cfg(target_os = "macos")]
    mac::bring_to_front();
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use std::ffi::{CStr, CString, c_char};
    use std::sync::Once;

    use block2::{Block, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel};
    use objc2::{class, msg_send, msg_send_id, sel};

    use super::{CATEGORY_DEFS, Click, Notification, apply_delegate_action};

    type Id = *mut AnyObject;

    #[link(name = "UserNotifications", kind = "framework")]
    unsafe extern "C" {}

    // UNAuthorizationOptionAlert: banners only (silent; app manages its own Dock badge).
    const AUTH_ALERT: usize = 1 << 2;
    // UNNotificationPresentationOptionList | UNNotificationPresentationOptionBanner.
    const PRESENT_LIST_BANNER: usize = (1 << 3) | (1 << 4);
    const DISMISS_ACTION: &str = "com.apple.UNNotificationDismissActionIdentifier";
    const DEFAULT_ACTION: &str = "com.apple.UNNotificationDefaultActionIdentifier";

    pub(super) fn bundled() -> bool {
        // SAFETY: reads the main bundle's identifier and path on any thread.
        unsafe {
            let bundle: Id = msg_send![class!(NSBundle), mainBundle];
            let id: Id = msg_send![bundle, bundleIdentifier];
            let path: Id = msg_send![bundle, bundlePath];
            !id.is_null() && string(path).is_some_and(|p| p.ends_with(".app"))
        }
    }

    unsafe fn center() -> Id {
        // SAFETY: only called when `bundled()` is true.
        unsafe { msg_send![class!(UNUserNotificationCenter), currentNotificationCenter] }
    }

    unsafe fn ns(s: &str) -> Id {
        let c = CString::new(s.replace('\0', "")).unwrap_or_default();
        // SAFETY: valid NUL-terminated UTF-8 string passed to NSString.
        unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
    }

    unsafe fn string(s: Id) -> Option<String> {
        if s.is_null() {
            return None;
        }
        // SAFETY: caller passes a valid NSString pointer; UTF8String is copied immediately.
        unsafe {
            let utf8: *const c_char = msg_send![s, UTF8String];
            (!utf8.is_null()).then(|| CStr::from_ptr(utf8).to_string_lossy().into_owned())
        }
    }

    /// Registers all notification categories once in a single NSSet so no category ever clobbers
    /// another across dispatch queues.
    pub(super) fn ensure_categories() {
        static REGISTERED: Once = Once::new();
        REGISTERED.call_once(|| {
            objc2::rc::autoreleasepool(|_| {
                // SAFETY: `bundled()` was checked by callers; builds UNNotificationAction and
                // UNNotificationCategory objects with options = 0 (background) and registers them.
                unsafe {
                    let empty: Id = msg_send![class!(NSArray), array];
                    let mut categories: Vec<Id> = Vec::with_capacity(CATEGORY_DEFS.len());
                    for (cat_id, actions) in CATEGORY_DEFS {
                        let made: Vec<Id> = actions
                            .iter()
                            .map(|(act_id, title)| {
                                // Options 0: background action — never brings app to foreground.
                                msg_send![
                                    class!(UNNotificationAction),
                                    actionWithIdentifier: ns(act_id),
                                    title: ns(title),
                                    options: 0usize
                                ]
                            })
                            .collect();
                        let array: Id = msg_send![class!(NSArray), arrayWithObjects: made.as_ptr(), count: made.len()];
                        let category: Id = msg_send![
                            class!(UNNotificationCategory),
                            categoryWithIdentifier: ns(cat_id),
                            actions: array,
                            intentIdentifiers: empty,
                            options: 0usize
                        ];
                        if !category.is_null() {
                            categories.push(category);
                        }
                    }
                    let set: Id = msg_send![class!(NSSet), setWithObjects: categories.as_ptr(), count: categories.len()];
                    let _: () = msg_send![center(), setNotificationCategories: set];
                }
            });
        });
    }

    pub(super) fn post(n: Notification) {
        ensure_categories();
        let done = RcBlock::new(move |granted: Bool, _error: Id| {
            if granted.as_bool() {
                // SAFETY: granted by UNUserNotificationCenter in a bundled app.
                unsafe { add(&n) };
            }
        });
        // SAFETY: center copies the completion handler block.
        unsafe {
            let _: () = msg_send![center(), requestAuthorizationWithOptions: AUTH_ALERT, completionHandler: &*done];
        }
    }

    unsafe fn add(n: &Notification) {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: constructs UNMutableNotificationContent and submits UNNotificationRequest.
            unsafe {
                let content: Retained<AnyObject> = msg_send_id![class!(UNMutableNotificationContent), new];
                let ptr = Retained::as_ptr(&content).cast_mut();
                let _: () = msg_send![ptr, setTitle: ns(&n.title)];
                if let Some(subtitle) = &n.subtitle {
                    let _: () = msg_send![ptr, setSubtitle: ns(subtitle)];
                }
                let _: () = msg_send![ptr, setBody: ns(&n.body)];
                let _: () = msg_send![ptr, setUserInfo: dictionary(&n.info)];
                if let Some(category) = &n.category {
                    let _: () = msg_send![ptr, setCategoryIdentifier: ns(category)];
                }
                let request: Id = msg_send![
                    class!(UNNotificationRequest),
                    requestWithIdentifier: ns(&n.id),
                    content: ptr,
                    trigger: std::ptr::null::<AnyObject>()
                ];
                let _: () = msg_send![
                    center(),
                    addNotificationRequest: request,
                    withCompletionHandler: std::ptr::null::<Block<dyn Fn(Id)>>()
                ];
            }
        });
    }

    unsafe fn dictionary(info: &[(String, String)]) -> Id {
        // SAFETY: builds an autoreleased NSDictionary of NSString keys and values.
        unsafe {
            let keys: Vec<Id> = info.iter().map(|(k, _)| ns(k)).collect();
            let values: Vec<Id> = info.iter().map(|(_, v)| ns(v)).collect();
            msg_send![
                class!(NSDictionary),
                dictionaryWithObjects: values.as_ptr(),
                forKeys: keys.as_ptr(),
                count: info.len()
            ]
        }
    }

    pub(super) fn remove(ids: &[&str]) {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: passes an NSArray of NSString identifiers to the center.
            unsafe {
                let items: Vec<Id> = ids.iter().map(|id| ns(id)).collect();
                let array: Id = msg_send![class!(NSArray), arrayWithObjects: items.as_ptr(), count: items.len()];
                let c = center();
                let _: () = msg_send![c, removeDeliveredNotificationsWithIdentifiers: array];
                let _: () = msg_send![c, removePendingNotificationRequestsWithIdentifiers: array];
            }
        });
    }

    pub(super) fn copy_to_clipboard(text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: writes plain UTF-8 text to NSPasteboard.generalPasteboard.
            unsafe {
                let pb: Id = msg_send![class!(NSPasteboard), generalPasteboard];
                if pb.is_null() {
                    return false;
                }
                let _: isize = msg_send![pb, clearContents];
                let value = ns(text);
                let kind = ns("public.utf8-plain-text");
                if value.is_null() || kind.is_null() {
                    return false;
                }
                msg_send![pb, setString: value, forType: kind]
            }
        })
    }

    pub(super) fn open_url(url: &str) -> bool {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: creates an NSURL from a pre-validated https:// string and opens via NSWorkspace.
            unsafe {
                let s = ns(url);
                if s.is_null() {
                    return false;
                }
                let nsurl: Id = msg_send![class!(NSURL), URLWithString: s];
                if nsurl.is_null() {
                    return false;
                }
                let workspace: Id = msg_send![class!(NSWorkspace), sharedWorkspace];
                if workspace.is_null() {
                    return false;
                }
                msg_send![workspace, openURL: nsurl]
            }
        })
    }

    /// Parses a `UNNotificationResponse` into a `Click`, or `None` if the user dismissed it.
    unsafe fn parse_response(response: Id) -> Option<Click> {
        // SAFETY: `response` is a live UNNotificationResponse delivered by UNUserNotificationCenter.
        unsafe {
            let raw_action = string(msg_send![response, actionIdentifier]);
            if raw_action.as_deref() == Some(DISMISS_ACTION) {
                return None;
            }
            let action = raw_action.filter(|a| a != DEFAULT_ACTION && !a.starts_with("com.apple.UNNotification"));

            let notification: Id = msg_send![response, notification];
            let request: Id = msg_send![notification, request];
            let id = string(msg_send![request, identifier]).unwrap_or_default();
            let content: Id = msg_send![request, content];
            let category = string(msg_send![content, categoryIdentifier]).filter(|c| !c.is_empty());
            let info: Id = msg_send![content, userInfo];
            let mut pairs = Vec::new();
            if !info.is_null() {
                let keys: Id = msg_send![info, allKeys];
                let n: usize = msg_send![keys, count];
                for i in 0..n {
                    let key: Id = msg_send![keys, objectAtIndex: i];
                    let value: Id = msg_send![info, objectForKey: key];
                    let is_string = |o: Id| -> bool { msg_send![o, isKindOfClass: class!(NSString)] };
                    if !key.is_null() && is_string(key) && !value.is_null() && is_string(value) {
                        pairs.push((string(key).unwrap_or_default(), string(value).unwrap_or_default()));
                    }
                }
                pairs.sort();
            }
            Some(Click {
                id,
                category,
                action,
                info: pairs,
                copied_in_delegate: false,
                opened_in_delegate: false,
            })
        }
    }

    extern "C" fn did_receive(_this: Id, _cmd: Sel, _center: Id, response: Id, done: &Block<dyn Fn()>) {
        // SAFETY: response is a live UNNotificationResponse from the system delegate callback.
        let click = objc2::rc::autoreleasepool(|_| unsafe { parse_response(response) });
        if let Some(mut click) = click {
            apply_delegate_action(&mut click, copy_to_clipboard, open_url);
            super::deliver(click);
        }
        done.call(());
    }

    extern "C" fn will_present(_this: Id, _cmd: Sel, _center: Id, _notification: Id, done: &Block<dyn Fn(usize)>) {
        done.call((PRESENT_LIST_BANNER,));
    }

    fn delegate_class() -> Option<&'static AnyClass> {
        const NAME: &str = "InboxMacNotificationDelegate";
        if let Some(c) = AnyClass::get(NAME) {
            return Some(c);
        }
        let mut b = ClassBuilder::new(NAME, class!(NSObject))?;
        if let Some(p) = AnyProtocol::get("UNUserNotificationCenterDelegate") {
            b.add_protocol(p);
        }
        // SAFETY: method signatures match UNUserNotificationCenterDelegate selectors exactly.
        unsafe {
            b.add_method(
                sel!(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:),
                did_receive as extern "C" fn(_, _, _, _, _),
            );
            b.add_method(
                sel!(userNotificationCenter:willPresentNotification:withCompletionHandler:),
                will_present as extern "C" fn(_, _, _, _, _),
            );
        }
        Some(b.register())
    }

    pub(super) fn install_delegate() {
        ensure_categories();
        static DELEGATE: Once = Once::new();
        DELEGATE.call_once(|| {
            let Some(cls) = delegate_class() else { return };
            // SAFETY: UNUserNotificationCenter holds its delegate weakly; this instance lives
            // for the lifetime of the process.
            unsafe {
                let delegate: Id = msg_send![cls, new];
                let _: () = msg_send![center(), setDelegate: delegate];
            }
        });
    }

    pub(super) fn app_focused() -> bool {
        // SAFETY: reads NSApplication.sharedApplication active/keyWindow state.
        unsafe {
            let app: Id = msg_send![class!(NSApplication), sharedApplication];
            let active: bool = msg_send![app, isActive];
            let key: Id = msg_send![app, keyWindow];
            active && !key.is_null()
        }
    }

    pub(super) fn bring_to_front() {
        // SAFETY: brings the app's main window forward and activates the application.
        unsafe {
            let app: Id = msg_send![class!(NSApplication), sharedApplication];
            let mut w: Id = msg_send![app, mainWindow];
            if w.is_null() {
                let windows: Id = msg_send![app, windows];
                let n: usize = msg_send![windows, count];
                if n > 0 {
                    w = msg_send![windows, objectAtIndex: 0usize];
                }
            }
            if !w.is_null() {
                let _: () = msg_send![w, deminiaturize: std::ptr::null::<AnyObject>()];
                let _: () = msg_send![w, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
            }
            let _: () = msg_send![app, activateIgnoringOtherApps: true];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_signin_url_accepts_verified_https_hosts() {
        assert!(is_safe_signin_url("https://harbor.example/auth?token=abc123"));
        assert!(is_safe_signin_url("https://login.github.com:443/magic/xyz#done"));
        assert!(is_safe_signin_url("https://mail.paypal.co.uk/verify?id=42&sig=ff"));
        assert!(is_safe_signin_url("https://auth.xn--bcher-kva.example/signin"));
    }

    #[test]
    fn safe_signin_url_rejects_unsafe_schemes_credentials_ips_and_control_chars() {
        // Non-https schemes
        assert!(!is_safe_signin_url("http://harbor.example/auth"));
        assert!(!is_safe_signin_url("javascript:alert(1)"));
        assert!(!is_safe_signin_url("file:///etc/passwd"));
        assert!(!is_safe_signin_url("data:text/html,<script>alert(1)</script>"));
        assert!(!is_safe_signin_url("mailto:user@harbor.example"));
        // Embedded credentials / host spoofing
        assert!(!is_safe_signin_url("https://user:pass@harbor.example/auth"));
        assert!(!is_safe_signin_url("https://harbor.example@evil.com/auth"));
        // IP hosts and local hosts
        assert!(!is_safe_signin_url("https://192.168.1.1/auth"));
        assert!(!is_safe_signin_url("https://127.0.0.1:8443/auth"));
        assert!(!is_safe_signin_url("https://[::1]/auth"));
        assert!(!is_safe_signin_url("https://2130706433/auth"));
        assert!(!is_safe_signin_url("https://0x7f.0.0.1/auth"));
        assert!(!is_safe_signin_url("https://localhost/auth"));
        assert!(!is_safe_signin_url("https://printer.local/auth"));
        assert!(!is_safe_signin_url("https://admin.internal/auth"));
        // Malformed ports, whitespace, control characters, oversize
        assert!(!is_safe_signin_url("https://harbor.example:0/auth"));
        assert!(!is_safe_signin_url("https://harbor.example:99999/auth"));
        assert!(!is_safe_signin_url("https://harbor.example:abc/auth"));
        assert!(!is_safe_signin_url("https://harbor.example/auth token"));
        assert!(!is_safe_signin_url("https://harbor.example/auth\nSet-Cookie: a=b"));
        assert!(!is_safe_signin_url(&format!("https://harbor.example/{}", "a".repeat(2050))));
    }

    #[test]
    fn categories_match_account_rights_and_all_are_registered() {
        let registered: Vec<&str> = CATEGORY_DEFS.iter().map(|(id, _)| *id).collect();
        for cat in [
            signin_code_category(true, true),
            signin_code_category(true, false),
            signin_code_category(false, true),
            signin_code_category(false, false),
            signin_link_category(true, true),
            signin_link_category(true, false),
            signin_link_category(false, true),
            signin_link_category(false, false),
        ] {
            assert!(registered.contains(&cat), "category {cat} must be registered");
        }
        assert_eq!(signin_code_category(true, true), CATEGORY_SIGNIN_CODE);
        assert_eq!(signin_link_category(true, true), CATEGORY_SIGNIN_LINK);
        assert_eq!(mail_category(true, true), Some(CATEGORY_MAIL));
        assert_eq!(mail_category(true, false), Some(CATEGORY_MAIL_ARCHIVE));
        assert_eq!(mail_category(false, true), Some(CATEGORY_MAIL_READ));
        assert_eq!(mail_category(false, false), None);
    }

    #[test]
    fn delegate_action_copies_code_and_opens_only_safe_https_links() {
        // Copy code invokes clipboard writer with exact code
        let mut copied = None;
        let mut opened = None;
        let mut click = Click {
            id: "inbox:acc:t1".to_owned(),
            category: Some(CATEGORY_SIGNIN_CODE.to_owned()),
            action: Some(ACTION_COPY_CODE.to_owned()),
            info: vec![
                (INFO_ACCOUNT.to_owned(), "acc".to_owned()),
                (INFO_THREAD.to_owned(), "t1".to_owned()),
                (INFO_SIGNIN_CODE.to_owned(), "482910".to_owned()),
            ],
            copied_in_delegate: false,
            opened_in_delegate: false,
        };
        apply_delegate_action(
            &mut click,
            |c| {
                copied = Some(c.to_owned());
                true
            },
            |u| {
                opened = Some(u.to_owned());
                true
            },
        );
        assert_eq!(copied.as_deref(), Some("482910"));
        assert!(opened.is_none());
        assert!(click.copied_in_delegate);
        assert!(!click.opened_in_delegate);

        // Open verified https sign-in link invokes opener
        let mut copied = None;
        let mut opened = None;
        let mut click = Click {
            id: "inbox:acc:t2".to_owned(),
            category: Some(CATEGORY_SIGNIN_LINK.to_owned()),
            action: Some(ACTION_OPEN_SIGNIN_LINK.to_owned()),
            info: vec![
                (INFO_ACCOUNT.to_owned(), "acc".to_owned()),
                (INFO_THREAD.to_owned(), "t2".to_owned()),
                (INFO_SIGNIN_LINK.to_owned(), "https://harbor.example/auth?t=xyz".to_owned()),
            ],
            copied_in_delegate: false,
            opened_in_delegate: false,
        };
        apply_delegate_action(
            &mut click,
            |c| {
                copied = Some(c.to_owned());
                true
            },
            |u| {
                opened = Some(u.to_owned());
                true
            },
        );
        assert!(copied.is_none());
        assert_eq!(opened.as_deref(), Some("https://harbor.example/auth?t=xyz"));
        assert!(!click.copied_in_delegate);
        assert!(click.opened_in_delegate);

        // Unsafe URL is NEVER opened
        let mut opened = None;
        let mut bad_click = Click {
            id: "inbox:acc:t3".to_owned(),
            category: Some(CATEGORY_SIGNIN_LINK.to_owned()),
            action: Some(ACTION_OPEN_SIGNIN_LINK.to_owned()),
            info: vec![
                (INFO_ACCOUNT.to_owned(), "acc".to_owned()),
                (INFO_THREAD.to_owned(), "t3".to_owned()),
                (INFO_SIGNIN_LINK.to_owned(), "https://harbor.example@evil.com/phish".to_owned()),
            ],
            copied_in_delegate: false,
            opened_in_delegate: false,
        };
        apply_delegate_action(
            &mut bad_click,
            |_| true,
            |u| {
                opened = Some(u.to_owned());
                true
            },
        );
        assert!(opened.is_none(), "unsafe URL with embedded @ must never be opened");
        assert!(!bad_click.opened_in_delegate);
    }
}
