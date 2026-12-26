//! What the app says outside its window about the inbox: the Dock badge (Important's unread
//! count, as its tab and the menu bar's item say it) and a notification for each conversation
//! that gets new unread mail: who it's from, its subject and its first words — plus dedicated
//! `signin_code` / `signin_link` notifications with background **Copy code** and **Open sign-in
//! link** dropdown actions when a fresh verified sign-in code or magic link arrives.
//!
//! What's new comes from the engine's arrivals feed (`NewMail { after, limit }`): messages that
//! arrived after their account was first caught up, unread, in an inbox, never the person's own.
//! The app keeps the feed's `last` and asks again from it whenever the directory moves on. The
//! first ask after launch only learns where the feed is, so nothing that arrived while the app
//! was closed notifies. Only accounts of the person's own notify (never the demo's), and only
//! once new mail could notify: when the first of them has finished its first check for new mail
//! (`Mail::ready_to_notify`). That is also when the system first asks to allow notifications,
//! never at launch. At most `AT_ONCE` notifications post at a time, and anything beyond them
//! becomes one summary. Mail bundled as promotions or notifications never notifies unless it is
//! explicitly watched or carries a fresh verified sign-in code/link (when OS notifications are on
//! under `All` or `People`); "People" notifies mail the bundles call People plus fresh sign-ins
//! (the bundle and sign-in facts are read from the newest page of All Inboxes, asked for beside
//! the feed). Nothing posts while the window is in front. A notification per conversation (a newer
//! message replaces the older), with Archive/Done and Mark as Read (or Copy code / Open sign-in
//! link for sign-in mail) where the account allows them; it leaves Notification Center once the
//! conversation is read or gone from that page.

use std::collections::HashMap;
use std::time::Duration;

use inbox_api::{Answer, Arrival, Command, Fault, Key, Row, SignInFacts, Summary, ViewQuery};
use inbox_core::{MailScope, PresetId, QuietHold, QuietHours, QuietSummary, Route};
use inbox_mac::notify as mac_notify;
use rune::Tx;
use rune::time::Instant;

use super::prefs::Notify;
use super::quiet::{self, Keeper, Kind, Place};
use crate::app::App;
use crate::host::Host;
use crate::mail::{Event, Item};

/// Conversations looked at for their bundles and for what's been read: the newest of All Inboxes.
pub(super) const PAGE: usize = 40;
/// Arrivals asked for at a time; the feed's `last` skips any beyond them.
pub(super) const FEED: usize = 200;
/// Notifications posted from one look; more become one summary.
pub(super) const AT_ONCE: usize = 3;
/// The summary's notification.
pub(super) const SUMMARY: &str = "inbox:summary";
/// The quiet-hours catch-up summary notification posted when a quiet window ends.
pub(super) const QUIET_SUMMARY: &str = "inbox:quiet-summary";
/// Cap on remembered notified message IDs per thread to prevent unbounded growth.
const NOTIFIED_CAP: usize = 512;
/// Maximum interval between timer checks while held quiet-hours mail waits for the window to end.
const QUIET_WAKE_CAP_MS: i64 = 60_000;
/// How long until quiet hours' summary is tried again when the engine didn't answer.
const QUIET_AGAIN: Duration = Duration::from_secs(5);

/// Summary facts kept per conversation from the newest page of All Inboxes.
#[derive(Clone, Debug)]
pub(super) struct PageRow {
    pub(super) category: String,
    pub(super) unread: bool,
    pub(super) impostor: bool,
    pub(super) signin: Option<SignInFacts>,
    pub(super) subject: String,
    pub(super) preview: String,
    pub(super) date_ms: i64,
}

impl PageRow {
    pub(super) fn from_summary(t: &Summary) -> Self {
        Self {
            category: t.facts.category.clone(),
            unread: t.facts.unread,
            impostor: t.impostor.is_some(),
            signin: t.signin.clone(),
            subject: t.facts.subject.clone(),
            preview: t.facts.preview.clone(),
            date_ms: t.facts.date,
        }
    }
}

/// Verified ephemeral sign-in payload carried by an incoming notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SignInNotice {
    /// A fresh verification or login code.
    Code {
        /// Exact raw code copied to the clipboard (e.g. `"482910"`).
        code: String,
        /// Readable display form shown in the banner subtitle (e.g. `"482 910"`).
        shown: String,
    },
    /// A fresh verified `https://` magic sign-in link on the sender's own registrable domain.
    Link {
        /// Validated safe `https://` URL opened in the default browser.
        url: String,
    },
}

/// Pure routing result for a notification banner tap or dropdown action click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClickOutcome {
    OpenInboxes,
    Archive(Key),
    MarkRead(Key),
    CopyCode { key: Key, code: String },
    OpenSignInLink { key: Key, url: String },
    OpenThread(Key),
    Ignore,
}

#[derive(Default)]
pub struct Watch {
    /// The badge as last set.
    badge: Option<Option<u32>>,
    /// The directory revision and inbox unread count the last look was asked at.
    asked_at: Option<(u64, usize)>,
    /// The page and the feed in flight.
    page_request: Option<u64>,
    feed_request: Option<u64>,
    /// The rows asked for by name (`quiet::asked_for`), and what came back of them; None inside
    /// where nothing did.
    rows_request: Option<u64>,
    rows: Option<Option<Vec<Summary>>>,
    /// What came back of each, until both have (`page.2` is true when the view request succeeded).
    page: Option<(HashMap<Key, PageRow>, i64, bool)>,
    feed: Option<(Vec<Arrival>, i64)>,
    /// How far through the feed the app has got.
    place: Place,
    /// What quiet hours hold, in the file shared with the service; none until first read.
    keeper: Option<Keeper>,
    /// What it held when last read or changed here (the service leaves it alone while the app runs).
    hold: QuietHold,
    /// When the summary was last asked for.
    flush_tried: Option<Instant>,
    /// When a look last got no answer (while the mail is repaired every read is turned away at once).
    unanswered: Option<Instant>,
    /// Each conversation on the page last time: its bundle, unread state, and sign-in facts.
    seen: HashMap<Key, PageRow>,
    /// Notifications posted and still shown, by conversation.
    posted: HashMap<Key, String>,
    /// The date of the mail each of those shows: what the person saw, when they press a button on it.
    shows: HashMap<Key, i64>,
    /// Newest message ID already notified per conversation (prevents double notifications).
    notified_messages: HashMap<Key, String>,
}

impl Watch {
    /// How long until the engine is asked again after a look it didn't answer: asked at once, it
    /// says the same at once, and so on without a pause.
    fn rest(&self) -> Option<Duration> {
        self.unanswered.and_then(|at| QUIET_AGAIN.checked_sub(at.elapsed())).filter(|left| !left.is_zero())
    }
}

/// Whether the app's window is in front.
fn in_front(s: &App) -> bool {
    #[cfg(target_os = "macos")]
    let front = mac_notify::app_focused();
    #[cfg(target_os = "linux")]
    let front = s.native.foreground == Some(true);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let front = rune_mac::notify::app_focused();
    let _ = s;
    front
}

/// Current wall-clock time in milliseconds since the Unix epoch.
pub(super) fn wall_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Bundles that never notify (unless the thread is explicitly watched or carries a fresh sign-in).
pub(super) fn bulk(category: &str) -> bool {
    matches!(category, "Promotions" | "Notifications" | "Updates" | "Newsletters" | "Social")
}

