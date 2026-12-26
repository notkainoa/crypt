//! Settings › Servers: this Mac and the others, adding and joining one, and Remote access under them
//! (`parts::remote`). Rows in the Accounts pattern; `crate::servers` has the state and the words' facts.

use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};

use super::remote::{line, on_off};
use super::settings::setting;
use crate::host::Host;
use crate::mail::Mail;
use crate::servers::{Act, Joining, Row, Servers, plan_line, removing, spaced};
use crate::theme::{self, ty, weight};
use crate::theme::Craft as _;
use crate::words as w;

/// A quiet text button; `strong` fills it, `danger` makes it the one red thing.
fn button<S: Host>(k: &Kit, key: &str, label: &str, strong: bool, danger: bool, enabled: bool, act: Act) -> El {
    let i = theme::ink(k.dark);
    let (fill, ink) = match (strong, danger) {
        (_, true) => (Some(k.c.danger.icon), Color::WHITE),
        (true, false) => (Some(i.chip), i.text),
        (false, false) => (None, i.text),
    };
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(enabled)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(if strong || danger { ty::UI_MEDIUM } else { ty::UI }).color(ink).a11y_hidden());
    if let Some(f) = fill {
        b = if strong && !danger { b.craft_key(k.dark) } else { b.fill(f).press_scale(theme::craft::TRAVEL) };
    }
    if !enabled {
        return b.disabled(true).layer_opacity(0.5);
    }
    k.interactive(b).on_press_tx(move |s: &mut S, tx: &mut Tx| s.servers_act(act.clone(), tx))
}

/// A Mac's words: its name, and a line for each thing true of it.
fn mac_words(k: &Kit, name: &str, lines: impl Iterator<Item = (String, bool)>) -> El {
    let i = theme::ink(k.dark);
    let mut words = col().key("words").grow(1.0).min_w(0.0).gap(2.0).child(text(name.to_owned()).font(weight(ty::CONTROL, 520.0)).color(i.text).truncate());
    for (n, (t, act)) in lines.enumerate() {
        words = words.child(text(t).key(format!("line-{n}")).font(ty::META).color(if act { k.c.danger.fg } else { i.muted }).wrap().w_full().role("status"));
    }
    words
}

fn mac_row(key: String, name: &str, words: El, actions: El) -> El {
    let mut r = row().key(key).role("group").label(name.to_owned()).w_full().min_h(60.0).px(12.0).py(10.0).gap(12.0).items_start().radius(10.0).motion(theme::motion::STANDARD);
    r = if theme::frame::phone() { r.child(words.child(row().w_full().ml(-12.0).flex_wrap().child(actions))) } else { r.child(words).child(actions) };
    r
}

