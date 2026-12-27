//! The login code card over other apps (an experiment). While Aplos isn't in front, a code that just
//! came shows in a small window of its own: at the foot of the screen the pointer is on, over the Dock,
//! never taking the keyboard or the front. The cards and what their presses do are
//! `mail::login_card`'s, the drawing `parts::code_card`'s, both shared with the app's own window.
//!
//! The window is Rune's overlay: on macOS a non-activating panel that joins every Space and other apps'
//! full-screen ones, on Windows a topmost window that can't be activated. It's larger than the card,
//! for the shadow and the menu, and what's clear lets clicks through.
//!
//! - **Left alone** it goes, and the usual notification is posted then instead (`watch::instead`):
//!   whether that shows with the screen locked, shared or in a Focus is the system's to say, which
//!   this window can't ask.
//! - **Aplos comes to the front:** the cards move into its window as they are.
//! - **By keyboard,** from any app and only while a card is up: ⌃⌥⌘C copies, ⌃⌥⌘X closes.
//! - **Screen sharing:** the window asks to be left out of it. Windows does so; Apple says macOS no
//!   longer looks at that, and it offers no way to learn that the screen is shared. "Hide digits" shows
//!   dots, and Copy works the same.
//!
//! `inbox --code-card` shows cards read from its input and opens no mailbox: how the background service
//! could show one while the app isn't running, and how this is tried out.

use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use inbox_api::Key;
use inbox_core::settings::{Accent, Appearance, ThemeId};
use rune::time::Instant;
use rune::{Align, AppHandle, ConfiguredOverlay, Cx, DisplayTarget, El, KeyPolicy, OverlayHandle, OverlayInput, OverlayOptions, OverlaySpec, ScreenEdge, ShortcutId, Tx, col, el, row, text};
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::host::Host;
use crate::mail::Event;
use crate::mail::login_card::{Card, Deck, Do, Press};
use crate::mail::smart::Act;
use crate::parts::code_card;
use crate::theme;

/// How long after a card went its notification may still turn up.
const JUST: Duration = Duration::from_secs(10);
/// By when the system has given the card its window, or refused.
const SHOWS_WITHIN: Duration = Duration::from_millis(500);
/// From the window's first picture to the card's: it's on the screen by then.
const FIRST_PICTURE: Duration = Duration::from_millis(34);
/// The card comes all the same when no picture is counted (a covered window, a display asleep).
const OPENS_WITHIN: Duration = Duration::from_millis(1500);
/// The window stays this long after its last card, which fades out in it (`code_card::GOES`).
const LEAVES: Duration = Duration::from_millis(260);
/// Clear round the card: at its sides, over it for the menu, and under it for the shadow.
const SIDE: f32 = 72.0;
const UNDER: f32 = 100.0;
/// From the Dock (or the taskbar) to the card, and from the screen's foot where there's no Dock.
const OVER_DOCK: f32 = 12.0;
const OVER_EDGE: f32 = 20.0;
const COPY_KEYS: &str = "ctrl+alt+cmd+c";
const CLOSE_KEYS: &str = "ctrl+alt+cmd+x";
/// While a card is up it's looked after this often at least. A computer that slept counts none of its time,
/// and a window that fails says so to nobody.
const LOOKS: Duration = Duration::from_secs(1);

/// Login codes over other apps, as chosen in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeCard {
    #[default]
    Show,
    /// With dots for its digits.
    Hidden,
    Off,
}

impl CodeCard {
    pub const ALL: [CodeCard; 3] = [CodeCard::Show, CodeCard::Hidden, CodeCard::Off];

    pub fn name(self) -> &'static str {
        match self {
            CodeCard::Show => "Show",
            CodeCard::Hidden => "Hide digits",
            CodeCard::Off => "Off",
        }
    }
}

/// How the card is drawn: the app's own look.
#[derive(Clone, Debug, Default)]
struct Dress {
    /// None: as the system is.
    dark: Option<bool>,
    theme: ThemeId,
    accent: Accent,
    reduce_motion: bool,
}

/// What stands behind the window.
#[derive(Clone)]
enum Behind {
    App(AppHandle<App>),
    /// Nothing: the program ends with its last card.
    Alone(AppHandle<()>),
    /// A test, which counts how often the keys are held.
    #[cfg(test)]
    Counts(Arc<std::sync::atomic::AtomicUsize>),
}

/// The two keys, taken from every other app. Whoever holds this holds them, and whatever becomes of it,
/// they're given back as it is dropped.
struct Keys(Option<Box<dyn FnOnce() + Send>>);

impl Drop for Keys {
    fn drop(&mut self) {
        if let Some(give_back) = self.0.take() {
            give_back();
        }
    }
}

/// Where the window has them, while a card can be seen and no longer (`Floating::mind_keys`).
#[derive(Default)]
struct Held {
    keys: Option<Keys>,
    /// The program ends: they aren't taken again.
    over: bool,
}

/// The same place, for `let_go_of_keys`. It goes with the window.
static HELD: Mutex<Weak<Mutex<Held>>> = Mutex::new(Weak::new());

/// The program ends, or has failed and says so in an alert: the window gets no turn any more to give the keys
/// back, and they'd be held for as long as that takes. (It waits for nothing: it may be the failure's own
/// thread that asks.)
pub(super) fn let_go_of_keys() {
    let held = HELD.try_lock().ok().and_then(|h| h.upgrade());
    let keys = held.and_then(|h| {
        let mut h = h.try_lock().ok()?;
        h.over = true;
        h.keys.take()
    });
    drop(keys);
}

/// The window's state.
#[derive(Default)]
pub(super) struct Floating {
    deck: Deck,
    dress: Dress,
    window: Option<OverlayHandle<Floating>>,
    behind: Option<Behind>,
    /// The keys, held only while a card can be seen.
    keys: Arc<Mutex<Held>>,
    /// When the last card went: the window follows.
    left: Option<Instant>,
    /// Drawn without a window, picture by picture (`film`).
    film: Option<Film>,
    page: Option<OverlayHandle<Page>>,
    /// The last code copied, for the page's field.
    last: String,
    /// A test build's window that can't be shown (`INBOX_TEST_NO_CARD`).
    broken: bool,
    /// Cards still to come where the program shows nothing else (`--code-card`): it stays for them.
    coming: usize,
    /// The window is being made: no card is drawn until it has shown its first picture.
    opening: Option<Opening>,
}