/// Whether an arriving unread message should post a system notification.
/// A watched conversation does whatever kind of mail it is, also under Watched, but not under Off: off
/// is off.
pub(crate) fn should_notify(notify: Notify, category: &str, watched: bool) -> bool {
    if watched {
        return notify != Notify::Off;
    }
    match notify {
        Notify::All => !bulk(category),
        Notify::People => category == "People",
        Notify::Watched | Notify::Off => false,
    }
}

/// Whether an arriving unread message should post a system notification, including fresh verified
/// sign-in codes and magic links (which typically route to `Updates` / `Notifications` rather than
/// `People`, yet should notify whenever general OS notifications are enabled).
pub(crate) fn should_notify_arrival(notify: Notify, category: &str, watched: bool, has_signin: bool) -> bool {
    if has_signin && matches!(notify, Notify::All | Notify::People) {
        return true;
    }
    should_notify(notify, category, watched)
}

/// Extracts a fresh, verified sign-in code or magic link from a newly arrived message.
///
/// Safety guarantees:
/// - Returns `None` for any message flagged by the impostor guard (`row.impostor`).
/// - Returns `None` for security alerts, password-change notices, or new-device login alerts.
/// - Returns `None` for mail that asks for a device code (`signin::asks_for_device_code`).
/// - Returns `None` if the message lacks sign-in intent or is expired / not fresh at `now_ms`.
/// - Only emits `SignInNotice::Link` when a verified `https://` URL on the sender's own
///   registrable domain passes [`mac_notify::is_safe_signin_url`].
pub(crate) fn extract_signin_notice(arrival: &Arrival, row: Option<&PageRow>, now_ms: i64) -> Option<SignInNotice> {
    // Its own, read from all of it (`Arrival::code_to_copy`): never from its preview, nor from the row,
    // which can still have the conversation's last one.
    signin_notice(arrival, row, now_ms, |_, _| arrival.code_to_copy.clone())
}

/// Whether an arrival notifies as a sign-in, and comes through quiet hours: it has a link to offer, or its
/// subject and preview have what looks like a code. That decides this alone; it can be half of one, and
/// is never shown or offered. (`code_to_copy` is only ever the whole of such a one.)
pub(crate) fn is_signin(arrival: &Arrival, row: Option<&PageRow>, now_ms: i64) -> bool {
    signin_notice(arrival, row, now_ms, crate::mail::glance::code).is_some()
}

/// `code`: the arrival's, from its subject and preview.
fn signin_notice(arrival: &Arrival, row: Option<&PageRow>, now_ms: i64, code: impl Fn(&str, &str) -> Option<String>) -> Option<SignInNotice> {
    if row.is_some_and(|r| r.impostor) {
        return None;
    }
    let subject = if arrival.subject.trim().is_empty() {
        row.map_or("", |r| r.subject.as_str())
    } else {
        arrival.subject.as_str()
    };
    let preview = if arrival.preview.trim().is_empty() {
        row.map_or("", |r| r.preview.as_str())
    } else {
        arrival.preview.as_str()
    };
    if inbox_core::signin::is_security_alert(subject, preview) {
        return None;
    }
    if row.is_some_and(|r| inbox_core::signin::is_security_alert(&r.subject, &r.preview)) {
        return None;
    }
    if !inbox_core::signin::intent(subject, preview) || inbox_core::signin::asks_for_device_code(subject, preview) {
        return None;
    }
    let date_ms = row.map_or(arrival.date_ms, |r| r.date_ms);
    let facts = row.and_then(|r| r.signin.as_ref());
    if facts.is_some_and(|f| f.device_code) {
        return None;
    }
    let expires = facts.and_then(|f| f.expires).or_else(|| inbox_core::signin::lasts(preview).map(|ms| date_ms + ms));
    if !inbox_core::signin::fresh(date_ms, expires, now_ms) {
        return None;
    }
    if let Some(code) = code(subject, preview) {
        let shown = inbox_core::signin::shown(&code);
        return Some(SignInNotice::Code { code, shown });
    }
    let candidate = facts
        .and_then(|f| f.link.as_deref())
        .map(str::to_owned)
        .or_else(|| inbox_core::signin::link(None, preview, arrival.address.as_deref()));
    if let Some(url) = candidate.filter(|u| mac_notify::is_safe_signin_url(u)) {
        return Some(SignInNotice::Link { url });
    }
    None
}

/// Builds a macOS `UNUserNotificationCenter` notification with the appropriate category
/// (`signin_code`, `signin_link`, or `mail`), subtitle, body, and `userInfo`.
pub(super) fn build_mac_notification(
    id: String,
    key: &Key,
    sender: String,
    subject: &str,
    preview: &str,
    signin: Option<&SignInNotice>,
    can_archive: bool,
    can_read: bool,
) -> mac_notify::Notification {
    let mut n = match signin {
        Some(SignInNotice::Code { code, shown }) => mac_notify::Notification::new(id, sender)
            .subtitle(format!("Sign-in code: {shown}"))
            .body(crate::words::subject(subject))
            .category(mac_notify::signin_code_category(can_archive, can_read))
            .info(mac_notify::INFO_SIGNIN_CODE, code.clone()),
        Some(SignInNotice::Link { url }) => mac_notify::Notification::new(id, sender)
            .subtitle("Sign-in link")
            .body(crate::words::subject(subject))
            .category(mac_notify::signin_link_category(can_archive, can_read))
            .info(mac_notify::INFO_SIGNIN_LINK, url.clone()),
        None => {
            let mut n = mac_notify::Notification::new(id, sender).body(banner_body(subject, preview));
            if let Some(cat) = mac_notify::mail_category(can_archive, can_read) {
                n = n.category(cat);
            }
            n
        }
    };
    n = n
        .info(mac_notify::INFO_ACCOUNT, key.account.clone())
        .info(mac_notify::INFO_THREAD, key.id.clone());
    n
}

/// Pure decision for how `watch::look` applies quiet hours at `now_ms`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum QuietDecision {
    /// Quiet hours are off or inactive and nothing is waiting to flush: run existing logic as-is.
    Normal,
    /// Currently inside an active quiet window ending at `until_ms`: silence all new-mail
    /// notifications and hold eligible arrivals.
    Suppress { until_ms: i64 },
    /// Quiet hours ended (or the machine woke / restarted past the end time) with held arrivals:
    /// post at most one catch-up summary for mail that is still unread and still in the inbox.
    FlushSummary(Option<QuietSummary>),
}

/// Evaluates quiet hours against the current instant and latest All Inboxes page.
///
/// Returns `(decision, hold_changed)`. When `page_ok` is false during a flush attempt, `hold` is
/// preserved untouched so a transient engine error never discards overnight held arrivals.
pub(crate) fn evaluate_quiet_hours(
    schedule: &QuietHours,
    hold: &mut QuietHold,
    now_ms: i64,
    tz: &jiff::tz::TimeZone,
    page_ok: bool,
    page: &HashMap<Key, PageRow>,
) -> (QuietDecision, bool) {
    if !schedule.enabled {
        let changed = hold.clear();
        return (QuietDecision::Normal, changed);
    }
    if let Some(until_ms) = schedule.current_window_end(now_ms, tz) {
        return (QuietDecision::Suppress { until_ms }, false);
    }
    if !page_ok {
        return (QuietDecision::Normal, false);
    }
    if hold.is_empty() {
        // Over with nothing held: the window is forgotten.
        return (QuietDecision::Normal, hold.clear());
    }
    let summary = hold.build_summary(|account, thread| {
        let key = Key::new(account.to_owned(), thread.to_owned());
        page.get(&key).is_some_and(|row| row.unread)
    });
    let changed = hold.clear();
    (QuietDecision::FlushSummary(summary), changed)
}

