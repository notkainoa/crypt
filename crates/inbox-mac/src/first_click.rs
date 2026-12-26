//! The first click into a window that isn't the key window (Crypt in the background, another of
//! its windows key) only brings it forward, as a Mac's document windows do: it doesn't reach the
//! content (Ryan, 2026-12-03: "When you click to focus the window, it should just focus it, not
//! click on an email"). In the band at the top a press-and-drag still moves the window on that
//! first click; the traffic lights are AppKit's own buttons and never pass through here.
//!
//! Rune's pinned winit view answers `acceptsFirstMouse:` with its `accepts_first_mouse`
//! attribute, true by default, and the pinned Rune doesn't expose it (later Rune does:
//! `MacWindowOptions::accepts_first_mouse(false)`, anomalyco/rune ba26f395b). Until the app moves
//! to that Rune, this replaces `acceptsFirstMouse:` on winit's view class at run time, for every
//! window the app opens. AppKit decides which click is the activating one, as it does for any
//! app (a click that brings the app forward, or a click in a window that isn't key); a right
//! click or a ⌘-click that does is answered the same way.
//!
//! A panel that never brings the app forward (the login code's card) is the exception: its first
//! click is the only one it gets, and does what it says.

use std::sync::atomic::{AtomicU32, Ordering};

/// The band's height in window points, from the top: a first click and drag there moves the
/// window. Set each frame by the app (0 until then: no strip).
static STRIP: AtomicU32 = AtomicU32::new(0);

/// The height of the band at the window's top, where a first click and drag moves the window.
pub fn set_first_click_strip(points: f32) {
    STRIP.store(points.max(0.0).to_bits(), Ordering::Relaxed);
}

/// Makes the first click into a window that isn't key only bring it forward (see the module).
/// True once installed; call it again until then (winit's view class exists once a window does).
pub fn first_click_only_activates() -> bool {
    #[cfg(target_os = "macos")]
    return mac::install();
    #[cfg(not(target_os = "macos"))]
    true
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use std::sync::atomic::{AtomicBool, Ordering};

    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::{msg_send, sel};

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

    /// NSEventTypeLeftMouseDown.
    const LEFT_DOWN: u64 = 1;
    /// NSEventModifierFlagCommand | Control | Option | Shift.
    const MODIFIERS: u64 = (1 << 20) | (1 << 18) | (1 << 19) | (1 << 17);
    /// NSWindowStyleMaskNonactivatingPanel.
    const NEVER_ACTIVATES: u64 = 1 << 7;

    /// winit's `acceptsFirstMouse:`, as this app answers it: never for a window's content. A plain left
    /// press in the band moves the window as it's dragged (AppKit's own window drag, which
    /// returns at the release); then AppKit brings the window forward, as for any first click.
    extern "C" fn first_mouse(view: Id, _cmd: Sel, event: Id) -> Bool {
        // SAFETY: called by AppKit on the main thread with the view and the activating event.
        unsafe {
            if event.is_null() {
                return Bool::NO;
            }
            let kind: u64 = msg_send![event, type];
            let flags: u64 = msg_send![event, modifierFlags];
            let window: Id = msg_send![view, window];
            if !window.is_null() {
                let style: u64 = msg_send![window, styleMask];
                if style & NEVER_ACTIVATES != 0 {
                    return Bool::YES;
                }
            }
            if kind != LEFT_DOWN || flags & MODIFIERS != 0 || window.is_null() {
                return Bool::NO;
            }
            let strip = f32::from_bits(super::STRIP.load(Ordering::Relaxed)) as f64;
            let at: Point = msg_send![event, locationInWindow];
            let content: Id = msg_send![window, contentView];
            if content.is_null() {
                return Bool::NO;
            }
            let frame: Rect = msg_send![content, frame];
            // Window coordinates run up from the bottom; the band is measured down from the top.
            let from_top = frame.size.y - at.y;
            if strip > 0.0 && from_top >= 0.0 && from_top < strip {
                let _: () = msg_send![window, performWindowDragWithEvent: event];
            }
        }
        Bool::NO
    }

    pub(super) fn install() -> bool {
        if DONE.load(Ordering::Relaxed) {
            return true;
        }
        let Some(class) = AnyClass::get("WinitView") else { return false };
        let imp: unsafe extern "C" fn() = {
            let f: extern "C" fn(Id, Sel, Id) -> Bool = first_mouse;
            // SAFETY: an IMP is any C function pointer; the runtime calls it with the method's
            // own arguments (self, _cmd, the event), as declared.
            unsafe { std::mem::transmute::<extern "C" fn(Id, Sel, Id) -> Bool, unsafe extern "C" fn()>(f) }
        };
        // SAFETY: main thread; replaces the implementation of a method winit's view class
        // declares (the types are ignored for an existing method), for the process's life.
        unsafe {
            objc2::ffi::class_replaceMethod(
                (class as *const AnyClass).cast_mut().cast(),
                sel!(acceptsFirstMouse:).as_ptr(),
                Some(imp),
                c"B@:@".as_ptr(),
            );
        }
        DONE.store(true, Ordering::Relaxed);
        true
    }
}
