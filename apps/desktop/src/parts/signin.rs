//! Sign-in mail surfaced cleanly where the person is working (`mail/signin.rs` finds it):
//! - Ephemeral `Sign-ins` Home tab holds all active fresh codes and magic login links with pinned
//!   per-row `Copy 705218` / `Sign in` actions.
//! - Compact bottom floating sign-in toast pill (`toast`) floats calmly at the pane's foot across
//!   all other views (stacking cleanly above any Undo notice and hiding automatically on the
//!   `Sign-ins` tab).
//! - A code that's surely one comes on the login code card instead (`code_card`), here while the app
//!   is in front and over other apps while it isn't (`native::code_card`); the pill is what's left
//!   once the card has gone.
//! - Global `⇧⌘C` / `⇧⌘O` shortcuts and `⌘K` work from anywhere outside the composer.

use std::time::Instant;

use inbox_api::Summary;
use inbox_core::Hotkey;
use inbox_core::signin as words;
use rune::{El, Spring, SpringPair, TextStyle, Transition, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::app::App;
use crate::host::Host;
use crate::icons;
use crate::mail::signin::{Found, HOME_SIGNINS, Kind, SignIn, when_words};
use crate::mail::smart::Act;
use crate::mail::{Event, Mail, Overlay};
use crate::parts::{code_card, notice, tooltip};
use crate::theme::{self, frame as f, ty, weight};

/// A code in a line of UI type: crisp bold monospace with tabular figures.
const CODE: TextStyle = TextStyle::new(13.5, 640.0).lh(19.0).mono().features("'tnum' 1").tracking(0.4);
/// A code in a row's meta type.
const CODE_ROW: TextStyle = TextStyle::new(13.0, 640.0).lh(17.0).features("'tnum' 1").tracking(0.3);

/// The toast's layer key.
pub const TOAST_LAYER: &str = "signin-toast-layer";
/// The toast pill's own key.
pub const TOAST_KEY: &str = "signin-toast";
/// Its Open link.
const OPEN_BUTTON: &str = "signin-toast-open-link";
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
        Kind::Link => parts.extend(f.sign.link.as_deref().and_then(words::host).map(str::to_owned)),
        Kind::Code => {}
    }
    parts.push(when_words(&f.sign, f.date_ms, mail.clock().now_ms));
    parts
}

/// What it's called to a screen reader: "Kestrel Bank, sign-in code 7 0 5 2 1 8, expires in 6
/// min".
pub fn spoken_label(mail: &Mail, f: &Found) -> String {
    let what = f.sign.code.as_ref().map_or_else(|| "sign-in link".to_owned(), |c| format!("sign-in code {}", spoken(c)));
    format!("{}, {what}, {}", title(&f.sign), detail_parts(mail, f).join(", "))
}

fn copy_event(f: &Found) -> Option<Event> {
    f.sign.code.clone().map(|c| Event::Glance(Act::CopyCode(f.key.clone(), c)))
}

fn open_event(f: &Found) -> Event {
    Event::Glance(Act::SignIn(f.key.clone(), f.sign.link.clone()))
}

/// Compact action button inside the floating sign-in toast ("Copy" or "Open link"), matching the
/// exact key craft and height of `parts/notice.rs`'s Undo button.
fn toast_action<S: Host>(k: &Kit, key: &'static str, words: &'static str, spoken: String, hotkey: &Hotkey, event: Event) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key)
        .role("button")
        .label(spoken)
        .help(tooltip::unless_touch(tooltip::with_hotkey(words, hotkey)))
        .shortcut_hint(crate::keys::label(hotkey))
        .h(28.0)
        .px(11.0)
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

/// Whether a message is being written: its buttons stand where the toast does. The reminder that
/// sign-ins are waiting stays away till it's done; one that has just arrived still shows, over
/// them (`WRITING_LIFT`), since its code may be what the person is waiting for.
fn writing(mail: &Mail) -> bool {
    !matches!(mail.reply(), crate::mail::Reply::Closed)
}

/// How far the toast stands up over a message being written: clear of the row that ends in Send.
const WRITING_LIFT: f32 = 64.0;

/// Between the toast and what it stands clear of.
const CLEAR: f32 = 8.0;

/// How far the toast stands up from where it rests, `rest` over the window's foot: clear of a
/// reply's buttons while one is written, and in a conversation of the bar with its suggestions and
/// Done. That bar holds to the pane's foot under a long conversation (on two lines with large
/// text) and stands under the last message of a short one, where the toast has room below it.
fn stands_over(mail: &Mail, window: f32, rest: f32, tall: f32) -> f32 {
    if *mail.overlay() != Overlay::None {
        // What's behind a sheet isn't what it stands beside.
        0.0
    } else if writing(mail) {
        WRITING_LIFT
    } else if mail.open_key().or_else(|| mail.split_key()).is_some() {
        let foot = window - rest;
        // Layout says where the bar would be with no sticking: under a long conversation, past the
        // window's end. It's drawn no lower than this (`sticky_bottom` in thread.rs).
        let floor = window - theme::depth::outer_gutter() - crate::parts::thread::BAR_FOOT - f::safe()[2];
        rune::memo::window_layout_with(crate::parts::thread::REPLY_BAR, move |[_, y, _, h]| over_bar(foot, tall, y.min(floor - h), h)).unwrap_or(0.0)
    } else {
        0.0
    }
}

/// Where the toast rests over a notice and the bar at the foot (`lift`), and how much higher it
/// stands for what's under it.
fn stands(mail: &Mail, lift: f32, tall: f32) -> (f32, f32) {
    let rest = crate::shell::dock::notice_foot() + lift;
    let window = rune::memo::layout_size("window").map_or(0.0, |[_, h]| h);
    (rest, stands_over(mail, window, rest, tall))
}

/// The room the toast takes over `lift`, for what stacks on it; none while it isn't up.
pub fn toast_room(mail: &Mail, lift: f32) -> f32 {
    toast_mode(mail).map_or(0.0, |mode| tall(mail, &mode) + CLEAR + stands(mail, lift, tall(mail, &mode)).1)
}

/// How tall the toast is: the card's height, or the pill's.
fn tall(mail: &Mail, mode: &ToastMode) -> f32 {
    if matches!(mode, ToastMode::Card) { code_card::height(mail.login_cards()) } else { notice::HEIGHT }
}

/// How far a toast `tall` resting with its foot at `foot` moves up for a bar `h` tall at `y`: clear over it
/// where they'd meet, else not at all. A bar that ends just over it leaves it where it rests: moving
/// for that would put it over a message instead.
fn over_bar(foot: f32, tall: f32, y: f32, h: f32) -> f32 {
    let top = foot - tall;
    if y + h <= top || y >= foot + CLEAR { 0.0 } else { (foot - y + CLEAR).max(0.0).round() }
}

/// Which phase the bottom floating sign-in toast is currently presenting.
#[derive(Clone, Debug)]
pub enum ToastMode {
    /// The login code card, wherever the person is in the app.
    Card,
    /// Phase 1: a newly arrived sign-in within the 8-second arrival window.
    /// Visible even on Inbox tabs (hidden only when already inside the `Sign-ins` tab itself).
    Arrival { found: Found, dismiss_keys: Vec<inbox_api::Key> },
    /// Phase 2 (`N == 1`): a single active sign-in at rest — unambiguous sender + direct action.
    Single { found: Found },
    /// Phase 2 (`N > 1`): multiple active sign-ins at rest — quiet summary pill with no single
    /// sender mashup or ambiguous `Open` button.
    Summary { count: usize, all_codes: bool, dismiss_keys: Vec<inbox_api::Key> },
}