/// Making the window and its surface takes longer than the card takes to come in, and a card that's
/// drawn meanwhile has already arrived in the first picture anybody sees.
struct Opening {
    since: Instant,
    /// The window's pictures before, and when the first one after that was seen.
    pictures: u64,
    up: Option<Instant>,
}

/// A made-up sign-in page of a test build's own under the card (`INBOX_TEST_PAGE`), so that a recording
/// of the screen has nobody else's windows in it. Once the card has gone the code stands in its field,
/// and then it's signed in. It takes neither clicks nor the front.
#[derive(Default)]
struct Page {
    code: String,
    signed_in: bool,
}

const PAGE: (f32, f32) = (640.0, 800.0);
/// From the page's foot to the card's: over the Dock drawn on it.
const PAGE_FOOT: f32 = 82.0;

impl Page {
    fn overlay() -> ConfiguredOverlay<Page> {
        OverlaySpec { edge: ScreenEdge::Bottom, ..OverlaySpec::new("aplos-login-page", PAGE, Page::view) }.options(OverlayOptions { display: DisplayTarget::UnderPointer, ..OverlayOptions::default() })
    }

    fn view(&self, _: &mut Cx<Page>) -> El {
        let hex = |s: &str| rune::color::hex(s).unwrap_or(rune::Color::WHITE);
        let (ink, quiet, blue) = (hex("#1c1c1c"), hex("#626663"), hex("#1f3a5f"));
        let words = |s: &str, size: f32, weight: f32, color| text(s.to_owned()).font(rune::TextStyle::new(size, weight).lh(size * 1.4)).color(color);
        let filled = !self.code.is_empty();
        let page = if self.signed_in {
            col().items_center().gap(8.0).pt(120.0).child(words("You're signed in", 24.0, 650.0, ink)).child(words("Welcome back, Nora", 16.0, 400.0, quiet))
        } else {
            col()
                .items_center()
                .pt(64.0)
                .child(row().size(44.0, 44.0).center().radius(12.0).fill(blue).child(words("H", 21.0, 700.0, rune::Color::WHITE)))
                .child(el().h(18.0))
                .child(words("Check your email", 24.0, 650.0, ink))
                .child(el().h(6.0))
                .child(words("We sent a code to nora@example.com", 16.0, 400.0, quiet))
                .child(el().h(20.0))
                .child(row().w(340.0).h(52.0).px(16.0).center_y().radius(10.0).border(2.0, blue).child(if filled { words(&self.code, 22.0, 400.0, ink) } else { words("Code", 17.0, 400.0, hex("#a4a8a5")) }))
                .child(el().h(14.0))
                .child(row().w(340.0).h(50.0).center().radius(10.0).fill(if filled { blue } else { hex("#eceeed") }).child(words("Sign in", 16.0, 600.0, if filled { rune::Color::WHITE } else { hex("#9a9e9b") })))
        };
        let bar = row().w_full().h(46.0).center().fill(hex("#f1f2f1")).child(words("accounts.harbor.example", 13.0, 400.0, hex("#6a6d6b")));
        let apps = ["#7fa8c9", "#8cc1a0", "#d8a26b", "#a99bd1", "#d98c8c", "#6f7f8c", "#c9c37f"];
        let dock = row().absolute((PAGE.0 - 394.0) / 2.0, PAGE.1 - 70.0).h(62.0).px(9.0).gap(9.0).center_y().radius(18.0).fill(hex("#e3e8e5")).children(apps.map(|c| el().size(46.0, 46.0).radius(11.0).fill(hex(c))));
        let window = col().absolute(32.0, 34.0).size(576.0, 640.0).radius(14.0).clip_rounded(14.0).fill(rune::Color::WHITE).child(bar).child(page.w_full());
        col().w_full().h_full().fill(hex("#c6d1cb")).child(window).child(dock)
    }

    /// The card has gone: the code is pasted, then it's signed in, and the program ends.
    fn go_on(window: OverlayHandle<Page>, code: String, program: AppHandle<()>) {
        let _spawned = std::thread::Builder::new().name("inbox-code-card-page".into()).spawn(move || {
            std::thread::sleep(Duration::from_millis(900));
            window.update(move |p, _| p.code = code);
            std::thread::sleep(Duration::from_millis(1400));
            window.update(|p, _| p.signed_in = true);
            std::thread::sleep(Duration::from_millis(1800));
            program.quit();
        });
    }
}

/// A card drawn to a file, on a clock of its own.
struct Film {
    start: Instant,
    wall: i64,
    /// Seconds on that clock.
    at: f64,
    /// Cards that are still to come, and when.
    due: Vec<(f64, Card)>,
    /// What it's drawn on: nothing shows through a picture.
    ground: rune::Color,
}

impl Floating {
    fn now(&self) -> Instant {
        self.film.as_ref().map_or_else(Instant::now, |f| f.start + Duration::from_secs_f64(f.at))
    }

    fn arrive(&mut self, card: Card, dress: Dress, tx: &mut Tx) {
        self.dress = dress;
        let was_up = !self.deck.is_empty();
        let now = self.now();
        let there = self.deck.shows(&card);
        if !self.deck.arrive(card.clone(), now) {
            // It goes on no card (its sender's keep coming): the app has its notification for it.
            self.tell(vec![if there { Do::Gone(card) } else { Do::LeftAlone(card) }]);
            return;
        }
        tx.animated();
        self.left = None;
        if !was_up && let Some(w) = &self.window {
            // Where the Dock is may have changed since the last one.
            w.place(ScreenEdge::Bottom, foot() - UNDER * zoom());
            if self.film.is_none() {
                self.opening = Some(Opening { since: now, pictures: w.surface_stats().totals.presents, up: None });
            }
            w.show();
            tx.wake_after(SHOWS_WITHIN);
        }
        self.step(tx);
    }

    /// Whether the window has just become ready for its card.
    fn opened(&mut self, tx: &mut Tx) -> bool {
        let now = self.now();
        let pictures = self.window.as_ref().map(|w| w.surface_stats().totals.presents);
        let Some(o) = &mut self.opening else { return false };
        if let Some(pictures) = pictures {
            // Counted anew for a new surface.
            o.pictures = o.pictures.min(pictures);
            if o.up.is_none() && pictures > o.pictures {
                o.up = Some(now);
            }
        }
        let ready = o.up.is_some_and(|up| now.saturating_duration_since(up) >= FIRST_PICTURE) || now.saturating_duration_since(o.since) >= OPENS_WITHIN;
        if ready {
            self.opening = None;
            tx.animated();
        } else {
            tx.wake_after(Duration::ZERO);
        }
        ready
    }

