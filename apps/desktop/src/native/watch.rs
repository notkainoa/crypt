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

use inbox_api::{Answer, Arrival, Command, Fault, Key, Row, SignInFacts, Summary, ViewQuery};
use inbox_core::{MailScope, PresetId, Route};
use inbox_mac::notify as mac_notify;
use rune::Tx;

use super::prefs::Notify;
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
/// Cap on remembered notified message IDs per thread to prevent unbounded growth.
const NOTIFIED_CAP: usize = 512;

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
    /// A fresh verified verification / login / device code.
    Code {
        /// Exact raw code copied to the clipboard (e.g. `"482910"` or `"W3K9-QT2F"`).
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
    MarkSignInUsed(Key),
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
    /// What came back of each, until both have.
    page: Option<(HashMap<Key, PageRow>, i64)>,
    feed: Option<(Vec<Arrival>, i64)>,
    /// The feed's newest seq, once learnt (the first look only learns it).
    last: Option<i64>,
    /// Each conversation on the page last time: its bundle, unread state, and sign-in facts.
    seen: HashMap<Key, PageRow>,
    /// Notifications posted and still shown, by conversation.
    posted: HashMap<Key, String>,
    /// Newest message ID already notified per conversation (prevents double notifications).
    notified_messages: HashMap<Key, String>,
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
/// Watched threads ALWAYS notify — even when general notifications are muted (Off / Watched only)
/// or when the thread lives in Other / Feed / Promotions / Newsletters.
pub(crate) fn should_notify(notify: Notify, category: &str, watched: bool) -> bool {
    if watched {
        return true;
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
/// - Returns `None` if the message lacks sign-in intent or is expired / not fresh at `now_ms`.
/// - Only emits `SignInNotice::Link` when a verified `https://` URL on the sender's own
///   registrable domain passes [`mac_notify::is_safe_signin_url`].
pub(crate) fn extract_signin_notice(arrival: &Arrival, row: Option<&PageRow>, now_ms: i64) -> Option<SignInNotice> {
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
    if !inbox_core::signin::intent(subject, preview) {
        return None;
    }
    let date_ms = row.map_or(arrival.date_ms, |r| r.date_ms);
    let facts = row.and_then(|r| r.signin.as_ref());
    let expires = facts.and_then(|f| f.expires).or_else(|| inbox_core::signin::lasts(preview).map(|ms| date_ms + ms));
    if !inbox_core::signin::fresh(date_ms, expires, now_ms) {
        return None;
    }
    if let Some(code) = inbox_core::signin::device_code(subject, preview).or_else(|| crate::mail::glance::code(subject, preview)) {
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

/// Resolves a notification click or dropdown action into a pure app action, validating any
/// sign-in URL against [`mac_notify::is_safe_signin_url`] before ever opening it.
pub(crate) fn resolve_click_action(
    id: &str,
    action: Option<&str>,
    account: Option<&str>,
    thread: Option<&str>,
    signin_code: Option<&str>,
    signin_link: Option<&str>,
    opened_in_delegate: bool,
) -> ClickOutcome {
    if id == SUMMARY {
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
            Some(_) if opened_in_delegate => ClickOutcome::MarkSignInUsed(key),
            Some(url) => ClickOutcome::OpenSignInLink { key, url: url.to_owned() },
            None => ClickOutcome::OpenThread(key),
        },
        Some(mac_notify::ACTION_ARCHIVE) => ClickOutcome::Archive(key),
        Some(mac_notify::ACTION_MARK_READ) => ClickOutcome::MarkRead(key),
        _ => ClickOutcome::OpenThread(key),
    }
}

/// After any change: the badge, the first ask for notifications, and a look at what arrived
/// when the directory moved on.
pub(super) fn tend(s: &mut App) {
    if s.native.headless {
        return;
    }
    // By default one number everywhere: Important's unread (its tab, the menu bar's item), the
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
            let desc = if n == 1 { "1 unread".to_owned() } else { format!("{n} unread") };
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
    // New mail could notify from here on (the frame's signal): ask then, and start watching.
    // Even when general notifications are Off, watched threads still monitor arrivals.
    if (s.native.prefs.notify == Notify::Off && !s.mail.has_watched_threads()) || !s.mail.ready_to_notify() {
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
    // A new directory, or the unread count moving (mail read here or elsewhere).
    let revision = (s.mail.directory().revision, s.mail.directory().inbox.unread);
    let w = &s.native.watch;
    if w.page_request.is_some() || w.feed_request.is_some() || w.asked_at == Some(revision) {
        return;
    }
    let query = ViewQuery { route: Route { scope: MailScope::Inboxes, all: true, ..Route::default() }, limit: PAGE, passive: true, ..ViewQuery::new(PresetId::Column) };
    // Before the feed is known, one item is enough to learn its `last`.
    let feed = match s.native.watch.last {
        Some(after) => Command::NewMail { after, limit: FEED, for_notification: true },
        None => Command::NewMail { after: 0, limit: 1, for_notification: false },
    };
    let page = s.submit_native(Command::View(query));
    let arrivals = page.and_then(|_| s.submit_native(feed));
    let w = &mut s.native.watch;
    w.page_request = page;
    w.feed_request = arrivals;
    if page.is_some() && arrivals.is_some() {
        w.asked_at = Some(revision);
    }
}

/// The page or the feed came back; once both have, post for what's new and take back what's been
/// read.
pub(super) fn answer(s: &mut App, id: u64, result: Result<Answer, Fault>) {
    let w = &mut s.native.watch;
    if w.page_request == Some(id) {
        w.page_request = None;
        let mut page = HashMap::new();
        let mut now_ms = wall_now_ms();
        if let Ok(Answer::View(v)) = result {
            if v.clock.now_ms > 0 {
                now_ms = v.clock.now_ms;
            }
            for row in &v.rows {
                if let Row::Thread(t) | Row::Member { row: t, .. } = row {
                    page.insert(t.key.clone(), PageRow::from_summary(t));
                }
            }
        }
        w.page = Some((page, now_ms));
    } else if w.feed_request == Some(id) {
        w.feed_request = None;
        // An engine without the feed (or a failed read) learns nothing: the next look asks again.
        w.feed = match result {
            Ok(Answer::Arrivals(a)) => Some((a.items, a.last)),
            _ => None,
        };
        if w.feed.is_none() {
            w.asked_at = None;
        }
    } else {
        return;
    }
    if w.page_request.is_some() || w.feed_request.is_some() {
        return;
    }
    let (Some((page, now_ms)), feed) = (w.page.take(), w.feed.take()) else { return };
    look(s, page, now_ms, feed);
}

/// A notification, in the shape the platform's poster takes it.
#[cfg(target_os = "macos")]
type Notice = mac_notify::Notification;
#[cfg(target_os = "linux")]
type Notice = inbox_platform::NotifyMessage;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
type Notice = rune_mac::notify::Notification;

fn look(s: &mut App, page: HashMap<Key, PageRow>, now_ms: i64, feed: Option<(Vec<Arrival>, i64)>) {
    let dir = s.mail.directory();
    let notify = s.native.prefs.notify;
    #[cfg(target_os = "macos")]
    let allowed = inbox_mac::permission() != inbox_mac::Permission::Refused;
    #[cfg(target_os = "windows")]
    let allowed = rune_mac::notify::available();
    #[cfg(target_os = "linux")]
    let allowed = inbox_platform::linux_notify_permission() != inbox_platform::NotifyPermission::Refused;
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let allowed = false;

    #[cfg(target_os = "macos")]
    let in_front = mac_notify::app_focused();
    #[cfg(target_os = "linux")]
    let in_front = s.native.foreground == Some(true);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let in_front = rune_mac::notify::app_focused();

    let metrics = std::env::var_os("INBOX_METRICS").is_some();
    let w = &mut s.native.watch;
    // Read, archived or moved on: its notification goes.
    let gone: Vec<Key> = w.posted.keys().filter(|k| !page.get(*k).is_some_and(|row| row.unread)).cloned().collect();
    let ids: Vec<String> = gone.iter().filter_map(|k| w.posted.remove(k)).collect();
    #[cfg(target_os = "macos")]
    mac_notify::remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
    #[cfg(target_os = "linux")]
    inbox_platform::linux_notify_remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    rune_mac::notify::remove(&ids.iter().map(String::as_str).collect::<Vec<_>>());
    if metrics && !ids.is_empty() {
        eprintln!("inbox: notifications taken back: {}", ids.join(", "));
    }
    let Some((arrivals, last)) = feed else {
        w.seen = page;
        return;
    };
    let primed = w.last.is_some();
    w.last = Some(last);
    if !primed {
        if metrics {
            eprintln!("inbox: watching new mail from arrival {last} (permission {:?})", inbox_mac::permission());
        }
        w.seen = page;
        return;
    }
    // One per conversation, its newest arrival; the page's bundle where it has the conversation
    // (the seen page for one that dropped off since).
    let mut newest: HashMap<Key, Arrival> = HashMap::new();
    for a in arrivals {
        if newest.get(&a.key).is_none_or(|b| a.arrived_ms >= b.arrived_ms) {
            newest.insert(a.key.clone(), a);
        }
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
        let wanted = should_notify_arrival(notify, category, watched, signin.is_some());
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

        posts.push((key, a.message, a.arrived_ms, id, n));
    }
    // Newest first; past a few, one summary says how many more.
    posts.sort_by_key(|(_, _, at, _, _)| std::cmp::Reverse(*at));
    let more = posts.len().saturating_sub(AT_ONCE);
    posts.truncate(AT_ONCE);
    let mut out: Vec<(Option<(Key, String)>, String, Notice)> = posts.into_iter().map(|(k, msg, _, id, n)| (Some((k, msg)), id, n)).collect();
    if more > 0 {
        let words = if more == 1 { "1 more new conversation".to_owned() } else { format!("{more} more new conversations") };
        #[cfg(target_os = "macos")]
        out.push((None, SUMMARY.to_owned(), mac_notify::Notification::new(SUMMARY, "Aplos Mail").body(words)));
        #[cfg(target_os = "linux")]
        out.push((None, SUMMARY.to_owned(), inbox_platform::NotifyMessage { id: SUMMARY.to_owned(), title: "Aplos Mail".to_owned(), body: words, ..Default::default() }));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        out.push((None, SUMMARY.to_owned(), rune_mac::notify::Notification::new(SUMMARY, "Aplos Mail").body(words)));
    }
    for (target, id, n) in out {
        #[cfg(target_os = "macos")]
        let posted = mac_notify::post(&n);
        #[cfg(target_os = "linux")]
        let posted = inbox_platform::linux_notify_post(&n);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let posted = rune_mac::notify::post(&n);
        if metrics {
            // Ids only: never a sender or subject in a log.
            eprintln!("inbox: notification {id} {}", if posted { "posted" } else { "not posted (no notifications here)" });
        }
        // The summary stays until the person dismisses it; a conversation's goes once it's read.
        if posted && let Some((key, msg)) = target {
            w.posted.insert(key.clone(), id);
            if !msg.is_empty() {
                if w.notified_messages.len() >= NOTIFIED_CAP {
                    w.notified_messages.clear();
                }
                w.notified_messages.insert(key, msg);
            }
        }
    }
    w.seen = page;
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
            s.native.watch.posted.remove(&key);
            s.send(Event::Glance(crate::mail::smart::Act::SignIn(key, Some(url))), tx);
        }
        ClickOutcome::MarkSignInUsed(key) => {
            s.native.watch.posted.remove(&key);
            s.send(Event::Glance(crate::mail::smart::Act::PutAway(vec![key])), tx);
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
        click.opened_in_delegate,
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
        false,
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
        false,
    );
    apply_click_outcome(s, outcome, || {}, tx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_arrival(subject: &str, preview: &str, address: Option<&str>, date_ms: i64) -> Arrival {
        Arrival {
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
    fn watched_threads_always_notify_even_when_muted_or_in_other() {
        // Watched threads ALWAYS fire across every notification mode and category (including Other/Promotions/Newsletters)
        for mode in Notify::ALL {
            for cat in ["People", "Promotions", "Newsletters", "Notifications", "Social", ""] {
                assert!(
                    should_notify(mode, cat, true),
                    "watched thread must notify under mode={mode:?}, cat={cat:?}"
                );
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
            assert!(should_notify_arrival(Notify::Off, cat, true, true));
        }
    }

    #[test]
    fn extracts_fresh_signin_code_and_device_code_and_builds_signin_code_category() {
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

        // Device code also produces signin_code with raw hyphenated code
        let dev = sample_arrival(
            "Verify your device",
            "Enter device code W3K9-QT2F to sign in.",
            Some("auth@harbor.example"),
            now - 10_000,
        );
        assert_eq!(
            extract_signin_notice(&dev, Some(&row), now),
            Some(SignInNotice::Code {
                code: "W3K9-QT2F".to_owned(),
                shown: "W3K9-QT2F".to_owned(),
            })
        );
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
                Some(SignInFacts { link: Some(unsafe_url.to_owned()), expires: None }),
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
                true,
            ),
            ClickOutcome::CopyCode { key: key.clone(), code: "482910".to_owned() }
        );

        // Open sign-in link when delegate did NOT open yet (e.g. non-macOS / fallback)
        assert_eq!(
            resolve_click_action(
                "inbox:acc:t1",
                Some(mac_notify::ACTION_OPEN_SIGNIN_LINK),
                Some("acc"),
                Some("t1"),
                None,
                Some("https://harbor.example/auth?t=1"),
                false,
            ),
            ClickOutcome::OpenSignInLink { key: key.clone(), url: "https://harbor.example/auth?t=1".to_owned() }
        );

        // Open sign-in link when macOS delegate ALREADY opened it — avoids opening twice!
        assert_eq!(
            resolve_click_action(
                "inbox:acc:t1",
                Some(mac_notify::ACTION_OPEN_SIGNIN_LINK),
                Some("acc"),
                Some("t1"),
                None,
                Some("https://harbor.example/auth?t=1"),
                true,
            ),
            ClickOutcome::MarkSignInUsed(key.clone())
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
                false,
            ),
            ClickOutcome::OpenThread(key.clone())
        );

        // Archive / Mark Read / Default tap / Summary
        assert_eq!(
            resolve_click_action("inbox:acc:t1", Some(mac_notify::ACTION_ARCHIVE), Some("acc"), Some("t1"), None, None, false),
            ClickOutcome::Archive(key.clone())
        );
        assert_eq!(
            resolve_click_action("inbox:acc:t1", Some(mac_notify::ACTION_MARK_READ), Some("acc"), Some("t1"), None, None, false),
            ClickOutcome::MarkRead(key.clone())
        );
        assert_eq!(
            resolve_click_action("inbox:acc:t1", None, Some("acc"), Some("t1"), None, None, false),
            ClickOutcome::OpenThread(key)
        );
        assert_eq!(
            resolve_click_action(SUMMARY, None, None, None, None, None, false),
            ClickOutcome::OpenInboxes
        );
    }
}