/// Resolve the active bottom toast mode at `now`:
/// - Phase 1 (`Arrival`): shown for 8 s after a brand-new sign-in arrives, even on Inbox tabs,
///   unless the user is already inside the `Sign-ins` tab itself.
/// - Phase 2 (`Single` / `Summary`): strictly hidden whenever the `Sign-ins` top tab is already
///   visible on screen, while a mail is open (it lay over what was being read, once over the mail's
///   own button) or a message is being written, and under Settings, whose sheet it would cover the
///   foot of; shown in the lists without that tab: Search and the sidebar's places.
pub fn toast_mode_at(mail: &Mail, now: Instant) -> Option<ToastMode> {
    if !mail.login_cards().is_empty() {
        return Some(ToastMode::Card);
    }
    if !matches!(mail.overlay(), Overlay::None | Overlay::Settings) || mail.in_signins_tab() {
        return None;
    }
    if let Some(found) = mail.fresh_signin_arrival_at(now) {
        let dismiss_keys = mail.signins().iter().map(|f| f.key.clone()).collect();
        return Some(ToastMode::Arrival { found, dismiss_keys });
    }
    if *mail.overlay() != Overlay::None || signins_tab_on_screen(mail) || writing(mail) || mail.open_key().is_some() {
        return None;
    }
    let all = mail.toast_signins();
    if all.is_empty() {
        return None;
    }
    if all.len() == 1 {
        return Some(ToastMode::Single { found: all.into_iter().next()? });
    }
    let all_codes = all.iter().all(|f| f.sign.code.is_some());
    let dismiss_keys = all.iter().map(|f| f.key.clone()).collect();
    Some(ToastMode::Summary { count: all.len(), all_codes, dismiss_keys })
}

/// Resolve the active bottom toast mode right now.
pub fn toast_mode(mail: &Mail) -> Option<ToastMode> {
    toast_mode_at(mail, Instant::now())
}

/// The message's Open link, while it shows this mail's: where the question about it opens.
pub fn open_button(mail: &Mail, key: &inbox_api::Key) -> Option<&'static str> {
    match toast_mode(mail)? {
        ToastMode::Arrival { found, .. } | ToastMode::Single { found } => (found.key == *key && found.sign.code.is_none()).then_some(OPEN_BUTTON),
        ToastMode::Summary { .. } | ToastMode::Card => None,
    }
}

/// Whether the bottom floating sign-in toast should be shown on the current screen.
pub fn toast_visible(mail: &Mail) -> bool {
    toast_mode(mail).is_some()
}

/// Deterministic variant of `toast_visible` evaluated at `now`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn toast_visible_at(mail: &Mail, now: Instant) -> bool {
    toast_mode_at(mail, now).is_some()
}

/// Expire any finished fresh-arrival window and schedule `tx.wake_at(...)` while one is active so
/// `view()` automatically reverts Phase 1 → Phase 2 once 8 seconds elapse.
pub fn tend_arrival(mail: &mut Mail, now: Instant, tx: &mut Tx) -> Option<f64> {
    let (next, changed) = mail.login_card_tick(now);
    if changed {
        tx.animated();
    }
    if let Some(next) = next {
        tx.wake_after(next);
    }
    if mail.clear_expired_signin_arrival(now) {
        tx.animated();
    }
    let due = mail.fresh_signin_wake_clock(now, tx.clock())?;
    tx.wake_at(due);
    Some(due)
}

/// Sleek bottom floating sign-in toast pill, stacked cleanly at `dock::notice_foot() + lift`
/// (above any Undo notice or selection dock, never overlapping) and matching `parts/notice.rs`'s
/// Tier-2 floating surface craft.
pub fn toast(s: &App, k: &Kit, region: (f32, f32), lift: f32) -> Option<El> {
    toast_for::<App>(&s.mail, k, region, lift)
}

pub(crate) fn toast_for<S: Host>(mail: &Mail, k: &Kit, region: (f32, f32), lift: f32) -> Option<El> {
    toast_for_at::<S>(mail, k, region, lift, Instant::now())
}

pub(crate) fn toast_for_at<S: Host>(mail: &Mail, k: &Kit, region: (f32, f32), lift: f32, now: Instant) -> Option<El> {
    let (x, w) = region;
    let mode = toast_mode_at(mail, now);
    let (rest, over) = stands(mail, lift, mode.as_ref().map_or(notice::HEIGHT, |m| tall(mail, m)));
    let layer = col()
        .key(TOAST_LAYER)
        .role("region")
        .label("Sign-in codes")
        .absolute(x, 0.0)
        .w(w)
        .h_full()
        .justify_end()
        .items_center()
        .pb(rest + over);
    // The cards' place is there with or without one, so that the last one has somewhere to leave from.
    let on = |s: &mut S, press, tx: &mut Tx| s.send(Event::Glance(Act::Card(press)), tx);
    let cards = code_card::view::<S>(k, mail.login_cards(), now, on).pin(Some(((w - code_card::WIDTH) / 2.0).round()), None, None, Some(rest + over));
    let layer = layer.child(cards);
    let Some(mode) = mode.filter(|m| !matches!(m, ToastMode::Card)) else {
        return Some(layer);
    };
    let i = theme::ink(k.dark);
    let max_w = (w - 2.0 * f::inset()).clamp(240.0, 500.0);

    let open_signins = |s: &mut S, tx: &mut Tx| {
        if *s.mail().overlay() != Overlay::None {
            s.send(Event::CloseOverlay, tx);
        }
        crate::shell::turn::note_nav_source(crate::shell::turn::NavSource::TopTabs);
        s.send(Event::SetTab(HOME_SIGNINS), tx);
    };

    let (status_label, body, action, divider, dismiss_keys) = match mode {
        // Drawn above.
        ToastMode::Card => return Some(layer),
        ToastMode::Arrival { found, dismiss_keys } => {
            let (status, body, action) = specific_toast_parts::<S>(mail, k, &found, open_signins);
            (status, body, Some(action), None, dismiss_keys)
        }
        ToastMode::Single { found } => {
            let key = found.key.clone();
            let (status, body, action) = specific_toast_parts::<S>(mail, k, &found, open_signins);
            (status, body, Some(action), None, vec![key])
        }
        ToastMode::Summary { count, all_codes, dismiss_keys } => {
            let words = if all_codes {
                format!("{count} sign-in codes")
            } else {
                format!("{count} sign-in emails")
            };
            let body_label = format!("{words} — open Sign-ins tab");
            let body = row()
                .key("signin-toast-body")
                .role("button")
                .label(body_label)
                .help(tooltip::unless_touch("Open Sign-ins".to_owned()))
                .h(28.0)
                .pl(8.0)
                .pr(8.0)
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
                .child(icon(&icons::KEY, 14.0).color(i.accent).a11y_hidden())
                .child(
                    text(words.clone())
                        .key("signin-toast-count")
                        .font(weight(ty::CONTROL, 560.0).features("'tnum' 1"))
                        .color(i.text)
                        .a11y_hidden(),
                )
                .child(
                    row()
                        .key("signin-toast-view")
                        .ml(4.0)
                        .gap(3.0)
                        .center_y()
                        .a11y_hidden()
                        .child(text("View").font(weight(ty::META, 500.0)).color(i.muted))
                        .child(icon(&icons::CHEVRON_RIGHT, 10.0).color(i.faint)),
                )
                .on_press_tx(open_signins);
            let divider = el().w(1.0).h(14.0).fill(i.edge).a11y_hidden();
            (format!("{words} available"), k.interactive(body), None, Some(divider), dismiss_keys)
        }
    };

    let pill = row()
        .key(TOAST_KEY)
        .role("status")
        .label(status_label)
        .max_w(max_w)
        .min_h(notice::HEIGHT)
        .py(5.0)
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
        .children(divider)
        .child(toast_dismiss::<S>(k, dismiss_keys));

    let pill = k.elevate(pill, &k.elevation.floating);
    Some(layer.child(pill))
}

