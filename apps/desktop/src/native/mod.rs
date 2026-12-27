//! The app as the system sees it: one running copy per profile, the window and its place on
//! screen, the menu bar, what closing the window and quitting do, and the engine stopping on the
//! way out. `docs/packaging.md` ("Mac behaviour") says what a person sees.
//!
//! Choices: a mail app keeps running when its window closes (Mail does), so closing hides the
//! window, the engine keeps syncing, and clicking the Dock icon, launching the app again or a
//! menu item that needs the window (New Message, Settings…) brings it back. Quit (⌘Q) ends it.
//!
//! Beyond the window: the Dock badge and new-mail notifications (`watch`), `mailto:` links
//! (`mailto`), the window coming back as it was left (`session`), a check for mail on waking
//! from sleep, opening at login, and a calm report when something fails (`crash`).

mod code_card;
pub(crate) use code_card::CodeCard;
mod crash;
mod instance;
mod keys;
mod launch;
pub(crate) use launch::{Cannot, MailUpgrade, cannot, checking, free_text, open_apple_intelligence};
mod mailto;
mod original;
mod menu;
mod prefs;
mod print;
mod quicklook;
mod quiet;
mod session;
mod status;
mod watch;
pub(crate) use watch::in_front;
#[cfg(any(windows, target_os = "linux"))]
mod window_chrome;
pub(crate) mod away;
#[cfg(all(crypt_release, not(debug_assertions)))]
mod update;
pub(crate) mod forward_attachment;

use std::time::Duration;

use rune::time::Instant;

use rune::{AppHandle, AppSpec, Chrome, Titlebar, Tx};

pub(crate) use prefs::{Badge, MacChange, MacState, Notify, Prefs};
pub(crate) use session::begin;

/// Quiet hours as they stand, for the service's notifications to the phone: what it keeps itself goes
/// before the app's file, which has an agent's change only once the app has been open. None where neither says.
#[cfg(target_os = "macos")]
pub(crate) fn quiet_hours(profile: &std::path::Path) -> Option<inbox_core::QuietHours> {
    prefs::kept_by_service(profile).1.or_else(|| crate::store::quiet_hours(&rune::prefs::Prefs::open(crate::app::APP_ID)))
}

/// The window's place as kept between runs (the frame agent's `mail::Place`), and when it was
/// kept: a place a night old comes back as the inbox's top (`session::begin`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Session {
    #[serde(flatten)]
    pub place: crate::mail::Place,
    /// When it was kept (UTC ms); none in what earlier builds kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<i64>,
}

use crate::app::{self, APP_ID, App};
use crate::{scenes, shell, theme};

/// The window's frame, kept by AppKit between launches under this name.
const FRAME: &str = "Inbox";

/// The window's size where the display can't be read (headless runs size their own canvas).
const FALLBACK_SIZE: (f32, f32) = (1280.0, 820.0);

/// The first launch opens at this share of the display's visible area, within these sizes
/// (never more than the display), centred on it. 92% leaves a margin on a laptop and still
/// fits the layout's own arrangement on a 13-inch one (1352 points: the sidebar, the list at
/// its 440 and the conversation past its 600). The cap is the page the layout is designed
/// around: the sidebar (237), the list (440) and the conversation's 1,000 (an 800 design and
/// its margins, `column::READER_ROOM`) make 1,680, at 16:10; wider only spreads the same
/// composition and costs memory (the renderer grows with the window's area), so a large
/// display gets a comfortable page, never the whole display.
const FIRST_SHARE: f64 = 0.92;
const FIRST_MIN: (f64, f64) = (1000.0, 700.0);
const FIRST_MAX: (f64, f64) = (1680.0, 1050.0);

/// The smallest window every layout still reads well in (the layouts' own: `shell`).
/// Stays right at the desktop floor (`>= theme::frame::PHONE` 520pt so phone/touch mode never
/// misfires on desktop), fits ~1/3 of a MacBook display cleanly, and auto-tucks the docked left
/// navigation sidebar below `LEFT_SIDEBAR_MIN_W` (700pt) so mail, Settings, compose dock, and
/// reader stay spacious and uncramped.
pub(crate) const MIN_SIZE: (f32, f32) = (520.0, 520.0);

/// The window growing into the app's size (or drawing in to the first run's), and how long until
/// it has surely landed and AppKit may keep its frame again.
const GROW: rune::Spring = rune::Spring::new(0.55, 0.0);
const GROWN_AFTER: Duration = Duration::from_millis(1500);

/// How long quitting waits for the engine to finish its work, checkpoint the mail database and
/// let the profile go before the process ends anyway.
const STOP_WITHIN: Duration = Duration::from_millis(1500);

/// How long quitting waits for the engine to take the message being written.
const SAVE_WITHIN: Duration = Duration::from_millis(1000);

/// What the app keeps for the system's side of things.
#[derive(Default)]
pub struct Native {
    handle: Option<AppHandle<App>>,
    #[cfg(target_os = "windows")]
    pub(super) window: Option<rune::WindowHandle>,
    headless: bool,
    /// The phone that asks to be let in, once it was told of (`watch::phone_asks`).
    pub(super) phone_told: Option<String>,
    /// True once `on_ready` has fired (after the first frame is presented): non-critical native
    /// chrome (`NSStatusItem` XPC setup, deferred theme watcher) waits for this so frame 1 paints
    /// without blocking on system services.
    pub(super) ready: bool,
    menu: menu::Bar,
    /// The window's title, as last set.
    title: String,
    /// AppKit keeps the window's frame (set once the window exists).
    framed: bool,
    /// The first run's size the window is at (`onboard::Stage::window`), never kept as the app's
    /// own; None at the app's.
    compact: Option<(f32, f32)>,
    /// The window is growing into the app's size: when it has landed.
    #[cfg(not(target_arch = "wasm32"))]
    grown_at: Option<Instant>,
    /// The menu bar has been put in a Mac app's shape.
    tidied: bool,
    /// The first click into a window that isn't key only brings it forward.
    first_click: bool,
    /// The pointer's shape follows the layout under a still pointer.
    cursor_follows: bool,
    /// The Dock badge and notification choices.
    pub(crate) prefs: Prefs,
    watch: watch::Watch,
    /// Login codes over other apps.
    code_cards: code_card::Cards,
    /// The menu bar's item (the tray elsewhere): Important's unread count, its latest, New Message.
    status: status::Status,
    /// The window coming back as it was left, and what was last kept of it.
    restore: session::Restore,
    /// When this run came back to the conversation that was open, until it has stood for a while.
    came_back: Option<Instant>,
    kept: crate::mail::Place,
    kept_at: Option<Instant>,
    /// The composer's revision the crash copy of the open draft was taken at.
    draft_seen: u64,
    /// A draft's last words a crash kept, waiting for that draft to open.
    unsaved: Option<crate::compose::Draft>,
    /// The words the last run wrote down are taken up, and since when that's tried.
    took_up: bool,
    /// When a debug build's test failure is due (`INBOX_TEST_PANIC`).
    panic_at: Option<Instant>,
    /// The engine refused the last save of the open draft (a full disk): quitting asks first,
    /// and the next edit's save tries again.
    pub(crate) draft_unsaved: bool,
    /// The profile's last-opened-by stamp is written (once a run).
    stamped: bool,
    /// Whether the engine was last told a window is in front (`SetForeground`).
    foreground: Option<bool>,
    /// What it was told before the service went away: said again.
    told_foreground: Option<bool>,
    /// A print job under way (File › Print…).
    printing: Option<inbox_mac::print::Printing>,
    /// An original being saved (File › Save Original…).
    export: Option<original::Export>,
    /// A debug build's Quick Look test run (INBOX_TEST_QUICKLOOK): its next step, and when.
    quick_look_test: Option<(usize, Instant)>,
    /// The last notice INBOX_METRICS logged.
    notice_said: Option<String>,
    /// When a debug build's INBOX_TEST_WAKE posts its wake.
    wake_at: Option<Instant>,
    /// A debug build's INBOX_TEST_REFOCUS: when the mail was ready, and the steps taken.
    refocus: Option<(Instant, usize)>,
    /// The list's conversation rows INBOX_METRICS last logged.
    rows_said: Option<usize>,
    /// The launch's decision about a store that couldn't be opened or read (launch.rs).
    launch: launch::Launch,
    pub(crate) mail_upgrade: MailUpgrade,
    /// A text field has the keyboard (Undo and Redo are its own then).
    typing: bool,
    /// Something other than the list and the reader has the keys (a field, the composer, the
    /// search place's controls): the menu's single-key items let go of their keys.
    keys_elsewhere: bool,
    /// The sidebar row with the keyboard's focus (`nav-N`: its index in switcher_entries).
    nav_focus: Option<usize>,
    /// A `mailto:` link waiting for the mail to be ready.
    mailto: Option<mailto::Mailto>,
    login_error: Option<String>,
    /// Opening at login, as last read (`read_login`: the system is asked on a thread of its own).
    login: Option<inbox_mac::LoginItem>,
    /// Which app opens email links, as last read (`read_mail_links`).
    mail_links: Option<inbox_mac::MailLinks>,
    /// Settings were on screen, to read it again as they open.
    settings_seen: bool,
    #[cfg(all(crypt_release, not(debug_assertions)))]
    updates: update::Updates,
    /// Originals being written for new messages (Forward as Attachment).
    forwards: Vec<forward_attachment::Export>,
    /// Where updating stood at the last poll: the window is drawn again when it moves.
    update_seen: Update,
}