/// The Macs, and the ways to add one.
pub fn macs<S: Host>(k: &Kit, mail: &Mail, servers: &Servers) -> El {
    let i = theme::ink(k.dark);
    let account = |id: &str| mail.directory().account(id).map_or_else(|| id.to_owned(), |a| a.info.name.clone());
    let mut c = col().key("servers-macs").w_full();
    // This Mac's key or copy isn't one to be with others: said, with the way to join again.
    if let Some(word) = &servers.off {
        let again = matches!(word.as_str(), "other_computer" | "unreadable");
        c = c.child(line("servers-off").child(text(w::refused(word)).font(ty::UI).color(if again { k.c.danger.fg } else { i.muted }).role("status").wrap().shrink()));
        return if again { c.child(invitation::<S>(k, servers)) } else { c };
    }
    let Some(view) = &servers.view else { return c };
    let mut list = col().key("servers-list").w_full().px(12.0).gap(2.0);
    for r in servers.rows(&account, mail.clock()) {
        list = list.child(if r.this { this_mac::<S>(k, servers, &r) } else { other_mac::<S>(k, servers, &r, view, &account) });
    }
    // Macs that offer themselves, and those being connected.
    for p in servers.offers.pairings.iter().filter(|p| p.incoming && p.state == inbox_api::mesh::PairingState::Waiting) {
        let Some(code) = &p.code else { continue };
        let words = mac_words(k, &p.name, [(w::fill(w::PAIRING_THERE, &[("mac", &p.name)]), false)].into_iter()).child(code_line(k, code));
        let actions = row()
            .gap(6.0)
            .center_y()
            .child(button::<S>(k, "pairing-no", "Cancel", false, false, true, Act::Answer(p.id.clone(), false)))
            .child(button::<S>(k, "pairing-yes", w::CONNECT, true, false, true, Act::Answer(p.id.clone(), true)).label(format!("Connect {}", p.name)));
        list = list.child(mac_row(format!("pairing-{}", p.id), &p.name, words, actions));
    }
    if let Some(p) = &servers.asked {
        let words = match &p.code {
            Some(code) => mac_words(k, &p.name, [(w::fill(w::PAIRING_HERE, &[("mac", &p.name)]), false)].into_iter()).child(code_line(k, code)),
            None => mac_words(k, &p.name, std::iter::empty()),
        };
        // Joined only when this Mac's person, too, has seen the same code and pressed Join.
        let actions = row()
            .gap(6.0)
            .center_y()
            .child(button::<S>(k, "asked-cancel", "Cancel", false, false, true, Act::Answer(p.id.clone(), false)))
            .children(p.code.is_some().then(|| button::<S>(k, "asked-join", if servers.join_asked { "Joining…" } else { "Join" }, true, false, !servers.join_asked, Act::JoinAsked).label(format!("Join {}", p.name))));
        list = list.child(mac_row(format!("asked-{}", p.id), &p.name, words, actions));
    }
    // A Mac already joined can still be on the server's list of offers for a moment (names are one
    // a Mac among the Macs).
    let joined = |name: &str| view.servers.iter().any(|s| s.name == name && s.state != inbox_api::mesh::ServerState::Removed);
    for o in servers.offers.offers.iter().filter(|o| servers.asked.as_ref().is_none_or(|p| p.name != o.name) && !joined(&o.name)) {
        let going = servers.connecting.as_deref() == Some(o.id.as_str());
        let act = button::<S>(k, "connect", if going { "Connecting…" } else { w::CONNECT }, true, false, !going && servers.asked.is_none(), Act::Connect(o.id.clone())).label(format!("Connect {}", o.name));
        list = list.child(mac_row(format!("offer-{}", o.id), &o.name, mac_words(k, &o.name, std::iter::empty()).justify_center().min_h(30.0), act));
    }
    c = c.child(list);
    c = c.child(invitation::<S>(k, servers));
    if let Some(p) = &servers.problem {
        c = c.child(line("servers-problem").child(text(p.clone()).font(ty::UI).color(k.c.danger.fg).role("alert").wrap().shrink()));
    }
    c.child(row().key("servers-rule").w_full().px(24.0).pt(10.0).pb(6.0).child(el().w_full().h(1.0).fill(i.rule)).a11y_hidden())
}

/// The short code, as both Macs show it.
fn code_line(k: &Kit, code: &str) -> El {
    let i = theme::ink(k.dark);
    text(spaced(code)).key("code").font(weight(ty::ROW, 620.0).lh(22.0)).color(i.text).label(code.chars().map(String::from).collect::<Vec<_>>().join(" ")).selectable(true)
}

