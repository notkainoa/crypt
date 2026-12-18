//! Sign-in mail surfaced cleanly where the person is working (`mail/signin.rs` finds it):
//! - Ephemeral `Sign-ins` Home tab holds all active fresh codes and magic login links with pinned
//!   per-row `Copy 705218` / `Sign in` actions.
//! - Compact bottom floating sign-in toast pill (`toast`) floats calmly at the pane's foot across
//!   all other views (stacking cleanly above any Undo notice and hiding automatically on the
//!   `Sign-ins` tab).
//! - Global `⇧⌘C` / `⇧⌘O` shortcuts and `⌘K` work from anywhere outside the composer.

use inbox_api::Summary;
use inbox_core::Hotkey;
use inbox_core::signin as words;
use rune::{El, Spring, SpringPair, TextStyle, Transition, Tx, col, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::app::App;
use crate::host::Host;
use crate::icons;
use crate::mail::signin::{Found, HOME_SIGNINS, Kind, SignIn, when_words};
use crate::mail::smart::Act;
use crate::mail::{Event, Mail, Overlay};
use crate::parts::{notice, tooltip};
use crate::theme::{self, frame as f, ty, weight};

/// A code in a line of UI type: tabular figures, a little apart.
const CODE: TextStyle = TextStyle::new(13.5, 640.0).lh(19.0).features("'tnum' 1").tracking(0.3);
/// A code in a row's meta type.
const CODE_ROW: TextStyle = TextStyle::new(13.0, 640.0).lh(17.0).features("'tnum' 1").tracking(0.3);

/// The toast's layer key.
pub const TOAST_LAYER: &str = "signin-toast-layer";
/// The toast pill's own key.
pub const TOAST_KEY: &str = "signin-toast";
/// Matching Tier-2 float corners (`notice.rs`).
const RADIUS: f32 = theme::depth::FLOAT;

/// A code spoken one character at a time: "7 0 5 2 1 8".
fn spoken(code: &str) -> String {
    code.chars().filter(|c| *c != '-').map(String::from).collect::<Vec<_>>().join(" ")
}

/// What the sign-in is called on one line: "Sign in to Harbor", "Kestrel Bank".
fn title(s: &SignIn) -> String {
    match s.kind {
        Kind::Link => format!("Sign in to {}", s.service),
        _ => s.service.clone(),
    }
}

/// The quiet line's parts, for the ear (joined by commas).
fn detail_parts(mail: &Mail, f: &Found) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    match f.sign.kind {
        Kind::Device => parts.push("Device code".to_owned()),
        Kind::Link => parts.extend(f.sign.link.as_deref().and_then(words::host).map(str::to_owned)),
        Kind::Code => {}
    }
    parts.push(when_words(&f.sign, f.date_ms, mail.clock().now_ms));
    parts
}

/// What it's called to a screen reader: "Kestrel Bank, sign-in code 7 0 5 2 1 8, expires in 6
/// min".
pub fn spoken_label(mail: &Mail, f: &Found) -> String {
    let what = match (&f.sign.code, f.sign.kind) {
        (Some(c), Kind::Device) => format!("device code {}", spoken(c)),
        (Some(c), _) => format!("sign-in code {}", spoken(c)),
        (None, _) => "sign-in link".to_owned(),
    };
    format!("{}, {what}, {}", title(&f.sign), detail_parts(mail, f).join(", "))
}

fn copy_event(f: &Found) -> Option<Event> {
    f.sign.code.clone().map(|c| Event::Glance(Act::CopyCode(f.key.clone(), c)))
}

fn open_event(f: &Found) -> Event {
    Event::Glance(Act::SignIn(f.key.clone(), f.sign.link.clone()))
}

/// Compact action button inside the floating sign-in toast ("Copy" or "Open"), matching the exact
/// key craft and height of `parts/notice.rs`'s Undo button.
fn toast_action<S: Host>(k: &Kit, key: &'static str, words: &'static str, spoken: String, hotkey: &Hotkey, event: Event) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key)
        .role("button")
        .label(spoken)
        .help(tooltip::unless_touch(tooltip::with_hotkey(words, hotkey)))
        .shortcut_hint(crate::keys::label(hotkey))
        .h(28.0)
        .px(10.0)
        .center_y()
        .radius(theme::depth::inner(RADIUS, 6.0))
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(words).font(weight(ty::CONTROL, 520.0)).color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx));
    k.interactive(theme::craft::press(theme::craft::key(b, k.dark)))
}