/// Resolves a notification click or dropdown action into a pure app action, validating any
/// sign-in URL against [`mac_notify::is_safe_signin_url`] before ever opening it.
pub(crate) fn resolve_click_action(
    id: &str,
    action: Option<&str>,
    account: Option<&str>,
    thread: Option<&str>,
    signin_code: Option<&str>,
    signin_link: Option<&str>,
) -> ClickOutcome {
    if id == SUMMARY || id == QUIET_SUMMARY {
        return ClickOutcome::OpenInboxes;
    }
    let (Some(account), Some(thread)) = (account, thread) else {
        return ClickOutcome::Ignore;
    };
    let key = Key::new(account.to_owned(), thread.to_owned());
    match action {
        Some(mac_notify::ACTION_COPY_CODE) => match signin_code.filter(|c| !c.is_empty()) {
            Some(code) => ClickOutcome::CopyCode { key, code: code.to_owned() },
            None => ClickOutcome::OpenThread(key),
        },
        Some(mac_notify::ACTION_OPEN_SIGNIN_LINK) => match signin_link.filter(|u| mac_notify::is_safe_signin_url(u)) {
            Some(url) => ClickOutcome::OpenSignInLink { key, url: url.to_owned() },
            None => ClickOutcome::OpenThread(key),
        },
        Some(mac_notify::ACTION_ARCHIVE) => ClickOutcome::Archive(key),
        Some(mac_notify::ACTION_MARK_READ) => ClickOutcome::MarkRead(key),
        _ => ClickOutcome::OpenThread(key),
    }
}

/// After any change: the badge, the first ask for notifications, quiet-hours end wakeups, and
/// a look at what arrived when the directory moved on.
pub(super) fn tend(s: &mut App, tx: &mut Tx) {
    if s.native.headless {
        return;
    }
    // By default one number everywhere: Needs you's (its tab, the menu bar's item), the
    // inboxes' where the inbox isn't split, not set until the engine has said which; or every
    // inbox's unread, or none (Settings).
    let count = match s.native.prefs.badge_choice() {
        super::Badge::Off => Some(None),
        super::Badge::All => Some(Some(s.mail.directory().inbox.unread)),
        super::Badge::Important => super::status::badge_count(s).map(Some),
    };
    let badge = count.map(|n| n.map(|n| u32::try_from(n).unwrap_or(u32::MAX)));
    if let Some(badge) = badge.filter(|b| s.native.watch.badge != Some(*b)) {
        #[cfg(target_os = "windows")]
        if let Some(w) = s.native.window.as_ref() {
            let n = badge.unwrap_or(0);
            let needs = matches!(s.native.prefs.badge_choice(), super::Badge::Important) && s.mail.settings().ai_home_sorting;
            let desc = if needs { crate::words::need_you(n as usize) } else { format!("{n} unread") };
            w.set_taskbar(rune::Taskbar::new().badge(n, desc));
            s.native.watch.badge = Some(badge);
        }
        #[cfg(target_os = "linux")]
        {
            inbox_platform::set_linux_badge(badge);
            s.native.watch.badge = Some(badge);
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            inbox_mac::set_badge(badge);
            s.native.watch.badge = Some(badge);
            if std::env::var_os("INBOX_METRICS").is_some() {
                eprintln!("inbox: Dock badge {}", badge.filter(|n| *n > 0).map_or_else(|| "cleared".to_owned(), |n| n.to_string()));
            }
        }
    }
    let quiet_hours = s.mail.settings().quiet_hours;
    let off = s.native.prefs.notify == Notify::Off;
    let now_ms = inbox_core::time::now_ms();
    let tz = inbox_core::time::zone();
    let w = &mut s.native.watch;
    let first = w.keeper.is_none();
    let keeper = w.keeper.get_or_insert_with(|| Keeper::beside(&rune::prefs::Prefs::open(crate::app::APP_ID)));
    if first {
        // What the service held while no copy ran, and how far it had got. This copy's socket is
        // up by now, and the service looks for it before it changes anything more.
        w.hold = if quiet_hours.enabled { keeper.with(|hold| hold.clone()) } else { keeper.read() };
        w.place.take_over(&quiet_hours, &w.hold);
    }
    let last = w.place.last;
    if !quiet_hours.enabled {
        if w.hold != QuietHold::default() {
            let _changed = keeper.with(QuietHold::clear);
            w.hold = QuietHold::default();
        }
    } else if quiet::tidy(&quiet_hours, &mut w.hold, last, off, now_ms, &tz) {
        // In the file too, for the service if this copy quits.
        w.hold = keeper.with(|hold| {
            let _changed = quiet::tidy(&quiet_hours, hold, last, off, now_ms, &tz);
            hold.clone()
        });
    }
    let over = w.hold.should_flush(&quiet_hours, now_ms, &tz);
    let flush_due = over && w.flush_tried.is_none_or(|t| t.elapsed() >= QUIET_AGAIN);
    // While quiet hours last, a wake so their summary comes promptly at the end (capped at 60 s
    // so clock/DST/timezone shifts are caught too).
    if quiet_hours.enabled
        && let Some(end_ms) = w.hold.until_ms
    {
        if !over {
            tx.wake_after(Duration::from_millis((end_ms - now_ms).clamp(250, QUIET_WAKE_CAP_MS) as u64));
        } else if !flush_due {
            tx.wake_after(QUIET_AGAIN);
        }
    }
    // New mail could notify from here on (the frame's signal): ask then, and start watching.
    // Off is off, for followed conversations and quiet hours' summary too: nothing is asked of the
    // system or the engine, and what comes meanwhile isn't told of once they're on again.
    if off {
        (w.place, w.asked_at) = (Place::default(), None);
        return;
    }
    if !s.mail.ready_to_notify() {
        return;
    }
    if !s.native.prefs.asked {
        s.native.prefs.asked = true;
        s.save_mac();
        #[cfg(target_os = "linux")]
        inbox_platform::linux_notify_refresh();
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        inbox_mac::ask_permission();
        if std::env::var_os("INBOX_METRICS").is_some() {
            eprintln!("inbox: asked to allow notifications (the first account of the person's own has checked for new mail)");
        }
    }
    // A new directory, the unread count moving, or a quiet-hours catch-up flush coming due.
    let revision = (s.mail.directory().revision, s.mail.directory().inbox.unread);
    let w = &s.native.watch;
    if w.page_request.is_some() || w.feed_request.is_some() || w.rows_request.is_some() || (!flush_due && w.asked_at == Some(revision)) {
        return;
    }
    if let Some(rest) = w.rest() {
        tx.wake_after(rest);
        return;
    }
    let keys = quiet::asked_for(flush_due.then_some(&w.hold), w.posted.keys());
    let query = ViewQuery { route: Route { scope: MailScope::Inboxes, all: true, ..Route::default() }, limit: PAGE, passive: true, ..ViewQuery::new(PresetId::Column) };
    // Before the feed is known, one item is enough to learn its `last`.
    let feed = match s.native.watch.place.last {
        Some(after) => Command::NewMail { after, limit: FEED, for_notification: true },
        None => Command::NewMail { after: 0, limit: 1, for_notification: false },
    };
    let page = s.submit_native(Command::View(query));
    let arrivals = page.and_then(|_| s.submit_native(feed));
    let named = !keys.is_empty();
    let rows = arrivals.filter(|_| named).and_then(|_| s.submit_native(Command::Summaries { scope: "@inboxes".into(), keys }));
    let w = &mut s.native.watch;
    w.rows_request = rows;
    w.rows = (named && rows.is_none()).then_some(None);
    w.page_request = page;
    w.feed_request = arrivals;
    if flush_due {
        w.flush_tried = Some(Instant::now());
    }
    if page.is_some() && arrivals.is_some() && w.rows.is_none() {
        w.asked_at = Some(revision);
    }
}

