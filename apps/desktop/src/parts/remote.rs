//! Settings › Remote access: the page, in the settings sheet's own style (`crate::remote` makes
//! the calls).

use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::Kit;

use super::settings::{heading, setting};
use crate::host::Host;
use crate::mail::Mail;
use crate::remote::{Act, Copied, Remote, State};
use crate::servers::Servers;
use crate::theme::{self, ty};
use crate::theme::Craft as _;
use crate::words as w;

/// An on or off choice, and a field's width on this page: its labels are sentences.
const CHOICE_W: f32 = 160.0;
/// A QR module's side, in points, and the quiet zone round the code, in modules.
const MODULE: f32 = 4.0;
const QUIET: usize = 4;

pub(super) fn button<S: Host>(k: &Kit, key: &str, label: &str, strong: bool, act: Act) -> El {
    let i = theme::ink(k.dark);
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(if strong { ty::UI_MEDIUM } else { ty::UI }).color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.remote_act(act.clone(), tx));
    if strong {
        b = b.craft_key(k.dark);
    }
    k.interactive(b)
}

pub(super) fn on_off<S: Host>(k: &Kit, label: &str, on: bool, pick: impl Fn(&mut S, bool, &mut Tx) + Clone + 'static) -> El {
    let choice = theme::Segmented::new(&["On", "Off"], Some(usize::from(!on))).label(label.to_owned()).width(Some(CHOICE_W)).on_pick(move |s: &mut S, n: usize, tx: &mut Tx| pick(s, n == 0, tx));
    // An arrow key passing by never opens the mail to the internet.
    if label == w::REMOTE_ACCESS { choice.picked_by_pressing() } else { choice }.build(k)
}

pub(super) fn line(key: &str) -> El {
    row().key(key.to_owned()).w_full().min_h(30.0).px(24.0).pb(6.0).gap(12.0).center_y()
}

/// The page's name: in a browser it's Remote access alone, the Macs being the Mac's own page's.
pub fn page_name() -> &'static str {
    if cfg!(target_arch = "wasm32") { w::REMOTE_ACCESS } else { w::SERVERS }
}

/// The settings sheet's row that opens the page.
pub fn row_in_settings<S: Host>(k: &Kit, remote: &Remote) -> Option<El> {
    if !remote.available {
        return None;
    }
    let i = theme::ink(k.dark);
    let open = row()
        .key("remote-open")
        .role("button")
        .label(page_name())
        .w_full()
        .h(48.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(page_name()).font(ty::CONTROL).color(i.text).grow(1.0).a11y_hidden())
        .child(rune::icon(&crate::icons::CHEVRON_RIGHT, 12.0).color(i.faint).a11y_hidden())
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.remote_act(Act::Open, tx));
    Some(row().w_full().px(12.0).child(k.interactive(open)))
}

/// This browser's session, at the settings' foot.
pub fn sign_out<S: Host>(k: &Kit, remote: &Remote) -> El {
    let problem = remote.problem.as_ref().map(|p| line("sign-out-problem").child(text(p.clone()).font(ty::UI).color(k.c.danger.fg).role("alert").wrap().shrink()));
    col().w_full().child(setting(k, "sign-out", w::THIS_BROWSER, button::<S>(k, "sign-out-button", w::SIGN_OUT, true, Act::SignOut))).children(problem)
}

/// The page in a browser, with what a device may do: where remote access is, a link for another
/// device, and the devices. The choice, the password and the rest are the Mac's own.
fn device_page<S: Host>(k: &Kit, mail: &Mail, remote: &Remote) -> El {
    let i = theme::ink(k.dark);
    let mut c = col().key("remote-body").w_full().pt(8.0).pb(16.0);
    if let Some(url) = remote.access.as_ref().filter(|a| a.standing() == State::On).and_then(|a| a.url.clone()) {
        let copied = remote.copied == Some(Copied::Address);
        c = c.child(
            line("remote-line")
                .child(text(url).key("remote-address").font(ty::UI).color(i.text).truncate().grow(1.0).min_w(0.0).shrink().selectable(true))
                .child(button::<S>(k, "remote-copy", if copied { "Copied" } else { "Copy" }, false, Act::CopyAddress).label(if copied { "Copied" } else { "Copy the address" })),
        );
    }
    // A page on the Mac itself can't add a device (the service refuses its session): the app's
    // own window does.
    c = c.children(remote.pairs.then(|| pairing::<S>(k, remote))).child(devices::<S>(k, mail, remote, &Servers::default()));
    if let Some(p) = &remote.problem {
        c = c.child(line("remote-problem").pt(8.0).child(text(p.clone()).font(ty::UI).color(k.c.danger.fg).role("alert").wrap().shrink()));
    }
    c
}