fn this_mac<S: Host>(k: &Kit, servers: &Servers, r: &Row) -> El {
    let i = theme::ink(k.dark);
    let removed = r.lines.iter().any(|(_, act)| *act);
    let words = match &servers.renaming {
        // Its name in place, as an account's is renamed: Enter keeps it, Escape the one it had.
        Some(edit) => {
            let field = rune::text_input(edit, weight(ty::CONTROL, 520.0))
                .key("mac-name-field")
                .single_line()
                .w(240.0)
                .color(i.text)
                .caret(i.text, k.selection())
                .label("Name for this Mac".to_owned())
                .on_edit(|s: &mut S| s.mac_name_edit())
                .on_input_key(|s: &mut S, key: &rune::KeyEvent, tx: &mut Tx| match key.key {
                    rune::Key::Enter => {
                        s.servers_act(Act::Named, tx);
                        true
                    }
                    rune::Key::Escape => {
                        s.servers_act(Act::Cancel, tx);
                        true
                    }
                    _ => false,
                });
            col().key("words").grow(1.0).min_w(0.0).gap(2.0).child(row().gap(6.0).center_y().child(text("This Mac ·").font(weight(ty::CONTROL, 520.0)).color(i.text)).child(field)).children(r.lines.iter().enumerate().map(|(n, (t, act))| text(t.clone()).key(format!("line-{n}")).font(ty::META).color(if *act { k.c.danger.fg } else { i.muted }).wrap().w_full()))
        }
        None => mac_words(k, &r.name, r.lines.iter().cloned()),
    };
    let rename = (!removed && servers.renaming.is_none()).then(|| button::<S>(k, "mac-rename", "Rename", false, false, true, Act::Rename).label("Rename this Mac".to_owned()));
    let mut c = col().key(format!("mac-{}", r.id)).w_full().child(mac_row("this-mac".to_owned(), &r.name, words, row().children(rename)));
    if removed {
        return c;
    }
    let at = servers.reaches();
    c = c.child(
        row()
            .key("reach")
            .w_full()
            .min_h(30.0)
            .px(12.0)
            .mt(-8.0)
            .gap(12.0)
            .center_y()
            .child(text(w::reachable(at.tailnet, at.lan)).font(ty::META).color(i.muted).wrap().grow(1.0).shrink())
            .child(button::<S>(k, "reach-change", "Change", false, false, true, Act::ReachOpen).expanded(servers.reach_open)),
    );
    if servers.reach_open {
        use inbox_api::mesh::Reach;
        let choice = |key: &str, label: &'static str, on: bool, then: fn(Reach, bool) -> Reach| row().ml(-12.0).mr(-12.0).child(setting(k, key, label, on_off::<S>(k, label, on, move |s: &mut S, on, tx: &mut Tx| s.servers_act(Act::Reach(then(at, on)), tx))));
        c = c.child(choice("reach-tailnet", w::YOUR_TAILNET, at.tailnet, |r, on| Reach { tailnet: on, ..r })).child(choice("reach-lan", w::LOCAL_NETWORK, at.lan, |r, on| Reach { lan: on, ..r }));
    }
    c
}

fn other_mac<S: Host>(k: &Kit, servers: &Servers, r: &Row, view: &inbox_api::mesh::MeshView, account: &dyn Fn(&str) -> String) -> El {
    let confirming = servers.confirm.as_deref() == Some(r.id.as_str());
    let going = servers.removing.contains(&r.id);
    let i = theme::ink(k.dark);
    let words = if confirming { mac_words(k, &r.name, removing(view, &servers.leaving, &r.id, account).into_iter().map(|t| (t, false))) } else { mac_words(k, &r.name, r.lines.iter().cloned()) };
    let actions = if confirming {
        row()
            .key("confirm")
            .gap(6.0)
            .center_y()
            .motion(theme::motion::STANDARD)
            .child(button::<S>(k, "cancel-remove", "Cancel", false, false, true, Act::Cancel))
            .child(button::<S>(k, "confirm-remove", "Remove", false, true, true, Act::Remove(r.id.clone())).label(format!("Remove {}", r.name)))
    } else if going {
        row().h(30.0).center_y().child(text("Removing").font(ty::UI).color(i.muted).role("status"))
    } else {
        row()
            .key("actions")
            .gap(2.0)
            .center_y()
            .motion(theme::motion::STANDARD)
            .children(r.sign_in.clone().map(|a| button::<S>(k, "sign-in", w::SIGN_IN, true, false, true, Act::SignIn(a.clone())).label(format!("Sign in to {}", account(&a)))))
            .child(button::<S>(k, "remove", "Remove", false, false, true, Act::AskRemove(r.id.clone())).label(format!("Remove {}", r.name)))
    };
    let mut line = mac_row(format!("mac-{}", r.id), &r.name, words, actions);
    if confirming {
        line = line.fill(k.alpha(k.c.danger.icon, if k.dark { 0.14 } else { 0.08 }));
    }
    line
}