/// The page, the feed or the rows asked for by name came back; once all have, post for what's new and take back what's been
/// read.
pub(super) fn answer(s: &mut App, id: u64, result: Result<Answer, Fault>) {
    let w = &mut s.native.watch;
    if w.page_request == Some(id) {
        w.page_request = None;
        let mut page = HashMap::new();
        let mut now_ms = wall_now_ms();
        let mut page_ok = false;
        if let Ok(Answer::View(v)) = result {
            page_ok = true;
            if v.clock.now_ms > 0 {
                now_ms = v.clock.now_ms;
            }
            for row in &v.rows {
                if let Row::Thread(t) | Row::Member { row: t, .. } = row {
                    page.insert(t.key.clone(), PageRow::from_summary(t));
                }
            }
        }
        w.page = Some((page, now_ms, page_ok));
    } else if w.feed_request == Some(id) {
        w.feed_request = None;
        // An engine without the feed (or a failed read) learns nothing: the next look asks again.
        w.feed = match result {
            Ok(Answer::Arrivals(a)) => Some((a.items, a.last)),
            _ => None,
        };
        if w.feed.is_none() {
            (w.asked_at, w.unanswered) = (None, Some(Instant::now()));
        }
    } else if w.rows_request == Some(id) {
        w.rows_request = None;
        w.rows = Some(match result {
            Ok(Answer::Summaries(rows)) => Some(rows),
            _ => None,
        });
    } else {
        return;
    }
    if w.page_request.is_some() || w.feed_request.is_some() || w.rows_request.is_some() {
        return;
    }
    let (Some((mut page, now_ms, mut page_ok)), feed) = (w.page.take(), w.feed.take()) else { return };
    match w.rows.take() {
        Some(Some(rows)) => page.extend(rows.iter().map(|t| (t.key.clone(), PageRow::from_summary(t)))),
        // Without them nothing can be told of what isn't on the page: the next look asks again.
        Some(None) => (page_ok, w.asked_at, w.unanswered) = (false, None, Some(Instant::now())),
        None => {}
    }
    look(s, page, now_ms, page_ok, feed);
}

/// A notification, in the shape the platform's poster takes it.
#[cfg(target_os = "macos")]
type Notice = mac_notify::Notification;
#[cfg(target_os = "linux")]
type Notice = inbox_platform::NotifyMessage;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
type Notice = rune_mac::notify::Notification;

fn post_notice(n: &Notice) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac_notify::post(n)
    }
    #[cfg(target_os = "linux")]
    {
        inbox_platform::linux_notify_post(n)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        rune_mac::notify::post(n)
    }
}

