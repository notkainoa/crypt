//! The menu bar's status item: Inbox's glyph and how many unread conversations Important has,
//! with a menu of the latest few, New Message and Open Inbox (apps/desktop/src/native/status.rs
//! decides what it says). AppKit's NSStatusItem, made once and kept for the life of the process;
//! this module is the target of its menu's lines. Main thread only; a no-op elsewhere (not a Mac,
//! not the main thread).

/// The shortcut a menu line shows beside it (AppKit draws it): a character and its modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusKey {
    pub key: char,
    pub control: bool,
    pub option: bool,
    pub command: bool,
    pub shift: bool,
}

/// One line of the status item's menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusLine {
    /// A line that says something and does nothing (greyed): "3 unread in Important".
    Note(String),
    /// A line that does something: `id` comes back to the pick callback.
    Pick { id: String, title: String, key: Option<StatusKey> },
    Separator,
}

/// Shows the status item (made the first time) with `count` beside its glyph (nothing beside it
/// when None or 0), `tip` as its tooltip and accessibility label, and `menu` as its menu, in
/// order. Called again, it changes only what changed. False where there's no status bar (not a
/// Mac, not the main thread).
pub fn status_show(count: Option<u32>, tip: &str, menu: &[StatusLine]) -> bool {
    #[cfg(target_os = "macos")]
    return mac::show(count, tip, menu);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (count, tip, menu);
        false
    }
}

/// Takes the status item out of the menu bar (status_show puts it back).
pub fn status_hide() {
    #[cfg(target_os = "macos")]
    mac::hide();
}

/// What a pick of a menu line does: `f` gets the line's id, on the main thread. A second call
/// replaces it.
pub fn status_on_pick(f: impl Fn(String) + Send + Sync + 'static) {
    #[cfg(target_os = "macos")]
    mac::on_pick(f);
    #[cfg(not(target_os = "macos"))]
    let _ = f;
}

/// For tests: the item as AppKit has it, in one line: shown or not, its button's title and image,
/// its tooltip, and each menu line (title, enabled, key equivalent and its modifier mask).
pub fn status_report() -> String {
    #[cfg(target_os = "macos")]
    return mac::report();
    #[cfg(not(target_os = "macos"))]
    String::from("no status bar here")
}

