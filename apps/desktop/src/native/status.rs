//! Inbox outside its window: an item in the macOS menu bar (Windows' and Linux's notification
//! area through Rune's tray) with how many conversations need the person, the latest few unread of
//! them, New Message (also from anywhere with a global shortcut, ⌃⌥⌘N) and Open Inbox. Fed by the
//! engine through the app's own connection to it, so it stays right while the window is closed
//! (the app keeps running); it goes when the app quits.
//!
//! With several Macs: the server the app is connected to answers, from its own copy of the mail;
//! the item says what that copy says.

use inbox_api::{Answer, Command, Fault, Key, Row, ViewQuery};
use inbox_core::{MailScope, PresetId, Route};
use rune::{AppHandle, Tx};

use crate::app::App;
use crate::host::Host;

/// The global shortcut for a new message from anywhere: ⌃⌥⌘N (Ctrl+Alt+Super+N elsewhere).
pub(super) const SHORTCUT: &str = "ctrl+alt+cmd+n";
/// Latest unread conversations of Important the menu lists.
pub(super) const LATEST: usize = 5;

/// What the item shows, as last asked and answered.
#[derive(Default)]
pub struct Status {
    /// The directory revision and inbox unread count the last ask was made at.
    asked_at: Option<(u64, usize)>,
    /// When that was.
    asked: Option<std::time::Instant>,
    /// The ask in flight (an engine request id).
    request: Option<u64>,
    /// Needs you's conversations, read or not, once known.
    count: Option<usize>,
    /// The engine has answered once (`count` stays None for an inbox with no Important).
    answered: bool,
    /// Its latest unread conversations, newest first: (conversation, who, subject).
    latest: Vec<(Key, String, String)>,
    /// What the item was last given, so it's given again only when it changes.
    shown: Option<(Option<u32>, String, Vec<inbox_mac::StatusLine>)>,
    /// Windows' and Linux's tray icon, once made.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    tray: Option<rune::Tray>,
    /// The tray couldn't be made (its error said once): nothing more to try.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    no_tray: bool,
    /// A debug build's test run (INBOX_TEST_STATUS) has looked once the count was in.
    tested: bool,
}

/// The app, for the tray's picks: `install` keeps it here (the tray outlives the poll that made
/// it, and its events come on a thread of their own).
#[cfg(any(target_os = "windows", target_os = "linux"))]
static HANDLE: std::sync::Mutex<Option<AppHandle<App>>> = std::sync::Mutex::new(None);

/// Wires the item's picks (the menu bar's or the tray's) to the app's own queue (`picked`).
pub(super) fn install(handle: AppHandle<App>) {
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: menu bar picks wired");
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    inbox_mac::status_on_pick(move |id| handle.update(move |s, tx| picked(s, &id, tx)));
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    if let Ok(mut kept) = HANDLE.lock() {
        *kept = Some(handle);
    }
}

/// The least time between two asks: while mail syncs or is sorted its counts move several times a
/// second, and each ask reads a page of the inbox and gives AppKit a new menu. The first is at once.
const GAP: std::time::Duration = std::time::Duration::from_secs(2);

/// After any change: asks the engine again when the mail moved on, and gives the item what it
/// says when that changed. How long until it's to be called again, when an ask waits its turn.
pub(super) fn tend(s: &mut App) -> Option<std::time::Duration> {
    // A headless run has no item; INBOX_METRICS still asks, and says what it would show.
    // Wait until `on_ready` (after frame 1 paints) before touching `NSStatusBar` over XPC so
    // the initial `poll` never stalls the first frame.
    let metrics = std::env::var_os("INBOX_METRICS").is_some();
    if (s.native.headless && !metrics) || (!s.native.headless && !s.native.ready) {
        return None;
    }
    // A new directory, or the unread count moving (mail read here or elsewhere).
    let revision = (s.mail.directory().revision, s.mail.directory().inbox.unread);
    let st = &s.native.status;
    // Asked once the mail is ready: before then a count would be the empty store's.
    let due = s.mail.ready() && st.request.is_none() && st.asked_at != Some(revision);
    let wait = st.asked.filter(|_| due).and_then(|at| GAP.checked_sub(at.elapsed())).filter(|left| !left.is_zero());
    if due && wait.is_none() {
        let query = ViewQuery { route: Route { scope: MailScope::Inboxes, tab: Some("needs_you"), ..Route::default() }, limit: 40, passive: true, ..ViewQuery::new(PresetId::Splits) };
        let request = s.submit_native(Command::View(query));
        let st = &mut s.native.status;
        st.request = request;
        if request.is_some() {
            st.asked_at = Some(revision);
            st.asked = Some(std::time::Instant::now());
        }
    }
    let model = model(&s.native.status, s.mail.settings().ai_home_sorting);
    if s.native.status.shown.as_ref() == Some(&model) {
        return wait;
    }
    if s.native.headless {
        eprintln!("inbox: menu bar {} | {}", model.1, one_line(&model.2));
    } else {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        tray(s, &model.1, &model.2);
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        inbox_mac::status_show(model.0, &model.1, &model.2);
    }
    s.native.status.shown = Some(model);
    test(s);
    wait
}