/// "Add a Mac…" and "Join another Mac", then the invitation with the time it has left.
fn invitation<S: Host>(k: &Kit, servers: &Servers) -> El {
    let i = theme::ink(k.dark);
    let live = servers.invitation.as_ref().filter(|v| v.left() > 0);
    let label = match (&servers.invitation, servers.making) {
        (_, true) => w::MAKING_INVITATION,
        (None, _) => w::ADD_A_MAC,
        _ => w::NEW_INVITATION,
    };
    let mut c = col().key("servers-invite").w_full().child(
        row()
            .w_full()
            .min_h(48.0)
            .px(24.0)
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(el().grow(1.0))
            .child(button::<S>(k, "join", w::JOIN_A_MAC, false, false, true, Act::Join))
            .child(button::<S>(k, "invite", label, true, false, !servers.making, Act::Invite)),
    );
    if servers.invitation.is_some() && live.is_none() {
        return c.child(line("invitation-expired").child(text(w::INVITATION_EXPIRED).font(ty::UI).color(i.muted).role("status")));
    }
    let Some(v) = live else { return c };
    c = c.child(
        col()
            .key("invitation")
            .w_full()
            .px(24.0)
            .pt(4.0)
            .pb(14.0)
            .gap(8.0)
            .child(text(w::ADD_A_MAC_HOW).font(ty::UI).color(i.muted).wrap().w_full())
            .child(text(v.text.clone()).key("invitation-text").font(ty::UI).color(i.text).wrap_anywhere().w_full().selectable(true))
            .child(row().gap(12.0).center_y().child(button::<S>(k, "invitation-copy", if servers.copied { "Copied" } else { "Copy" }, true, false, true, Act::CopyInvite).label(if servers.copied { "Copied" } else { "Copy the invitation" })).child(text(w::time_left(v.left())).key("invitation-left").font(ty::UI).color(i.muted))),
    );
    c
}

/// The sheet's name while a Mac is being joined.
pub fn joining_title(j: &Joining) -> String {
    j.preview.as_ref().map_or_else(|| w::JOIN_A_MAC.to_owned(), |p| w::join_question(&p.server.name))
}