/// Shared specific-sign-in body and direct action (`Copy` or `Open link`) used by both Phase 1
/// (fresh arrival toast) and Phase 2 when `N == 1`.
fn specific_toast_parts<S: Host>(
    mail: &Mail,
    k: &Kit,
    found: &Found,
    open_signins: impl Fn(&mut S, &mut Tx) + 'static,
) -> (String, El, El) {
    let i = theme::ink(k.dark);
    let who = found.sign.service.clone();
    let spoken = spoken_label(mail, found);
    let body_label = format!("{spoken} — open Sign-ins tab");

    let mut body = row()
        .key("signin-toast-body")
        .role("button")
        .label(body_label)
        .help(tooltip::unless_touch("Open Sign-ins".to_owned()))
        .h(28.0)
        .pl(7.0)
        .pr(7.0)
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
        .child(icon(&icons::KEY, 14.0).color(i.accent).a11y_hidden())
        .child(
            text(who.clone())
                .key("signin-toast-service")
                .font(weight(ty::CONTROL, 560.0))
                .color(i.text)
                .truncate()
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(text("·").font(ty::CONTROL).color(i.faint).a11y_hidden());

    if let Some(code) = &found.sign.code {
        body = body.child(text(words::shown(code)).key("signin-toast-code").font(CODE).color(i.text).a11y_hidden());
    } else {
        body = body.child(text("Sign-in link").key("signin-toast-link").font(ty::CONTROL).color(i.muted).a11y_hidden());
    }

    let action = if let Some(ev) = found.sign.code.clone().map(|c| Event::Glance(Act::CopyNotice(found.key.clone(), c, found.date_ms))) {
        toast_action::<S>(
            k,
            "signin-toast-copy",
            "Copy",
            format!("Copy {who}'s code"),
            &crate::mail::commands::SIGNIN_COPY[0],
            ev,
        )
    } else {
        toast_action::<S>(
            k,
            OPEN_BUTTON,
            "Open link",
            format!("Open {who}'s sign-in link"),
            &crate::mail::commands::SIGNIN_OPEN[0],
            open_event(found),
        )
    };

    (format!("Sign-in: {spoken}"), k.interactive(body.on_press_tx(open_signins)), action)
}

/// A row's own inline sign-in action: "705 218 Copy" or "Sign in".
pub fn row_action<S: Host>(k: &Kit, mail: &Mail, t: &Summary) -> Option<El> {
    let f = mail.signin_of_row(&t.key)?;
    let i = theme::ink(k.dark);
    let (parts, ev, label): (Vec<El>, Event, String) = match &f.sign.code {
        Some(code) => (vec![text(words::shown(code)).font(CODE_ROW).color(i.text), text("Copy").font(weight(ty::META, 520.0)).color(i.muted)], copy_event(&f)?, format!("Copy {}'s code", f.sign.service)),
        None => {
            // No page opens from a row unasked, and there's no room for the question here: the mail
            // opens, and its link is in it.
            let words = "Open email";
            (vec![text(words).font(weight(ty::META, 560.0)).color(i.text)], Event::Glance(Act::SignIn(f.key.clone(), None)), format!("{words}: {}", title(&f.sign)))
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
pub(crate) mod tests {
    use super::*;
    use inbox_api::{Answer, Card, Count, ListPage, Row, Section, SignInFacts, Summary};
    use inbox_core::views::{HOME_NEEDS_YOU, HOME_UPDATES};
    use rune::{Cx, Env, Runtime};

    const NOW_MS: i64 = 1_700_000_000_000;

    /// Made-up mail that asks for a device code.
    pub(crate) const DEVICE_MAIL: &[(&str, &str)] = &[
        ("Verify your device", "Enter device code W3K9-QT2F to sign in."),
        ("Your Harbor device code", "Someone (hopefully you) is signing in on another device. Enter this code at https://harbor.example/device to finish:"),
        ("Sign in to Harbor", "Your code is W3K9-QT2F. Type it on your device."),
        ("Sign in to Harbor", "Your code is WDJB-MJHT. Type it on your device."),
        ("Sign in to Harbor", "Your code is 4829-KTXW. Type it on your device."),
        ("Sign in to Harbor", "Your code is 2048-1175. Type it on your device."),
        ("Sign in to Harbor", "Your device code is 482913."),
        ("Your Harbor code is 2048-1175", "Enter it on your device to sign in."),
        ("Sign in to Harbor", "Your code is *2048-1175*. Type it on your device."),
        ("Sign in to Harbor", "Your code is 4829\u{2013}1175. Type it on your device."),
    ];

    /// And mail whose code is the person's own, with the code.
    pub(crate) const CODE_MAIL: &[(&str, &str, &str)] = &[
        ("Your Harbor verification code", "Your verification code is 482913. It expires in 10 minutes.", "482913"),
        ("Please verify your device", "A sign in from a new device. Verification code: 482913", "482913"),
        ("Your Harbor verification code", "Your verification code is 482-913.", "482913"),
        ("Your Harbor verification code", "Your verification code is G-482913, for your new device.", "482913"),
        ("Your Harbor verification code", "Your verification code is K7Q2MX.", "K7Q2MX"),
        ("Please verify your device", "Verification code: 482913. You're signing in on a new device. \u{a9} 2019-2026 Harbor", "482913"),
        ("Please verify your device", "Verification code: 482913. A sign in from a new device. Request 4F2A-9B1C", "482913"),
    ];

    pub(crate) fn code_summary(id: &str, service: &str, code: &str, age_ms: i64, unread: bool) -> Summary {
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
            warning: None,
            signin: Some(SignInFacts { expires: Some(NOW_MS - age_ms + 10 * 60_000), code_to_copy: Some(code.into()), ..SignInFacts::default() }),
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
            warning: None,
            signin: Some(SignInFacts { link: Some(url.into()), expires: Some(NOW_MS - age_ms + 15 * 60_000), ..SignInFacts::default() }),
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
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: None,
        }
    }

    fn test_directory() -> inbox_api::DirectoryPage {
        inbox_api::DirectoryPage {
            repairing: false,
            network: inbox_api::NetworkPath::default(),
            download_anyway: false, leaves_replies: true,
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
            provider_inbox: None, needs_you: vec![],
            provider_starred: None,
            starred: Count::default(),
        }
    }

    pub(crate) fn test_mail() -> Mail {
        let clock = inbox_core::LocalClock::new(NOW_MS, 0);
        let mut mail = Mail::new(inbox_core::Settings::default(), clock, &std::collections::HashMap::new());
        let dir = test_directory();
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

    pub(crate) fn feed_signins(mail: &mut Mail, summaries: Vec<Summary>) {
        let clock = *mail.clock();
        feed_signins_at(mail, summaries, clock);
    }

    fn feed_signins_at(mail: &mut Mail, summaries: Vec<Summary>, clock: inbox_core::LocalClock) {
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

    /// Whoever types a device code signs somebody else's device in: such mail is mail like any other.
    #[test]
    fn a_device_code_has_no_copy_and_no_place_of_its_own() {
        let row = |subject: &str, preview: &str| {
            let mut s = code_summary("s-1", "Harbor", "482913", 60_000, true);
            (s.facts.subject, s.facts.preview) = (subject.into(), preview.into());
            s.signin = Some(SignInFacts { link: Some("https://harbor.example/device".into()), expires: None, ..SignInFacts::default() });
            s
        };
        for (subject, preview) in DEVICE_MAIL {
            let s = row(subject, preview);
            let mut mail = test_mail();
            feed_signins(&mut mail, vec![s.clone()]);
            assert!(mail.signins().is_empty() && mail.signin_of_row(&s.key).is_none(), "{subject} / {preview}");
            assert!(crate::mail::smart::of_row(&s).is_none(), "{subject} / {preview}");
        }
        // Said only past the preview: the engine has read all of it.
        for (subject, preview, _) in CODE_MAIL {
            let mut s = row(subject, preview);
            s.signin = Some(SignInFacts { device_code: true, ..SignInFacts::default() });
            assert!(crate::mail::signin::of_row(&s).is_none() && !matches!(crate::mail::smart::of_row(&s), Some(crate::mail::glance::Glance::Code(_))), "{subject} / {preview}");
        }
        for (subject, preview, code) in CODE_MAIL {
            let mut s = row(subject, preview);
            // Read from all of the message, or not at all: the preview alone can end inside the number.
            assert_eq!(crate::mail::signin::of_row(&s).and_then(|s| s.code), None, "{subject} / {preview}");
            assert!(!matches!(crate::mail::smart::of_row(&s), Some(crate::mail::glance::Glance::Code(_))), "{subject} / {preview}");
            s.signin = Some(SignInFacts { code_to_copy: crate::mail::glance::code(subject, preview), ..SignInFacts::default() });
            assert_eq!(crate::mail::signin::of_row(&s).and_then(|s| s.code).as_deref(), Some(*code), "{subject} / {preview}");
            assert!(matches!(crate::mail::smart::of_row(&s), Some(crate::mail::glance::Glance::Code(c)) if c.code == *code), "{subject} / {preview}");
        }
    }

    /// The text comes a moment after the row: Copy comes with it, and says the whole number.
    #[test]
    fn a_code_shows_once_all_of_its_message_is_here() {
        let mut mail = test_mail();
        let mut row = code_summary("s-1", "Harbor", "482913", 60_000, true);
        (row.facts.subject, row.facts.preview, row.signin) = ("Your Harbor sign-in code".into(), "Your verification code is 4829".into(), None);
        assert_eq!(crate::mail::glance::code(&row.facts.subject, &row.facts.preview).as_deref(), Some("4829"), "half a number, or this tests nothing");
        feed_signins(&mut mail, vec![row.clone()]);
        assert!(mail.signins().is_empty() && crate::mail::smart::fresh_code(&mail, &row).is_none());
        row.signin = Some(SignInFacts { code_to_copy: Some("482913".into()), ..SignInFacts::default() });
        feed_signins(&mut mail, vec![row.clone()]);
        assert_eq!(mail.signins().iter().map(|f| f.sign.code.as_deref()).collect::<Vec<_>>(), [Some("482913")]);
        assert_eq!(crate::mail::smart::fresh_code(&mail, &row).as_deref(), Some("482913"));
    }

    /// A security warning marked by the engine (even when its subject says "Sign in to Acme")
    /// does not appear under Sign-ins or in the toast, while a real sign-in code with security
    /// small print keeps its Copy offer.
    #[test]
    fn security_warning_hides_link_in_of_row_but_keeps_real_codes() {
        let mut mail = test_mail();
        let mut alert = code_summary("alert-1", "Acme", "000000", 60_000, true);
        (alert.facts.subject, alert.facts.preview) = ("Sign in to Acme".into(), "Sign in to Acme to review.".into());
        alert.signin = Some(SignInFacts { security_alert: true, ..SignInFacts::default() });
        assert_eq!(crate::mail::signin::of_row(&alert), None, "marked security warning must not be offered by of_row");
        feed_signins(&mut mail, vec![alert.clone()]);
        assert!(mail.signins().is_empty() && mail.signin_of_row(&alert.key).is_none());

        let mut code_with_security_footer = code_summary("code-footer-1", "Inkwell Notes", "482-917", 60_000, true);
        code_with_security_footer.facts.subject = "Your Inkwell sign-in code: 482-917".into();
        code_with_security_footer.facts.preview = "Enter this 6-digit code: 482-917. Security alert: Never share this code if you suspect unauthorized access.".into();
        code_with_security_footer.signin = Some(SignInFacts { code_to_copy: Some("482-917".into()), ..SignInFacts::default() });
        assert_eq!(crate::mail::signin::of_row(&code_with_security_footer).and_then(|s| s.code).as_deref(), Some("482-917"));
        feed_signins(&mut mail, vec![code_with_security_footer.clone()]);
        assert_eq!(mail.signins().iter().map(|f| f.sign.code.as_deref()).collect::<Vec<_>>(), [Some("482-917")]);

        // A real requested sign-in link with "Your new login link" / "stay signed in on this device" stays offered.
        let mut real_link = code_summary("real-link", "Harbor", "000000", 60_000, true);
        real_link.facts.subject = "Your new login link".into();
        real_link.facts.preview = "You'll stay signed in on this device for 30 days.".into();
        real_link.signin = Some(SignInFacts { link: Some("https://harbor.example/auth?t=1".into()), ..SignInFacts::default() });
        assert!(crate::mail::signin::of_row(&real_link).is_some_and(|s| s.link.is_some()));

        // A warning subject with a real code still keeps Copy in the app (only the quiet-hours notice is suppressed).
        let mut subj_warn_code = code_summary("warn-code", "Acme", "482913", 60_000, true);
        subj_warn_code.facts.subject = "Security alert".into();
        subj_warn_code.facts.preview = "The verification code 482913 was used on a new device in Oslo.".into();
        subj_warn_code.signin = Some(SignInFacts { code_to_copy: Some("482913".into()), ..SignInFacts::default() });
        assert_eq!(crate::mail::signin::of_row(&subj_warn_code).and_then(|s| s.code).as_deref(), Some("482913"));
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
        assert_eq!(signins_tab.count, 1);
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
        assert_eq!(updates_tab.count, 1, "Updates badge should exclude routed fresh sign-ins");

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

    /// What a sign-in says of its time is true at every moment, with nothing else happening: the
    /// window is woken when the words change, and draws them.
    #[test]
    fn a_countdown_is_true_in_an_idle_window() {
        // The mail's own time; none; and one longer than a code is offered for, which would be told
        // as the hour it's offered.
        for (says, stated) in [(" Expires in 10 minutes.", true), ("", false), (" Valid for 24 hours.", false)] {
            let mut mail = test_mail();
            let mut row = code_summary("s-1", "Kestrel Bank", "705218", 90_000, true);
            row.facts.preview = format!("Use verification code 705218 to sign in.{says}");
            row.signin = Some(SignInFacts { code_to_copy: Some("705218".into()), ..SignInFacts::default() });
            feed_signins(&mut mail, vec![row]);
            assert_eq!(mail.signins()[0].sign.stated, stated);
            let mut now = mail.clock().now_ms;
            let words = |mail: &Mail, at: i64| mail.signins().first().filter(|f| at < f.sign.ends).map(|f| when_words(&f.sign, f.date_ms, at));
            let mut due = mail.signin_tick(now);
            let mut steps = 0;
            while let Some(at) = due {
                let shown = words(&mail, now).expect("one is offered");
                assert!(at > now && at <= now + 60_000, "{at} after {now}");
                for t in [now + 1, at - 1] {
                    assert_eq!(words(&mail, t.max(now)).as_ref(), Some(&shown), "{stated}: until it's drawn again");
                }
                let before = mail.sight();
                due = mail.signin_tick(at);
                assert!(mail.sight() != before, "{stated}: drawn, after {shown:?}");
                assert_ne!(words(&mail, at), Some(shown));
                now = at;
                steps += 1;
            }
            assert!(steps > 5, "{stated}: {steps}");
            assert!(mail.signins().is_empty(), "and it goes when it ends");
            let before = mail.sight();
            assert_eq!(mail.signin_tick(now + 60_000), None);
            assert!(mail.sight() == before, "with none there is nothing to draw");
        }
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
        //    a) Never over an open mail, but for one that has just arrived.
        let _ = mail.step(Event::SetTab(HOME_NEEDS_YOU), 0.3);
        let _ = mail.step(Event::Activate(crate::mail::Item::Thread(s1.key.clone())), 0.4);
        assert!(mail.open_key().is_some());
        assert!(!toast_visible(&mail), "the reminder must not lie over the mail being read");
        let now = Instant::now();
        mail.trigger_signin_arrival_at(s1.key.clone(), now);
        assert!(toast_visible_at(&mail, now), "one that has just arrived shows there");
        let later = now + std::time::Duration::from_secs(9);
        assert!(mail.clear_expired_signin_arrival(later));
        assert!(!toast_visible_at(&mail, later), "and goes once it has been seen");
        let _ = mail.step(Event::Back, 0.45);
        assert!(!toast_visible(&mail), "nor beside the tab that counts them");

        //    b) In Search
        let _ = mail.step(Event::FindWith("invoice".to_owned()), 0.5);
        assert!(toast_visible(&mail), "toast must show in Search");
        let _ = mail.step(Event::FindClose, 0.55);

        //    c) In Settings
        let _ = mail.step(Event::OpenSettings, 0.6);
        assert!(!toast_visible(&mail), "the reminder must not stand over the Settings sheet");
        let now = Instant::now();
        mail.trigger_signin_arrival_at(s1.key.clone(), now);
        assert!(toast_visible_at(&mail, now), "a sign-in that has just arrived still shows there");
        let later = now + std::time::Duration::from_secs(9);
        assert!(mail.clear_expired_signin_arrival(later));
        assert!(!toast_visible_at(&mail, later), "and goes once it has been seen");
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
        fn stack_view(s: &ToastHost, cx: &mut Cx<ToastHost>) -> El {
            let settings = s.mail.settings();
            let look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
            let k = theme::kit(look);
            let region = (0.0, 900.0);
            let mut layer = Vec::new();
            layer.extend(notice::notice::<ToastHost>(&k, &s.mail, None, region, false));
            let lift = notice::height_for(&s.mail, region) + 8.0;
            layer.extend(toast_for::<ToastHost>(&s.mail, &k, region, lift));
            rune_kit::root(col().w(900.0).h(600.0), layer)
        }

        // Trigger a notice so both Undo/info notice and sign-in toast render simultaneously.
        let _ = mail.step(Event::Glance(Act::Copy("12345".into(), "Order")), 2.5);
        let mut rt = Runtime::new(ToastHost::new(mail), stack_view, (900.0, 600.0), Env::new(true, 1.0));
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

    struct ToastHost {
        mail: Mail,
        now: Instant,
        last_wake: Option<f64>,
    }

    impl ToastHost {
        fn new(mail: Mail) -> Self {
            Self { mail, now: Instant::now(), last_wake: None }
        }
    }

    impl Host for ToastHost {
        fn mail(&self) -> &Mail { &self.mail }
        fn send(&mut self, event: Event, tx: &mut Tx) {
            let _ = self.mail.step(event, 3.0);
            self.last_wake = tend_arrival(&mut self.mail, self.now, tx);
        }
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

    fn toast_only_view(s: &ToastHost, cx: &mut Cx<ToastHost>) -> El {
        let settings = s.mail.settings();
        let look = theme::begin(cx, true, &settings.theme, settings.accent, s.mail.clock());
        let k = theme::kit(look);
        let region = (0.0, 900.0);
        let mut layer = Vec::new();
        layer.extend(toast_for_at::<ToastHost>(&s.mail, &k, region, 0.0, s.now));
        rune_kit::root(col().w(900.0).h(600.0), layer)
    }

    fn click_key(rt: &mut Runtime<ToastHost>, key: &str, t: f64) {
        let rect = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("element `{key}` must be rendered"))
            .rect;
        let x = rect[0] + rect[2] * 0.5;
        let y = rect[1] + rect[3] * 0.5;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(t);
    }

    #[test]
    fn phase1_fresh_arrival_code_and_link_then_auto_reverts_to_phase2_after_8s() {
        use std::time::Duration;

        let mut mail = test_mail();
        let pre1 = code_summary("s-pre1", "Kestrel Bank", "705218", 120_000, true);
        let pre2 = link_summary("s-pre2", "Harbor", "https://harbor.example/auth?token=abc", 60_000);
        // Initial load (pre-existing sign-ins) does NOT fire Phase 1 arrival toast.
        feed_signins(&mut mail, vec![pre2.clone(), pre1.clone()]);
        assert!(mail.fresh_signin_arrival().is_none(), "initial load must rest in Phase 2");
        assert!(!toast_visible(&mail), "Phase 2 stays hidden while Inbox tabs show Sign-ins");

        // Brand-new code arrives while user is on Inbox `Needs you` -> Phase 1 Arrival!
        let arrived_code = code_summary("s-new-code", "GitHub", "482910", 5_000, true);
        feed_signins(&mut mail, vec![arrived_code.clone(), pre2.clone(), pre1.clone()]);
        let t0 = Instant::now();
        mail.trigger_signin_arrival_at(arrived_code.key.clone(), t0);

        // Phase 1 is visible even on Inbox `Needs you`, but hidden inside `Sign-ins` itself.
        assert!(matches!(toast_mode_at(&mail, t0), Some(ToastMode::Arrival { ref found, .. }) if found.key == arrived_code.key));
        let _ = mail.step(Event::SetTab(HOME_SIGNINS), 0.5);
        assert!(toast_mode_at(&mail, t0).is_none(), "Phase 1 must still hide inside Sign-ins tab itself");
        let _ = mail.step(Event::SetTab(HOME_NEEDS_YOU), 0.6);

        // Render Phase 1 code arrival toast: shows GitHub + 482 910 + Copy (not summary count).
        let mut host = ToastHost::new(mail);
        host.now = t0;
        let mut rt = Runtime::new(host, toast_only_view, (900.0, 600.0), Env::new(true, 1.0));
        rt.frame(1.0);
        let els = rt.elements();
        let service = els.iter().find(|e| e.key.as_deref() == Some("signin-toast-service")).expect("sender rendered");
        let code = els.iter().find(|e| e.key.as_deref() == Some("signin-toast-code")).expect("code rendered");
        let copy_btn = els.iter().find(|e| e.key.as_deref() == Some("signin-toast-copy")).expect("Copy button rendered");
        assert_eq!(service.text.as_deref(), Some("GitHub"));
        assert_eq!(code.text.as_deref(), Some("482 910"));
        assert!(els.iter().all(|e| e.key.as_deref() != Some("signin-toast-count")), "Phase 1 must not mash count with sender");
        assert!(copy_btn.rect[2] > 30.0);

        // Scheduling check: `fresh_signin_wake_clock` returns ~clock + 8s while active, and
        // `tend_arrival` schedules `tx.wake_at(...)` on the Rune Runtime (`wake_deadline`).
        rt.settle_all();
        rt.frame(2.0);
        let wake = rt.state.mail.fresh_signin_wake_clock(t0 + Duration::from_secs(1), 10.0).expect("wake scheduled");
        assert!(wake >= 17.0 && wake <= 17.1, "expected wake ~17.02s, got {wake}");
        let mut scheduled = None;
        let mut clock_now = 0.0;
        rt.update(|s, tx| {
            clock_now = tx.clock();
            scheduled = tend_arrival(&mut s.mail, t0 + Duration::from_secs(1), tx);
        });
        assert!(
            scheduled.is_some_and(|w| (w - (clock_now + 7.02)).abs() < 0.05),
            "tend_arrival must schedule tx.wake_at(~clock + 7s), got {scheduled:?} at clock {clock_now}"
        );
        rt.frame(0.01);
        assert!(
            rt.wake_deadline().is_some_and(|d| (d - scheduled.unwrap()).abs() < 0.05),
            "Runtime must record tx.wake_at deadline (got {:?}, expected {:?})",
            rt.wake_deadline(),
            scheduled
        );

        // After 8 seconds elapse: `tend_arrival` clears Phase 1 and reverts to Phase 2!
        let t_after = t0 + crate::mail::signin::ARRIVAL_WINDOW;
        let mut scheduled_after = Some(1.0);
        rt.update(|s, tx| {
            scheduled_after = tend_arrival(&mut s.mail, t_after, tx);
        });
        assert!(scheduled_after.is_none(), "no wake scheduled once 8s window expires");
        assert!(rt.state.mail.fresh_signin_arrival_at(t_after).is_none());
        assert!(toast_mode_at(&rt.state.mail, t_after).is_none(), "on Inbox Needs you, Phase 2 hides once 8s elapses");

        // Moving to a non-Inbox view shows Phase 2 Summary (`3 sign-ins`) cleanly!
        rt.update(|s, _tx| {
            let _ = s.mail.step(
                Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned()))),
                2.0,
            );
            s.now = t_after;
        });
        rt.frame(2.0);
        assert!(matches!(toast_mode_at(&rt.state.mail, t_after), Some(ToastMode::Summary { count: 3, all_codes: false, .. })));

        // Brand-new magic link arrival shows sender + "Sign-in link" + "Open link" (never vague "Open").
        let arrived_link = link_summary("s-new-link", "Linear", "https://linear.app/auth/magic?t=xyz", 1_000);
        let t1 = t_after + Duration::from_secs(1);
        rt.update(|s, _tx| {
            feed_signins(&mut s.mail, vec![arrived_link.clone(), arrived_code.clone(), pre2.clone(), pre1.clone()]);
            s.mail.trigger_signin_arrival_at(arrived_link.key.clone(), t1);
            s.now = t1;
        });
        rt.frame(3.0);
        let els = rt.elements();
        assert_eq!(els.iter().find(|e| e.key.as_deref() == Some("signin-toast-service")).and_then(|e| e.text.as_deref()), Some("Linear"));
        assert_eq!(els.iter().find(|e| e.key.as_deref() == Some("signin-toast-link")).and_then(|e| e.text.as_deref()), Some("Sign-in link"));
        let open_link = els.iter().find(|e| e.key.as_deref() == Some("signin-toast-open-link")).expect("Open link button rendered");
        assert!(els.iter().any(|e| e.text.as_deref() == Some("Open link")), "magic link action must say 'Open link', never vague 'Open'");
        assert!(open_link.rect[2] > 50.0);
    }

    /// "Didn't get it? Send again": the second code comes in the first one's conversation.
    /// A row comes before its email's text, and the engine reads a code only in the whole of it.
    #[test]
    fn a_code_that_comes_after_its_row_still_brings_the_card() {
        let mut mail = test_mail();
        feed_signins(&mut mail, vec![]);
        let row = |code: Option<&str>| {
            let mut s = code_summary("s-1", "Harbor", "482913", 60_000, true);
            s.signin = Some(SignInFacts { code: code.map(str::to_owned), ..SignInFacts::default() });
            s
        };
        let came = |mail: &mut Mail| mail.take_login_codes().into_iter().map(|c| c.code).collect::<Vec<_>>();
        feed_signins(&mut mail, vec![row(None)]);
        assert!(came(&mut mail).is_empty());
        feed_signins(&mut mail, vec![row(Some("482913"))]);
        assert_eq!(came(&mut mail), ["482913"]);
        feed_signins(&mut mail, vec![row(Some("482913"))]);
        assert!(came(&mut mail).is_empty(), "once");
        // What was here at the start stays quiet, whenever its text comes.
        let mut mail = test_mail();
        feed_signins(&mut mail, vec![row(None)]);
        feed_signins(&mut mail, vec![row(Some("482913"))]);
        assert!(came(&mut mail).is_empty());
    }

    /// An old one is no news: neither when its text comes after the list, nor with an account added now.
    #[test]
    fn an_old_code_that_is_found_late_did_not_just_arrive() {
        let quiet = |mail: &mut Mail| mail.take_login_codes().is_empty() && mail.fresh_signin_arrival().is_none();
        for code in [None, Some("482913")] {
            let whole = |age_ms: i64| {
                let mut s = code_summary("s-1", "Harbor", "482913", age_ms, true);
                // With a card's code, or only one to copy.
                s.signin = Some(SignInFacts { code: code.map(str::to_owned), code_to_copy: Some("482913".into()), ..SignInFacts::default() });
                s
            };
            // At the start its row says nothing of a code: that is all in the text.
            let mut row = whole(30_000);
            (row.facts.subject, row.facts.preview, row.signin) = ("Harbor".into(), String::new(), None);
            let mut mail = test_mail();
            feed_signins(&mut mail, vec![row]);
            assert!(mail.signins().is_empty(), "not known for one yet, or this tests nothing");
            feed_signins(&mut mail, vec![whole(30_000)]);
            assert_eq!(mail.signins().len(), 1, "it's offered in Sign-ins");
            assert!(quiet(&mut mail), "{code:?}: it was here at the start");

            // Not here at the start, and from before it.
            let mut mail = test_mail();
            feed_signins(&mut mail, vec![]);
            feed_signins(&mut mail, vec![whole(5 * 60_000)]);
            assert_eq!(mail.signins().len(), 1);
            assert!(quiet(&mut mail), "{code:?}: it came minutes before");
            // One that comes now is told of as ever.
            let mut mail = test_mail();
            feed_signins(&mut mail, vec![]);
            feed_signins(&mut mail, vec![whole(5_000)]);
            assert!(!quiet(&mut mail), "{code:?}");
        }
    }

    /// The app's clock stands still while nothing happens. The answer that brings a code has its own.
    #[test]
    fn a_code_after_a_long_rest_still_brings_the_card() {
        const REST: i64 = 20 * 60_000;
        let came = |mail: &mut Mail| mail.take_login_codes().into_iter().map(|c| c.code).collect::<Vec<_>>();
        let code = |account: &str, id: &str, at_ms: i64| {
            let mut s = code_summary(id, "Harbor", "482913", 0, true);
            (s.key, s.facts.account, s.facts.date) = (inbox_api::Key::new(account, id), account.into(), at_ms);
            s.signin = Some(SignInFacts { code: Some("482913".into()), code_to_copy: Some("482913".into()), ..SignInFacts::default() });
            s
        };
        let mut mail = test_mail();
        feed_signins(&mut mail, vec![]);
        let later = inbox_core::LocalClock { now_ms: mail.clock().now_ms + REST, ..*mail.clock() };
        feed_signins_at(&mut mail, vec![code("acct", "s-1", later.now_ms - 5_000)], later);
        assert_eq!(came(&mut mail), ["482913"]);
        assert_eq!(mail.clock().now_ms, later.now_ms);

        // An account added after such a rest brings its old codes along, and they are no news.
        let mut dir = test_directory();
        let mut more = dir.accounts[0].clone();
        more.info.id = "more".into();
        dir.accounts.push(more);
        dir.revision += 1;
        let _ = mail.answer(crate::mail::Req::Directory, Ok(Answer::Directory(dir)), 1.0);
        let last = inbox_core::LocalClock { now_ms: later.now_ms + REST, ..later };
        let old = code("more", "s-2", last.now_ms - 6 * 60_000);
        feed_signins_at(&mut mail, vec![old.clone()], last);
        assert!(came(&mut mail).is_empty() && mail.fresh_signin_arrival().is_none());
        feed_signins_at(&mut mail, vec![code("more", "s-3", last.now_ms - 1_000), old], last);
        assert_eq!(came(&mut mail).len(), 1, "one that comes now is");
    }

    /// "Send again" while mail is slow: both emails come in one go, and the newer one's text is here first.
    #[test]
    fn an_older_code_never_takes_the_newer_ones_place() {
        use crate::mail::login_card::Press;
        let row = |id: &str, code: Option<&str>, age_ms: i64| {
            let mut s = code_summary(id, "Harbor", code.unwrap_or("482913"), age_ms, true);
            s.signin = Some(SignInFacts { code: code.map(str::to_owned), ..SignInFacts::default() });
            s
        };
        let came = |mail: &mut Mail| {
            let cards = mail.take_login_codes();
            let codes: Vec<String> = cards.iter().map(|c| c.code.clone()).collect();
            mail.show_login_codes(|d| cards.into_iter().for_each(|c| _ = d.arrive(c, Instant::now())));
            codes
        };
        for used in [false, true] {
            let mut mail = test_mail();
            feed_signins(&mut mail, vec![]);
            feed_signins(&mut mail, vec![row("newer", None, 1_000), row("older", None, 3_000)]);
            assert!(came(&mut mail).is_empty());
            feed_signins(&mut mail, vec![row("newer", Some("222222"), 1_000), row("older", None, 3_000)]);
            assert_eq!(came(&mut mail), ["222222"]);
            if used {
                let _ = mail.step(Event::Glance(Act::Card(Press::Copy(0))), 1.0);
                let _ = mail.step(Event::Glance(Act::Card(Press::Done(0))), 1.1);
                assert!(mail.login_cards().is_empty());
            }
            feed_signins(&mut mail, vec![row("newer", Some("222222"), 1_000), row("older", Some("111111"), 3_000)]);
            assert!(came(&mut mail).is_empty(), "used: {used}");
            assert_eq!(mail.login_cards().cards().iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), if used { vec![] } else { vec!["222222"] });
            // Nor where its row comes with its text; and one that is newer still comes up.
            feed_signins(&mut mail, vec![row("oldest", Some("333333"), 4_000)]);
            assert!(came(&mut mail).is_empty(), "used: {used}");
            feed_signins(&mut mail, vec![row("newest", Some("444444"), 0)]);
            assert_eq!(came(&mut mail), ["444444"], "used: {used}");
        }
    }

    /// From the email to what's shown: it comes while something covers the window (Settings, Your iPhone), for
    /// longer than anything stays, on a card or in the small pill.
    #[test]
    fn a_code_that_comes_under_a_cover_shows_once_that_is_gone() {
        // (By the real clock: a card goes with its code.)
        let wall = inbox_core::time::now_ms();
        for sure in [true, false] {
            let mut mail = test_mail();
            let clock = inbox_core::LocalClock { now_ms: wall, ..*mail.clock() };
            feed_signins_at(&mut mail, vec![], clock);
            let t = Instant::now();
            mail.cover_login_cards(true, t);
            let mut row = code_summary("s-1", "Harbor", "482913", 1_000, true);
            row.facts.date = wall - 1_000;
            row.signin = Some(SignInFacts { code: sure.then(|| "482913".into()), code_to_copy: Some("482913".into()), expires: Some(wall + 600_000), ..SignInFacts::default() });
            feed_signins_at(&mut mail, vec![row], clock);
            // What the app does with those that are sure (`native::code_card::tend`).
            let cards = mail.take_login_codes();
            assert_eq!(cards.len(), usize::from(sure));
            if sure {
                mail.show_login_codes(|d| cards.into_iter().for_each(|c| _ = d.arrive(c, t)));
            }
            // Looked after as it goes on, and then not for a while, as with a window at rest.
            for s in [5, 20] {
                let now = t + std::time::Duration::from_secs(s);
                mail.cover_login_cards(true, now);
                let _ = mail.login_card_tick(now);
                assert!(!mail.clear_expired_signin_arrival(now), "sure: {sure}");
            }
            let seen = t + std::time::Duration::from_secs(63);
            mail.cover_login_cards(false, seen);
            let _ = mail.login_card_tick(seen);
            assert!(!mail.clear_expired_signin_arrival(seen), "sure: {sure}");
            let mode = toast_mode_at(&mail, seen);
            assert!(matches!((&mode, sure), (Some(ToastMode::Card), true) | (Some(ToastMode::Arrival { .. }), false)), "sure: {sure}: {mode:?}");
            // And then it goes as ever.
            let after = seen + std::time::Duration::from_secs(31);
            mail.cover_login_cards(false, after);
            let _ = mail.login_card_tick(after);
            let _ = mail.clear_expired_signin_arrival(after);
            assert!(!matches!(toast_mode_at(&mail, after), Some(ToastMode::Card | ToastMode::Arrival { .. })), "sure: {sure}");
        }
    }

    /// The same in the small pill, for codes that go on no card.
    #[test]
    fn an_older_code_never_takes_the_newer_ones_place_in_the_pill() {
        let row = |id: &str, code: &str, age_ms: i64| code_summary(id, "Harbor", code, age_ms, true);
        let shown = |mail: &Mail| mail.fresh_signin_arrival().map(|f| f.key.id);
        let mut mail = test_mail();
        feed_signins(&mut mail, vec![]);
        feed_signins(&mut mail, vec![row("newer", "222222", 1_000)]);
        assert!(mail.take_login_codes().is_empty(), "on no card, or this tests nothing");
        assert_eq!(shown(&mail).as_deref(), Some("newer"));
        feed_signins(&mut mail, vec![row("newer", "222222", 1_000), row("older", "111111", 60_000)]);
        assert_eq!(shown(&mail).as_deref(), Some("newer"));
        assert_eq!(mail.signins().len(), 2, "it's in Sign-ins all the same");
        // Another sender's, and a newer one, still come up.
        let mut other = row("other", "333333", 30_000);
        other.facts.sender_address = Some("login@kestrel.example".into());
        feed_signins(&mut mail, vec![row("newer", "222222", 1_000), other]);
        assert_eq!(shown(&mail).as_deref(), Some("other"));
        feed_signins(&mut mail, vec![row("newest", "444444", 0)]);
        assert_eq!(shown(&mail).as_deref(), Some("newest"));
    }

    /// An account is removed with its code still up, and added again later.
    #[test]
    fn an_account_that_is_removed_takes_its_codes_along() {
        let sure = |id: &str, code: &str, age_ms: i64| {
            let mut s = code_summary(id, "Harbor", code, age_ms, true);
            s.signin = Some(SignInFacts { code: Some(code.into()), ..SignInFacts::default() });
            s
        };
        let mut mail = test_mail();
        feed_signins(&mut mail, vec![]);
        feed_signins(&mut mail, vec![sure("s-1", "111111", 1_000)]);
        let cards = mail.take_login_codes();
        assert_eq!(cards.len(), 1);
        mail.show_login_codes(|d| cards.into_iter().for_each(|c| _ = d.arrive(c, Instant::now())));
        mail.forget_codes_of_gone_accounts();
        assert!(!mail.login_cards().is_empty() && !mail.account_is_gone("acct"), "it's still there");
        let dir = |revision: u64, with: bool| {
            let mut d = test_directory();
            d.accounts.retain(|_| with);
            d.revision = revision;
            Ok(Answer::Directory(d))
        };
        let mut repair = test_directory();
        (repair.accounts, repair.repairing, repair.revision) = (vec![], true, 2);
        let _ = mail.answer(crate::mail::Req::Directory, Ok(Answer::Directory(repair)), 1.0);
        mail.forget_codes_of_gone_accounts();
        assert!(!mail.login_cards().is_empty(), "nobody can say while the mailbox is repaired");
        let _ = mail.answer(crate::mail::Req::Directory, dir(3, false), 1.0);
        mail.forget_codes_of_gone_accounts();
        assert!(mail.login_cards().is_empty());
        // Added again: an older code than the one that was up counts for itself.
        let _ = mail.answer(crate::mail::Req::Directory, dir(4, true), 1.0);
        feed_signins(&mut mail, vec![]);
        feed_signins(&mut mail, vec![sure("s-2", "222222", 5_000)]);
        assert_eq!(mail.take_login_codes().iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["222222"]);
    }

    /// Switched off in Settings, or by another program: the cards in this window go at once.
    #[test]
    fn switched_off_the_cards_here_go() {
        use crate::mail::login_card::Card;
        let mut mail = test_mail();
        mail.set_login_cards(true, false);
        let card = Card::new(None, "Harbor".into(), Some("harbor.example".into()), None, "482913".into(), i64::MAX);
        mail.show_login_codes(|d| _ = d.arrive(card, Instant::now()));
        mail.set_login_cards(true, false);
        assert!(!mail.login_cards().is_empty());
        mail.set_login_cards(false, false);
        assert!(mail.login_cards().is_empty());
    }

    #[test]
    fn a_second_code_in_the_same_conversation_is_a_new_one() {
        use crate::mail::login_card::Press;
        let sure = |code: &str, age_ms: i64| {
            let mut row = code_summary("s-1", "Harbor", code, age_ms, true);
            row.signin.as_mut().expect("facts").code = Some(code.into());
            row
        };
        let mut mail = test_mail();
        feed_signins(&mut mail, Vec::new());
        let now = Instant::now();
        let came = |mail: &mut Mail| mail.take_login_codes().into_iter().map(|c| c.code).collect::<Vec<_>>();

        // The first, with its card still open when the second comes.
        feed_signins(&mut mail, vec![sure("111111", 90_000)]);
        let cards = mail.take_login_codes();
        assert_eq!(cards.len(), 1);
        mail.show_login_codes(|d| cards.into_iter().for_each(|c| _ = d.arrive(c, now)));
        feed_signins(&mut mail, vec![sure("222222", 60_000)]);
        let cards = mail.take_login_codes();
        assert_eq!(cards.iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["222222"]);
        mail.show_login_codes(|d| cards.into_iter().for_each(|c| _ = d.arrive(c, now)));
        assert_eq!(mail.login_cards().cards().iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), ["222222"], "it takes the first one's place");

        // Copied and marked Done, which takes the conversation out of the list: the third still comes.
        let _ = mail.step(Event::Glance(Act::Card(Press::Copy(0))), 1.0);
        assert!(mail.signins().is_empty());
        let _ = mail.step(Event::Glance(Act::Card(Press::Done(0))), 1.1);
        assert!(mail.login_cards().is_empty());
        feed_signins(&mut mail, vec![sure("222222", 60_000)]);
        assert!(came(&mut mail).is_empty() && mail.signins().is_empty(), "the used one isn't offered again");
        feed_signins(&mut mail, vec![sure("333333", 30_000)]);
        assert_eq!(came(&mut mail), ["333333"]);
        assert_eq!(mail.signins().len(), 1, "and it's in Sign-ins");

        // Closed with the X, it stays in Sign-ins; the fourth comes all the same.
        let _ = mail.step(Event::Glance(Act::DismissToast(vec![inbox_api::Key::new("acct", "s-1")])), 2.0);
        assert_eq!(mail.signins().len(), 1);
        feed_signins(&mut mail, vec![sure("444444", 5_000)]);
        assert_eq!(came(&mut mail), ["444444"]);
        assert_eq!(mail.toast_signins().len(), 1);
    }

    #[test]
    fn the_toast_moves_only_for_a_bar_it_would_meet() {
        let foot = 740.0;
        // Under a short conversation's bar there's room: it rests where it does everywhere.
        let pill = notice::HEIGHT;
        assert_eq!(over_bar(foot, pill, 600.0, 46.0), 0.0);
        // One that ends 4 points over it (a conversation at rest a little short of its end).
        assert_eq!(over_bar(foot, pill, foot - pill - 4.0 - 46.0, 46.0), 0.0);
        // The bar at the pane's foot, on one line and on two: over it, clear by the same air.
        for h in [46.0, 82.0] {
            let y = 748.0 - h;
            assert_eq!(foot - over_bar(foot, pill, y, h), y - CLEAR);
            // The card is taller, and its foot rests in the same place.
            assert_eq!(foot - over_bar(foot, 118.0, y, h), y - CLEAR);
        }
    }

    #[test]
    fn the_resting_pill_stays_off_a_message_being_written() {
        let mut mail = test_mail();
        feed_signins(&mut mail, vec![code_summary("s-1", "GitHub", "482910", 60_000, true), code_summary("s-2", "Kestrel Bank", "705218", 90_000, true)]);
        let _ = mail.step(
            Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned()))),
            0.5,
        );
        assert!(toast_visible(&mail), "over a list the reminder shows");

        // Its buttons stand where the pill does (it covered Send).
        let _ = mail.step(Event::Compose(crate::compose::Mode::New), 1.0);
        assert!(writing(&mail) && !toast_visible(&mail));
        // One that just came still shows.
        let t0 = Instant::now();
        mail.trigger_signin_arrival_at(inbox_api::Key::new("acct", "s-1"), t0);
        assert!(matches!(toast_mode_at(&mail, t0), Some(ToastMode::Arrival { .. })));
    }

    #[test]
    fn phase2_resting_summary_for_many_and_specific_for_single_and_navigation() {
        let mut mail = test_mail();
        let s1 = code_summary("s-1", "Kestrel Bank", "705218", 90_000, true);
        let s2 = code_summary("s-2", "GitHub", "482910", 60_000, true);
        let s3 = link_summary("s-3", "Harbor", "https://harbor.example/auth?token=abc", 30_000);

        // Startup with 3 mixed sign-ins (codes + magic link), viewed from Receipts & Records.
        feed_signins(&mut mail, vec![s3.clone(), s2.clone(), s1.clone()]);
        let _ = mail.step(
            Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned()))),
            0.5,
        );

        let mut rt = Runtime::new(ToastHost::new(mail), toast_only_view, (900.0, 600.0), Env::new(true, 1.0));
        rt.frame(1.0);
        let els = rt.elements();
        // Clean "3 sign-ins" summary with View cue, ZERO single-sender mashup or vague Open button!
        assert_eq!(els.iter().find(|e| e.key.as_deref() == Some("signin-toast-count")).and_then(|e| e.text.as_deref()), Some("3 sign-in emails"));
        assert!(els.iter().any(|e| e.key.as_deref() == Some("signin-toast-view")), "summary pill must show View chevron cue");
        assert!(els.iter().all(|e| e.key.as_deref() != Some("signin-toast-service")), "summary pill must NOT show a single sender name");
        assert!(els.iter().all(|e| e.key.as_deref() != Some("signin-toast-copy")), "summary pill must NOT show single Copy button");
        assert!(els.iter().all(|e| e.key.as_deref() != Some("signin-toast-open-link")), "summary pill must NOT show Open link button");
        assert!(els.iter().all(|e| e.text.as_deref() != Some("Open")), "summary pill must NEVER show vague 'Open'");
        assert!(els.iter().all(|e| e.text.as_deref() != Some("Harbor")), "summary pill must NOT mention Harbor");

        // Clicking the summary pill body navigates directly to the Sign-ins tab!
        click_key(&mut rt, "signin-toast-body", 1.2);
        assert!(rt.state.mail.in_signins_tab(), "clicking summary pill must navigate to Sign-ins tab");

        // All-codes summary (N = 2 codes) reads "2 sign-in codes".
        let mut mail_codes = test_mail();
        feed_signins(&mut mail_codes, vec![s2.clone(), s1.clone()]);
        let _ = mail_codes.step(
            Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned()))),
            0.5,
        );
        let mut rt_codes = Runtime::new(ToastHost::new(mail_codes), toast_only_view, (900.0, 600.0), Env::new(true, 1.0));
        rt_codes.frame(1.0);
        assert_eq!(
            rt_codes.elements().iter().find(|e| e.key.as_deref() == Some("signin-toast-count")).and_then(|e| e.text.as_deref()),
            Some("2 sign-in codes")
        );

        // N == 1 at rest (single code): unambiguous, so shows sender + code + Copy.
        let mut mail_one = test_mail();
        feed_signins(&mut mail_one, vec![s2.clone()]);
        let _ = mail_one.step(
            Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned()))),
            0.5,
        );
        let mut rt_one = Runtime::new(ToastHost::new(mail_one), toast_only_view, (900.0, 600.0), Env::new(true, 1.0));
        rt_one.frame(1.0);
        let els_one = rt_one.elements();
        assert_eq!(els_one.iter().find(|e| e.key.as_deref() == Some("signin-toast-service")).and_then(|e| e.text.as_deref()), Some("GitHub"));
        assert_eq!(els_one.iter().find(|e| e.key.as_deref() == Some("signin-toast-code")).and_then(|e| e.text.as_deref()), Some("482 910"));
        assert!(els_one.iter().any(|e| e.key.as_deref() == Some("signin-toast-copy")));

        // Clicking Copy copies the code, shows confirmation notice, and clears that sign-in!
        click_key(&mut rt_one, "signin-toast-copy", 1.2);
        assert!(rt_one.state.mail.signins().is_empty(), "clicking Copy consumes the single sign-in");
        assert!(matches!(rt_one.state.mail.notice(), crate::mail::Notice::Shown { .. }), "clicking Copy shows copied confirmation notice");

        // N == 1 at rest (single magic link): shows sender + "Sign-in link" + "Open link".
        let mut mail_link = test_mail();
        feed_signins(&mut mail_link, vec![s3.clone()]);
        let _ = mail_link.step(
            Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@bucket:records".to_owned()))),
            0.5,
        );
        let mut rt_link = Runtime::new(ToastHost::new(mail_link), toast_only_view, (900.0, 600.0), Env::new(true, 1.0));
        rt_link.frame(1.0);
        let els_link = rt_link.elements();
        assert_eq!(els_link.iter().find(|e| e.key.as_deref() == Some("signin-toast-service")).and_then(|e| e.text.as_deref()), Some("Harbor"));
        assert_eq!(els_link.iter().find(|e| e.key.as_deref() == Some("signin-toast-link")).and_then(|e| e.text.as_deref()), Some("Sign-in link"));
        assert!(els_link.iter().any(|e| e.key.as_deref() == Some("signin-toast-open-link")));
        assert!(els_link.iter().any(|e| e.text.as_deref() == Some("Open link")));
    }
}