    /// Whether the system wouldn't give the card its window (`OverlayHandle::failure`).
    fn cannot_show(&self) -> bool {
        self.film.is_none() && (self.broken || self.window.as_ref().is_some_and(|w| w.availability() == rune::Availability::Unavailable))
    }

    /// Nobody will see these cards: their notifications come at once, not when the cards would have gone.
    fn give_up(&mut self) {
        let deck = self.put_away();
        self.tell(deck.cards().iter().cloned().map(Do::LeftAlone).collect());
        if let Some(Behind::Alone(program)) = &self.behind {
            program.quit();
        }
    }

    /// The cards leave the screen at once, and with them the window and the keys.
    fn put_away(&mut self) -> Deck {
        let deck = std::mem::take(&mut self.deck);
        self.deck.calm = deck.calm;
        (self.left, self.opening) = (None, None);
        self.mind_keys();
        if let Some(w) = &self.window {
            w.hide();
        }
        deck
    }

    /// The program's own window: `let_go_of_keys` is about its keys.
    fn is_the_one(&self) {
        *HELD.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&self.keys);
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The one place where the keys are taken and given back: a card to be seen, or none.
    fn mind_keys(&self) {
        if self.deck.is_empty() || self.opening.is_some() || self.cannot_show() {
            let gone = self.held().keys.take();
            drop(gone);
            return;
        }
        let wants = { let held = self.held(); held.keys.is_none() && !held.over };
        if wants && let Some(keys) = self.take_keys() {
            self.held().keys = Some(keys);
        }
    }

    fn take_keys(&self) -> Option<Keys> {
        #[cfg(test)]
        if let Some(Behind::Counts(n)) = &self.behind {
            let n = n.clone();
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            return Some(Keys(Some(Box::new(move || _ = n.fetch_sub(1, std::sync::atomic::Ordering::SeqCst)))));
        }
        let (w, behind) = (self.window.clone()?, self.behind.clone()?);
        let mut ids: Vec<ShortcutId> = Vec::new();
        for (keys, press) in [(COPY_KEYS, None), (CLOSE_KEYS, Some(Press::Close))] {
            let Ok(keys) = keys.parse() else { continue };
            let w = w.clone();
            let pressed = move || w.update(move |c, tx| c.press(press.unwrap_or(Press::Copy(c.deck.newest())), tx));
            let held = match &behind {
                Behind::App(h) => h.register_shortcut(keys, move |_, _| pressed()),
                Behind::Alone(h) => h.register_shortcut(keys, move |_: &mut (), _| pressed()),
                #[cfg(test)]
                Behind::Counts(_) => return None,
            };
            // Another app has them: the card works without.
            ids.extend(held.ok());
        }
        Some(Keys(Some(Box::new(move || {
            for id in ids {
                let _gone = match &behind {
                    Behind::App(h) => h.unregister_shortcut(id),
                    Behind::Alone(h) => h.unregister_shortcut(id),
                    #[cfg(test)]
                    Behind::Counts(_) => Ok(()),
                };
            }
        }))))
    }

    fn press(&mut self, press: Press, tx: &mut Tx) {
        if let Some(f) = &mut self.film {
            f.at = tx.clock();
        }
        let now = self.now();
        let did = self.deck.press(press, now);
        for did in &did {
            if let Do::Copy(card) = did {
                put_on_clipboard(&card.code, tx);
                self.last.clone_from(&card.code);
            }
        }
        if !matches!(press, Press::Pointer(_)) {
            tx.animated();
        }
        self.tell(did);
        self.step(tx);
    }

    fn tell(&self, did: Vec<Do>) {
        match &self.behind {
            Some(Behind::App(app)) if !did.is_empty() => app.update(move |s, tx| did.into_iter().for_each(|d| happened(s, d, tx))),
            Some(Behind::Alone(_)) => {
                for d in did {
                    println!("{}", format!("{d:?}").split(['(', ' ']).next().unwrap_or_default());
                }
            }
            _ => {}
        }
    }

    /// The clock: what went by itself, and when to look again. True when the card looks different.
    fn step(&mut self, tx: &mut Tx) -> bool {
        if !self.deck.is_empty() && self.cannot_show() {
            self.give_up();
            return true;
        }
        let now = self.now();
        let wall = self.film.as_ref().map_or_else(inbox_core::time::now_ms, |f| f.wall + (f.at * 1000.0) as i64);
        let t = self.deck.tick(now, wall);
        self.tell(t.done);
        if t.changed {
            tx.animated();
        }
        let looks = (!self.deck.is_empty() && self.film.is_none()).then_some(LOOKS);
        if let Some(next) = t.next.into_iter().chain(looks).min() {
            tx.wake_after(next);
        }
        if self.deck.is_empty() && (t.changed || self.held().keys.is_some()) {
            self.left.get_or_insert(now);
        }
        // However the last card went: every other app has these keys again.
        self.mind_keys();
        if let Some(left) = self.left {
            let since = now.saturating_duration_since(left);
            if since < LEAVES {
                tx.wake_after(LEAVES - since);
            } else {
                self.left = None;
                if let Some(w) = &self.window {
                    w.hide();
                }
                if let Some(Behind::Alone(program)) = &self.behind
                    && self.coming == 0
                {
                    match &self.page {
                        Some(page) => Page::go_on(page.clone(), self.last.clone(), program.clone()),
                        None => program.quit(),
                    }
                }
            }
        }
        t.changed
    }

    /// Their accounts were taken away.
    fn leave_out(&mut self, gone: &[(Key, i64)], tx: &mut Tx) {
        self.deck.leave_only(|a| !gone.iter().any(|(k, _)| k.account == a));
        self.step(tx);
    }

    /// Aplos came to the front: the cards go into its window as they are.
    fn move_in(&mut self, tx: &mut Tx) {
        let mut deck = self.put_away();
        // The pointer is on another window's card now, or on none.
        let now = self.now();
        deck.pointer(false, now);
        tx.instant();
        if let Some(Behind::App(app)) = &self.behind && !deck.is_empty() {
            app.update(move |s, tx| {
                s.mail.show_login_codes(|d| d.merge(deck, now));
                tx.animated();
            });
        }
    }
}