/// Joining: the invitation, then what it would do, an account a line.
pub fn joining<S: Host>(k: &Kit, mail: &Mail, servers: &Servers, j: &Joining) -> El {
    let i = theme::ink(k.dark);
    let mut c = col().key("joining").w_full().pt(8.0).pb(16.0);
    let problem = j.problem.as_ref().map(|p| line("joining-problem").pt(6.0).child(text(p.clone()).font(ty::UI).color(k.c.danger.fg).role("alert").wrap().shrink()));
    let Some(p) = &j.preview else {
        let field = TextInput::new(&servers.field)
            .label(w::INVITATION_FIELD.to_owned())
            .width(None)
            .invalid(j.problem.is_some())
            .disabled(j.busy)
            .on_edit(|s: &mut S| s.invite_edit())
            .on_key(super::settings::field_escape::<S>)
            .on_submit(|s: &mut S, tx: &mut Tx| s.servers_act(Act::Continue, tx))
            .build(k)
            .key("invite-field")
            .w_full();
        c = c.child(col().w_full().px(24.0).pt(8.0).gap(6.0).child(text(w::INVITATION_FIELD).font(ty::CONTROL).color(i.text).a11y_hidden()).child(field)).children(problem);
        return c.child(feet().child(button::<S>(k, "join-continue", if j.busy { "Checking…" } else { "Continue" }, true, false, !j.busy, Act::Continue)));
    };
    let account = |id: &str| mail.directory().account(id).map_or_else(|| id.to_owned(), |a| a.info.name.clone());
    let mac = &p.server.name;
    // Only copies of the other Mac's: what this Mac has is the demo, or nothing.
    let bare = p.plan.iter().all(|l| l.problem.is_none() && l.action == inbox_api::mesh::PlanAction::CopyHere) && mail.directory().demo();
    if bare || p.plan.is_empty() {
        c = c.child(line("plan-all").min_h(44.0).child(text(w::join_shows(mac)).font(ty::CONTROL).color(i.text).wrap().shrink()));
    }
    for l in p.plan.iter().filter(|_| !bare) {
        let theirs = j.theirs.contains(&l.account);
        let (words, stops) = plan_line(l, mac, &account, theirs);
        let choose = (l.problem == Some(inbox_api::mesh::PlanProblem::OtherName)).then(|| {
            let label = if theirs { "Undo".to_owned() } else { w::fill("Use {mac}'s", &[("mac", mac)]) };
            button::<S>(k, "use-theirs", &label, !theirs, false, !j.busy, Act::UseTheirs(l.account.clone()))
        });
        c = c.child(
            row()
                .key(format!("plan-{}", l.account))
                .w_full()
                .min_h(44.0)
                .px(24.0)
                .py(6.0)
                .gap(12.0)
                .center_y()
                .child(text(words).font(ty::CONTROL).color(if stops { k.c.danger.fg } else { i.text }).wrap().grow(1.0).shrink().min_w(0.0))
                .children(choose),
        );
    }
    c = c.children(problem);
    c.child(
        feet()
            .child(button::<S>(k, "join-cancel", "Cancel", false, false, !j.busy, Act::Cancel))
            .child(button::<S>(k, "join-confirm", if j.busy { "Joining…" } else { "Join" }, true, false, !j.busy && j.can(), Act::Confirm).label(w::fill("Join {mac}", &[("mac", mac)]))),
    )
}

fn feet() -> El {
    row().key("joining-foot").w_full().min_h(48.0).px(24.0).pt(8.0).gap(8.0).center_y().justify_end()
}

/// The devices that aren't this service's own to list: those another Mac connected.
pub fn also<S: Host>(k: &Kit, servers: &Servers, listed: &[crate::remote::Device]) -> Vec<El> {
    let i = theme::ink(k.dark);
    let Some(v) = &servers.view else { return Vec::new() };
    v.devices
        .iter()
        .filter(|d| d.removed_ms.is_none() && !listed.iter().any(|x| x.id == d.id) && servers.device.as_deref() != Some(d.id.as_str()))
        .filter(|d| v.servers.iter().any(|s| s.id == d.added_by && s.state != inbox_api::mesh::ServerState::Removed))
        .map(|d| {
            let by = servers.connected_by(&d.id).map_or_else(String::new, |m| w::connected_by(&m, ""));
            let label = if by.is_empty() { d.name.clone() } else { format!("{}, {by}", d.name) };
            row()
                .key(format!("device-{}", d.id))
                .role("listitem")
                .label(label)
                .w_full()
                .min_h(48.0)
                .px(24.0)
                .gap(12.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(d.name.clone()).font(ty::CONTROL).color(i.text).truncate().a11y_hidden())
                        .child(text(by).font(ty::META).color(i.muted).truncate().a11y_hidden()),
                )
                .child(super::remote::button::<S>(k, &format!("device-{}-remove", d.id), w::SIGN_OUT, false, crate::remote::Act::Remove(d.id.clone())).label(format!("Sign out {}", d.name)))
        })
        .collect()
}