impl Native {
    /// Whether the window shows (minimised counts; closed doesn't). Headless runs always show.
    fn shown(&self) -> bool {
        self.headless || self.handle.as_ref().is_some_and(AppHandle::is_visible)
    }

    /// The window's place in front is told again (to an engine that hasn't heard it).
    pub(crate) fn forget_foreground(&mut self) {
        self.told_foreground = self.foreground.take();
    }

    /// Brings the window back if it was closed, for a menu item that needs it.
    fn show(&self) {
        if let Some(h) = self.handle.as_ref().filter(|h| !h.is_visible()) {
            h.open();
        }
    }
}

/// In a browser: the page is the window, and the system's side of a Mac app isn't there.
#[cfg(target_arch = "wasm32")]
pub fn run() {
    let spec = AppSpec {
        setup: Some(app::setup),
        poll: Some(poll),
        on_key: Some(app::on_key),
        families: ("Inter", "IBM Plex Mono"),
        ..AppSpec::new("Aplos Mail", FALLBACK_SIZE, app::init, shell::view)
    };
    let app = rune::App::new(spec)
        .font_url(crate::web::SANS)
        .font_url(crate::web::MONO)
        .on_modifiers(app::on_modifiers)
        .on_ready(|_| crate::web::shown());
    let handle = app.handle();
    let app = app.init(move || {
        let mut s = app::init();
        s.native.handle = Some(handle);
        s
    });
    app.run();
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run() {
    let headless = rune::is_headless();
    #[cfg(target_os = "linux")]
    rune::set_app_id(APP_ID);
    let mut mail_upgrade = MailUpgrade::None;
    let mut compact = None;
    let mut first = false;
    // A second launch hands over to the running copy and leaves before it opens a window.
    let primary = if headless {
        None
    } else {
        let profile = crate::backend::Profile::choose(APP_ID, false);
        let primary = match instance::claim(&profile.path) {
            instance::Claim::Handed => return,
            instance::Claim::First(primary) => primary,
        };
        // Start Metal/GPU prewarming immediately on its background thread so it overlaps with
        // SQLite schema check, crash hook install, and screen-size queries.
        rune::prewarm_gpu();
        inbox_mac::set_process_name("Aplos Mail");
        // Windows: the installer registered the app's identity (its AppUserModelID, and the
        // `inbox` scheme a toast's click opens); adopting it writes nothing.
        #[cfg(target_os = "windows")]
        {
            let mut id = rune_mac::notify::Identity::new(APP_ID, "Aplos Mail");
            if inbox_platform::has_url_scheme_registered("inbox") {
                id = id.activation("inbox");
            }
            let _adopted = rune_mac::notify::adopt(&id);
        }
        // Mail a newer version of the app has opened: this build would refuse it, so say so in
        // one plain window before anything opens the profile, and leave it as it is. Never an
        // offer to reset it.
        let profile_check = crate::mailer::check_profile(&profile.path);
        if let inbox_api::ProfileCheck::NewerVersion { schema, supported } = profile_check {
            if std::env::var_os("INBOX_METRICS").is_some() {
                let by = std::fs::read_to_string(profile.path.join(STAMP)).map_or_else(|_| "an unknown build".to_owned(), |l| l.trim().to_owned());
                eprintln!("inbox: the profile is schema {schema}, last opened by {by}; this build ({}) reads up to {supported}", version());
            }
            launch::newer_version(&profile.path);
            return;
        }
        if matches!(profile_check, inbox_api::ProfileCheck::Ready { schema } if schema < crate::mailer::SCHEMA) {
            mail_upgrade = MailUpgrade::Waiting(Instant::now());
        }
        first = trying() || first_run(&profile, profile_check);
        compact = if first {
            Some(crate::onboard::WINDOW)
        } else {
            // Closed halfway through its setup: that's what opens, at its own size.
            crate::store::setting_up(APP_ID, &profile.path).then_some(crate::onboard::setup::WINDOW)
        };
        primary
    };
    // A debug build's way to prove the reader's caught panics leave no alert and no first
    // failure in the report, headless (INBOX_TEST_CRASH_HOOK).
    if !headless || (cfg!(debug_assertions) && inbox_api::lab_var_os!("INBOX_TEST_CRASH_HOOK").is_some()) {
        crash::install(version());
    }
    if headless {
        rune::prewarm_gpu();
    }
    let size = if headless { FALLBACK_SIZE } else { compact.map_or_else(|| window_size(None), |size| within(size, visible_room())) };
    let spec = AppSpec {
        min_size: Some(MIN_SIZE),
        scenes: scenes::all(),
        setup: Some(app::setup),
        poll: Some(poll),
        on_key: Some(app::on_key),
        // The platform's own UI face (SF on macOS, Segoe UI on Windows), Inter where it has none.
        families: ("System Font, Inter", "ui-monospace, Inter"),
        ..AppSpec::new("Aplos Mail", size, app::init, shell::view)
    };
    // Every layout draws its own 52 point band: macOS keeps its traffic lights in it, Windows
    // gets Rune's caption buttons at its end, Linux keeps the native frame.
    let mut app = rune::App::new(spec)
        .titlebar(Titlebar::new(if cfg!(windows) { 32.0 } else { theme::BAND }))
        .chrome(Chrome { full_size_content: true, traffic_lights: Some((18.0, (theme::BAND - 14.0) / 2.0)), drag_regions: true })
        .keep_running()
        .standard_menus()
        .on_close(on_close)
        .on_quit(on_quit)
        .on_modifiers(app::on_modifiers)
        .on_open_url(open_url)
        // A new message from anywhere (status.rs).
        .global_shortcut(status::SHORTCUT, status::quick_compose);
    #[cfg(any(windows, target_os = "linux"))]
    {
        app = app.on_window(window_chrome::configure);
    }
    // A test build that closes its window once the mail is there (`closes`) never takes the front.
    if closes() {
        app = app.open_inactive();
    }
    let handle = app.handle();
    let code_cards = (!headless).then(|| code_card::install(&mut app));
    // The menu bar's item (the tray elsewhere) can show before the first frame: its picks come
    // to the app's queue from the start (status.rs).
    status::install(handle.clone());
    if let Some(primary) = primary {
        primary.serve(handle.clone());
    }
    if !headless {
        // After the first frame: waking from sleep and notification clicks reach the app.
        let ready = handle.clone();
        let mut once = false;
        app = app.on_ready(move |win| {
            if std::mem::replace(&mut once, true) {
                return;
            }
            // Mark first frame presented and kick off deferred post-launch work (built-in theme
            // folder watcher, NSStatusItem setup, and the fallback fonts, loaded by the next view).
            let on_ready_app = ready.clone();
            on_ready_app.update(move |s, _| {
                s.native.ready = true;
                s.on_window_ready();
            });
            #[cfg(not(target_os = "windows"))]
            let _ = win;
            #[cfg(target_os = "windows")]
            {
                let win_handle = win.clone();
                ready.update(move |s, _| s.native.window = Some(win_handle));
            }
            // Waking from sleep: AppKit's notification on macOS, `inbox-platform`'s elsewhere.
            #[cfg(target_os = "macos")]
            let woke = ready.clone();
            #[cfg(target_os = "macos")]
            inbox_mac::on_wake(move || woke.update(wake));
            #[cfg(not(target_os = "macos"))]
            let woke = ready.clone();
            #[cfg(not(target_os = "macos"))]
            inbox_platform::on_wake(move || woke.update(wake));
            // The menus' key equivalents go through the app's own queue (the menu bar's path
            // drops a key pressed while the bar is changing).
            keys::install(ready.clone());
            // A click on one of the app's notifications: `inbox_mac::notify` on macOS (with
            // explicit sign-in code / sign-in link categories), Rune's on Windows, and D-Bus on
            // Linux.
            #[cfg(target_os = "macos")]
            {
                let clicked = ready.clone();
                inbox_mac::notify::on_click(move |click| clicked.update(move |s, tx| watch::clicked_mac(s, click, tx)));
            }
            #[cfg(target_os = "windows")]
            {
                let clicked = ready.clone();
                rune_mac::notify::on_click(move |click| clicked.update(move |s, tx| watch::clicked(s, click, tx)));
            }
            #[cfg(target_os = "linux")]
            {
                let clicked = ready.clone();
                inbox_platform::linux_notify_on_click(move |click| clicked.update(move |s, tx| watch::clicked_linux(s, click, tx)));
                inbox_platform::linux_notify_refresh();
            }
            #[cfg(target_os = "macos")]
            inbox_mac::refresh_permission();
            // A `mailto:` that started the app (a clicked link, `xdg-open`) opens once the mail
            // is ready.
            #[cfg(not(target_os = "macos"))]
            if let Some(mailto_arg) = instance::launch_mailto() {
                let r = ready.clone();
                r.update(move |s, tx| open_url(s, &mailto_arg, tx));
            }
        });
    }
    app = app.init(move || {
        let mut s = app::init();
        s.native.handle = Some(handle);
        s.native.headless = headless;
        s.native.mail_upgrade = mail_upgrade;
        s.native.compact = compact;
        s.native.code_cards.window = code_cards;
        s.onboard.expected = first;
        s.onboard.shown = first || s.onboard.setup.is_some();
        if !headless && trying() {
            s.try_out();
        }
        s
    });
    if std::env::var_os("INBOX_METRICS").is_some() {
        app = app.on_frame_encoded(frame_meter());
    }
    app.run();
}

/// The size the window opens at: where the person left it, if that display is still there
/// (AppKit then puts it back in place once it exists, `tend`), else the first launch's: most
/// of a small display, a page on a large one, centred (winit centres a window opened without a
/// position).
#[cfg(not(target_arch = "wasm32"))]
fn window_size(room: Option<(f64, f64)>) -> (f32, f32) {
    // A try-out is a new person's first time, whatever size this Mac's test builds last had.
    if !trying()
        && inbox_mac::saved_frame_shows(FRAME) == Some(true)
        && let Some(size) = rune_mac::saved_size(FRAME)
    {
        return within(size, room);
    }
    let Some((w, h)) = room.or_else(visible_room) else { return FALLBACK_SIZE };
    let fit = |share: f64, lo: f64, hi: f64, room: f64| (share * room).clamp(lo, hi).min(room).floor() as f32;
    let size = (fit(FIRST_SHARE, FIRST_MIN.0, FIRST_MAX.0, w), fit(FIRST_SHARE, FIRST_MIN.1, FIRST_MAX.1, h));
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: the first window is {}x{} on a screen with {w}x{h} points of room", size.0, size.1);
    }
    size
}