pub fn page<S: Host>(k: &Kit, mail: &Mail, remote: &Remote, servers: &Servers) -> El {
    if cfg!(target_arch = "wasm32") {
        return device_page::<S>(k, mail, remote);
    }
    let i = theme::ink(k.dark);
    let mut c = col().key("remote-body").w_full().pt(8.0).pb(16.0);
    // No service this run: why, and nothing of it to set.
    if let Some(why) = &remote.failed {
        return c.child(line("remote-no-service").child(text(w::service_failed(why)).font(ty::UI).color(i.muted).wrap().shrink().role("status")));
    }

    c = c.child(super::servers::macs::<S>(k, mail, servers));

    // Remote access: the choice, the one fact, and how it stands.
    let access = remote.access.as_ref();
    let on = remote.wanted.unwrap_or_else(|| access.is_some_and(|a| a.enabled));
    c = c.child(setting(k, "remote-access", w::REMOTE_ACCESS, on_off::<S>(k, w::REMOTE_ACCESS, on, |s, on, tx| s.remote_act(Act::Access(on), tx))));
    c = c.child(line("remote-fact").child(text(w::REMOTE_FACT).font(ty::UI).color(i.muted).wrap().shrink()));
    let state = match (remote.wanted, access) {
        (Some(true), _) => State::Connecting,
        (Some(false), _) | (None, None) => State::Off,
        (None, Some(a)) => a.standing(),
    };
    // What it met, while it tries again (not a failure it stopped at, nor one from before the press).
    let trouble = remote.wanted.is_none().then(|| access.and_then(|a| a.reason.clone())).flatten();
    let status = |t: String, color: Color| text(t).key("remote-state").font(ty::UI).color(color).role("status").wrap().shrink();
    match state {
        State::Off => {}
        State::SettingUp => c = c.child(line("remote-line").child(status(w::setting_up(remote.setting_up.map_or(0, |t| t.elapsed().as_secs()), trouble.as_deref()), i.muted))),
        State::Connecting => c = c.child(line("remote-line").child(status(w::connecting(trouble.as_deref()), i.muted))),
        State::Failed => {
            let why = access.and_then(|a| a.reason.clone()).unwrap_or_default();
            c = c.child(line("remote-line").child(status(w::remote_failed(&why), k.c.danger.fg).grow(1.0)).child(button::<S>(k, "remote-again", "Try again", true, Act::Access(true))));
        }
        State::On => {
            if let Some(url) = access.and_then(|a| a.url.clone()) {
                let copied = remote.copied == Some(Copied::Address);
                c = c.child(
                    line("remote-line")
                        .child(text(url).key("remote-address").font(ty::UI).color(i.text).truncate().grow(1.0).min_w(0.0).shrink().selectable(true))
                        .child(button::<S>(k, "remote-copy", if copied { "Copied" } else { "Copy" }, false, Act::CopyAddress).label(if copied { "Copied" } else { "Copy the address" })),
                );
            }
        }
    }

    c = c.child(pairing::<S>(k, remote));
    c = c.child(password::<S>(k, remote));
    c = c.child(devices::<S>(k, mail, remote, servers));
    if let Some(p) = &remote.problem {
        c = c.child(line("remote-problem").pt(8.0).child(text(p.clone()).font(ty::UI).color(k.c.danger.fg).role("alert").wrap().shrink()));
    }
    c
}

fn to_iphone<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("remote-to-iphone")
        .role("button")
        .label("Connect your iPhone or iPad")
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text("Connect").font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(crate::mail::Event::OpenSettingsAt("settings-phone"), tx));
    k.interactive(b.craft_key(k.dark))
}

/// "Connect a browser": its button, then the link as a code and an address, with the time left.
fn pairing<S: Host>(k: &Kit, remote: &Remote) -> El {
    let i = theme::ink(k.dark);
    let live = remote.pairing.as_ref().filter(|p| p.left() > 0);
    let label = match (&remote.pairing, remote.making) {
        (_, true) => w::MAKING_LINK,
        (None, _) => w::MAKE_LINK,
        _ => w::NEW_LINK,
    };
    let mut c = col().key("remote-pair").w_full();
    // A phone's way is a page of its own; the link here is for a browser.
    if !cfg!(target_arch = "wasm32") {
        c = c.child(setting(k, "remote-iphone", "Your iPhone or iPad", to_iphone::<S>(k)));
    }
    c = c.child(setting(k, "remote-connect", w::CONNECT_DEVICE, button::<S>(k, "remote-make", label, true, Act::Pair)));
    if remote.pairing.is_some() && live.is_none() {
        return c.child(line("remote-expired").child(text(w::LINK_EXPIRED).font(ty::UI).color(i.muted).role("status")));
    }
    let Some(p) = live else { return c };
    let copied = remote.copied == Some(Copied::Link);
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .children(p.code.is_none().then(|| text(w::LINK_HERE_ONLY).key("remote-link-here").font(ty::UI).color(i.muted).wrap().w_full()))
        .child(text(p.url.clone()).key("remote-link").font(ty::UI).color(i.text).wrap_anywhere().w_full().selectable(true))
        .child(row().gap(12.0).center_y().child(button::<S>(k, "remote-link-copy", if copied { "Copied" } else { "Copy" }, true, Act::CopyLink).label(if copied { "Copied" } else { "Copy the link" })).child(text(w::time_left(p.left())).key("remote-left").font(ty::UI).color(i.muted)));
    c = c.child(row().key("remote-link-row").w_full().px(24.0).pt(4.0).pb(14.0).gap(18.0).items_start().children(p.code.as_ref().map(code)).child(words));
    c
}