/// Compact `×` dismiss button on the floating sign-in toast: hides the toast for the current set
/// of sign-ins (reappearing only if a newer fresh code/link arrives).
fn toast_dismiss<S: Host>(k: &Kit, keys: Vec<inbox_api::Key>) -> El {
    let i = theme::ink(k.dark);
    let ev = Event::Glance(Act::DismissToast(keys));
    k.interactive(
        row()
            .key("signin-toast-dismiss")
            .role("button")
            .label("Dismiss sign-in toast")
            .help(tooltip::unless_touch("Dismiss".to_owned()))
            .size(26.0, 26.0)
            .center()
            .radius(theme::depth::inner(RADIUS, 6.0))
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&glyphs::CLOSE, 11.0).color(i.faint).group_color(i.muted).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(ev.clone(), tx)),
    )
}

/// Whether the ephemeral `Sign-ins` tab is currently visible in the Inbox top tab bar (where
/// showing the bottom floating toast as well would double-notify).
pub fn signins_tab_on_screen(mail: &Mail) -> bool {
    *mail.overlay() == Overlay::None
        && mail.splits_here()
        && mail.finder().is_none()
        && mail.browse_place().is_none()
        && !mail.sender_overlay()
        && !(!mail.split_on() && crate::shell::zen::reading(mail))
        && mail.tabs().iter().any(|t| t.key == format!("split-{HOME_SIGNINS}"))
}

/// Whether the bottom floating sign-in toast should be shown on the current screen:
/// - Hidden whenever the `Sign-ins` top tab is already visible on screen (Inbox list views:
///   `Needs you`, `Updates`, `New people`, `Waiting on`, `Sign-ins`) so we never double-notify.
/// - Shown whenever ≥ 1 undismissed fresh sign-in is active and the `Sign-ins` tab is NOT in
///   focus/visible: e.g., inside an open email reader in Zen mode, `Receipts & Records`,
///   `Newsletters`, `Everything Else`, `Later`, `Done`, `Starred`, `All mail`, `Search`, or
///   `Settings`.
pub fn toast_visible(mail: &Mail) -> bool {
    matches!(mail.overlay(), Overlay::None | Overlay::Settings)
        && !mail.in_signins_tab()
        && !signins_tab_on_screen(mail)
        && !mail.toast_signins().is_empty()
}

/// Sleek bottom floating sign-in toast pill, stacked cleanly at `dock::notice_foot() + lift`
/// (above any Undo notice or selection dock, never overlapping) and matching `parts/notice.rs`'s
/// Tier-2 floating surface craft.
pub fn toast(s: &App, k: &Kit, region: (f32, f32), lift: f32) -> Option<El> {
    toast_for::<App>(&s.mail, k, region, lift)
}