/// A window on the first run to click through, over the demo's mail (INBOX_TRY_SETUP=1 with INBOX_DEMO=1;
/// a test build only): `scripts/try-onboarding.sh`.
#[cfg(not(target_arch = "wasm32"))]
fn trying() -> bool {
    let on = |v: Option<std::ffi::OsString>| v.is_some_and(|v| v == "1");
    on(inbox_api::lab_var_os!("INBOX_TRY_SETUP")) && on(inbox_api::lab_var_os!("INBOX_DEMO"))
}

/// The room the first display has: AppKit's word on macOS, the shell's on Windows.
#[cfg(not(target_arch = "wasm32"))]
fn visible_room() -> Option<(f64, f64)> {
    #[cfg(target_os = "windows")]
    return inbox_platform::visible_screen();
    #[cfg(not(target_os = "windows"))]
    inbox_mac::visible_screen()
}

/// `size`, no larger than the screen has room for.
#[cfg(not(target_arch = "wasm32"))]
fn within(size: (f32, f32), room: Option<(f64, f64)>) -> (f32, f32) {
    room.map_or(size, |(w, h)| (size.0.min(w as f32), size.1.min(h as f32)))
}

/// The size the window grows into as the inbox arrives: the app's own (`app`), or what the person made
/// of the small window (`now`, asked to be `was`) where they made it larger. It never draws in.
#[cfg(not(target_arch = "wasm32"))]
fn grown(app: (f32, f32), was: (f32, f32), now: Option<(f64, f64)>) -> (f32, f32) {
    let Some((w, h)) = now.map(|(w, h)| (w as f32, h as f32)) else { return app };
    if (w - was.0).abs() < 3.0 && (h - was.1).abs() < 3.0 { app } else { (app.0.max(w), app.1.max(h)) }
}

/// Whether this launch opens on the first run: a profile not made yet, or one with no account
/// (and no demo in its place), read from disk before the window exists so it opens at the first
/// run's size. A guess the engine's directory confirms (`App::onboard_tick`).
#[cfg(not(target_arch = "wasm32"))]
fn first_run(profile: &crate::backend::Profile, check: inbox_api::ProfileCheck) -> bool {
    match check {
        inbox_api::ProfileCheck::Missing | inbox_api::ProfileCheck::Ready { .. } => !crate::backend::options(profile, false).demo && crate::mailer::profile_facts(&profile.path).accounts == 0,
        inbox_api::ProfileCheck::NewerVersion { .. } | inbox_api::ProfileCheck::Unreadable => false,
    }
}