/// For tests: picks the line with this id as a click would. False when there's no such line.
pub fn status_pick_for_test(id: &str) -> bool {
    #[cfg(target_os = "macos")]
    return mac::pick_for_test(id);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = id;
        false
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use std::ffi::{CString, c_void};
    use std::sync::{Arc, Mutex};

    use objc2::declare::ClassBuilder;
    use objc2::runtime::{AnyClass, AnyObject, Sel};
    use objc2::{class, msg_send, sel};

    use super::{StatusKey, StatusLine};

    type Id = *mut AnyObject;
    type Callback = Arc<dyn Fn(String) + Send + Sync>;
    const UTF8: usize = 4; // NSUTF8StringEncoding

    struct Item {
        // Both objects are retained for the process; dereferenced only on the main thread.
        raw: usize,
        target: usize,
        shown: bool,
        count: Option<u32>,
        tip: String,
        menu: Vec<StatusLine>,
    }

    static ITEM: Mutex<Option<Item>> = Mutex::new(None);
    static CALLBACK: Mutex<Option<Callback>> = Mutex::new(None);

    fn main_thread() -> bool {
        // SAFETY: a class method readable from any thread.
        unsafe { msg_send![class!(NSThread), isMainThread] }
    }

    fn ns(s: &str) -> Id {
        // SAFETY: NSString copies the UTF-8 bytes during the call. Use a counted string if a
        // menu title or id contains an interior NUL, which a C string cannot represent.
        unsafe {
            if let Ok(c) = CString::new(s) {
                return msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()];
            }
            let raw: Id = msg_send![class!(NSString), alloc];
            let string: Id = msg_send![raw, initWithBytes: s.as_ptr().cast::<c_void>(), length: s.len(), encoding: UTF8];
            msg_send![string, autorelease]
        }
    }

    fn text(string: Id) -> String {
        if string.is_null() {
            return String::new();
        }
        // SAFETY: a live NSString; copy its UTF-8 buffer (including any interior NUL) while
        // the string is alive. lengthOfBytesUsingEncoding: excludes the final terminator.
        unsafe {
            let ptr: *const std::ffi::c_char = msg_send![string, UTF8String];
            if ptr.is_null() {
                return String::new();
            }
            let len: usize = msg_send![string, lengthOfBytesUsingEncoding: UTF8];
            String::from_utf8_lossy(std::slice::from_raw_parts(ptr.cast(), len)).into_owned()
        }
    }

    extern "C" fn pick(_this: Id, _cmd: Sel, sender: Id) {
        if !main_thread() || sender.is_null() {
            return;
        }
        // SAFETY: the sender of pick: is one of our NSMenuItems, whose represented object
        // is an NSString retained by the item.
        let id: Id = unsafe { msg_send![sender, representedObject] };
        if !id.is_null() {
            let callback = CALLBACK.lock().ok().and_then(|slot| slot.clone());
            if let Some(callback) = callback {
                callback(text(id));
            }
        }
    }

    pub(super) fn on_pick(f: impl Fn(String) + Send + Sync + 'static) {
        // Only keeping the callback: no AppKit call, so any thread may (the app's ready hook
        // isn't always the main thread's); pick: calls it on the main thread.
        if let Ok(mut callback) = CALLBACK.lock() {
            *callback = Some(Arc::new(f));
        }
    }

    fn make_item() -> Option<Item> {
        let class = match AnyClass::get("InboxStatusMenuTarget") {
            Some(class) => class,
            None => {
                let mut builder = ClassBuilder::new("InboxStatusMenuTarget", class!(NSObject))?;
                // SAFETY: pick: has the AppKit target/action signature void(id, SEL, id).
                unsafe { builder.add_method(sel!(pick:), pick as extern "C" fn(Id, Sel, Id)) };
                builder.register()
            }
        };
        // SAFETY: called once on the main thread. Keep the new target (menu items don't
        // retain it) and retain the variable-length item returned by the system status bar.
        unsafe {
            let bar: Id = msg_send![class!(NSStatusBar), systemStatusBar];
            if bar.is_null() {
                return None;
            }
            let raw: Id = msg_send![bar, statusItemWithLength: -1.0f64];
            if raw.is_null() {
                return None;
            }
            let button: Id = msg_send![raw, button];
            if button.is_null() {
                let _: () = msg_send![bar, removeStatusItem: raw];
                return None;
            }
            let target: Id = msg_send![class, new];
            if target.is_null() {
                let _: () = msg_send![bar, removeStatusItem: raw];
                return None;
            }
            let raw: Id = msg_send![raw, retain];
            let _: () = msg_send![button, setImagePosition: 7usize]; // NSImageLeading (macOS 10.12+)
            Some(Item { raw: raw as usize, target: target as usize, shown: false, count: None, tip: String::new(), menu: Vec::new() })
        }
    }

    fn set_menu(item: Id, target: Id, lines: &[StatusLine]) {
        // SAFETY: the main-thread caller owns the item and target for the process. The menu
        // retains its entries and each entry retains its id. setMenu: retains the new menu
        // before we release our ownership and releases the item's previous menu.
        unsafe {
            let menu: Id = msg_send![class!(NSMenu), new];
            let _: () = msg_send![menu, setAutoenablesItems: false];
            for line in lines {
                match line {
                    StatusLine::Note(title) => {
                        let row: Id = msg_send![menu, addItemWithTitle: ns(title), action: None::<Sel>, keyEquivalent: ns("")];
                        let _: () = msg_send![row, setKeyEquivalentModifierMask: 0usize];
                        let _: () = msg_send![row, setEnabled: false];
                    }
                    StatusLine::Pick { id, title, key } => {
                        let mut equivalent = String::new();
                        let mut mask = 0usize;
                        if let Some(StatusKey { key, control, option, command, shift }) = *key {
                            equivalent.extend(key.to_lowercase());
                            mask = (usize::from(control) << 18) | (usize::from(option) << 19) | (usize::from(command) << 20) | (usize::from(shift) << 17);
                        }
                        let row: Id = msg_send![menu, addItemWithTitle: ns(title), action: sel!(pick:), keyEquivalent: ns(&equivalent)];
                        let _: () = msg_send![row, setKeyEquivalentModifierMask: mask];
                        let _: () = msg_send![row, setTarget: target];
                        let _: () = msg_send![row, setRepresentedObject: ns(id)];
                        let _: () = msg_send![row, setEnabled: true];
                    }
                    StatusLine::Separator => {
                        let row: Id = msg_send![class!(NSMenuItem), separatorItem];
                        let _: () = msg_send![menu, addItem: row];
                    }
                }
            }
            let _: () = msg_send![item, setMenu: menu];
            let _: () = msg_send![menu, release];
        }
    }

    pub(super) fn show(count: Option<u32>, tip: &str, menu: &[StatusLine]) -> bool {
        if !main_thread() {
            return false;
        }
        let Ok(mut slot) = ITEM.lock() else { return false };
        let first = slot.is_none();
        if first {
            *slot = make_item();
        }
        let Some(item) = slot.as_mut() else { return false };
        let raw = item.raw as Id;
        let count = count.filter(|&n| n > 0);
        // SAFETY: the retained NSStatusItem and its button are used on the main thread.
        // The symbol factory returns an autoreleased NSImage; the button retains its image.
        unsafe {
            let button: Id = msg_send![raw, button];
            if first || count.is_some() != item.count.is_some() {
                let symbol = if count.is_some() { "tray.full" } else { "tray" };
                let image: Id = msg_send![class!(NSImage), imageWithSystemSymbolName: ns(symbol), accessibilityDescription: ns("Aplos Mail")];
                if !image.is_null() {
                    let _: () = msg_send![image, setTemplate: true];
                }
                let _: () = msg_send![button, setImage: image];
            }
            if first || count != item.count {
                let title = count.map_or_else(String::new, |n| format!(" {n}"));
                let _: () = msg_send![button, setTitle: ns(&title)];
                item.count = count;
            }
            if first || tip != item.tip {
                let label = ns(tip);
                let _: () = msg_send![button, setToolTip: label];
                let _: () = msg_send![button, setAccessibilityLabel: label];
                tip.clone_into(&mut item.tip);
            }
            if first || item.menu != menu {
                set_menu(raw, item.target as Id, menu);
                menu.clone_into(&mut item.menu);
            }
            let visible: bool = msg_send![raw, isVisible];
            if !visible {
                let _: () = msg_send![raw, setVisible: true];
            }
        }
        item.shown = true;
        true
    }

    pub(super) fn hide() {
        if !main_thread() {
            return;
        }
        if let Ok(mut slot) = ITEM.lock() && let Some(item) = slot.as_mut() {
            // SAFETY: our retained NSStatusItem, on the main thread.
            unsafe { let _: () = msg_send![item.raw as Id, setVisible: false]; }
            item.shown = false;
        }
    }

    fn existing_item() -> Option<(Id, bool)> {
        ITEM.lock().ok()?.as_ref().map(|item| (item.raw as Id, item.shown))
    }

    pub(super) fn report() -> String {
        if !main_thread() {
            return String::from("no status item");
        }
        let Some((item, shown)) = existing_item() else { return String::from("no status item") };
        // SAFETY: the item owns its button and menu, the menu owns each row, and each
        // getter is read on the main thread before control returns to AppKit.
        unsafe {
            let visible: bool = msg_send![item, isVisible];
            let button: Id = msg_send![item, button];
            let title = text(msg_send![button, title]);
            let tip = text(msg_send![button, toolTip]);
            let image: Id = msg_send![button, image];
            let description: Id = if image.is_null() { std::ptr::null_mut() } else { msg_send![image, accessibilityDescription] };
            let image = if description.is_null() { String::from("none") } else { text(description) };
            let menu: Id = msg_send![item, menu];
            let count: isize = msg_send![menu, numberOfItems];
            let mut rows = Vec::new();
            for i in 0..count {
                let row: Id = msg_send![menu, itemAtIndex: i];
                let separator: bool = msg_send![row, isSeparatorItem];
                if separator {
                    rows.push(String::from("-"));
                } else {
                    let title = text(msg_send![row, title]);
                    let enabled: bool = msg_send![row, isEnabled];
                    let key = text(msg_send![row, keyEquivalent]);
                    let mask: usize = msg_send![row, keyEquivalentModifierMask];
                    rows.push(format!("{title}|enabled={enabled}|key={key}/{mask}"));
                }
            }
            format!("shown={shown} visible={visible} title={title} image={image} tip={tip} menu=[{}]", rows.join("; ")).replace(['\r', '\n'], " ")
        }
    }

    pub(super) fn pick_for_test(id: &str) -> bool {
        if !main_thread() {
            return false;
        }
        let Some((item, _)) = existing_item() else { return false };
        // SAFETY: inspect the live menu on the main thread. Keep the menu alive across the
        // action: the callback may rebuild it synchronously. No mutex is held during dispatch.
        unsafe {
            let menu: Id = msg_send![item, menu];
            let count: isize = msg_send![menu, numberOfItems];
            for i in 0..count {
                let row: Id = msg_send![menu, itemAtIndex: i];
                let represented: Id = msg_send![row, representedObject];
                if !represented.is_null() && text(represented) == id {
                    let menu: Id = msg_send![menu, retain];
                    let _: () = msg_send![menu, performActionForItemAtIndex: i];
                    let _: () = msg_send![menu, release];
                    return true;
                }
            }
        }
        false
    }
}