/// The code on the clipboard. On a computer others work on, a test build keeps it off theirs, in a file
/// of its own (`INBOX_TEST_CLIPBOARD`).
fn put_on_clipboard(code: &str, tx: &mut Tx) {
    match std::env::var_os("INBOX_TEST_CLIPBOARD").filter(|_| crate::mailer::LAB) {
        Some(file) => {
            if let Err(e) = std::fs::write(&file, code) {
                eprintln!("inbox: the test clipboard couldn't be written: {e}");
            }
        }
        None => tx.copy(code.to_owned()),
    }
}

/// A test build's card can be drawn larger, for a film or a close look (`INBOX_TEST_ZOOM`).
fn zoom() -> f32 {
    static ZOOM: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *ZOOM.get_or_init(|| if crate::mailer::LAB { std::env::var("INBOX_TEST_ZOOM").ok().and_then(|z| z.parse().ok()).unwrap_or(1.0) } else { 1.0 })
}

/// From the foot of the screen to the card's.
fn foot() -> f32 {
    if crate::mailer::LAB && std::env::var_os("INBOX_TEST_PAGE").is_some() {
        return PAGE_FOOT;
    }
    // A film's page brings a Dock of its own (`INBOX_TEST_FOOT`).
    if let Some(foot) = std::env::var("INBOX_TEST_FOOT").ok().filter(|_| crate::mailer::LAB).and_then(|f| f.parse().ok()) {
        return foot;
    }
    match inbox_mac::dock_height() {
        Some(dock) if dock >= 8.0 => dock as f32 + OVER_DOCK,
        Some(_) => OVER_EDGE,
        // Windows places it over the taskbar by itself.
        None => OVER_DOCK,
    }
}

fn poll(s: &mut Floating, at: f64, tx: &mut Tx) -> bool {
    let mut came = false;
    if let Some(f) = &mut s.film {
        f.at = at;
        while let Some(n) = s.film.as_ref().and_then(|f| f.due.iter().position(|(t, _)| *t <= at)) {
            let Some(card) = s.film.as_mut().map(|f| f.due.remove(n).1) else { break };
            let dress = s.dress.clone();
            s.arrive(card, dress, tx);
            came = true;
        }
    }
    let opened = s.opened(tx);
    s.step(tx) || came || opened
}

fn view(s: &Floating, cx: &mut Cx<Floating>) -> El {
    let dark = s.dress.dark.unwrap_or_else(|| cx.system_dark());
    let clock = inbox_core::LocalClock::new(inbox_core::time::now_ms(), 0);
    let look = theme::begin(cx, dark, &s.dress.theme, s.dress.accent, &clock);
    theme::apply_reduce_motion(cx, s.dress.reduce_motion);
    cx.zoom(zoom());
    let k = theme::kit(look);
    let none = Deck::default();
    let card = code_card::view::<Floating>(&k, if s.opening.is_some() { &none } else { &s.deck }, s.now(), |s, press, tx| s.press(press, tx));
    // No fill: what the card leaves clear shows what's under it.
    let ground = s.film.as_ref().map_or(rune::Color::TRANSPARENT, |f| f.ground);
    col().fill(ground).key("code-card-window").w_full().h_full().justify_end().items_center().pb(UNDER).child(card)
}

/// The window, made at its first card and holding no graphics memory between cards.
fn overlay() -> ConfiguredOverlay<Floating> {
    let spec = OverlaySpec {
        edge: ScreenEdge::Bottom,
        margin: OVER_DOCK - UNDER * zoom(),
        align: Align::Center,
        interactive: true,
        ..OverlaySpec::new("aplos-login-code", ((code_card::WIDTH + 2.0 * SIDE) * zoom(), (code_card::PLACE + UNDER) * zoom()), view)
    };
    spec.options(OverlayOptions {
        display: DisplayTarget::UnderPointer,
        keys: KeyPolicy::None,
        input: OverlayInput::Regions,
        // A test build can be filmed.
        exclude_from_capture: !(crate::mailer::LAB && std::env::var_os("INBOX_TEST_FILM").is_some()),
        ..OverlayOptions::default()
    })
    .poll(poll)
    .animate_reveal()
    .release_gpu_after(Duration::from_secs(60))
}

/// Adds the window to the app.
pub(super) fn install(app: &mut rune::App<App>) -> OverlayHandle<Floating> {
    let window = app.overlay(overlay(), Floating::default());
    let (me, handle) = (window.clone(), app.handle());
    window.update_if(move |s, _| {
        s.is_the_one();
        (s.window, s.behind) = (Some(me), Some(Behind::App(handle)));
        s.broken = crate::mailer::LAB && std::env::var_os("INBOX_TEST_NO_CARD").is_some();
        false
    });
    window
}

/// The app's side of it.
#[derive(Default)]
pub(super) struct Cards {
    pub(super) window: Option<OverlayHandle<Floating>>,
    /// Those up over other apps, each with its email's date.
    up: Vec<(Key, i64)>,
    /// Those that went, and when: the notification for one that has just gone isn't wanted.
    gone: Vec<(Key, i64, Instant)>,
    /// Whether cards were wanted, last time.
    on: bool,
}

impl Cards {
    /// Whether this email's code is on a card over other apps.
    pub(super) fn has(&self, key: &Key, date_ms: i64) -> bool {
        self.up.iter().any(|(k, d)| k == key && *d == date_ms)
    }

    /// Whether its card was dealt with a moment ago.
    pub(super) fn had(&self, key: &Key, date_ms: i64) -> bool {
        self.gone.iter().any(|(k, d, at)| k == key && *d == date_ms && at.elapsed() < JUST)
    }

    /// Whether they were wanted till now, and no longer are.
    fn switched_off(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.on, on) && !on
    }

    fn went(&mut self, key: &Key, date_ms: i64) {
        self.up.retain(|(k, d)| k != key || *d != date_ms);
        self.gone.retain(|(.., at)| at.elapsed() < JUST);
        self.gone.push((key.clone(), date_ms, Instant::now()));
    }
}

/// Whether codes go on a card at all: chosen, and notifications aren't off, which means this one too.
fn wanted(prefs: &super::Prefs) -> bool {
    prefs.code_card != CodeCard::Off && prefs.notify != super::Notify::Off
}

/// Whether a code goes on a card out here: wanted, and the window can be shown.
pub(super) fn on(s: &App) -> bool {
    wanted(&s.native.prefs) && s.native.code_cards.window.as_ref().is_some_and(|w| w.availability() != rune::Availability::Unavailable)
}