/// Flat black on white, whatever the theme: a camera reads it.
fn code(c: &crate::remote::Code) -> El {
    let side = (c.side + 2 * QUIET) as f32 * MODULE;
    let at = |n: usize| (n + QUIET) as f32 * MODULE;
    let mut q = el().key("remote-code").role("img").label(w::CODE_LABEL).w(side).h(side).min_w(side).fill(Color::WHITE);
    for &(x, y, n) in &c.runs {
        q = q.child(el().absolute(at(x), at(y)).w(n as f32 * MODULE).h(MODULE).fill(Color::BLACK));
    }
    q
}

fn password<S: Host>(k: &Kit, remote: &Remote) -> El {
    let i = theme::ink(k.dark);
    let value = |t: &str| text(t.to_owned()).font(ty::UI).color(i.text).truncate().shrink().min_w(0.0);
    let mut c = col().key("remote-password").w_full();
    c = c.child(setting(k, "remote-username", "Username", value("inbox").selectable(true)));
    let shown = remote.shown.then_some(remote.password.as_deref()).flatten();
    let copied = remote.copied == Some(Copied::Password);
    let controls = row()
        .gap(2.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .children(shown.is_none().then(|| text("••••••").font(ty::UI).color(i.text).max_lines(1).key("remote-password-hidden").label("Hidden")))
        .child(el().w(8.0))
        .child(button::<S>(k, "remote-show", if remote.shown { "Hide" } else { "Show" }, false, Act::ShowPassword(!remote.shown)))
        .child(button::<S>(k, "remote-password-copy", if copied { "Copied" } else { "Copy" }, false, Act::CopyPassword).label(if copied { "Copied" } else { "Copy the password" }))
        .child(button::<S>(k, "remote-password-new", w::NEW_PASSWORD, false, Act::NewPassword));
    c = c.child(setting(k, "remote-password-row", "Password", controls));
    // Whole, on a line of its own: 32 letters don't fit beside its buttons.
    if let Some(p) = shown {
        c = c.child(line("remote-password-line").child(text(p.to_owned()).key("remote-password-value").font(ty::CONTROL).color(i.text).wrap_anywhere().shrink().selectable(true)));
    }
    if remote.confirming {
        c = c.child(
            line("remote-confirm")
                .child(text(w::NEW_PASSWORD_ASK).font(ty::UI).color(i.text).role("alert").wrap().grow(1.0).shrink())
                .child(button::<S>(k, "remote-confirm-no", "Cancel", false, Act::CancelPassword))
                .child(button::<S>(k, "remote-confirm-yes", w::NEW_PASSWORD, true, Act::ConfirmPassword)),
        );
    }
    c
}

fn devices<S: Host>(k: &Kit, mail: &Mail, remote: &Remote, servers: &Servers) -> El {
    let i = theme::ink(k.dark);
    let c = col().key("remote-devices").w_full();
    let Some(list) = &remote.devices else { return c };
    let also = super::servers::also::<S>(k, servers, list);
    // This app's own way to the other Macs isn't a device to sign out.
    let list: Vec<&crate::remote::Device> = list.iter().filter(|d| servers.device.as_deref() != Some(d.id.as_str())).collect();
    if list.is_empty() && also.is_empty() {
        return c.child(setting(k, "remote-no-devices", "Devices", text("None yet").font(ty::UI).color(i.muted)));
    }
    let mut out = col().key("remote-device-list").w_full().role("list");
    for d in list {
        let going = remote.removing.contains(&d.id);
        let seen = if d.current { w::THIS_BROWSER.to_owned() } else { d.seen_ms.map(|ms| w::last_seen(ms, mail.clock())).unwrap_or_default() };
        // With other Macs, the Mac that connected it.
        let seen = match servers.connected_by(&d.id) {
            Some(mac) if !d.current => w::connected_by(&mac, &seen),
            _ => seen,
        };
        let mut line = row().key(format!("device-{}", d.id)).role("listitem").label(format!("{}, {seen}", d.name)).w_full().min_h(48.0).px(24.0).gap(12.0).center_y().child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(d.name.clone()).font(ty::CONTROL).color(i.text).truncate().a11y_hidden())
                .child(text(seen).font(ty::META).color(i.muted).truncate().a11y_hidden()),
        );
        line = line.child(if d.current {
            button::<S>(k, "device-sign-out", w::SIGN_OUT, false, Act::SignOut)
        } else if going {
            text("Signing out").font(ty::UI).color(i.muted)
        } else if !remote.signs_out {
            // Another device is signed out from the Mac itself.
            el()
        } else {
            button::<S>(k, &format!("device-{}-remove", d.id), w::SIGN_OUT, false, Act::Remove(d.id.clone())).label(format!("Sign out {}", d.name))
        });
        out = out.child(line);
    }
    c.child(heading(k, "remote-devices-heading", "Devices")).child(out.children(also))
}