pub(crate) fn toast_for<S: Host>(mail: &Mail, k: &Kit, region: (f32, f32), lift: f32) -> Option<El> {
    let (x, w) = region;
    let layer = col()
        .key(TOAST_LAYER)
        .role("region")
        .label("Sign-in codes")
        .absolute(x, 0.0)
        .w(w)
        .h_full()
        .justify_end()
        .items_center()
        .pb(crate::shell::dock::notice_foot() + lift);
    if !toast_visible(mail) {
        return Some(layer);
    }
    let all = mail.toast_signins();
    let newest = all.first()?;
    let i = theme::ink(k.dark);
    let many = all.len() > 1;
    let who = newest.sign.service.clone();

    let body_label = if many {
        format!("{} active sign-ins, newest {who} — open Sign-ins tab", all.len())
    } else {
        format!("{} — open Sign-ins tab", spoken_label(mail, newest))
    };

    let mut body = row()
        .key("signin-toast-body")
        .role("button")
        .label(body_label)
        .help(tooltip::unless_touch("Open Sign-ins".to_owned()))
        .h(28.0)
        .pl(6.0)
        .pr(6.0)
        .gap(7.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .radius(theme::depth::inner(RADIUS, 6.0))
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&icons::KEY, 14.0).color(i.accent).a11y_hidden());

    if many {
        body = body
            .child(text(format!("{} sign-ins", all.len())).key("signin-toast-count").font(weight(ty::CONTROL, 560.0)).color(i.text).a11y_hidden())
            .child(text("·").font(ty::CONTROL).color(i.faint).a11y_hidden())
            .child(text(who.clone()).key("signin-toast-service").font(ty::CONTROL).color(i.muted).truncate().shrink().min_w(0.0).a11y_hidden());
    } else {
        body = body
            .child(text(who.clone()).key("signin-toast-service").font(weight(ty::CONTROL, 560.0)).color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
            .child(text("·").font(ty::CONTROL).color(i.faint).a11y_hidden());
        if let Some(code) = &newest.sign.code {
            body = body.child(text(words::shown(code)).key("signin-toast-code").font(CODE).color(i.text).a11y_hidden());
        } else {
            body = body.child(text("Sign in").key("signin-toast-link").font(ty::CONTROL).color(i.muted).a11y_hidden());
        }
    }

    let body = k.interactive(body.on_press_tx(|s: &mut S, tx: &mut Tx| {
        if *s.mail().overlay() != Overlay::None {
            s.send(Event::CloseOverlay, tx);
        }
        crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::TopTabs);
        s.send(Event::SetTab(HOME_SIGNINS), tx);
    }));

    let action = if let Some(ev) = copy_event(newest) {
        Some(toast_action::<S>(
            k,
            "signin-toast-copy",
            "Copy",
            format!("Copy {who}'s code"),
            &crate::mail::commands::SIGNIN_COPY[0],
            ev,
        ))
    } else {
        Some(toast_action::<S>(
            k,
            "signin-toast-open",
            "Open",
            format!("Open {who}'s sign-in link"),
            &crate::mail::commands::SIGNIN_OPEN[0],
            open_event(newest),
        ))
    };

    let keys: Vec<inbox_api::Key> = all.iter().map(|f| f.key.clone()).collect();
    let max_w = (w - 2.0 * f::inset()).clamp(220.0, 460.0);
    let pill = row()
        .key(TOAST_KEY)
        .role("status")
        .label(if many {
            format!("{} sign-ins. Newest: {}", all.len(), spoken_label(mail, newest))
        } else {
            format!("Sign-in: {}", spoken_label(mail, newest))
        })
        .max_w(max_w)
        .min_h(notice::HEIGHT)
        .py(6.0)
        .pl(8.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .radius(RADIUS)
        .fill(i.float)
        .border(1.0, i.edge)
        .transition(
            Transition::asymmetric(Transition::offset(0.0, 4.0).combined(Transition::opacity()), Transition::opacity())
                .springs(SpringPair::new(Spring::new(0.12, 0.0), Spring::new(0.5, 0.0))),
        )
        .instant_changes()
        .child(body)
        .children(action)
        .child(toast_dismiss::<S>(k, keys));

    let pill = k.elevate(pill, &k.elevation.floating);
    Some(layer.child(pill))
}