/// The computer woke: a card whose code stopped working meanwhile goes now.
pub(super) fn woke(s: &App) {
    if let Some(w) = &s.native.code_cards.window {
        w.update_if(|c, tx| c.step(tx));
    }
}

/// After any change: codes that just came go on a card, over other apps while Aplos isn't in front and
/// in its own window while it is.
pub(super) fn tend(s: &mut App, tx: &mut Tx) {
    if s.mail.login_cards_stopped() {
        s.native.prefs.code_card = CodeCard::Off;
        s.save_mac();
    }
    let calm = s.mail.settings().reduce_motion;
    let on_cards = wanted(&s.native.prefs);
    s.mail.set_login_cards(on_cards, calm);
    let front = s.native.headless || super::watch::in_front(s);
    // Switched off, here or from another program: what is up goes at once, whoever is in front.
    let off = s.native.code_cards.switched_off(on_cards);
    if off || front && !s.native.code_cards.up.is_empty() {
        for (key, date_ms) in std::mem::take(&mut s.native.code_cards.up) {
            s.native.code_cards.went(&key, date_ms);
            super::watch::forget(s, &key, date_ms);
        }
        if let Some(w) = &s.native.code_cards.window {
            w.update(move |c, tx| if off { _ = c.put_away() } else { c.move_in(tx) });
        }
    }
    s.mail.forget_codes_of_gone_accounts();
    let gone: Vec<_> = s.native.code_cards.up.iter().filter(|(k, _)| s.mail.account_is_gone(&k.account)).cloned().collect();
    if !gone.is_empty() {
        for (key, date_ms) in &gone {
            s.native.code_cards.went(key, *date_ms);
            super::watch::forget(s, key, *date_ms);
        }
        if let Some(w) = &s.native.code_cards.window {
            w.update(move |c, tx| c.leave_out(&gone, tx));
        }
    }
    let mut came = s.mail.take_login_codes();
    if came.is_empty() || !on_cards {
        return;
    }
    let hidden = s.native.prefs.code_card == CodeCard::Hidden;
    came.iter_mut().for_each(|c| c.hidden = hidden);
    if front || !on(s) {
        let now = Instant::now();
        let mut shown = Vec::new();
        s.mail.show_login_codes(|d| {
            for c in came {
                let place = c.key.clone().map(|key| (key, c.date_ms));
                if d.shows(&c) || d.arrive(c, now) {
                    shown.extend(place);
                }
            }
        });
        // Out of sight in a window that isn't in front, the notification is all there is; and for one that
        // goes on no card.
        for (key, date_ms) in shown.into_iter().filter(|_| front) {
            super::watch::on_card(s, &key, date_ms);
            super::watch::forget(s, &key, date_ms);
        }
        tx.animated();
        tx.wake_after(Duration::ZERO);
        return;
    }
    let settings = s.mail.settings();
    let dress = Dress {
        dark: (settings.appearance != Appearance::System).then(|| settings.appearance.dark(false)),
        theme: settings.theme.clone(),
        accent: settings.accent,
        reduce_motion: calm,
    };
    let Some(window) = s.native.code_cards.window.clone() else { return };
    for card in came {
        if let Some(key) = card.key.clone() {
            super::watch::on_card(s, &key, card.date_ms);
            s.native.code_cards.up.push((key, card.date_ms));
        }
        let dress = dress.clone();
        window.update(move |c, tx| {
            c.deck.calm = calm;
            c.arrive(card, dress, tx);
        });
    }
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: login code card up over other apps ({:?})", window.availability());
    }
}

/// What a card out here came to: the app does the rest.
fn happened(s: &mut App, did: Do, tx: &mut Tx) {
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: login code card: {}", format!("{did:?}").split(['(', ' ']).next().unwrap_or_default());
    }
    let (key, date_ms) = match &did {
        Do::Stop => {
            s.native.prefs.code_card = CodeCard::Off;
            s.save_mac();
            s.native.code_cards.up.clear();
            // (Chosen on the card, which fades out as after any press.)
            s.native.code_cards.on = false;
            return;
        }
        Do::Copy(c) | Do::Done(c) | Do::Closed(c) | Do::Open(c) | Do::NotACode(c) | Do::LeftAlone(c) | Do::Gone(c) => (c.key.clone(), c.date_ms),
    };
    let Some(key) = key else { return };
    match did {
        // It's still up, for copying again.
        Do::Copy(_) => super::watch::forget(s, &key, date_ms),
        Do::LeftAlone(_) => {
            s.native.code_cards.up.retain(|(k, d)| *k != key || *d != date_ms);
            return super::watch::instead(s, &key);
        }
        Do::Open(_) => {
            s.native.code_cards.went(&key, date_ms);
            return super::watch::open(s, key, date_ms, tx);
        }
        _ => {
            s.native.code_cards.went(&key, date_ms);
            super::watch::forget(s, &key, date_ms);
        }
    }
    s.send(Event::Glance(Act::CardDid(did)), tx);
}

/// The option that shows cards alone.
pub(crate) const ALONE: &str = "--code-card";

/// A card given to `inbox --code-card`, as JSON on its input (never on the command line, which any
/// program can read).
#[derive(Deserialize)]
struct Given {
    service: String,
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    address: Option<String>,
    code: String,
    #[serde(default)]
    hide_digits: bool,
    #[serde(default)]
    dark: Option<bool>,
    #[serde(default)]
    reduce_motion: bool,
    /// Seconds after the first, for trying what a second one does.
    #[serde(default)]
    after: f32,
    /// Seconds until it stops working.
    #[serde(default)]
    lasts: Option<f32>,
}

impl Given {
    fn dress(&self) -> Dress {
        Dress { dark: self.dark, reduce_motion: self.reduce_motion, ..Dress::default() }
    }

    fn card(self) -> Card {
        let ends = inbox_core::time::now_ms() + self.lasts.map_or(600_000, |l| (l * 1000.0) as i64);
        let mut card = Card::new(None, self.service, self.domain, self.address, self.code, ends);
        card.hidden = self.hide_digits;
        card
    }
}