/// The window's size follows the first run: small while its pages are up (each step's own height,
/// its top edge staying put), then grown on a spring into the app's own size as the inbox arrives (and drawn in again when the last account goes).
/// AppKit keeps the frame only at the app's size. A window in full screen waits until it's out.
#[cfg(not(target_arch = "wasm32"))]
fn fit_first_run(s: &mut App, tx: &mut Tx) {
    let asked = s.onboard.shown.then(|| if s.onboard.setup.is_some() { crate::onboard::setup::WINDOW } else { s.onboard.stage.window() });
    if asked != s.native.compact && !rune_mac::is_full_screen() {
        let was = std::mem::replace(&mut s.native.compact, asked);
        let spot = inbox_mac::window_spot();
        let room = spot.map(|s| s.room);
        let size = if let Some(size) = asked {
            if was.is_none() {
                inbox_mac::keep_frame(None);
                s.native.framed = false;
                s.native.grown_at = None;
            }
            within(size, room.or_else(visible_room))
        } else {
            s.native.grown_at = Some(Instant::now() + GROWN_AFTER);
            tx.wake_after(GROWN_AFTER);
            grown(window_size(room), was.unwrap_or_default(), spot.map(|s| s.size))
        };
        if s.mail.settings().reduce_motion || shell::turn::reduced() {
            tx.resize_window_instant(size);
        } else {
            tx.motion(GROW);
            tx.resize_window(size);
        }
        // A window the person moved grows where they put it, as far as its screen lets it.
        let steps = was.is_some() && asked.is_some() && asked != Some(crate::onboard::setup::WINDOW);
        if !steps && (was.is_none() || spot.is_none_or(|s| s.centred)) {
            tx.center_window();
        }
    }
    if s.native.compact.is_some() || s.native.framed {
        return;
    }
    // Nor is a try-out's window the next test build's.
    if trying() {
        return;
    }
    match s.native.grown_at {
        // Opened at the app's size: back where the person left it.
        None => s.native.framed = rune_mac::remember_frame(FRAME),
        // Grown into it: where it landed is its place from now on.
        Some(at) if Instant::now() >= at => {
            s.native.framed = inbox_mac::keep_frame(Some(FRAME));
            s.native.grown_at = None;
        }
        Some(_) => {}
    }
}

/// `poll`, then the window's title, frame and menus follow the state.
fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    #[cfg(all(crypt_release, not(debug_assertions)))]
    update::poll(s, tx);
    let changed = app::poll(s, now, tx);
    tend(s, tx);
    let upgrade_changed = s.native.mail_upgrade.poll(s.mail.ready() || s.mail.directory().none() || s.fault.is_some(), tx);
    let update = update_state(s);
    let moved = std::mem::replace(&mut s.native.update_seen, update) != update;
    // A change no input caused mounts at once unless asked: the update line fades in.
    if moved {
        tx.animated();
    }
    changed || moved || upgrade_changed
}

/// After anything changed the mail: the menus' enabled items, checkmarks and titles, the
/// window's title, and (once the window exists) AppKit keeping its frame.
pub(crate) fn tend(s: &mut App, tx: &mut Tx) {
    if !s.native.headless {
        #[cfg(not(target_arch = "wasm32"))]
        fit_first_run(s, tx);
        if !s.native.tidied {
            s.native.tidied = inbox_mac::tidy_menus();
        }
        // The first click into a window that isn't key only brings it forward (Ryan, 2026-12-03:
        // "it should just focus it, not click on an email"). Once winit's view class exists.
        if !s.native.first_click {
            s.native.first_click = inbox_mac::first_click_only_activates();
        }
        // The pointer's shape changes in the frame the layout under it does, not at the next
        // mouse move (Ryan, 2026-12-03: "Why is my cursor a typing cursor?").
        if !s.native.cursor_follows {
            s.native.cursor_follows = inbox_mac::cursor_follows_layout();
        }
    }
    if let Some(on) = s.native.told_foreground.take() {
        foreground(s, on);
    }
    let settings = *s.mail.overlay() == crate::mail::Overlay::Settings;
    if s.native.login.is_none() || (settings && !s.native.settings_seen) {
        s.native.login.get_or_insert(inbox_mac::LoginItem::Unavailable);
        read_login(s, None);
        read_mail_links(s);
    }
    s.native.settings_seen = settings;
    let title = menu::title(s);
    if title != s.native.title {
        tx.set_title(if cfg!(any(windows, target_os = "linux")) { format!("Aplos Mail — {title}") } else { title.clone() });
        s.native.title = title;
    }
    s.native.typing = app::typing(tx);
    keys::tend(s);
    // For INBOX_METRICS: each notice as it changes, so a run without a screen can say what the
    // window showed (Print All's progress, round 13).
    if std::env::var_os("INBOX_METRICS").is_some()
        && let crate::mail::Notice::Shown { text, .. } = s.mail.notice()
        && s.native.notice_said.as_deref() != Some(text.as_str())
    {
        eprintln!("inbox: notice shown: {text}");
        s.native.notice_said = Some(text.clone());
    }
    s.native.keys_elsewhere = !app::app_has_keys(s, tx);
    s.native.nav_focus = tx.focused().and_then(|k| k.rsplit('/').next()).and_then(|k| k.strip_prefix("nav-")).and_then(|n| n.parse().ok());
    session::finish(s, tx);
    session::keep(s, tx);
    // A debug build's way to see the crash path: INBOX_TEST_PANIC=N fails N seconds after the
    // mail is ready (0 at once), leaving time to type something first.
    if cfg!(debug_assertions)
        && !s.native.headless
        && s.mail.ready()
        && let Some(after) = inbox_api::lab_var!("INBOX_TEST_PANIC").ok().and_then(|v| v.parse::<u64>().ok())
    {
        let at = *s.native.panic_at.get_or_insert_with(|| Instant::now() + Duration::from_secs(after));
        if Instant::now() >= at {
            panic!("INBOX_TEST_PANIC asked for a failure");
        }
        tx.wake_after(Duration::from_millis(250));
    }
    // And of the window in front, which a locked console never gives: INBOX_TEST_FRONT=1 tells
    // the engine so once the mail is ready (⌘W then tells it otherwise, as always).
    if cfg!(debug_assertions)
        && !s.native.headless
        && s.mail.ready()
        && s.native.foreground.is_none()
        && inbox_api::lab_var_os!("INBOX_TEST_FRONT").is_some()
    {
        foreground(s, true);
    }
    // And of the window going to the back and coming forward, which a locked console never
    // gives either: INBOX_TEST_REFOCUS="b2,f20" sends it back 2 s after the mail is ready and
    // forward at 20 s, through the window's own handler.
    if cfg!(debug_assertions)
        && !s.native.headless
        && s.mail.ready()
        && let Ok(steps) = inbox_api::lab_var!("INBOX_TEST_REFOCUS")
    {
        let steps: Vec<(bool, f64)> = steps.split(',').filter_map(|t| Some((t.starts_with('f'), t.get(1..)?.parse::<f64>().ok()?))).collect();
        let (ready, done) = *s.native.refocus.get_or_insert((Instant::now(), 0));
        if let Some(&(on, at)) = steps.get(done) {
            let at = ready + Duration::from_secs_f64(at);
            if Instant::now() >= at {
                s.native.refocus = Some((ready, done + 1));
                window_focus(s, on);
                tx.wake_after(Duration::ZERO);
            } else {
                tx.wake_after(at - Instant::now());
            }
        }
    }
    // For INBOX_METRICS in a lab build: the list's conversation rows as their number changes,
    // with the wall clock, so a run without a screen can say when new mail reached the list.
    if crate::mailer::LAB && std::env::var_os("INBOX_METRICS").is_some() {
        let n = s.mail.list().held().iter().filter(|r| matches!(r, inbox_api::Row::Thread(_) | inbox_api::Row::Stack(_))).count();
        if s.native.rows_said != Some(n) {
            s.native.rows_said = Some(n);
            eprintln!("inbox: list rows {n} at {} ms", inbox_core::time::now_ms());
        }
    }
    quicklook::test(s, tx);
    // And of a draft with a file, which the file panel can't give a locked console:
    // INBOX_TEST_ATTACH=path attaches it to the first draft opened, once, as a drop would.
    if cfg!(debug_assertions)
        && !s.native.headless
        && s.composer.draft.is_some()
        && let Some(path) = inbox_api::lab_var!("INBOX_TEST_ATTACH").ok().filter(|p| !p.is_empty())
    {
        static ATTACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ATTACHED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            app::dropped_files(s, &[std::path::PathBuf::from(path)], tx);
        }
    }
    // And of waking from sleep, which a shared test Mac can't do: INBOX_TEST_WAKE=N posts the
    // system's own wake notification N seconds after the mail is ready, once.
    if cfg!(debug_assertions)
        && !s.native.headless
        && s.mail.ready()
        && let Some(after) = inbox_api::lab_var!("INBOX_TEST_WAKE").ok().and_then(|v| v.parse::<u64>().ok())
    {
        static WOKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let at = *s.native.wake_at.get_or_insert_with(|| Instant::now() + Duration::from_secs(after));
        if Instant::now() >= at {
            if !WOKEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                inbox_mac::post_wake_for_test();
            }
        } else {
            tx.wake_after(at - Instant::now());
        }
    }
    // And of opening at login: INBOX_TEST_LOGIN=on or off sets it once, as Settings would.
    static LOGIN_TESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if cfg!(debug_assertions)
        && !s.native.headless
        && let Ok(v) = inbox_api::lab_var!("INBOX_TEST_LOGIN")
        && !LOGIN_TESTED.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        let before = inbox_mac::login_item();
        mac_change(s, MacChange::Login(v == "on"), tx);
        eprintln!("inbox: open at login {before:?}, set {v}");
    }
    // The build that last opened this profile, beside it, once the engine has it open: the
    // newer-version window and scripts/check-migration.sh name it. Written off the main thread
    // so `poll` never blocks on filesystem sync/rename.
    if !s.native.headless && !s.native.stamped && s.mail.ready() {
        s.native.stamped = true;
        let profile = s.profile_path().to_path_buf();
        let _spawned = std::thread::Builder::new().name("inbox-stamp".into()).spawn(move || {
            stamp_profile(&profile);
        });
    }
    if s.mail.ready()
        && let Some(m) = s.native.mailto.take()
    {
        write_to(s, m, tx);
    }
    // And of Help › Send Feedback…, which a headless run has no menu bar to pick:
    // INBOX_TEST_FEEDBACK=N picks it N seconds after the mail is ready, once.
    if cfg!(debug_assertions)
        && s.mail.ready()
        && let Some(after) = inbox_api::lab_var!("INBOX_TEST_FEEDBACK").ok().and_then(|v| v.parse::<f64>().ok())
    {
        static AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        static PICKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let at = *AT.get_or_init(|| Instant::now() + Duration::from_secs_f64(after));
        if Instant::now() < at {
            tx.wake_after(at - Instant::now());
        } else if !PICKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            feedback(s, tx);
        }
    }
    #[cfg(not(all(crypt_release, not(debug_assertions))))]
    if cfg!(debug_assertions)
        && let Some(due) = test_update_due()
    {
        tx.wake_after(due);
    }
    launch::tend(s, tx);
    code_card::tend(s, tx);
    if closes() && s.mail.ready() {
        static CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !CLOSED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tx.close_window();
        }
    }
    watch::tend(s, tx);
    if let Some(left) = status::tend(s) {
        tx.wake_after(left);
    }
    print::tend(s, tx);
    menu::sync(s);
    forward_attachment::tend(s);
}