/// A debug build's test run, on a Mac whose screen can't be watched: INBOX_TEST_STATUS=1 says
/// what AppKit has for the item once Important's count is in, whether the global shortcut was
/// taken, and picks New Message the way a click does (`inbox: menu bar item …`).
fn test(s: &mut App) {
    if !cfg!(debug_assertions) || s.native.headless || s.native.status.tested || s.native.status.count.is_none() {
        return;
    }
    // The line to pick: its id ("c0", "open"), or New Message for any other value.
    let Some(pick) = inbox_api::lab_var!("INBOX_TEST_STATUS").ok().filter(|v| !v.is_empty()) else { return };
    let pick = if pick == "c0" || pick == "open" { pick } else { "new".to_owned() };
    // A conversation's line waits for the conversations.
    if pick == "c0" && s.native.status.latest.is_empty() {
        return;
    }
    s.native.status.tested = true;
    eprintln!("inbox: menu bar item {}", inbox_mac::status_report());
    let refused = s.native.handle.as_ref().map(AppHandle::take_shortcut_errors).unwrap_or_default();
    eprintln!("inbox: menu bar shortcut {} refused={refused:?}", SHORTCUT);
    let picked = inbox_mac::status_pick_for_test(&pick);
    eprintln!("inbox: menu bar picked {pick}: {picked}");
}

/// An engine answer: true when it was the item's.
pub(super) fn answer(s: &mut App, id: u64, result: &Result<Answer, Fault>) -> bool {
    let st = &mut s.native.status;
    if st.request != Some(id) {
        return false;
    }
    st.request = None;
    if let Ok(Answer::View(page)) = result {
        st.answered = true;
        st.count = page
            .sections
            .iter()
            .find(|s| s.id == inbox_core::views::HOME_NEEDS_YOU)
            .map(|s| s.count.total);
        st.latest = page.rows.iter().filter_map(|row| match row {
            Row::Thread(t) if t.facts.unread => {
                let (who, _) = crate::parts::rows::who(t);
                Some((t.key.clone(), who, crate::words::subject(&t.facts.subject)))
            }
            _ => None,
        }).take(LATEST).collect();
    }
    true
}

/// The Dock badge's count: all of Needs you once the engine has said it, the inboxes' unread where
/// the inbox isn't sorted; None before its first answer (no badge flashing a second number).
pub(super) fn badge_count(s: &App) -> Option<usize> {
    let st = &s.native.status;
    st.answered.then(|| st.count.filter(|_| s.mail.settings().ai_home_sorting).unwrap_or(s.mail.directory().inbox.unread))
}

/// A line of the item's menu was picked: "new" New Message, "open" Open Inbox, "c<n>" the
/// latest conversation n.
pub(super) fn picked(s: &mut App, id: &str, tx: &mut Tx) {
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: menu bar pick {id}");
    }
    match id {
        "new" => quick_compose(s, tx),
        "open" => {
            s.native.show();
            rune_mac::notify::bring_to_front();
        }
        _ => {
            let i = id.strip_prefix('c').and_then(|i| i.parse::<usize>().ok());
            let Some(key) = i.and_then(|i| s.native.status.latest.get(i)).map(|(key, _, _)| key.clone()) else { return };
            s.native.show();
            rune_mac::notify::bring_to_front();
            s.send(crate::mail::Event::ActivateNewest(key), tx);
            if std::env::var_os("INBOX_METRICS").is_some() {
                eprintln!("inbox: menu bar opened a conversation: {}", s.mail.open_key().is_some());
            }
        }
    }
}

/// The global shortcut: Inbox comes forward with a new message.
pub(super) fn quick_compose(s: &mut App, tx: &mut Tx) {
    s.native.show();
    rune_mac::notify::bring_to_front();
    s.send(crate::mail::Event::Compose(crate::compose::Mode::New), tx);
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: menu bar new message: composing={}", s.mail.composing_new());
    }
}

/// What the item says: the count beside its glyph, its tooltip and its menu, in that order. With the
/// inbox not `sorted` into tabs the window has no Needs you, so nothing here counts it (as in
/// `badge_count`).
fn model(st: &Status, sorted: bool) -> (Option<u32>, String, Vec<inbox_mac::StatusLine>) {
    let count = st.count.filter(|_| sorted).map(|n| u32::try_from(n).unwrap_or(u32::MAX));
    let tip = match count {
        None => "Aplos Mail".to_owned(),
        Some(0) => "Aplos Mail · nothing needs you".to_owned(),
        Some(n) => format!("Aplos Mail · {}", crate::words::need_you(n as usize)),
    };
    let mut menu = Vec::new();
    match count {
        Some(0) => menu.push(inbox_mac::StatusLine::Note(crate::words::NOTHING_NEEDS_YOU.to_owned())),
        Some(n) => menu.push(inbox_mac::StatusLine::Note(crate::words::need_you(n as usize))),
        None => {}
    }
    if !st.latest.is_empty() {
        menu.push(inbox_mac::StatusLine::Separator);
        menu.extend(st.latest.iter().enumerate().map(|(i, (_, who, subject))| inbox_mac::StatusLine::Pick {
            id: format!("c{i}"),
            title: crate::compose::shortened(&format!("{who} — {subject}")),
            key: None,
        }));
    }
    menu.push(inbox_mac::StatusLine::Separator);
    menu.push(inbox_mac::StatusLine::Pick {
        id: "new".to_owned(),
        title: "New Message".to_owned(),
        key: Some(inbox_mac::StatusKey { key: 'n', control: true, option: true, command: true, shift: false }),
    });
    menu.push(inbox_mac::StatusLine::Pick { id: "open".to_owned(), title: "Open Aplos Mail".to_owned(), key: None });
    (count, tip, menu)
}