/// A test build's `inbox --code-card` with Rune's own options after it (--frames, --script, ...): the
/// window's view and the same cards drawn to pictures, to look at one by one or to film.
fn film(cards: Vec<Given>, tooling: Vec<String>) -> i32 {
    let dress = cards.first().map(Given::dress).unwrap_or_default();
    let calm = dress.reduce_motion;
    let wall = inbox_core::time::now_ms();
    let due = cards.into_iter().map(|g| (f64::from(g.after), g.card())).collect();
    let white = std::env::var("INBOX_TEST_GROUND").is_ok_and(|g| g == "white");
    let shade = if white { 1.0 } else { 0.0 };
    let film = Film { start: Instant::now(), wall, at: 0.0, due, ground: rune::Color { r: shade, g: shade, b: shade, a: 1.0 } };
    let size = (code_card::WIDTH + 2.0 * SIDE, code_card::PLACE + UNDER);
    let spec = rune::AppSpec { families: ("System Font, Inter", "ui-monospace, Inter"), poll: Some(poll), ..rune::AppSpec::new("Aplos Mail", size, Floating::default, view) };
    let state = Floating { dress, film: Some(film), ..Floating::default() };
    let mut state = state;
    state.deck.calm = calm;
    match rune::App::new(spec).init(move || state).args(tooling).try_run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("inbox: {e}");
            69
        }
    }
}