fn summary_notice(id: &str, title: &str, body: String) -> Notice {
    #[cfg(target_os = "macos")]
    {
        mac_notify::Notification::new(id, title).body(body)
    }
    #[cfg(target_os = "linux")]
    {
        inbox_platform::NotifyMessage {
            id: id.to_owned(),
            title: title.to_owned(),
            body,
            ..Default::default()
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        rune_mac::notify::Notification::new(id, title).body(body)
    }
}

fn look(s: &mut App, page: HashMap<Key, PageRow>, now_ms: i64, page_ok: bool, feed: Option<(Vec<Arrival>, i64)>) {
    let dir = s.mail.directory();
    let notify = s.native.prefs.notify;
    let quiet_hours = s.mail.settings().quiet_hours;
    #[cfg(target_os = "macos")]
    let allowed = inbox_mac::permission() != inbox_mac::Permission::Refused;
    #[cfg(target_os = "windows")]
    let allowed = rune_mac::notify::available();
    #[cfg(target_os = "linux")]
    let allowed = inbox_platform::linux_notify_permission() != inbox_platform::NotifyPermission::Refused;
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let allowed = false;

    let in_front = in_front(s);

    let metrics = std::env::var_os("INBOX_METRICS").is_some();
    // Read, archived or moved on: its notification goes (even during quiet hours).
    if page_ok {
        let w = &mut s.native.watch;
        let gone: Vec<Key> = w.posted.keys().filter(|k| !page.get(*k).is_some_and(|row| row.unread)).cloned().collect();
        let ids: Vec<String> = gone.iter().filter_map(|k| w.posted.remove(k)).collect();
        w.shows.retain(|k, _| !gone.contains(k));
        #[cfg(target_os = "macos")]
        mac_notify::remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        #[cfg(target_os = "linux")]
        inbox_platform::linux_notify_remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        rune_mac::notify::remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        if metrics && !ids.is_empty() {
            eprintln!("inbox: notifications taken back: {}", ids.join(", "));
        }
    }

    let mut primed = false;
    let fed = feed.map(|(arrivals, last)| {
        let (fed, known) = s.native.watch.place.fed(arrivals, last);
        primed = known;
        if !known && metrics {
            eprintln!("inbox: watching new mail from arrival {last} (permission {:?})", inbox_mac::permission());
        }
        fed
    });

    // Quiet hours hold what would notify, and are summed up once they're over.
    let w = &s.native.watch;
    let kind = |key: &Key, a: &Arrival| {
        let told = !a.message.is_empty() && w.notified_messages.get(key).is_some_and(|m| m == &a.message);
        let own = dir.account(&key.account).is_some_and(|acc| acc.info.kind != "synthetic");
        let unread = page.get(key).is_none_or(|r| r.unread);
        if told || !own || !unread {
            return Kind::Nothing;
        }
        let row = page.get(key).or_else(|| w.seen.get(key));
        let signin = is_signin(a, row, now_ms);
        let wanted = should_notify_arrival(notify, row.map_or("", |r| r.category.as_str()), a.watched || s.mail.is_watched(key), signin);
        match (wanted, signin) {
            (false, _) => Kind::Nothing,
            (true, true) => Kind::SignIn,
            (true, false) => Kind::Mail,
        }
    };
    // With quiet hours off and nothing held, no file is touched.
    let keeper = w.keeper.clone().filter(|_| quiet_hours.enabled || w.hold != QuietHold::default()).unwrap_or_default();
    let (sorted, hold) = keeper.with(|hold| {
        let sorted = quiet::sort(&quiet_hours, hold, now_ms, &inbox_core::time::zone(), page_ok.then_some(&page), fed, kind);
        (sorted, hold.clone())
    });
    s.native.watch.hold = hold;
    for (key, message) in sorted.held {
        if metrics {
            eprintln!("inbox: quiet hours held {}:{}", key.account, key.id);
        }
        let w = &mut s.native.watch;
        if !message.is_empty() {
            if w.notified_messages.len() >= NOTIFIED_CAP {
                w.notified_messages.clear();
            }
            w.notified_messages.insert(key, message);
        }
    }
    match sorted.ended {
        Some(Some(summary)) if allowed && !in_front && notify != Notify::Off => {
            let posted = post_notice(&summary_notice(QUIET_SUMMARY, &summary.title, summary.body));
            if metrics {
                eprintln!("inbox: quiet-hours summary ({} unread) {}", summary.count, if posted { "posted" } else { "not posted (no notifications here)" });
            }
        }
        Some(Some(summary)) if metrics => {
            eprintln!("inbox: quiet-hours summary ({} unread) skipped ({})", summary.count, if notify == Notify::Off { "notifications off" } else if allowed { "the window is in front" } else { "notifications refused" });
        }
        Some(None) if metrics => eprintln!("inbox: quiet hours ended with no unread inbox mail to summarize"),
        _ => {}
    }
    let newest = sorted.post;

    let w = &mut s.native.watch;
    if !primed {
        if page_ok {
            w.seen = page;
        }
        return;
    }
    let mut posts = Vec::new();
    for (key, a) in newest {
        if !a.message.is_empty() && w.notified_messages.get(&key).is_some_and(|m| m == &a.message) {
            continue;
        }
        let own = dir.account(&key.account).is_some_and(|acc| acc.info.kind != "synthetic");
        let row = page.get(&key).or_else(|| w.seen.get(&key));
        let category = row.map_or("", |r| r.category.as_str());
        // Read here already (the page says so): nothing to tell.
        let unread = page.get(&key).is_none_or(|r| r.unread);
        let watched = a.watched || s.mail.is_watched(&key);
        let signin = extract_signin_notice(&a, row, now_ms);
        let wanted = should_notify_arrival(notify, category, watched, is_signin(&a, row, now_ms));
        if metrics && own && unread {
            let kind = match &signin {
                Some(SignInNotice::Code { .. }) => "signin_code",
                Some(SignInNotice::Link { .. }) => "signin_link",
                None => category,
            };
            let why = if !wanted {
                "its kind doesn't notify"
            } else if !allowed {
                "notifications refused"
            } else if in_front {
                "the window is in front"
            } else {
                "notifies"
            };
            eprintln!("inbox: new mail in {}:{} ({kind}): {why}", key.account, key.id);
        }
        if !(own && unread && wanted && allowed && !in_front) {
            continue;
        }
        let rights = dir.rights(&key.account);
        let id = format!("inbox:{}:{}", key.account, key.id);
        let sender = if a.from.trim().is_empty() { a.address.clone().unwrap_or_default() } else { a.from.clone() };
        // Who and what: the sender, then the subject and the start of the message under it, as
        // Mail's banners read. With two accounts or more, which one it came to after the sender.
        let own_count = dir.accounts.iter().filter(|x| x.info.kind != "synthetic").count();
        let sender = match dir.account(&key.account) {
            Some(x) if own_count > 1 => format!("{sender} · {}", x.info.name),
            _ => sender,
        };

        #[cfg(target_os = "macos")]
        let n = build_mac_notification(
            id.clone(),
            &key,
            sender,
            &a.subject,
            &a.preview,
            signin.as_ref(),
            rights.archive,
            rights.read,
        );

        #[cfg(target_os = "linux")]
        let n = {
            let mut info = vec![
                (mac_notify::INFO_ACCOUNT.to_owned(), key.account.clone()),
                (mac_notify::INFO_THREAD.to_owned(), key.id.clone()),
            ];
            let mut actions = Vec::new();
            let body = match &signin {
                Some(SignInNotice::Code { code, shown }) => {
                    info.push((mac_notify::INFO_SIGNIN_CODE.to_owned(), code.clone()));
                    actions.push((mac_notify::ACTION_COPY_CODE.to_owned(), "Copy code".to_owned()));
                    if rights.archive {
                        actions.push((mac_notify::ACTION_ARCHIVE.to_owned(), crate::words::title(crate::words::ARCHIVE, false)));
                    } else if rights.read {
                        actions.push((mac_notify::ACTION_MARK_READ.to_owned(), "Mark as Read".to_owned()));
                    }
                    format!("Sign-in code: {shown}\n{}", crate::words::subject(&a.subject))
                }
                Some(SignInNotice::Link { url }) => {
                    info.push((mac_notify::INFO_SIGNIN_LINK.to_owned(), url.clone()));
                    actions.push((mac_notify::ACTION_OPEN_SIGNIN_LINK.to_owned(), "Open sign-in link".to_owned()));
                    if rights.archive {
                        actions.push((mac_notify::ACTION_ARCHIVE.to_owned(), crate::words::title(crate::words::ARCHIVE, false)));
                    } else if rights.read {
                        actions.push((mac_notify::ACTION_MARK_READ.to_owned(), "Mark as Read".to_owned()));
                    }
                    format!("Sign-in link\n{}", crate::words::subject(&a.subject))
                }
                None => {
                    if rights.archive {
                        actions.push((mac_notify::ACTION_ARCHIVE.to_owned(), crate::words::title(crate::words::ARCHIVE, false)));
                    }
                    if rights.read {
                        actions.push((mac_notify::ACTION_MARK_READ.to_owned(), "Mark as Read".to_owned()));
                    }
                    banner_body(&a.subject, &a.preview)
                }
            };
            inbox_platform::NotifyMessage { id: id.clone(), title: sender, body, info, actions }
        };

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let n = {
            let mut n = match &signin {
                Some(SignInNotice::Code { code, shown }) => rune_mac::notify::Notification::new(id.clone(), sender)
                    .body(format!("Sign-in code: {shown}\n{}", crate::words::subject(&a.subject)))
                    .info(mac_notify::INFO_SIGNIN_CODE, code.clone())
                    .action(mac_notify::ACTION_COPY_CODE, "Copy code"),
                Some(SignInNotice::Link { url }) => rune_mac::notify::Notification::new(id.clone(), sender)
                    .body(format!("Sign-in link\n{}", crate::words::subject(&a.subject)))
                    .info(mac_notify::INFO_SIGNIN_LINK, url.clone())
                    .action(mac_notify::ACTION_OPEN_SIGNIN_LINK, "Open sign-in link"),
                None => rune_mac::notify::Notification::new(id.clone(), sender).body(banner_body(&a.subject, &a.preview)),
            };
            n = n
                .info(mac_notify::INFO_ACCOUNT, key.account.clone())
                .info(mac_notify::INFO_THREAD, key.id.clone());
            if rights.archive {
                n = n.action(mac_notify::ACTION_ARCHIVE, crate::words::title(crate::words::ARCHIVE, false));
            }
            if signin.is_none() && rights.read || (signin.is_some() && !rights.archive && rights.read) {
                n = n.action(mac_notify::ACTION_MARK_READ, "Mark as Read");
            }
            n
        };

        posts.push((key, a.message, a.arrived_ms, id, n, a.date_ms));
    }
    // Newest first; past a few, one summary says how many more.
    posts.sort_by_key(|(_, _, at, ..)| std::cmp::Reverse(*at));
    let more = posts.len().saturating_sub(AT_ONCE);
    posts.truncate(AT_ONCE);
    let mut out: Vec<(Option<(Key, String, i64)>, String, Notice)> = posts.into_iter().map(|(k, msg, _, id, n, date)| (Some((k, msg, date)), id, n)).collect();
    if more > 0 {
        let words = if more == 1 { "1 more new conversation".to_owned() } else { format!("{more} more new conversations") };
        out.push((None, SUMMARY.to_owned(), summary_notice(SUMMARY, "Aplos Mail", words)));
    }
    for (target, id, n) in out {
        let posted = post_notice(&n);
        if metrics {
            // Ids only: never a sender or subject in a log.
            eprintln!("inbox: notification {id} {}", if posted { "posted" } else { "not posted (no notifications here)" });
        }
        // The summary stays until the person dismisses it; a conversation's goes once it's read.
        if posted && let Some((key, msg, date)) = target {
            w.posted.insert(key.clone(), id);
            w.shows.insert(key.clone(), date);
            if !msg.is_empty() {
                if w.notified_messages.len() >= NOTIFIED_CAP {
                    w.notified_messages.clear();
                }
                w.notified_messages.insert(key, msg);
            }
        }
    }
    if page_ok {
        w.seen = page;
    }
}

/// A banner's two lines: the subject, then the message's first words (cut at a word near 140
/// characters; the system cuts what doesn't fit).
pub(super) fn banner_body(subject: &str, preview: &str) -> String {
    let subject = crate::words::subject(subject);
    let preview = preview.split_whitespace().collect::<Vec<_>>().join(" ");
    if preview.is_empty() {
        return subject;
    }
    let cut = if preview.chars().count() > 140 {
        let head: String = preview.chars().take(140).collect();
        let at = head.rfind(' ').filter(|i| *i > 80).unwrap_or(head.len());
        format!("{}…", head[..at].trim_end_matches([',', '.', ';', ':', ' ']))
    } else {
        preview
    };
    format!("{subject}\n{cut}")
}

fn apply_click_outcome(s: &mut App, outcome: ClickOutcome, bring_to_front: fn(), tx: &mut Tx) {
    if let ClickOutcome::Archive(key) | ClickOutcome::MarkRead(key) | ClickOutcome::CopyCode { key, .. } = &outcome {
        s.mail.saw_notification(s.native.watch.shows.get(key).map(|date| (key.clone(), *date)));
    }
    do_click(s, outcome, bring_to_front, tx);
    s.mail.saw_notification(None);
}

fn do_click(s: &mut App, outcome: ClickOutcome, bring_to_front: fn(), tx: &mut Tx) {
    match outcome {
        ClickOutcome::OpenInboxes => {
            s.native.show();
            bring_to_front();
            s.send(Event::SetScope(MailScope::Inboxes), tx);
        }
        ClickOutcome::Archive(key) => {
            s.native.watch.posted.remove(&key);
            s.send(Event::ArchiveItem(Item::Thread(key)), tx);
        }
        ClickOutcome::MarkRead(key) => {
            s.native.watch.posted.remove(&key);
            // Only while it's still unread: the toggle would otherwise mark it unread again.
            if s.native.watch.seen.get(&key).is_none_or(|row| row.unread) {
                s.send(Event::ToggleReadOf(key), tx);
            }
        }
        ClickOutcome::CopyCode { key, code } => {
            s.native.watch.posted.remove(&key);
            s.send(Event::Glance(crate::mail::smart::Act::CopyCode(key, code)), tx);
        }
        ClickOutcome::OpenSignInLink { key, url } => {
            // Nobody has read the mail: the app comes forward with it, and asks there, as it does
            // wherever else such a link is pressed.
            s.native.watch.posted.remove(&key);
            s.native.show();
            bring_to_front();
            s.send(Event::ActivateNewest(key.clone()), tx);
            s.send(Event::Glance(crate::mail::smart::Act::SignIn(key, Some(url))), tx);
        }
        ClickOutcome::OpenThread(key) => {
            s.native.watch.posted.remove(&key);
            s.native.show();
            bring_to_front();
            s.send(Event::ActivateNewest(key), tx);
        }
        ClickOutcome::Ignore => {}
    }
}

/// A click on one of the app's macOS notifications: runs background dropdown actions (`Copy code`,
/// `Open sign-in link`, `Mark Done`, `Mark as Read`) without yanking focus, or opens the thread on
/// a default tap.
#[cfg(target_os = "macos")]
pub(super) fn clicked_mac(s: &mut App, click: mac_notify::Click, tx: &mut Tx) {
    let outcome = resolve_click_action(
        &click.id,
        click.action(),
        click.get(mac_notify::INFO_ACCOUNT),
        click.get(mac_notify::INFO_THREAD),
        click.get(mac_notify::INFO_SIGNIN_CODE),
        click.get(mac_notify::INFO_SIGNIN_LINK),
    );
    apply_click_outcome(s, outcome, mac_notify::bring_to_front, tx);
}

/// A click on one of the app's notifications (Windows): the conversation opens, or its button acts.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn clicked(s: &mut App, click: rune_mac::notify::Click, tx: &mut Tx) {
    let outcome = resolve_click_action(
        &click.id,
        click.action(),
        click.get(mac_notify::INFO_ACCOUNT),
        click.get(mac_notify::INFO_THREAD),
        click.get(mac_notify::INFO_SIGNIN_CODE),
        click.get(mac_notify::INFO_SIGNIN_LINK),
    );
    apply_click_outcome(s, outcome, rune_mac::notify::bring_to_front, tx);
}

