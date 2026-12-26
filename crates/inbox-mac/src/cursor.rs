//! The pointer's shape follows the window's layout in the frame it changes, not at the next
//! mouse move (Ryan, 2026-12-03: "Why is my cursor a typing cursor? … Oh, now it just updated").
//!
//! Rune works out the shape under the pointer every frame and hands it to winit, whose macOS view
//! only stores it and invalidates the window's cursor rects (vendor/winit
//! platform_impl/macos/window_delegate.rs `set_cursor`). AppKit applies a rect's cursor when the
//! mouse moves, so a layout change under a still pointer (Back from a conversation's selectable
//! text to the list, ⌘K's field closing, a tab's list landing) kept the old shape until the hand
//! moved. Rune could set the cursor itself as it invalidates (its macOS `window_cursor` already
//! does with `set_ns_cursor` when the rects are off); until it does, this follows
//! `invalidateCursorRectsForView:` of winit's windows with a mouse-moved event at the
//! pointer's own place, which makes AppKit apply the new rects now. The app sees a move to where
//! the pointer already is, which moves nothing (Mail::hover ignores the same point).
//!
//! It goes into NSWindow's own method and leaves winit's class as it is. Rune adds the same method to
//! winit's class when it opens an overlay (`platform/macos/panel_bridge.rs`), and refuses a class that
//! has one already: with ours there, no overlay ever opened, the login code's card among them.

/// Makes the pointer's shape change in the frame the layout under it does (see the module).
/// True once installed; call it again until then (winit's window class exists once a window does).
pub fn cursor_follows_layout() -> bool {
    #[cfg(target_os = "macos")]
    return mac::install();
    #[cfg(not(target_os = "macos"))]
    true
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use objc2::runtime::{AnyClass, AnyObject, Sel};
    use objc2::{class, msg_send, sel};

    type Id = *mut AnyObject;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: f64,
        y: f64,
    }
    // SAFETY: the layout of CGPoint: two doubles.
    unsafe impl objc2::Encode for Point {
        const ENCODING: objc2::Encoding = objc2::Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        origin: Point,
        size: Point,
    }
    // SAFETY: the layout of CGRect: a CGPoint and a CGSize of two doubles each.
    unsafe impl objc2::Encode for Rect {
        const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
            "CGRect",
            &[objc2::Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]), objc2::Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING])],
        );
    }

    static DONE: AtomicBool = AtomicBool::new(false);
    /// NSWindow's own invalidateCursorRectsForView:, called first.
    static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
    /// A move is already queued (one per pass of the event loop is enough).
    static QUEUED: AtomicBool = AtomicBool::new(false);

    /// NSEventTypeMouseMoved.
    const MOUSE_MOVED: u64 = 5;

    extern "C" fn invalidate(window: Id, cmd: Sel, view: Id) {
        let original = ORIGINAL.load(Ordering::Relaxed);
        if original != 0 {
            // SAFETY: NSWindow's implementation of this method, with its own arguments.
            let f: extern "C" fn(Id, Sel, Id) = unsafe { std::mem::transmute::<usize, extern "C" fn(Id, Sel, Id)>(original) };
            f(window, cmd, view);
        }
        // Every window comes through here: a file panel's, an alert's, an overlay's. Only winit's own.
        let Some(winit) = AnyClass::get("WinitWindow") else { return };
        // SAFETY: a plain question to the window AppKit called with.
        let ours: bool = unsafe { msg_send![window, isKindOfClass: winit] };
        if !ours {
            return;
        }
        if QUEUED.swap(true, Ordering::Relaxed) {
            return;
        }
        // SAFETY: main thread (AppKit calls this from winit's set_cursor there); reads the
        // window and the pointer, and queues one event at the end of the app's queue.
        unsafe {
            let key: bool = msg_send![window, isKeyWindow];
            let buttons: u64 = msg_send![class!(NSEvent), pressedMouseButtons];
            let content: Id = msg_send![window, contentView];
            if !key || buttons != 0 || content.is_null() {
                QUEUED.store(false, Ordering::Relaxed);
                return;
            }
            let at: Point = msg_send![window, mouseLocationOutsideOfEventStream];
            let frame: Rect = msg_send![content, frame];
            if at.x < 0.0 || at.y < 0.0 || at.x > frame.size.x || at.y > frame.size.y {
                QUEUED.store(false, Ordering::Relaxed);
                return;
            }
            let number: isize = msg_send![window, windowNumber];
            let process: Id = msg_send![class!(NSProcessInfo), processInfo];
            let now: f64 = msg_send![process, systemUptime];
            let event: Id = msg_send![class!(NSEvent), mouseEventWithType: MOUSE_MOVED, location: at, modifierFlags: 0u64, timestamp: now, windowNumber: number, context: std::ptr::null_mut::<AnyObject>(), eventNumber: 0isize, clickCount: 0isize, pressure: 0.0f32];
            if !event.is_null() {
                let app: Id = msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![app, postEvent: event, atStart: false];
            }
        }
        QUEUED.store(false, Ordering::Relaxed);
    }

    pub(super) fn install() -> bool {
        if DONE.load(Ordering::Relaxed) {
            return true;
        }
        if AnyClass::get("WinitWindow").is_none() {
            return false;
        }
        let sel = sel!(invalidateCursorRectsForView:);
        // SAFETY: main thread; NSWindow's method, kept, and one in its place that calls it first, for
        // the process's life.
        unsafe {
            let ns_window = class!(NSWindow);
            let method = objc2::ffi::class_getInstanceMethod((ns_window as *const AnyClass).cast(), sel.as_ptr());
            if method.is_null() {
                return false;
            }
            let Some(original) = objc2::ffi::method_getImplementation(method) else { return false };
            ORIGINAL.store(original as usize, Ordering::Relaxed);
            let f: extern "C" fn(Id, Sel, Id) = invalidate;
            let imp = std::mem::transmute::<extern "C" fn(Id, Sel, Id), unsafe extern "C" fn()>(f);
            let _kept_above = objc2::ffi::method_setImplementation(method, Some(imp));
        }
        DONE.store(true, Ordering::Relaxed);
        true
    }
}