/// A bundle's: "0.1.0 (1234) · abc1234" (the release version, the build number, the commit); a
/// development build's: "0.1.0 · development". About, crash reports and the notary's records say
/// the same.
/// The file in the profile folder naming the build that last opened it.
const STAMP: &str = "last-opened-by.txt";

/// Writes "Inbox 0.1.0 (1234) · abc1234" to the profile's stamp, whole or not at all.
fn stamp_profile(profile: &std::path::Path) {
    let path = profile.join(STAMP);
    let line = format!("Inbox {}\n", version());
    if std::fs::read_to_string(&path).is_ok_and(|old| old == line) {
        return;
    }
    let tmp = path.with_extension("txt.tmp");
    #[cfg(windows)]
    let moved = std::fs::write(&tmp, &line).and_then(|()| inbox_platform::atomic_replace(&tmp, &path));
    #[cfg(not(windows))]
    let moved = std::fs::write(&tmp, &line).and_then(|()| std::fs::rename(&tmp, &path));
    if moved.is_err() {
        let _removed = std::fs::remove_file(&tmp);
    }
}

/// INBOX_TEST_CLOSED: a test build goes on with its window closed, as after ⌘W.
fn closes() -> bool {
    crate::mailer::LAB && std::env::var_os("INBOX_TEST_CLOSED").is_some()
}

/// `inbox --code-card`: one login code card with no app behind it (code_card.rs), if that's what
/// was asked for; the program's exit code.
pub fn code_card_alone() -> Option<i32> {
    std::env::args().nth(1).filter(|a| a == code_card::ALONE).map(|_| code_card::alone())
}

/// The service's panics are written down as the app's are (crash.rs).
pub(crate) fn log_panics() {
    crash::install_quiet(format!("{} service", version()));
}

/// Shows the folder that reports of what failed are in.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn show_reports() {
    let Some(folder) = crash::folder().filter(|_| rune::tooling::headless_run().is_none()) else { return };
    #[cfg(target_os = "macos")]
    let _shown = std::process::Command::new("/usr/bin/open").arg(&folder).status();
    #[cfg(not(target_os = "macos"))]
    inbox_platform::open_file(&folder);
}

/// For the service's keeper: writes down that a fault ended the service.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn service_ended(version: &str, profile: &std::path::Path, ends: &inbox_server::keeper::Ends) {
    crash::service_ended(version, profile, ends);
}

pub(crate) fn version() -> String {
    inbox_platform::build_version(env!("CARGO_PKG_VERSION"), env!("INBOX_STAMP_BUILD"), env!("INBOX_STAMP_COMMIT"))
}

/// Where updating stands: the app menu's item, the window's line and Settings say it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Update {
    /// This build doesn't update itself (a local or lab build, or a copy outside a distributed
    /// install).
    #[default]
    Off,
    Idle,
    Checking,
    /// A check the person asked for found nothing newer.
    Current,
    /// A newer version is downloaded and checked: quitting installs it, Restart to Update now.
    Ready,
}

#[cfg(all(crypt_release, not(debug_assertions)))]
pub(crate) fn update_state(s: &App) -> Update {
    s.native.updates.state()
}
#[cfg(not(all(crypt_release, not(debug_assertions))))]
pub(crate) fn update_state(_: &App) -> Update {
    test_update()
}

/// A development build shows each state for a look at it: INBOX_TEST_UPDATE=idle, checking,
/// current or ready, or ready@N (Idle, then Ready N seconds after the app first asks). The state,
/// and when it turns Ready.
#[cfg(not(all(crypt_release, not(debug_assertions))))]
fn test_update_plan() -> (Update, Option<Instant>) {
    static PLAN: std::sync::OnceLock<(Update, Option<Instant>)> = std::sync::OnceLock::new();
    *PLAN.get_or_init(|| {
        if !cfg!(debug_assertions) {
            return (Update::Off, None);
        }
        let v = inbox_api::lab_var!("INBOX_TEST_UPDATE").unwrap_or_default();
        if let Some(secs) = v.strip_prefix("ready@").and_then(|n| n.parse::<f64>().ok()) {
            return (Update::Idle, Some(Instant::now() + Duration::from_secs_f64(secs)));
        }
        let state = match v.as_str() {
            "idle" => Update::Idle,
            "checking" => Update::Checking,
            "current" => Update::Current,
            "ready" => Update::Ready,
            _ => Update::Off,
        };
        (state, None)
    })
}

#[cfg(not(all(crypt_release, not(debug_assertions))))]
fn test_update() -> Update {
    match test_update_plan() {
        (_, Some(at)) if Instant::now() >= at => Update::Ready,
        (state, _) => state,
    }
}

/// How long until the test's update turns Ready, for a wake then.
#[cfg(not(all(crypt_release, not(debug_assertions))))]
fn test_update_due() -> Option<Duration> {
    test_update_plan().1.and_then(|at| at.checked_duration_since(Instant::now()))
}