/// A click on one of the app's notifications on Linux: the same as `clicked`, over D-Bus.
#[cfg(target_os = "linux")]
pub(super) fn clicked_linux(s: &mut App, click: inbox_platform::NotifyClick, tx: &mut Tx) {
    let info = |name: &str| click.info.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
    let outcome = resolve_click_action(
        &click.id,
        click.action.as_deref(),
        info(mac_notify::INFO_ACCOUNT),
        info(mac_notify::INFO_THREAD),
        info(mac_notify::INFO_SIGNIN_CODE),
        info(mac_notify::INFO_SIGNIN_LINK),
    );
    apply_click_outcome(s, outcome, || {}, tx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_core::HeldArrival;

    fn sample_arrival(subject: &str, preview: &str, address: Option<&str>, date_ms: i64) -> Arrival {
        Arrival {
            // As the engine reads it, once all of the message is here.
            code_to_copy: crate::mail::glance::code(subject, preview),
            seq: 1,
            key: Key::new("acc".to_owned(), "t1".to_owned()),
            message: "m1".to_owned(),
            from: "Harbor".to_owned(),
            address: address.map(str::to_owned),
            subject: subject.to_owned(),
            preview: preview.to_owned(),
            arrived_ms: date_ms,
            date_ms,
            watched: false,
        }
    }

    fn sample_row(category: &str, date_ms: i64, impostor: bool, signin: Option<SignInFacts>) -> PageRow {
        PageRow {
            category: category.to_owned(),
            unread: true,
            impostor,
            signin,
            subject: String::new(),
            preview: String::new(),
            date_ms,
        }
    }

    #[test]
    fn an_engine_that_turns_a_look_away_is_left_alone_for_a_while() {
        let mut w = Watch::default();
        assert_eq!(w.rest(), None);
        w.unanswered = Some(Instant::now());
        assert!(w.rest().is_some_and(|left| left > QUIET_AGAIN / 2 && left <= QUIET_AGAIN));
        w.unanswered = Instant::now().checked_sub(QUIET_AGAIN);
        assert_eq!(w.rest(), None);
    }

    #[test]
    fn watched_conversations_notify_whatever_they_are_unless_its_off() {
        for mode in Notify::ALL {
            for cat in ["People", "Promotions", "Newsletters", "Notifications", "Social", ""] {
                assert_eq!(should_notify(mode, cat, true), mode != Notify::Off, "mode={mode:?}, cat={cat:?}");
            }
        }
        // Unwatched threads follow the selected mode strictly
        assert!(!should_notify(Notify::Watched, "People", false));
        assert!(!should_notify(Notify::Watched, "Newsletters", false));
        assert!(!should_notify(Notify::Off, "People", false));
        assert!(should_notify(Notify::People, "People", false));
        assert!(!should_notify(Notify::People, "Promotions", false));
        assert!(should_notify(Notify::All, "Receipts", false));
        assert!(!should_notify(Notify::All, "Promotions", false));
    }

    #[test]
    fn fresh_signin_notifies_under_people_and_all_even_when_in_updates_or_notifications() {
        for cat in ["Updates", "Notifications", "People", ""] {
            assert!(should_notify_arrival(Notify::People, cat, false, true));
            assert!(should_notify_arrival(Notify::All, cat, false, true));
            assert!(!should_notify_arrival(Notify::Off, cat, false, true));
            assert!(!should_notify_arrival(Notify::Watched, cat, false, true));
            assert!(should_notify_arrival(Notify::Watched, cat, true, true));
            assert!(!should_notify_arrival(Notify::Off, cat, true, true));
        }
    }

    #[test]
    fn extracts_fresh_signin_code_and_builds_signin_code_category() {
        let now = 1_700_000_000_000_i64;
        let a = sample_arrival(
            "Your Harbor verification code",
            "Your Harbor verification code is 482910. It expires in 10 minutes.",
            Some("noreply@harbor.example"),
            now - 30_000,
        );
        let row = sample_row("Updates", now - 30_000, false, None);
        let found = extract_signin_notice(&a, Some(&row), now);
        assert_eq!(
            found,
            Some(SignInNotice::Code {
                code: "482910".to_owned(),
                shown: "482 910".to_owned(),
            })
        );

        let n = build_mac_notification(
            "inbox:acc:t1".to_owned(),
            &a.key,
            "Harbor".to_owned(),
            &a.subject,
            &a.preview,
            found.as_ref(),
            true,
            true,
        );
        assert_eq!(n.category.as_deref(), Some(mac_notify::CATEGORY_SIGNIN_CODE));
        assert_eq!(n.subtitle.as_deref(), Some("Sign-in code: 482 910"));
        assert!(n.info.iter().any(|(k, v)| k == mac_notify::INFO_SIGNIN_CODE && v == "482910"));
    }

    /// The preview can end inside the number, and the list can still have the conversation's last code.
    #[test]
    fn a_notification_has_its_own_mails_whole_code_or_none() {
        let now = 1_700_000_000_000_i64;
        let mut a = sample_arrival("Your Harbor verification code", "Your Harbor verification code is 4829", Some("noreply@harbor.example"), now - 1_000);
        let row = sample_row("Updates", now - 60_000, false, Some(SignInFacts { code_to_copy: Some("111111".into()), ..SignInFacts::default() }));
        a.code_to_copy = None;
        assert_eq!(extract_signin_notice(&a, Some(&row), now), None, "neither half of it nor the last one");
        // It's told all the same, though "Updates" aren't: somebody waits for it.
        assert!(is_signin(&a, Some(&row), now));
        assert!(!is_signin(&a, Some(&sample_row("Updates", now - 1_000, true, None)), now), "not under a warning");
        a.code_to_copy = Some("482913".into());
        assert!(matches!(extract_signin_notice(&a, Some(&row), now), Some(SignInNotice::Code { code, .. }) if code == "482913"));
    }

    /// Who notifies is told by the subject and the preview, as before the code was read from all of a mail;
    /// what is offered isn't.
    #[test]
    fn who_notifies_and_what_is_offered_are_two_things() {
        let now = 1_700_000_000_000_i64;
        for (subject, preview, notifies) in [
            // All of it read, and it has two numbers: none is offered, and somebody waits for it.
            ("Your Harbor login code", "Your login code is 482913. It expires in 10 minutes.", true),
            // Too long, encrypted or of pictures alone: never read whole.
            ("Weekend picks from Harbor", "Log in and use code SPRING20 at checkout", false),
            ("Sign in to Harbor", "Use promo code SAVE20", false),
            ("Sign in to Harbor", "Use promo code SAVE20 when you sign in.", false),
            ("[harbor/app] Login page: split the code", "Nadia asked for your review on a change to the login page.", false),
            ("Your recovery codes for signing in", "Keep these codes in a safe place.", false),
            ("Sign in to see your device code", "Your device code is on the way.", false),
            ("Sign in to Harbor", "Your barcode and postcode are below.", false),
        ] {
            let mut a = sample_arrival(subject, preview, Some("hello@harbor.example"), now - 1_000);
            a.code_to_copy = None;
            assert_eq!(is_signin(&a, None, now), notifies, "{subject} / {preview}");
            assert_eq!(extract_signin_notice(&a, None, now), None, "{subject} / {preview}");
        }
    }

    /// Whoever types a device code signs somebody else's device in.
    #[test]
    fn a_device_code_comes_as_any_mail_does() {
        let now = 1_700_000_000_000_i64;
        let link = SignInFacts { link: Some("https://harbor.example/device".to_owned()), expires: None, ..SignInFacts::default() };
        let notice = |subject: &str, preview: &str| {
            let a = sample_arrival(subject, preview, Some("auth@harbor.example"), now - 10_000);
            extract_signin_notice(&a, Some(&sample_row("Updates", now - 10_000, false, Some(link.clone()))), now)
        };
        for (subject, preview) in crate::parts::signin::tests::DEVICE_MAIL {
            assert_eq!(notice(subject, preview), None, "{subject} / {preview}");
        }
        // Said only past the preview.
        let row = sample_row("Updates", now - 10_000, false, Some(SignInFacts { device_code: true, ..SignInFacts::default() }));
        let mut a = sample_arrival("Your Harbor verification code", "Your verification code is 482913.", Some("auth@harbor.example"), now - 10_000);
        assert_eq!(extract_signin_notice(&a, Some(&row), now), None);
        a.code_to_copy = None;
        assert_eq!(extract_signin_notice(&a, None, now), None, "nor before the row knows it");
        for (subject, preview, code) in crate::parts::signin::tests::CODE_MAIL {
            assert!(matches!(notice(subject, preview), Some(SignInNotice::Code { code: c, .. }) if c == *code), "{subject} / {preview}");
        }
    }

    #[test]
    fn extracts_verified_https_signin_link_and_rejects_security_alerts_impostors_and_unsafe_urls() {
        let now = 1_700_000_000_000_i64;
        let a = sample_arrival(
            "Sign in to Harbor",
            "Use the link below to sign in to Harbor. Expires in 15 minutes.",
            Some("auth@harbor.example"),
            now - 20_000,
        );
        let good_row = sample_row(
            "Updates",
            now - 20_000,
            false,
            Some(SignInFacts {
                link: Some("https://harbor.example/auth?token=tok123".to_owned()),
                expires: Some(now + 14 * 60_000),
                ..SignInFacts::default()
            }),
        );
        let found = extract_signin_notice(&a, Some(&good_row), now);
        assert_eq!(
            found,
            Some(SignInNotice::Link {
                url: "https://harbor.example/auth?token=tok123".to_owned(),
            })
        );
        let n = build_mac_notification(
            "inbox:acc:t1".to_owned(),
            &a.key,
            "Harbor".to_owned(),
            &a.subject,
            &a.preview,
            found.as_ref(),
            true,
            true,
        );
        assert_eq!(n.category.as_deref(), Some(mac_notify::CATEGORY_SIGNIN_LINK));
        assert_eq!(n.subtitle.as_deref(), Some("Sign-in link"));
        assert!(n.info.iter().any(|(k, v)| k == mac_notify::INFO_SIGNIN_LINK && v == "https://harbor.example/auth?token=tok123"));

        // Impostor-flagged row is rejected
        let impostor_row = sample_row("Updates", now - 20_000, true, good_row.signin.clone());
        assert_eq!(extract_signin_notice(&a, Some(&impostor_row), now), None);

        // Security alert is rejected even if a link is present
        let alert = sample_arrival(
            "Security alert: New sign-in on Mac",
            "We noticed a new sign-in from Chrome. Review activity.",
            Some("security@harbor.example"),
            now - 20_000,
        );
        assert_eq!(extract_signin_notice(&alert, Some(&good_row), now), None);

        // Non-https, credential-bearing, or IP links are rejected
        for unsafe_url in [
            "http://harbor.example/auth?token=1",
            "https://harbor.example@evil.com/auth",
            "https://192.168.1.5/auth",
            "javascript:alert(1)",
        ] {
            let bad_row = sample_row(
                "Updates",
                now - 20_000,
                false,
                Some(SignInFacts { link: Some(unsafe_url.to_owned()), expires: None, ..SignInFacts::default() }),
            );
            assert_eq!(
                extract_signin_notice(&a, Some(&bad_row), now),
                None,
                "unsafe link {unsafe_url} must be rejected"
            );
        }

        // Expired sign-in is rejected
        let expired_row = sample_row("Updates", now - 2 * 60 * 60_000, false, good_row.signin.clone());
        assert_eq!(extract_signin_notice(&a, Some(&expired_row), now), None);
    }

    #[test]
    fn resolves_copy_code_and_open_signin_link_callbacks_safely() {
        let key = Key::new("acc".to_owned(), "t1".to_owned());

        // Copy code action
        assert_eq!(
            resolve_click_action(
                "inbox:acc:t1",
                Some(mac_notify::ACTION_COPY_CODE),
                Some("acc"),
                Some("t1"),
                Some("482910"),
                None,
            ),
            ClickOutcome::CopyCode { key: key.clone(), code: "482910".to_owned() }
        );

        // Open sign-in link
        assert_eq!(
            resolve_click_action(
                "inbox:acc:t1",
                Some(mac_notify::ACTION_OPEN_SIGNIN_LINK),
                Some("acc"),
                Some("t1"),
                None,
                Some("https://harbor.example/auth?t=1"),
            ),
            ClickOutcome::OpenSignInLink { key: key.clone(), url: "https://harbor.example/auth?t=1".to_owned() }
        );

        // Unsafe URL in Open sign-in link falls back safely to opening the thread
        assert_eq!(
            resolve_click_action(
                "inbox:acc:t1",
                Some(mac_notify::ACTION_OPEN_SIGNIN_LINK),
                Some("acc"),
                Some("t1"),
                None,
                Some("http://harbor.example/auth?t=1"),
            ),
            ClickOutcome::OpenThread(key.clone())
        );

        // Archive / Mark Read / Default tap / Summary
        assert_eq!(
            resolve_click_action("inbox:acc:t1", Some(mac_notify::ACTION_ARCHIVE), Some("acc"), Some("t1"), None, None),
            ClickOutcome::Archive(key.clone())
        );
        assert_eq!(
            resolve_click_action("inbox:acc:t1", Some(mac_notify::ACTION_MARK_READ), Some("acc"), Some("t1"), None, None),
            ClickOutcome::MarkRead(key.clone())
        );
        assert_eq!(
            resolve_click_action("inbox:acc:t1", None, Some("acc"), Some("t1"), None, None),
            ClickOutcome::OpenThread(key)
        );
        assert_eq!(
            resolve_click_action(SUMMARY, None, None, None, None, None),
            ClickOutcome::OpenInboxes
        );
        assert_eq!(
            resolve_click_action(QUIET_SUMMARY, None, None, None, None, None),
            ClickOutcome::OpenInboxes
        );
    }

    #[test]
    #[allow(clippy::expect_used, clippy::unwrap_used)]
    fn evaluate_quiet_hours_suppresses_flushes_unread_only_and_survives_errors_and_restarts() {
        let utc = jiff::tz::TimeZone::UTC;
        let ms = |s: &str| s.parse::<jiff::Timestamp>().expect("ts").as_millisecond();
        let off = QuietHours::default();
        let on = QuietHours::new(true, 22 * 60, 7 * 60, inbox_core::QuietDays::EveryDay);
        let mut hold = QuietHold::default();
        let mut page = HashMap::new();

        // Off by default -> Normal, nothing suppressed.
        assert_eq!(
            evaluate_quiet_hours(&off, &mut hold, ms("2026-06-15T23:00:00Z"), &utc, true, &page),
            (QuietDecision::Normal, false)
        );

        // Inside quiet window -> Suppress with exact window end.
        let end = ms("2026-06-16T07:00:00Z");
        assert_eq!(
            evaluate_quiet_hours(&on, &mut hold, ms("2026-06-15T23:00:00Z"), &utc, true, &page),
            (QuietDecision::Suppress { until_ms: end }, false)
        );

        // Hold two arrivals: t1 (unread in inbox), t2 (read before morning), t3 (archived/gone).
        hold.record(
            HeldArrival { account: "acc".into(), thread: "t1".into(), sender: "Ana".into(), arrived_ms: ms("2026-06-15T23:05:00Z") },
            end,
        );
        hold.record(
            HeldArrival { account: "acc".into(), thread: "t2".into(), sender: "Sam".into(), arrived_ms: ms("2026-06-16T01:00:00Z") },
            end,
        );
        hold.record(
            HeldArrival { account: "acc".into(), thread: "t3".into(), sender: "Priya".into(), arrived_ms: ms("2026-06-16T02:00:00Z") },
            end,
        );

        // Restart during quiet hours (03:00): what's held round-trips and stays suppressed.
        let mut restored: QuietHold = serde_json::from_str(&serde_json::to_string(&hold).expect("ser")).expect("de");
        assert_eq!(
            evaluate_quiet_hours(&on, &mut restored, ms("2026-06-16T03:00:00Z"), &utc, true, &page),
            (QuietDecision::Suppress { until_ms: end }, false)
        );
        assert_eq!(restored.len(), 3);

        // Failed page read right after quiet ends does NOT discard held items.
        assert_eq!(
            evaluate_quiet_hours(&on, &mut restored, ms("2026-06-16T08:00:00Z"), &utc, false, &page),
            (QuietDecision::Normal, false)
        );
        assert_eq!(restored.len(), 3);

        // Successful page read after sleeping through end time (08:00): only t1 is still unread in inbox.
        page.insert(Key::new("acc", "t1"), sample_row("People", ms("2026-06-15T23:05:00Z"), false, None));
        let mut read_row = sample_row("People", ms("2026-06-16T01:00:00Z"), false, None);
        read_row.unread = false;
        page.insert(Key::new("acc", "t2"), read_row);
        // t3 is absent from `page` (archived/moved out of inbox).

        let (decision, changed) =
            evaluate_quiet_hours(&on, &mut restored, ms("2026-06-16T08:00:00Z"), &utc, true, &page);
        assert!(changed);
        assert!(restored.is_empty());
        match decision {
            QuietDecision::FlushSummary(Some(s)) => {
                assert_eq!(s.count, 1);
                assert_eq!(s.senders, vec!["Ana"]);
                assert_eq!(s.title, "Quiet hours ended");
                assert_eq!(s.body, "1 new conversation from Ana");
            }
            other => panic!("expected FlushSummary(Some), got {other:?}"),
        }

        // Said once: every look after it, that morning and the next evening, has nothing to say.
        for later in ["2026-06-16T08:00:01Z", "2026-06-16T12:00:00Z", "2026-06-17T08:00:00Z"] {
            assert_eq!(evaluate_quiet_hours(&on, &mut restored, ms(later), &utc, true, &page), (QuietDecision::Normal, false), "{later}");
        }
        assert_eq!(evaluate_quiet_hours(&on, &mut QuietHold::default(), ms("2026-06-16T07:00:00Z"), &utc, true, &page), (QuietDecision::Normal, false), "no mail came: nothing at the end");

        // If nothing remains unread in inbox when quiet ends -> FlushSummary(None), no notification.
        let mut hold_all_read = QuietHold::default();
        hold_all_read.record(
            HeldArrival { account: "acc".into(), thread: "t2".into(), sender: "Sam".into(), arrived_ms: ms("2026-06-16T01:00:00Z") },
            end,
        );
        let (decision, changed) =
            evaluate_quiet_hours(&on, &mut hold_all_read, ms("2026-06-16T07:05:00Z"), &utc, true, &page);
        assert!(changed);
        assert_eq!(decision, QuietDecision::FlushSummary(None));
    }
}