/// A row's own inline sign-in action: "705 218 Copy" or "Sign in".
pub fn row_action<S: Host>(k: &Kit, mail: &Mail, t: &Summary) -> Option<El> {
    let f = mail.signin_of_row(&t.key)?;
    let i = theme::ink(k.dark);
    let (parts, ev, label): (Vec<El>, Event, String) = match &f.sign.code {
        Some(code) => (vec![text(words::shown(code)).font(CODE_ROW).color(i.text), text("Copy").font(weight(ty::META, 520.0)).color(i.muted)], copy_event(&f)?, format!("Copy {}'s code", f.sign.service)),
        None => {
            let words = if f.sign.link.is_some() || f.sign.kind == Kind::Link { "Sign in" } else { "Open email" };
            (vec![text(words).font(weight(ty::META, 560.0)).color(i.text)], open_event(&f), format!("{words}: {}", title(&f.sign)))
        }
    };
    Some(k.interactive(
        row()
            .key("signin-row")
            .role("button")
            .label(label)
            .h(24.0)
            .px(8.0)
            .gap(7.0)
            .center_y()
            .radius(6.0)
            .fill(i.raised)
            .border(1.0, i.edge)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .children(parts)
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(ev.clone(), tx)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::{Answer, Card, Count, ListPage, Row, Section, SignInFacts, Summary};
    use inbox_core::views::{HOME_NEEDS_YOU, HOME_UPDATES};
    use rune::{Cx, Env, Runtime};

    const NOW_MS: i64 = 1_700_000_000_000;

    fn code_summary(id: &str, service: &str, code: &str, age_ms: i64, unread: bool) -> Summary {
        Summary {
            key: inbox_api::Key::new("acct", id),
            facts: Card {
                account: "acct".into(),
                id: id.into(),
                subject: format!("Your {service} sign-in code is {code}"),
                sender: service.into(),
                sender_address: Some(format!("no-reply@{}.example", service.to_lowercase().replace(' ', ""))),
                preview: format!("Use verification code {code} to sign in. Expires in 10 minutes."),
                date: NOW_MS - age_ms,
                unread,
                unread_count: usize::from(unread),
                messages: 1,
                starred: false,
                attachment: false,
                draft: false,
                invite: false,
                team: false,
                category: "Notifications".into(),
                basis: String::new(),
                arrived_at: None,
            },
            participants: service.into(),
            people: Vec::new(),
            lead: service.into(),
            mailboxes: vec!["inbox".into()],
            fresh: true,
            impostor: None,
            signin: Some(SignInFacts { link: None, expires: Some(NOW_MS - age_ms + 10 * 60_000) }),
            pinned: false,
            watched: false,
            reply_all: false,
            triage: None,
        }
    }

    fn link_summary(id: &str, service: &str, url: &str, age_ms: i64) -> Summary {
        Summary {
            key: inbox_api::Key::new("acct", id),
            facts: Card {
                account: "acct".into(),
                id: id.into(),
                subject: format!("Sign in to {service}"),
                sender: service.into(),
                sender_address: Some(format!("login@{}.example", service.to_lowercase())),
                preview: format!("Click the magic link below to sign in to {service}. Expires in 15 minutes."),
                date: NOW_MS - age_ms,
                unread: true,
                unread_count: 1,
                messages: 1,
                starred: false,
                attachment: false,
                draft: false,
                invite: false,
                team: false,
                category: "Notifications".into(),
                basis: String::new(),
                arrived_at: None,
            },
            participants: service.into(),
            people: Vec::new(),
            lead: service.into(),
            mailboxes: vec!["inbox".into()],
            fresh: true,
            impostor: None,
            signin: Some(SignInFacts { link: Some(url.into()), expires: Some(NOW_MS - age_ms + 15 * 60_000) }),
            pinned: false,
            watched: false,
            reply_all: false,
            triage: None,
        }
    }

    fn plain_update_summary(id: &str, sender: &str, subject: &str, age_ms: i64) -> Summary {
        Summary {
            key: inbox_api::Key::new("acct", id),
            facts: Card {
                account: "acct".into(),
                id: id.into(),
                subject: subject.into(),
                sender: sender.into(),
                sender_address: Some("orders@shop.example".into()),
                preview: "Your package has shipped and arrives Thursday.".into(),
                date: NOW_MS - age_ms,
                unread: true,
                unread_count: 1,
                messages: 1,
                starred: false,
                attachment: false,
                draft: false,
                invite: false,
                team: false,
                category: "Deliveries".into(),
                basis: String::new(),
                arrived_at: None,
            },
            participants: sender.into(),
            people: Vec::new(),
            lead: sender.into(),
            mailboxes: vec!["inbox".into()],
            fresh: true,
            impostor: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: None,
        }
    }

    fn test_mail() -> Mail {
        let clock = inbox_core::LocalClock::new(NOW_MS, 0);
        let mut mail = Mail::new(inbox_core::Settings::default(), clock, &std::collections::HashMap::new());
        let dir = inbox_api::DirectoryPage {
            repairing: false,
            network: inbox_api::NetworkPath::default(),
            download_anyway: false,
            disk_full: false,
            damaged: false,
            repaired: None,
            failed_sign_in: None,
            revision: 1,
            accounts: vec![inbox_api::Account {
                step_check: None,
                send_limit: None,
                trouble: None,
                google_client: None,
                google_built_in: false,
                microsoft_registration: None,
                server: None,
                client_adoption: None,
                old_grant: None,
                inventory: inbox_api::Inventory::default(),
                repair: inbox_api::RepairStatus::default(),
                identities: Vec::new(),
                identity_facts: Vec::new(),
                write_rights: inbox_api::WriteRights::default(),
                backfill: inbox_api::BackfillState::Complete,
                last_checked_ms: None,
                info: inbox_api::AccountInfo {
                    id: "acct".into(),
                    name: "Work".into(),
                    kind: "google".into(),
                    owner: "Me".into(),
                    address: Some("me@example.com".into()),
                    hue: 0.0,
                    filing: "label".into(),
                },
                rights: inbox_api::Capabilities {
                    can_send: true,
                    open: true,
                    mark: inbox_api::Authority::Remote,
                    star: inbox_api::Authority::Remote,
                    archive: inbox_api::Authority::Remote,
                    trash: inbox_api::Authority::Remote,
                    remote_writes: true,
                    server: Vec::new(),
                },
                sync: inbox_api::SyncState::Idle,
                last_synced_ms: None,
                prefetch: inbox_api::PrefetchStatus::default(),
                pending_changes: 0,
            }],
            boxes: Vec::new(),
            unified: Vec::new(),
            inbox: Count { total: 4, unread: 3 },
            provider_inbox: None,
            provider_starred: None,
            starred: Count::default(),
        };
        mail.engine_ready();
        let _ = mail.answer(crate::mail::Req::Directory, Ok(Answer::Directory(dir)), 0.0);
        if let Some(view_req) = mail.pump().into_iter().find(|r| matches!(r, crate::mail::Req::View { .. })) {
            let init_page = ListPage {
                first_ordinal: 0,
                first_conversation: 0,
                revision: 1,
                epoch: 1,
                clock,
                title: "Needs you".into(),
                rows_total: 0,
                count: Count::default(),
                rows: Vec::new(),
                next: None,
                sections: vec![
                    Section { id: HOME_NEEDS_YOU, name: "Needs you", count: Count { total: 1, unread: 1 } },
                    Section { id: HOME_UPDATES, name: "Updates", count: Count { total: 2, unread: 2 } },
                ],
                tabs: Vec::new(),
                active_tab: Some(HOME_NEEDS_YOU),
            };
            let _ = mail.answer(view_req, Ok(Answer::View(init_page)), 0.0);
        }
        mail
    }

    fn feed_signins(mail: &mut Mail, summaries: Vec<Summary>) {
        let clock = *mail.clock();
        let rows: Vec<Row> = summaries.into_iter().map(Row::Thread).collect();
        let page = ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock,
            title: "Inbox".into(),
            rows_total: rows.len(),
            count: Count { total: rows.len(), unread: rows.len() },
            rows,
            next: None,
            sections: Vec::new(),
            tabs: Vec::new(),
            active_tab: None,
        };
        let _ = mail.answer(crate::mail::Req::SignIns, Ok(Answer::View(page)), 0.0);
    }

    #[test]
    fn ephemeral_signins_tab_appears_only_with_fresh_signins_excludes_from_updates_and_returns_to_needs_you() {
        let mut mail = test_mail();
        let clock = *mail.clock();

        // 0 fresh sign-ins: `Sign-ins` tab is absent.
        assert!(mail.signins().is_empty());
        assert!(!mail.tabs().iter().any(|t| t.key == "split-signins"));

        // Feed 1 fresh sign-in code + 1 plain delivery update into Updates.
        let code_row = code_summary("s-1", "Kestrel Bank", "705218", 60_000, true);
        let delivery_row = plain_update_summary("u-1", "ParcelCo", "Order #442 shipped", 120_000);
        feed_signins(&mut mail, vec![code_row.clone()]);

        // With 1 fresh sign-in, `Sign-ins` tab appears with count 1 and row pill is active.
        let tabs = mail.tabs();
        let signins_tab = tabs.iter().find(|t| t.key == "split-signins").expect("Sign-ins tab must appear when >= 1 fresh sign-in exists");
        assert_eq!(signins_tab.name, "Sign-ins");
        assert_eq!(signins_tab.unread, 1);
        assert!(mail.signin_of_row(&code_row.key).is_some(), "single fresh sign-in row must still expose pinned action pill");

        // Navigating to `Updates` excludes the fresh sign-in row and decrements Updates count.
        let _ = mail.step(Event::SetTab(HOME_UPDATES), 1.0);
        let req = mail.pump().into_iter().find(|r| matches!(r, crate::mail::Req::View { .. })).expect("Updates View req");
        let updates_page = ListPage {
            first_ordinal: 0,
            first_conversation: 0,
            revision: 1,
            epoch: 1,
            clock,
            title: "Updates".into(),
            rows_total: 3,
            count: Count { total: 2, unread: 2 },
            rows: vec![
                Row::Heading { key: "today".into(), label: "Today".into(), count: 2 },
                Row::Thread(code_row.clone()),
                Row::Thread(delivery_row.clone()),
            ],
            next: None,
            sections: vec![
                Section { id: HOME_NEEDS_YOU, name: "Needs you", count: Count { total: 1, unread: 1 } },
                Section { id: HOME_UPDATES, name: "Updates", count: Count { total: 2, unread: 2 } },
            ],
            tabs: Vec::new(),
            active_tab: Some(HOME_UPDATES),
        };
        let _ = mail.answer(req, Ok(Answer::View(updates_page)), 1.0);
        assert!(mail.list().summary(&code_row.key).is_none(), "fresh sign-in must be routed out of Updates");
        assert!(mail.list().summary(&delivery_row.key).is_some(), "non-signin update must remain in Updates");
        let updates_tab = mail.tabs().into_iter().find(|t| t.key == "split-updates").unwrap();
        assert_eq!(updates_tab.unread, 1, "Updates badge should exclude routed fresh sign-ins");

        // Switching to `Sign-ins` shows the fresh sign-in immediately with zero engine round-trip.
        let _ = mail.step(Event::SetTab(HOME_SIGNINS), 2.0);
        assert!(mail.in_signins_tab());
        assert_eq!(mail.page(), "split-signins");
        assert!(mail.list().summary(&code_row.key).is_some(), "Sign-ins tab must hold the active fresh sign-in");
        assert!(mail.pump().into_iter().all(|r| !matches!(r, crate::mail::Req::View { .. })), "Sign-ins tab should not emit engine Req::View");

        // Copying the last sign-in clears it, removes the `Sign-ins` tab, and smoothly returns to `Needs you`.
        let _ = mail.step(Event::Glance(Act::CopyCode(code_row.key.clone(), "705218".into())), 3.0);
        assert!(mail.signins().is_empty());
        assert!(!mail.in_signins_tab(), "clearing the last sign-in must leave Sign-ins tab");
        assert_eq!(mail.route().tab, Some(HOME_NEEDS_YOU), "clearing the last sign-in must return to Needs you");
        assert!(!mail.tabs().iter().any(|t| t.key == "split-signins"), "Sign-ins tab must disappear when empty");
    }

    #[test]
    fn bottom_signin_toast_visibility_dismiss_reappear_and_notice_stacking() {
        let mut mail = test_mail();
        let s1 = code_summary("s-1", "Kestrel Bank", "705218", 60_000, true);
        let s2 = link_summary("s-2", "Harbor", "https://harbor.example/auth?token=abc", 10_000);
        feed_signins(&mut mail, vec![s1.clone()]);

        // 1. Hidden on ALL Inbox list tabs (`Needs you`, `Updates`, `New people`, `Waiting on`,
        //    `Sign-ins`) whenever the `Sign-ins` top tab is already visible — no double-notify!
        for tab in [
            HOME_NEEDS_YOU,
            HOME_UPDATES,
            inbox_core::views::HOME_NEW_PEOPLE,
            inbox_core::views::HOME_WAITING_ON,
            HOME_SIGNINS,
        ] {
            let _ = mail.step(Event::SetTab(tab), 0.2);
            assert!(!toast_visible(&mail), "toast must hide while Sign-ins top tab is visible on {tab}");
        }

        // 2. Visible when `Sign-ins` tab is NOT visible:
        //    a) Inside an open email reader in Zen mode
        let _ = mail.step(Event::SetTab(HOME_NEEDS_YOU), 0.3);
        let _ = mail.step(Event::Activate(crate::mail::Item::Thread(s1.key.clone())), 0.4);
        assert!(mail.open_key().is_some());
        assert!(toast_visible(&mail), "toast must show inside an open email reader in Zen mode");
        let _ = mail.step(Event::Back, 0.45);
        assert!(!toast_visible(&mail), "closing Zen reader back to Inbox list hides toast again");

        //    b) In Search
        let _ = mail.step(Event::FindWith("invoice".to_owned()), 0.5);
        assert!(toast_visible(&mail), "toast must show in Search");
        let _ = mail.step(Event::FindClose, 0.55);

        //    c) In Settings
        let _ = mail.step(Event::OpenSettings, 0.6);
        assert!(toast_visible(&mail), "toast must show in Settings");
        let _ = mail.step(Event::CloseOverlay, 0.65);

        //    d) In non-Inbox sidebar places (`Receipts & Records`, `Newsletters`, `Starred`, `All mail`)
        for scope in [
            inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned())),
            inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:newsletters".to_owned())),
            inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:everything_else".to_owned())),
            inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned())),
            inbox_core::MailScope::Starred,
        ] {
            let _ = mail.step(Event::SetScope(scope), 0.7);
            assert!(toast_visible(&mail), "toast must show in non-Inbox sidebar places");
        }

        // 3. Dismissing hides toast for current set while keeping the `Sign-ins` tab active, and
        //    reappears only when a newer fresh sign-in arrives.
        let _ = mail.step(Event::Glance(Act::DismissToast(vec![s1.key.clone()])), 2.0);
        assert!(!toast_visible(&mail), "dismissing toast must hide it for current sign-in set");
        assert!(!mail.signins().is_empty(), "dismissing toast must keep Sign-ins tab active");

        feed_signins(&mut mail, vec![s2.clone(), s1.clone()]);
        assert!(toast_visible(&mail), "newer fresh sign-in arriving must re-show the toast");
        assert_eq!(mail.toast_signins().len(), 2);

        // 4. Layout check: stacks cleanly above an Undo notice (zero vertical overlap).
        struct ToastHost {
            mail: Mail,
        }
        impl Host for ToastHost {
            fn mail(&self) -> &Mail { &self.mail }
            fn send(&mut self, event: Event, _tx: &mut Tx) { let _ = self.mail.step(event, 3.0); }
            fn send_quiet(&mut self, event: Event) { let _ = self.mail.step(event, 3.0); }
            fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
            fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
            fn accounts(&self) -> &crate::accounts::Accounts { unreachable!() }
            fn mac(&self) -> crate::native::MacState { unreachable!() }
            fn send_when_read(&mut self, _: inbox_api::Key, _: Event, _: &mut Tx) {}
            fn set_mac(&mut self, _: crate::native::MacChange, _: &mut Tx) {}
            fn remote_act(&mut self, _: crate::remote::Act, _: &mut Tx) {}
            fn remote_back(&mut self) -> bool { false }
            fn servers_act(&mut self, _: crate::servers::Act, _: &mut Tx) {}
            fn invite_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn mac_name_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn form_edit(&mut self, _: crate::accounts::Field) -> &mut rune::TextEdit { unreachable!() }
            fn rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn client_rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn account(&mut self, _: crate::accounts::Action, _: &mut Tx) {}
            fn html(&self) -> &crate::html::Html { unreachable!() }
            fn html_mut(&mut self) -> &mut crate::html::Html { unreachable!() }
            fn html_event(&mut self, _: inbox_html_rune::HtmlViewEvent, _: &mut Tx) {}
            fn composer(&self) -> &crate::compose::Composer { unreachable!() }
            fn compose_mut(&mut self) -> &mut crate::compose::Composer { unreachable!() }
            fn compose_edit(&mut self, _: crate::compose::Field) -> &mut rune::TextEdit { unreachable!() }
            fn compose_edited(&mut self, _: crate::compose::Field, _: &mut Tx) {}
            fn compose_enter(&mut self, _: crate::compose::Field) {}
            fn compose_suggest(&mut self, _: crate::compose::Field, _: i32) -> bool { false }
            fn compose_accept(&mut self, _: crate::compose::Field) -> bool { false }
            fn compose_hide_people(&mut self) {}
            fn compose_pick(&mut self, _: crate::compose::Field, _: String) {}
            fn compose_remove(&mut self, _: crate::compose::Field, _: usize) {}
            fn compose_toggle(&mut self, _: bool) {}
            fn compose_show_bcc(&mut self) {}
            fn compose_keep_this(&mut self) {}
            fn compose_open_other(&mut self, _: &mut Tx) {}
            fn compose_paste(&mut self, _: crate::compose::Field, _: &str) {}
            fn compose_line(&mut self, _: &str) {}
            fn compose_attach(&mut self, _: &[std::path::PathBuf], _: &mut Tx) {}
            fn compose_attach_picture(&mut self, _: &[u8], _: &mut Tx) {}
            fn compose_unattach(&mut self, _: usize, _: &mut Tx) {}
            fn compose_all_files(&mut self) {}
            fn opener_blocks(&mut self, _: &rune::KeyEvent, _: &Tx) -> bool { false }
            fn cancel_remove(&mut self) -> bool { false }
            fn signature_edit(&mut self, _: &str) -> &mut rune::TextEdit { unreachable!() }
            fn signature_changed(&mut self, _: &str, _: &mut Tx) {}
            fn signature_open(&mut self, _: Option<String>, _: &mut Tx) {}
            fn set_default_from(&mut self, _: &str, _: &str, _: &mut Tx) {}
            fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState { unreachable!() }
            fn compose_moving(&mut self, _: f64) {}
            fn compose_from_open(&mut self) {}
            fn compose_from_typed(&mut self, _: &str) -> String { String::new() }
            fn compose_later_open(&mut self, _: bool) {}
            fn compose_later(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn compose_later_unread(&mut self) {}
            fn compose_from(&mut self, _: String, _: String) {}
            fn writer_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
            fn snippet_edit(&mut self, _: bool) -> &mut rune::TextEdit { unreachable!() }
            fn rule_edit(&mut self, _: crate::mail::rules::Field) -> &mut rune::TextEdit { unreachable!() }
            fn agents_act(&mut self, _: crate::agents::Act, _: &mut Tx) {}
            fn settings_section(&self) -> crate::parts::settings::Section { unreachable!() }
            fn set_settings_section(&mut self, _: crate::parts::settings::Section) {}
            fn settings_search(&self) -> &rune::TextEdit { unreachable!() }
            fn settings_search_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        }

        fn stack_view(s: &ToastHost, cx: &mut Cx<ToastHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            let region = (0.0, 900.0);
            let mut layer = Vec::new();
            layer.extend(notice::notice::<ToastHost>(&k, &s.mail, None, region, false));
            let lift = notice::HEIGHT + 8.0;
            layer.extend(toast_for::<ToastHost>(&s.mail, &k, region, lift));
            rune_kit::root(col().w(900.0).h(600.0), layer)
        }

        // Trigger a notice so both Undo/info notice and sign-in toast render simultaneously.
        let _ = mail.step(Event::Glance(Act::Copy("12345".into(), "Order")), 2.5);
        let mut rt = Runtime::new(ToastHost { mail }, stack_view, (900.0, 600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.frame(0.5);
        let els = rt.elements();
        let notice_rect = els.iter().find(|e| e.key.as_deref() == Some("notice")).expect("notice rendered").rect;
        let toast_rect = els.iter().find(|e| e.key.as_deref() == Some(TOAST_KEY)).expect("signin toast rendered").rect;
        assert!(
            toast_rect[1] + toast_rect[3] <= notice_rect[1] - 7.0,
            "signin toast (bottom={}) must stack cleanly above notice (top={})",
            toast_rect[1] + toast_rect[3],
            notice_rect[1]
        );
    }
}