/// Restart to Update, or a check for updates the person asked for.
pub(crate) fn update_now(s: &mut App, tx: &mut Tx) {
    #[cfg(all(crypt_release, not(debug_assertions)))]
    update::press(s, tx);
    #[cfg(not(all(crypt_release, not(debug_assertions))))]
    {
        let _ = tx;
        if std::env::var_os("INBOX_METRICS").is_some() {
            eprintln!("inbox: update pressed at {:?} (this build doesn't update itself)", update_state(s));
        }
    }
}

/// A release whose version is below 1.0 is the beta.
pub(crate) fn beta() -> bool {
    release_version().split('.').next() == Some("0")
}

fn release_version() -> String {
    option_env!("CRYPT_RELEASE_VERSION").map(str::to_owned).or_else(|| inbox_mac::info("CFBundleShortVersionString")).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
}

/// The About panel's line, after its "Version": "0.1.0 Beta (1234)" for a release, "Dev 1234 ·
/// abc1234" for the dev channel, "0.1.0 Beta · development" for a local build. A release names
/// no commit (the feedback message carries the whole `version`).
fn about_version() -> String {
    let whole = version();
    if option_env!("CRYPT_RELEASE_CHANNEL") == Some("dev") {
        let build = option_env!("CRYPT_BUILD_NUMBER").unwrap_or("");
        let commit = whole.rsplit(" · ").next().unwrap_or("");
        return format!("Dev {build} · {commit}");
    }
    let version = release_version();
    let mut out = if beta() { format!("{version} Beta") } else { version.clone() };
    let rest = whole.strip_prefix(&version).unwrap_or("");
    match rest.split(" · ").next() {
        // " (1234)": a release's build, without its commit.
        Some(build) if !build.is_empty() && option_env!("CRYPT_RELEASE_CHANNEL").is_some() => out.push_str(build),
        _ => out.push_str(rest),
    }
    out
}

/// "Crypt 0.1.0 Beta", "Crypt Dev 1234": Settings' line beside Check for Updates.
pub(crate) fn name_and_version() -> String {
    let line = about_version();
    let short = line.split(" (").next().unwrap_or(&line).split(" · ").next().unwrap_or(&line);
    format!("Aplos Mail {short}")
}

/// Help › Send Feedback on Public GitHub… and ⌘K's: opens a prefilled public GitHub issue on
/// `notkainoa/crypt` in the browser (never composes an email and never contacts Crypt's team).
/// Only the version, system, and sanitized crash places are prefilled for the person to review
/// or delete before submitting; nothing is sent on its own.
pub(crate) fn feedback(s: &mut App, tx: &mut Tx) {
    let url = feedback_issue_url(s);
    open_github_issue(s, tx, url);
}

/// Public-safe facts for GitHub Issues: version, OS/chip, and sanitized crash places only.
fn feedback_facts(s: &App) -> inbox_api::feedback::Facts {
    #[cfg(not(target_arch = "wasm32"))]
    return inbox_server::feedback::facts(s.profile_path(), version(), String::new(), Vec::new(), crash::folder());
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        inbox_api::feedback::Facts { version: version(), system: "Web".to_owned(), ..Default::default() }
    }
}

/// Prefilled public GitHub URL for Help › Send Feedback on Public GitHub….
pub(crate) fn feedback_issue_url(s: &App) -> String {
    inbox_api::feedback::feedback_url(&feedback_facts(s))
}

/// Prefilled public GitHub URL for Help › Report an Issue on Public GitHub….
pub(crate) fn report_issue_url(s: &App) -> String {
    inbox_api::feedback::issue_url(&feedback_facts(s))
}

/// Help › Report an Issue on Public GitHub…, ⌘K, Settings, and a message that couldn't be shown:
/// opens a prefilled public GitHub issue on `notkainoa/crypt` in the browser for the person to
/// check and submit. Nothing is sent on its own. Where no browser takes it, the link is copied.
pub(crate) fn report_issue(s: &mut App, tx: &mut Tx) {
    let url = report_issue_url(s);
    open_github_issue(s, tx, url);
}

fn open_github_issue(s: &mut App, tx: &mut Tx, url: String) {
    if s.native.headless {
        eprintln!("inbox: open link {url}");
        return;
    }
    if tx.open_url(&url).is_err() {
        let words = "The link to a public GitHub issue is copied. Paste it into your browser to review before submitting.".to_owned();
        s.agents_ran(crate::agents::Ran { ok: true, result: words, copy: Some(url) }, Some(tx));
    }
}

/// A phone that asks to be let in while the window isn't in front is told of (`watch::phone_asks`).
pub(crate) fn phone_asks(s: &mut App) {
    watch::phone_asks(s);
}

/// The window came forward (true) or went to the back (false): the engine is told, and what's
/// being written is kept as it goes (another app, the Attach panel).
pub(crate) fn window_focus(s: &mut App, focused: bool) {
    s.mail.set_away(!focused);
    foreground(s, focused);
    if !focused {
        crate::parts::sidebar::on_window_blur();
        s.composer.save_if_dirty();
    }
}

/// The window became active (true) or resigned, was closed or hidden (false): coming forward,
/// the engine has a quick look for new mail on each account that hasn't looked in the last 15 s
/// (worker/live.rs `freshen`), then checks more often while a window is in front, at its poll
/// interval otherwise.
pub(crate) fn foreground(s: &mut App, on: bool) {
    if s.native.headless || s.native.foreground == Some(on) {
        return;
    }
    if s.submit_native(inbox_api::Command::SetForeground(on)).is_some() {
        s.native.foreground = Some(on);
        if std::env::var_os("INBOX_METRICS").is_some() {
            eprintln!("inbox: in front {on} at {} ms", inbox_core::time::now_ms());
        }
        // Back from System Settings, perhaps, where the person allowed it.
        if on && *s.mail.overlay() == crate::mail::Overlay::Settings {
            read_login(s, None);
            read_mail_links(s);
        }
    }
}


/// The reader's Print… is ready (`Effect::Print`): the system's print panel. False where there's
/// none, for the reader's page in the browser instead.
pub(crate) fn print(s: &mut App) -> bool {
    print::start(s)
}

/// An engine answer for the Mac side: whether the window may show something of it. The menu
/// bar's count, the look for news to notify of and the word that the window is in front don't.
pub(crate) fn answer(s: &mut App, id: u64, result: Result<inbox_api::Answer, inbox_api::Fault>) -> bool {
    if original::answer(s, id, &result) || forward_attachment::answer(s, id, &result) {
        return true;
    }
    if !status::answer(s, id, &result) {
        watch::answer(s, id, result);
    }
    false
}

/// The Mac woke from sleep. Rune's timers don't count the time asleep, so the clock, "Today" and
/// the next look for mail would wait out what was left of them: a poll now catches the clock up,
/// and every account looks for new mail.
fn wake(s: &mut App, tx: &mut Tx) {
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: woke from sleep");
    }
    crate::host::Host::send(s, crate::mail::Event::CheckMail, tx);
    code_card::woke(s);
    crate::parts::peace::woke(inbox_core::time::LocalClock::now().today());
    tx.wake_after(Duration::ZERO);
}