/// The menu's lines in one, for INBOX_METRICS: "3 need you | — | Ana — Lunch".
fn one_line(menu: &[inbox_mac::StatusLine]) -> String {
    menu.iter().map(|line| match line {
        inbox_mac::StatusLine::Note(text) | inbox_mac::StatusLine::Pick { title: text, .. } => text.clone(),
        inbox_mac::StatusLine::Separator => "—".to_owned(),
    }).collect::<Vec<_>>().join(" | ")
}

/// Windows' and Linux's tray: made once, then given its menu and tooltip again as they change.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn tray(s: &mut App, tip: &str, menu: &[inbox_mac::StatusLine]) {
    if s.native.status.no_tray {
        return;
    }
    let items = items(menu);
    if let Some(tray) = s.native.status.tray.as_ref() {
        tray.set_menu(items);
        tray.set_tooltip(tip);
        return;
    }
    let spec = rune::TraySpec::new(crate::app::APP_ID, "Aplos Mail", icon()).tooltip(tip).menu(items);
    match rune::Tray::new(spec, tray_event) {
        Ok(tray) => s.native.status.tray = Some(tray),
        Err(error) => {
            s.native.status.no_tray = true;
            eprintln!("inbox: no tray icon: {error}");
        }
    }
}

/// The tray's menu of the item's: a note that does nothing, the picks, the separators.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn items(menu: &[inbox_mac::StatusLine]) -> Vec<rune::TrayItem> {
    menu.iter().map(|line| match line {
        inbox_mac::StatusLine::Note(text) => rune::TrayItem::action("note", text.clone()).enabled(false),
        inbox_mac::StatusLine::Pick { id, title, .. } => rune::TrayItem::action(id.clone(), title.clone()),
        inbox_mac::StatusLine::Separator => rune::TrayItem::Separator,
    }).collect()
}

/// A line picked in the tray, on the tray's own thread: to the app's queue, once `install` has
/// given it a handle.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn tray_event(event: rune::TrayEvent) {
    let id = match event {
        rune::TrayEvent::Menu(id) => id,
        rune::TrayEvent::Activate { .. } => "open".to_owned(),
        _ => return,
    };
    let handle = HANDLE.lock().ok().and_then(|kept| kept.as_ref().cloned());
    if let Some(handle) = handle {
        handle.update(move |s, tx| picked(s, &id, tx));
    }
}

/// The tray's icon: a tray's rounded outline, 2 px, white on transparent, 32 × 32. Drawn here,
/// so the app carries no icon of its own.
#[cfg(any(target_os = "windows", target_os = "linux"))]
fn icon() -> rune::TrayIcon {
    const SIDE: u32 = 32;
    // A rounded box's distance from its edge: negative inside, 0 on it. 2 px of that is drawn.
    let distance = |x: f32, y: f32| {
        let (w, h, r) = (12.0_f32, 8.0_f32, 3.0_f32);
        let (x, y) = ((x - SIDE as f32 / 2.0).abs() - w + r, (y - SIDE as f32 / 2.0).abs() - h + r);
        (x.max(0.0).powi(2) + y.max(0.0).powi(2)).sqrt() + x.max(y).min(0.0) - r
    };
    let mut pixels = vec![0_u8; (SIDE * SIDE * 4) as usize];
    for y in 0..SIDE {
        for x in 0..SIDE {
            if (-2.0..=0.0).contains(&distance(x as f32 + 0.5, y as f32 + 0.5)) {
                let at = ((y * SIDE + x) * 4) as usize;
                pixels[at..at + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    rune::TrayIcon::rgba(SIDE, SIDE, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_the_inbox_not_sorted_nothing_is_said_to_need_you() {
        let st = Status { count: Some(5), answered: true, ..Status::default() };
        let (count, tip, menu) = model(&st, true);
        assert_eq!((count, tip.contains("5")), (Some(5), true));
        assert!(one_line(&menu).contains(&crate::words::need_you(5)));
        let (count, tip, menu) = model(&st, false);
        assert_eq!((count, tip.as_str()), (None, "Aplos Mail"));
        assert!(!one_line(&menu).contains("need"), "{}", one_line(&menu));
    }
}