/// `inbox --code-card`: shows the cards on its input, one JSON object a line, and prints each thing
/// that came of them. No profile, no service, no Dock icon.
pub(crate) fn alone() -> i32 {
    let mut cards = Vec::new();
    for line in std::io::stdin().lines().map_while(Result::ok).filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Given>(&line) {
            Ok(g) if (4..=9).contains(&g.code.len()) && g.code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => cards.push(g),
            _ => {
                eprintln!("inbox: {ALONE} reads one object a line, like {{\"service\":\"GitHub\",\"domain\":\"github.com\",\"code\":\"482913\"}}");
                return 64;
            }
        }
    }
    if cards.is_empty() {
        return 64;
    }
    let tooling: Vec<String> = std::env::args().skip(2).collect();
    if crate::mailer::LAB && !tooling.is_empty() {
        return film(cards, tooling);
    }
    let spec = rune::AppSpec { families: ("System Font, Inter", "ui-monospace, Inter"), ..rune::AppSpec::new("Aplos Mail", (320.0, 200.0), || (), |_: &(), _: &mut Cx<()>| el()) };
    // Rune would take our option for one of its own.
    let mut app = rune::App::new(spec).args([]).windowless().accessory();
    // Before the card's, which comes up over it.
    let page = (crate::mailer::LAB && std::env::var_os("INBOX_TEST_PAGE").is_some()).then(|| app.overlay(Page::overlay(), Page::default()));
    if let Some(page) = &page {
        page.show();
    }
    let window = app.overlay(overlay(), Floating::default());
    let (me, program) = (window.clone(), app.handle());
    let coming = cards.iter().filter(|g| g.after > 0.0).count();
    window.update_if(move |s, _| {
        s.is_the_one();
        (s.page, s.coming) = (page, coming);
        (s.window, s.behind) = (Some(me), Some(Behind::Alone(program)));
        false
    });
    for g in cards {
        let (after, calm, dress) = (g.after, g.reduce_motion, g.dress());
        let window = window.clone();
        let show = move || {
            window.update(move |s, tx| {
                s.deck.calm = calm;
                s.coming -= usize::from(after > 0.0);
                s.arrive(g.card(), dress, tx);
            });
        };
        if after > 0.0 {
            let _spawned = rune::task::spawn_after("inbox-code-card-next", Duration::from_secs_f32(after), show);
        } else {
            show();
        }
    }
    match app.try_run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("inbox: the login code card can't be shown: {e}");
            69
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    const SIZE: (f32, f32) = (code_card::WIDTH + 2.0 * SIDE, code_card::PLACE + UNDER);

    fn card(name: &str, code: &str) -> Card {
        Card::new(Some(Key::new("acct", name)), name.into(), Some(format!("{}.example", name.to_lowercase().replace(' ', ""))), Some(format!("login@{name}.example")), code.into(), i64::MAX)
    }

    fn window(cards: &[Card]) -> Runtime<Floating> {
        let mut rt = Runtime::new(Floating::default(), view, SIZE, Env::new(false, 1.0));
        for c in cards.iter().cloned() {
            rt.update(move |s, tx| s.arrive(c, Dress::default(), tx));
        }
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.1);
        rt
    }

    /// The same with keys to hold, and how often they're held.
    fn counted(cards: &[Card]) -> (Runtime<Floating>, Arc<AtomicUsize>) {
        let n = Arc::new(AtomicUsize::new(0));
        let mut rt = window(&[]);
        rt.state.behind = Some(Behind::Counts(n.clone()));
        for c in cards.iter().cloned() {
            rt.update(move |s, tx| s.arrive(c, Dress::default(), tx));
        }
        (rt, n)
    }

    fn rect(rt: &Runtime<Floating>, key: &str) -> [f32; 4] {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}")).rect
    }

    fn there(rt: &Runtime<Floating>, key: &str) -> bool {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key))
    }

    fn click(rt: &mut Runtime<Floating>, key: &str, t: f64) {
        let [x, y, w, h] = rect(rt, key);
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        rt.frame(t);
    }

    #[test]
    fn copy_answers_as_the_button_goes_down_and_once() {
        let mut rt = window(&[card("Forgeline", "482913")]);
        let [x, y, w, h] = rect(&rt, "login-card-copy-0");
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.frame(0.2);
        assert!(rt.state.deck.cards()[0].copied(), "before the button comes up");
        let _ = rt.state.deck.press(Press::Menu, Instant::now());
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        rt.frame(0.3);
        assert!(rt.state.deck.menu, "coming up isn't a second copy, which would have shut the menu");
    }

    #[test]
    fn nothing_moves_when_done_comes_in() {
        for name in ["Forgeline", "Kestrel Bank", "Northwind Traders International Banking"] {
            let mut rt = window(&[card(name, "482913")]);
            let before = ["login-card", "login-card-who", "login-card-copy-0", "login-card-close", "login-card-code"].map(|k| (k, rect(&rt, k)));
            assert!(there(&rt, "login-card-more") && !there(&rt, "login-card-done-0"));
            click(&mut rt, "login-card-copy-0", 0.2);
            rt.settle_all();
            rt.frame(0.9);
            assert!(there(&rt, "login-card-done-0"));
            for (k, was) in before {
                assert_eq!(rect(&rt, k), was, "{k} with {name}");
            }
            let ([x, _, w, _], [cx, ..]) = (rect(&rt, "login-card-done-0"), rect(&rt, "login-card-copy-0"));
            assert!(x + w <= cx, "Done stands beside Copy");
        }
    }

    #[test]
    fn it_comes_straight_up_and_goes_straight_down() {
        let mut rt = Runtime::new(Floating::default(), view, SIZE, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.1);
        rt.update(|s, tx| s.arrive(card("Forgeline", "482913"), Dress::default(), tx));
        let mut last = f32::MAX;
        for n in 0..30 {
            rt.frame(0.1 + f64::from(n) / 60.0);
            let [x, y, ..] = rect(&rt, "login-card");
            assert_eq!(x, SIDE, "picture {n}");
            assert!(y <= last && y - (SIZE.1 - UNDER - 132.0) <= 12.0, "picture {n}: {y}");
            last = y;
        }
        assert!((last - (SIZE.1 - UNDER - 132.0)).abs() < 0.5);
    }

    #[test]
    fn everything_stays_inside_the_card() {
        for code in ["4829", "48291", "482913", "4829135", "48291357", "K7Q2MX"] {
            let rt = window(&[card("Forgeline", code)]);
            let [x, y, w, h] = rect(&rt, "login-card");
            for e in rt.elements().iter().filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("login-digit-") || k.starts_with("login-card-copy"))) {
                let [a, b, c, d] = e.rect;
                assert!(a >= x + 11.0 && a + c <= x + w - 11.0 && b >= y + 11.0 && b + d <= y + h - 11.0, "{:?} of {code}: {:?} in {:?}", e.key, e.rect, [x, y, w, h]);
            }
        }
    }

    #[test]
    fn two_codes_each_have_their_own_copy_and_done() {
        let mut rt = window(&[card("Kestrel Bank", "705218"), card("Forgeline", "482913")]);
        assert_eq!(rt.state.deck.cards()[0].service, "Forgeline");
        let foot = |rt: &Runtime<Floating>| { let [_, y, _, h] = rect(rt, "login-card"); y + h };
        let was = foot(&rt);
        click(&mut rt, "login-card-copy-1", 0.2);
        assert!(rt.state.deck.cards()[1].copied() && !rt.state.deck.cards()[0].copied());
        rt.settle_all();
        rt.frame(0.9);
        click(&mut rt, "login-card-done-1", 1.0);
        rt.settle_all();
        rt.frame(1.5);
        assert_eq!(rt.state.deck.cards().len(), 1);
        assert_eq!(foot(&rt), was, "its foot stays put");
    }

    /// Anybody can write a name; the domain is proven. However long the name, however many codes.
    #[test]
    fn the_domain_always_shows() {
        let from = |name: &str, domain: &str, code: &str| Card::new(None, name.into(), Some(domain.into()), None, code.into(), i64::MAX);
        let one = from("Northwind account security and sign-in team", "evil.example", "482913");
        let other = from("Forgeline", "forgeline.example", "705218");
        assert!(code_card::spoken(&one).ends_with("from evil.example"));
        let near = from("Harbor", "harbor-login.example", "482914");
        for cards in [vec![one.clone()], vec![other.clone()], vec![near], vec![one, other]] {
            let rt = window(&cards);
            let [x, y, w, h] = rect(&rt, "login-card");
            for c in &cards {
                let domain = c.domain.as_deref().unwrap();
                let shown = rt.elements().into_iter().find(|e| e.text.as_deref() == Some(domain)).unwrap_or_else(|| panic!("no {domain}"));
                let [a, b, c, d] = shown.rect;
                assert!(c > 20.0 && d > 8.0 && a >= x && a + c <= x + w && b >= y && b + d <= y + h, "{domain}: {:?}", shown.rect);
            }
        }
    }

    #[test]
    fn the_card_waits_for_its_window_and_then_comes_in() {
        let mut rt = Runtime::new(Floating::default(), view, SIZE, Env::new(false, 1.0));
        rt.update(|s, tx| {
            s.arrive(card("Forgeline", "482913"), Dress::default(), tx);
            s.opening = Some(Opening { since: Instant::now(), pictures: 0, up: None });
        });
        let up = |rt: &Runtime<Floating>| rt.elements().iter().any(|e| e.key.as_deref() == Some("login-card"));
        rt.frame(0.0);
        rt.update(|s, tx| assert!(!poll(s, 0.0, tx)));
        rt.frame(0.4);
        assert!(!up(&rt), "nothing to see while the window is made");
        rt.update(|s, tx| {
            s.opening.as_mut().unwrap().up = Some(Instant::now().checked_sub(FIRST_PICTURE).unwrap());
            assert!(poll(s, 0.4, tx));
        });
        rt.frame(0.42);
        let first = rect(&rt, "login-card")[1];
        rt.frame(1.5);
        rt.settle_all();
        rt.frame(1.6);
        assert!(up(&rt) && first >= rect(&rt, "login-card")[1], "from below: {first}");
    }

    /// A Mac refused the window once, and the notification waited until the card would have gone.
    #[test]
    fn a_card_that_cant_be_shown_is_given_up_at_once() {
        let mut rt = window(&[card("Forgeline", "482913"), card("Kestrel Bank", "705218")]);
        rt.state.broken = true;
        // What the wake brings.
        rt.update(|s, tx| _ = poll(s, 0.6, tx));
        assert!(rt.state.deck.is_empty() && rt.state.held().keys.is_none());
    }

    /// It's what tells whether the email is real: whole wherever it can be, its end always, the same size
    /// and place before Copy and after it, and nothing against it.
    #[test]
    fn the_domain_never_moves_shrinks_or_meets_done() {
        let long = "a.very.long.way.down.accounts.security.kestrelbank.example";
        for (domain, shown) in [("kestrelbank.example", Some("kestrelbank.example")), ("accounts.security.kestrelbank.example", Some("accounts.security.kestrelbank.example")), (long, None)] {
            let mut rt = window(&[Card::new(None, "Kestrel Bank".into(), Some(domain.into()), None, "705218".into(), i64::MAX)]);
            let at = |rt: &Runtime<Floating>| rt.elements().iter().find_map(|e| e.text.clone().filter(|t| t.ends_with("kestrelbank.example")).map(|t| (t, e.rect))).expect("the domain");
            let before = at(&rt);
            assert!(shown.is_none_or(|s| s == before.0) && (shown.is_some() || before.0.starts_with('…')), "{}", before.0);
            click(&mut rt, "login-card-copy-0", 0.2);
            rt.settle_all();
            rt.frame(1.0);
            assert_eq!(at(&rt), before);
            let ([x, y, w, _], [left, _, wide, _], [_, top, _, tall]) = (before.1, rect(&rt, "login-card"), rect(&rt, "login-card-done-0"));
            assert!(x + w <= left + wide - 11.0 && y >= top + tall, "{domain}: {:?}", before.1);
        }
    }

    /// "Stop showing login codes" takes the card away as any other end does: its window follows, and the
    /// keys it held are every other app's again.
    #[test]
    fn the_window_goes_however_the_card_went() {
        for press in [Press::Stop, Press::Close, Press::Done(0), Press::NotACode, Press::OpenEmail] {
            let (mut rt, n) = counted(&[card("Forgeline", "482913")]);
            assert!(rt.state.left.is_none() && !rt.state.deck.is_empty() && n.load(SeqCst) == 1);
            rt.update(move |s, tx| s.press(press, tx));
            assert!(rt.state.deck.is_empty() && rt.state.left.is_some() && n.load(SeqCst) == 0, "{press:?}");
        }
    }

    /// The keys are every other app's but for as long as a card can be seen.
    #[test]
    fn the_keys_are_held_while_a_card_can_be_seen_and_no_longer() {
        let up = || counted(&[card("Forgeline", "482913"), card("Kestrel Bank", "705218")]);
        let (mut rt, n) = up();
        assert_eq!(n.load(SeqCst), 1, "once, however many cards");
        // Its window is being made, and then it can't be shown.
        rt.state.opening = Some(Opening { since: Instant::now(), pictures: 0, up: None });
        rt.state.mind_keys();
        assert_eq!(n.load(SeqCst), 0, "not before there's something to see");
        rt.state.opening = None;
        rt.state.mind_keys();
        assert_eq!(n.load(SeqCst), 1);
        rt.state.broken = true;
        rt.update(|s, tx| _ = poll(s, 0.6, tx));
        assert_eq!(n.load(SeqCst), 0);

        // Switched off, or Aplos comes to the front: at once, with nothing left to fade.
        let (mut rt, n) = up();
        rt.update(|s, _| _ = s.put_away());
        assert!(rt.state.deck.is_empty() && rt.state.left.is_none() && n.load(SeqCst) == 0);
        let (mut rt, n) = up();
        rt.update(|s, tx| s.move_in(tx));
        assert_eq!(n.load(SeqCst), 0);

        // Its window breaks.
        let (rt, n) = up();
        drop(rt);
        assert_eq!(n.load(SeqCst), 0);

        // The program ends with a card up, and another code comes while it does.
        let (mut rt, n) = up();
        rt.state.is_the_one();
        let_go_of_keys();
        assert_eq!(n.load(SeqCst), 0);
        rt.update(|s, tx| s.arrive(card("Harbor", "318204"), Dress::default(), tx));
        assert!(!rt.state.deck.is_empty() && n.load(SeqCst) == 0, "they aren't taken again");
    }

    #[test]
    fn a_card_whose_account_was_taken_away_goes_with_its_keys() {
        let mut other = card("Kestrel Bank", "705218");
        other.key = Some(Key::new("home", "k"));
        let (mut rt, n) = counted(&[card("Forgeline", "482913"), other]);
        rt.update(|s, tx| s.leave_out(&[(Key::new("acct", "Forgeline"), 0)], tx));
        assert_eq!(rt.state.deck.cards().iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["705218"]);
        assert_eq!(n.load(SeqCst), 1);
        rt.update(|s, tx| s.leave_out(&[(Key::new("home", "k"), 0)], tx));
        assert!(rt.state.deck.is_empty() && rt.state.left.is_some() && n.load(SeqCst) == 0);
    }

    /// The computer slept past a code's end, with the card's menu open: at the first look after, it goes.
    #[test]
    fn a_code_that_ended_while_the_computer_slept_goes_as_it_wakes() {
        let mut ends = card("Forgeline", "482913");
        ends.ends = inbox_core::time::now_ms() + 60;
        let (mut rt, n) = counted(&[ends]);
        rt.update(|s, tx| s.press(Press::Menu, tx));
        assert!(rt.state.deck.menu && n.load(SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(80));
        rt.update(|s, tx| _ = s.step(tx));
        assert!(rt.state.deck.is_empty() && n.load(SeqCst) == 0);
    }

    #[test]
    fn switching_off_is_heard_once() {
        let mut cards = Cards::default();
        assert_eq!([false, true, true, false, false, true, false].map(|on| cards.switched_off(on)), [false, false, false, true, false, false, true]);
    }

    /// The sender whose codes keep coming gets no more cards, and the app hears of each that has none: its
    /// notification comes instead. One that is on a card already needs none.
    #[test]
    fn a_code_that_goes_on_no_card_is_told_of() {
        let (mut d, now) = (Deck::default(), Instant::now());
        let code = |n: usize| card("Forgeline", &format!("48291{n}"));
        for n in 0..4 {
            assert!(d.arrive(code(n), now), "{n}");
        }
        assert!(!d.arrive(code(4), now) && !d.shows(&code(4)), "the fifth: on none");
        assert!(!d.arrive(code(3), now) && d.shows(&code(3)), "the fourth again: it's there");
    }

    /// Off with the notifications, whatever was chosen for the card itself.
    #[test]
    fn no_card_where_notifications_are_off() {
        use super::super::{Notify, Prefs};
        for notify in Notify::ALL {
            for code_card in CodeCard::ALL {
                let prefs = Prefs { notify, code_card, ..Prefs::default() };
                assert_eq!(wanted(&prefs), notify != Notify::Off && code_card != CodeCard::Off, "{notify:?} {code_card:?}");
            }
        }
    }

    #[test]
    fn hidden_digits_are_neither_drawn_nor_spoken() {
        let mut c = card("GitHub", "482913");
        c.hidden = true;
        assert!(!code_card::spoken(&c).contains('4'));
        let mut rt = window(&[c]);
        let drawn = |rt: &Runtime<Floating>| rt.elements().iter().filter_map(|e| e.text.clone()).collect::<String>();
        assert!(!drawn(&rt).contains(|c: char| c.is_ascii_digit()));
        click(&mut rt, "login-card-code", 0.2);
        assert!(drawn(&rt).contains('4') && !rt.state.deck.cards()[0].copied(), "pressing the dots shows them");
    }
}