/// A link the system opened with the app: a `mailto:` starts a message with its fields, once
/// the mail is ready (a link can be what launched the app).
pub(crate) fn open_url(s: &mut App, url: &str, tx: &mut Tx) {
    // Windows: a click on one of the app's notifications comes back as one of its own links.
    #[cfg(target_os = "windows")]
    if let Some(click) = rune_mac::notify::click_from_url(url) {
        watch::clicked(s, click, tx);
        return;
    }
    // An invitation from another server: put in Join's field, for the person to go on from.
    if url.starts_with(crate::servers::INVITE) && s.remote.available {
        s.native.show();
        crate::host::Host::send(s, crate::mail::Event::OpenSettings, tx);
        crate::host::Host::remote_act(s, crate::remote::Act::Open, tx);
        s.servers.invited(url);
        tx.focus_when_shown("invite-field", true);
        return;
    }
    // Windows and Linux: a `mailto:` a later launch handed the running copy (instance.rs).
    #[cfg(not(target_os = "macos"))]
    let decoded = instance::decode_forwarded_mailto(url);
    #[cfg(not(target_os = "macos"))]
    let url = decoded.as_deref().unwrap_or(url);
    let Some(m) = mailto::parse(url) else { return };
    s.native.show();
    if s.mail.ready() {
        write_to(s, m, tx);
    } else {
        s.native.mailto = Some(m);
    }
}

/// A new message with a `mailto:` link's fields.
fn write_to(s: &mut App, m: mailto::Mailto, tx: &mut Tx) {
    use crate::compose::Field;
    use crate::host::Host;
    s.send(crate::mail::Event::Compose(crate::compose::Mode::New), tx);
    if s.composer.draft.is_none() {
        return;
    }
    for a in &m.to {
        s.compose_pick(Field::To, a.clone());
    }
    if !m.cc.is_empty() || !m.bcc.is_empty() {
        s.compose_toggle(true);
    }
    for a in &m.cc {
        s.compose_pick(Field::Cc, a.clone());
    }
    for a in &m.bcc {
        s.compose_pick(Field::Bcc, a.clone());
    }
    for (field, value) in [(Field::Subject, &m.subject), (Field::Body, &m.body)] {
        if !value.is_empty() {
            // The body keeps the signature block the new message began with, under the link's
            // words: replacing the text would drop it.
            let text = if field == Field::Body {
                format!("{value}{}", s.composer.draft.as_ref().map_or("", |d| d.fields.signature.as_str()))
            } else {
                value.clone()
            };
            s.compose_edit(field).replace_text(text);
            s.compose_edited(field, tx);
        }
    }
    // Addressed already: the caret goes where the writing starts.
    if !m.to.is_empty() {
        s.compose_edit(Field::To).focused = false;
        s.compose_edit(if m.subject.is_empty() { Field::Subject } else { Field::Body }).focused = true;
    }
}

/// Whether the app opens at login, as the system says: macOS's login item, Windows' and Linux's
/// autostart entries.
fn platform_login() -> inbox_mac::LoginItem {
    #[cfg(target_os = "macos")]
    return inbox_mac::login_item();
    #[cfg(not(target_os = "macos"))]
    login_item(inbox_platform::login_item())
}

/// Sets opening at login, answering the state the system reports after it.
fn platform_set_login(on: bool) -> Result<inbox_mac::LoginItem, String> {
    #[cfg(target_os = "macos")]
    return inbox_mac::set_login_item(on);
    #[cfg(not(target_os = "macos"))]
    inbox_platform::set_login_item(on).map(login_item)
}

/// `inbox-platform`'s login state as the Mac's type (Settings shows the same choices either way).
#[cfg(not(target_os = "macos"))]
fn login_item(state: inbox_platform::LoginState) -> inbox_mac::LoginItem {
    match state {
        inbox_platform::LoginState::Off => inbox_mac::LoginItem::Off,
        inbox_platform::LoginState::On => inbox_mac::LoginItem::On,
        inbox_platform::LoginState::Unavailable => inbox_mac::LoginItem::Unavailable,
    }
}

/// Whether the system allows notifications, as Settings shows it.
fn platform_permission() -> inbox_mac::Permission {
    #[cfg(target_os = "macos")]
    return inbox_mac::permission();
    #[cfg(target_os = "windows")]
    return if rune_mac::notify::available() { inbox_mac::Permission::Allowed } else { inbox_mac::Permission::Unavailable };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    match inbox_platform::linux_notify_permission() {
        inbox_platform::NotifyPermission::Unknown => inbox_mac::Permission::Unknown,
        inbox_platform::NotifyPermission::Allowed => inbox_mac::Permission::Allowed,
        inbox_platform::NotifyPermission::Refused => inbox_mac::Permission::Refused,
        inbox_platform::NotifyPermission::Unavailable => inbox_mac::Permission::Unavailable,
    }
}

/// Opening at login is asked of the system on a thread of its own, or set first (`set`): at launch,
/// as Settings open and as the window comes forward with them open.
#[cfg(not(target_arch = "wasm32"))]
fn read_login(s: &App, set: Option<bool>) {
    let Some(h) = s.native.handle.clone().filter(|_| !s.native.headless) else { return };
    let _started = std::thread::Builder::new().name("inbox-login-item".into()).spawn(move || {
        let error = set.and_then(|on| platform_set_login(on).err());
        let login = platform_login();
        h.update(move |s: &mut App, _: &mut Tx| {
            if set.is_some() {
                s.native.login_error = error;
            }
            s.native.login = Some(login);
        });
    });
}
#[cfg(target_arch = "wasm32")]
fn read_login(_: &App, _: Option<bool>) {}

/// Which app opens email links is asked of the system on a thread of its own: at launch and as
/// Settings open.
#[cfg(target_os = "macos")]
fn read_mail_links(s: &App) {
    let Some(h) = s.native.handle.clone().filter(|_| !s.native.headless) else { return };
    let _started = std::thread::Builder::new().name("inbox-mail-links".into()).spawn(move || {
        let links = inbox_mac::mail_links();
        h.update(move |s: &mut App, _: &mut Tx| s.native.mail_links = Some(links));
    });
}
#[cfg(not(target_os = "macos"))]
fn read_mail_links(_: &App) {}

/// What Settings shows of the Mac choices.
pub(crate) fn mac_state(s: &App) -> MacState {
    let login = s.native.login.unwrap_or(inbox_mac::LoginItem::Unavailable);
    MacState { prefs: s.native.prefs.clone(), permission: platform_permission(), login, login_error: s.native.login_error.clone(),
        mail_links: s.native.mail_links.clone().unwrap_or(inbox_mac::MailLinks::Unknown),
        update: update_state(s),
    }
}

/// A Mac choice changed in Settings.
pub(crate) fn mac_change(s: &mut App, change: MacChange, tx: &mut Tx) {
    match change {
        MacChange::Update => return update_now(s, tx),
        MacChange::Badge(b) => s.native.prefs.set_badge(b),
        MacChange::CodeCard(c) => s.native.prefs.code_card = c,
        MacChange::KeepRunning(on) => s.native.prefs.keep_running = on,
        MacChange::Notify(n) => {
            s.native.prefs.notify = n;
            // Asked again only if never asked (`watch` asks once a real account has synced).
            inbox_mac::refresh_permission();
            #[cfg(target_os = "linux")]
            inbox_platform::linux_notify_refresh();
        }
        MacChange::Login(on) => {
            read_login(s, Some(on));
            return;
        }
        MacChange::OpenLoginItems => {
            #[cfg(target_os = "macos")]
            return inbox_mac::open_login_items();
            #[cfg(not(target_os = "macos"))]
            return inbox_platform::open_login_items();
        }
        MacChange::OpenNotificationSettings => {
            #[cfg(target_os = "macos")]
            return inbox_mac::open_notification_settings();
            #[cfg(not(target_os = "macos"))]
            return inbox_platform::open_notification_settings();
        }
        MacChange::UseForMailLinks => {
            #[cfg(target_os = "macos")]
            if let Some(h) = s.native.handle.clone() {
                inbox_mac::use_for_mail_links(move |links| {
                    h.update(move |s: &mut App, _: &mut Tx| s.native.mail_links = Some(links));
                });
            }
            return;
        }
        MacChange::ReportIssue => return report_issue(s, tx),
    }
    s.save_mac();
}

/// A key with Control held, on Windows and Linux: runs the menu item whose key equivalent it is,
/// as the menu bar does on a Mac. False on macOS and in a browser.
#[cfg(all(not(target_os = "macos"), not(target_arch = "wasm32")))]
pub(crate) fn on_ctrl_chord(s: &mut App, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    menu::run_ctrl_chord(s, ev, tx)
}

/// The window closed (hidden: the app keeps running). The message being written is saved at
/// once (the process may be ended before the composer's pause is over), and a signature or saved
/// reply that is open in Settings goes to the service; the menus follow once the window is gone.
pub(crate) fn on_close(s: &mut App, tx: &mut Tx) {
    let _kept = s.save_writing(None);
    s.lists_closed();
    foreground(s, false);
    tx.wake_after(Duration::from_millis(30));
}

/// The app quits, however it was asked to (⌘Q, Inbox › Quit, the Dock's Quit, logout, restart
/// or shutdown, all of which AppKit ends with `exit` as soon as this hook returns): the window
/// leaves the screen at once, then the engine gets up to `STOP_WITHIN` to finish, checkpoint
/// the database (no `-wal` left behind) and let the profile go. It normally takes milliseconds.
fn on_quit(s: &mut App, _: &mut Tx) {
    code_card::let_go_of_keys();
    if !s.native.headless {
        inbox_mac::hide_windows();
    }
    #[cfg(not(target_arch = "wasm32"))]
    s.html.quits();
    session::ended_well(s);
    let started = Instant::now();
    // What's being written is saved first, and the engine's answer waited for: a quit right
    // after a keystroke keeps it.
    // AppKit's own quit (the Dock, logout, shutdown) can't be held back here: a draft the
    // engine couldn't keep (a full disk) is written beside the profile, as a crash would.
    let saved = s.save_writing(Some(SAVE_WITHIN));
    if !saved {
        session::keep_now(s);
        let _written = session::write_unsaved();
    } else {
        session::forget_unsaved(s);
    }
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: writing saved in {:.1} ms", started.elapsed().as_secs_f64() * 1000.0);
    }
    let Some(mut engine) = s.take_engine() else { return };
    let stopping = Instant::now();
    let mut stopped = engine.stop_within(STOP_WITHIN);
    // The service goes on without the app, unless the person chose otherwise: then it stops with
    // it, in the time the engine in this process would have had.
    #[cfg(all(crypt_release, not(debug_assertions)))]
    let updating = saved && s.native.updates.ready();
    #[cfg(not(all(crypt_release, not(debug_assertions))))]
    let updating = false;
    if engine.remote() && (!s.native.prefs.keep_running || updating) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            stopped = crate::mailer::stop_service(s.profile_path(), STOP_WITHIN);
        }
    }
    #[cfg(all(crypt_release, not(debug_assertions)))]
    if stopped && updating {
        s.native.updates.apply();
    }
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: engine stopped in {:.1} ms{}", stopping.elapsed().as_secs_f64() * 1000.0, if stopped { "" } else { " (gave up waiting)" });
    }
}

/// For INBOX_METRICS=1: every five seconds with frames in it, how many the window drew and the
/// longest one, from its start to its encode.
fn frame_meter() -> impl FnMut(&rune::FrameEncoded) {
    let mut window: Option<Instant> = None;
    let began = Instant::now();
    let (mut longest, mut drawn, mut parts) = (0.0_f64, 0_u32, (0.0, 0.0));
    move |f| {
        if f.outcome() != rune::FrameOutcome::Drawn {
            return;
        }
        let ms = f.started().map_or(0.0, |s| f.at().duration_since(s).as_secs_f64() * 1000.0);
        drawn += 1;
        // Each frame over 20 ms, with when (seconds since the meter began), to find its cause.
        if ms > 20.0 {
            eprintln!("inbox: slow frame {ms:.1} ms (update {:.1}) at {:.2} s", f.update_ms().unwrap_or(0.0), began.elapsed().as_secs_f64());
        }
        if ms > longest {
            longest = ms;
            parts = (f.update_ms().unwrap_or(0.0), f.encode_ms().unwrap_or(0.0));
        }
        let start = *window.get_or_insert_with(Instant::now);
        if start.elapsed() >= Duration::from_secs(5) {
            eprintln!("inbox: {drawn} frames in 5 s, longest {longest:.2} ms (update {:.2}, encode {:.2})", parts.0, parts.1);
            (window, longest, drawn) = (None, 0.0, 0);
        }
    }
}

/// For a scene: which app opens email links, as the system would have answered.
pub(crate) fn sample_mail_links(s: &mut App, links: inbox_mac::MailLinks) {
    s.native.mail_links = Some(links);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod grow_tests {
    use super::*;

    #[test]
    fn the_window_grows_into_the_apps_size_and_never_draws_in() {
        let (app, setup) = ((1391.0, 875.0), (1000.0, 700.0));
        assert_eq!(grown(app, setup, Some((1000.0, 700.0))), app);
        assert_eq!(grown(app, setup, None), app);
        // Made larger by hand, one way or both.
        assert_eq!(grown(app, setup, Some((1410.0, 860.0))), (1410.0, 875.0));
        assert_eq!(grown(app, setup, Some((1512.0, 949.0))), (1512.0, 949.0));
        // Made smaller: it still grows.
        assert_eq!(grown(app, setup, Some((900.0, 600.0))), app);
    }

    #[test]
    fn nothing_is_larger_than_the_screen_its_on() {
        assert_eq!(within((1391.0, 875.0), Some((1280.0, 775.0))), (1280.0, 775.0));
        assert_eq!(within((1000.0, 700.0), Some((1512.0, 949.0))), (1000.0, 700.0));
        assert_eq!(within((1000.0, 700.0), None), (1000.0, 700.0));
    }

    #[test]
    fn help_and_command_entries_open_notkainoa_crypt_public_issues_without_drafting_mail() {
        // Help menu titles explicitly say Public GitHub and never lead to Crypt's team.
        let send_title = crate::words::title(crate::words::SEND_FEEDBACK, true);
        let report_title = crate::words::title(crate::words::REPORT_ISSUE_ON_GITHUB, true);
        assert!(send_title.contains("Public GitHub"), "Help Send Feedback title: {send_title}");
        assert!(report_title.contains("Public GitHub"), "Help Report Issue title: {report_title}");

        // ⌘K commands both clearly mention public GitHub.
        let clock = inbox_core::LocalClock::new(1_700_000_000_000, 0);
        let mail = crate::mail::Mail::new(inbox_core::Settings::default(), clock, &std::collections::HashMap::new());
        let cmds = crate::mail::commands::build_for(&mail, crate::mail::commands::Typed::InMenu);
        let fb = cmds.iter().find(|c| c.event == crate::mail::Event::SendFeedback).expect("SendFeedback command");
        let rep = cmds.iter().find(|c| c.event == crate::mail::Event::ReportIssue).expect("ReportIssue command");
        assert!(fb.label.to_ascii_lowercase().contains("public github"), "⌘K SendFeedback: {}", fb.label);
        assert!(rep.label.to_ascii_lowercase().contains("public github"), "⌘K ReportIssue: {}", rep.label);

        // Both generated URLs target notkainoa/crypt and never reference Crypt's team.
        let dir = std::env::temp_dir().join(format!("aplos-native-fb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let facts = inbox_server::feedback::facts(&dir, version(), String::new(), Vec::new(), Some(dir.clone()));
        let fb_url = inbox_api::feedback::feedback_url(&facts);
        let rep_url = inbox_api::feedback::issue_url(&facts);
        for url in [&fb_url, &rep_url] {
            assert!(url.starts_with("https://github.com/notkainoa/crypt/issues/new?"), "{url}");
            assert!(!url.contains("anomalyco"), "{url}");
            assert!(!url.contains("nightmail"), "{url}");
        }
        assert!(inbox_api::feedback::TO.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
