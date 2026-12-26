//! An IMAP account's page in Settings: the person's other addresses in the same mailbox. No mail
//! server lists them, so the ones the account's own mail shows are offered, for the person to say
//! which are theirs, and any other can be typed. Nothing is sent from one before that.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Checkbox, Kit};

use crate::accounts::{Accounts, Action, Field, Offered, OwnAddresses};
use crate::host::Host;
use crate::theme::Craft as _;
use crate::theme::{self, ty};
use crate::words as w;
use inbox_api::Account;

/// Whether an address can be taken off its account here: never the one it was added with.
pub fn can_remove(a: &Account, address: &str) -> bool {
    crate::compose::takes_addresses(a) && !a.info.address.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(address))
}

pub fn remove<S: Host>(k: &Kit, account: &str, address: &str) -> El {
    let (account, address) = (account.to_owned(), address.to_owned());
    super::accounts::quiet::<S>(k, &format!("own-address-remove-{}", address.to_lowercase()), w::OWN_ADDRESS_REMOVE, move |s, tx| {
        s.account(Action::AnswerAddresses { account: account.clone(), yes: vec![], no: vec![address.clone()] }, tx);
    })
}

/// Under the addresses the account sends from: the suggestions, and Add an address.
pub fn more<S: Host>(k: &Kit, accounts: &Accounts, a: &Account) -> Option<El> {
    if !crate::compose::takes_addresses(a) {
        return None;
    }
    let mut out = col().key("own-addresses").w_full();
    if accounts.own.account == a.info.id && !accounts.own.suggested.is_empty() {
        out = out.child(suggestions::<S>(k, &accounts.own));
    }
    Some(out.child(typed::<S>(k, accounts, &a.info.id)).children(crate::compose::is_icloud(a).then(|| row().w_full().px(12.0).child(icloud::<S>(k)))))
}

const NOTE_SHOW: &str = "own-addresses-note-show";
const NOTE_PUT_OFF: &str = "own-addresses-note-close";

/// Whether the focused element is one of the note's buttons.
pub fn note_holds(focused: &str) -> bool {
    matches!(focused, NOTE_SHOW | NOTE_PUT_OFF)
}

/// F6 with no notice up: the keys to the note's button, as to a notice's (`notice::reach`).
pub fn reach(accounts: &Accounts, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != rune::Key::Function(6) || ev.mods != rune::Mods::default() || !accounts.note_up.get() {
        return false;
    }
    tx.focus(NOTE_SHOW, true);
    true
}

/// The note that an account's mail names other addresses, over the foot of the list (`region`: its
/// left edge and width). It asks something, so it has no time of its own: it stands until Show or
/// its cross, and `lift` keeps it over a notice, which has its usual place and Undo with it. It
/// never takes the keys by itself. The layer stays when there's no note, so the note leaves with
/// its fade.
pub fn note<S: Host>(k: &Kit, accounts: &Accounts, dir: &crate::mail::dir::Dir, fits: bool, region: (f32, f32), lift: f32) -> El {
    use super::{notice, tooltip};
    use rune::{Spring, SpringPair, Transition, icon};
    let (x, w) = region;
    let layer = col().key("own-addresses-note-layer").role("region").label(w::OWN_ADDRESSES_ASK).absolute(x, 0.0).w(w).h_full().justify_end().items_center().pb(crate::shell::dock::notice_foot() + lift);
    let shown = accounts.note.as_ref().filter(|_| fits).and_then(|id| Some((id, dir.account(id)?, *accounts.found.get(id)?)));
    accounts.note_up.set(shown.is_some());
    let Some((id, a, n)) = shown else { return layer };
    let i = theme::ink(k.dark);
    let words = w::own_addresses_later(n, &a.info.name);
    let (show, put_off) = (id.clone(), id.clone());
    let close = row()
        .key(NOTE_PUT_OFF)
        .role("button")
        .label(w::OWN_ADDRESSES_PUT_OFF)
        .help(tooltip::unless_touch(w::OWN_ADDRESSES_PUT_OFF.to_owned()))
        .size(28.0, 28.0)
        .center()
        .radius(theme::depth::inner(notice::RADIUS, 6.0))
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&rune_kit::glyphs::CLOSE, 11.0).color(i.muted).group_color(i.text).a11y_hidden());
    let close = notice::pressed(close, move |s: &mut S, tx: &mut Tx| s.account(Action::PutOffAddresses(put_off.clone()), tx));
    let sheet = row()
        .key("own-addresses-note")
        .role("status")
        .label(words.clone())
        .max_w((w - 2.0 * theme::frame::inset()).clamp(160.0, 460.0))
        .min_h(notice::HEIGHT)
        .py(6.0)
        .pl(14.0)
        .pr(6.0)
        .gap(10.0)
        .center_y()
        .radius(notice::RADIUS)
        .fill(i.float)
        .border(1.0, i.edge)
        // In and out as a notice.
        .transition(Transition::asymmetric(Transition::offset(0.0, 4.0).combined(Transition::opacity()), Transition::opacity()).springs(SpringPair::new(Spring::new(0.12, 0.0), Spring::new(0.5, 0.0))))
        .instant_changes()
        .on_key(|s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            // Off it again, the note as it was: only its cross puts it away.
            if !matches!(ev.key, rune::Key::Escape | rune::Key::Function(6)) || ev.mods != rune::Mods::default() {
                return false;
            }
            tx.focus(notice::return_target(s.mail()), false);
            true
        })
        .child(icon(&crate::icons::INFO, 15.0).color(i.muted).a11y_hidden())
        .child(text(words).font(theme::weight(ty::CONTROL, 560.0)).color(i.text).wrap().max_lines(3).shrink().min_w(0.0).a11y_hidden())
        .child(
            row()
                .gap(2.0)
                .center_y()
                .child(notice::button::<S>(k, NOTE_SHOW, w::OWN_ADDRESSES_LOOK, None, move |s: &mut S, tx: &mut Tx| s.account(Action::ShowAddresses(show.clone()), tx)))
                .child(k.interactive(close)),
        );
    layer.child(k.elevate(sheet, &k.elevation.floating))
}

fn heading(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    text(w::OWN_ADDRESSES_ASK).key("own-addresses-ask").role("heading").font(ty::UI_MEDIUM).color(i.text)
}

fn seen(k: &Kit, s: &Offered, why: &str) -> El {
    let i = theme::ink(k.dark);
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(text(s.address.clone()).font(ty::UI).color(i.text).truncate().a11y_hidden())
        .child(text(why.to_owned()).font(ty::META).color(i.muted).wrap().max_lines(2).w_full().a11y_hidden())
}

/// The name an address is confirmed with: the one the person's own mail from it carries.
fn named(s: &Offered) -> inbox_api::mail::OwnAddress {
    inbox_api::mail::OwnAddress { address: s.address.clone(), name: Some(s.name.clone()).filter(|n| !n.trim().is_empty()) }
}

/// The addresses asked about, one row each: a tick (on for those they have sent from), what of the
/// mail they're in, and Not mine beside one that isn't ticked. The same list on the account's page and
/// as the last step of adding an account, there on the first run's page too; whoever draws it gives it
/// its frame, its words and its buttons (`answer`).
pub fn rows<S: Host>(k: &Kit, own: &OwnAddresses) -> Vec<El> {
    own.suggested
        .iter()
        .map(|s| {
            let on = own.ticked(s);
            let (pick, why) = (s.address.clone(), s.source.words());
            let tick = Checkbox::new(on)
                .on_toggle_tx(move |h: &mut S, tx: &mut Tx| h.account(Action::PickAddress(pick.clone()), tx))
                .build(&theme::box_kit(k))
                .key(format!("own-address-pick-{}", s.address))
                .label(format!("{}, {why}", s.address))
                .grow(1.0)
                .min_w(0.0)
                .min_h(40.0)
                .gap(10.0)
                .cursor(rune::Cursor::Pointer)
                .child(seen(k, s, &why));
            row().key(format!("own-address-{}", s.address)).w_full().gap(4.0).center_y().child(tick).children((!on).then(|| not_mine::<S>(k, &own.account, &s.address)))
        })
        .collect()
}

/// The one button's words and what it does: the ticked ones are theirs, and those the person unticked
/// themselves aren't. One they never touched stays to be asked about. None: nothing is ticked.
pub fn answer(own: &OwnAddresses) -> Option<(String, Action)> {
    let yes: Vec<_> = own.suggested.iter().filter(|s| own.ticked(s)).map(named).collect();
    let no = own.suggested.iter().filter(|s| own.picked.get(&s.address) == Some(&false)).map(|s| s.address.clone()).collect();
    (!yes.is_empty()).then(|| (w::own_addresses_add(yes.len()), Action::AnswerAddresses { account: own.account.clone(), yes, no }))
}

fn suggestions<S: Host>(k: &Kit, own: &OwnAddresses) -> El {
    let mut card = col().w_full().px(12.0).py(12.0).gap(6.0).radius(theme::craft::KEY).craft_well(k.dark).child(heading(k)).children(rows::<S>(k, own));
    if let Some((label, act)) = answer(own) {
        card = card.child(row().w_full().justify_end().child(super::accounts::strong::<S>(k, "own-addresses-add", &label, move |h, tx| h.account(act.clone(), tx))));
    }
    col().key("own-addresses-suggested").w_full().px(24.0).pt(8.0).pb(4.0).child(card)
}

fn not_mine<S: Host>(k: &Kit, account: &str, address: &str) -> El {
    let (account, address) = (account.to_owned(), address.to_owned());
    super::accounts::quiet::<S>(k, &format!("own-address-no-{address}"), w::OWN_ADDRESS_NO, move |h, tx| {
        h.account(Action::AnswerAddresses { account: account.clone(), yes: vec![], no: vec![address.clone()] }, tx);
    })
}

/// iCloud's own list of the aliases, in the browser: no mail names one that was never used.
pub fn icloud<S: Host>(k: &Kit) -> El {
    super::accounts::link::<S>(k, "own-addresses-icloud", w::OWN_ADDRESSES_ICLOUD, Action::OpenConsole("https://www.icloud.com/mail".to_owned()))
}

/// Add an address, which opens into its field.
pub fn typed<S: Host>(k: &Kit, accounts: &Accounts, account: &str) -> El {
    let i = theme::ink(k.dark);
    let own = &accounts.own;
    if !own.typing || own.account != account {
        return row().key("own-address-row").w_full().px(12.0).pt(2.0).child(super::accounts::quiet::<S>(k, "own-address-add", w::OWN_ADDRESS_ADD, |s, tx| s.account(Action::TypeAddress, tx)));
    }
    let (keep, key) = (account.to_owned(), account.to_owned());
    let field = rune::text_input(&accounts.form.own_address, ty::ROW)
        .key("own-address-field")
        .single_line()
        .w_full()
        .color(i.text)
        .placeholder("you@example.com", i.faint)
        .caret(i.text, k.selection())
        .label(w::OWN_ADDRESS_ADD)
        .spellcheck(false)
        .on_edit(|s: &mut S| s.form_edit(Field::OwnAddress))
        .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| match ev.key {
            rune::Key::Enter => {
                s.account(Action::KeepAddress(key.clone()), tx);
                true
            }
            rune::Key::Escape => {
                s.account(Action::CancelAddress, tx);
                true
            }
            _ => false,
        });
    let under = match own.problem {
        Some(why) => text(why).key("own-address-problem").role("status").font(ty::META).color(k.c.danger.fg).wrap().w_full(),
        None => text(w::OWN_ADDRESS_NOTE).key("own-address-note").font(ty::META).color(i.muted).wrap().w_full(),
    };
    col()
        .key("own-address-row")
        .w_full()
        .px(24.0)
        .pt(8.0)
        .gap(8.0)
        .child(col().w_full().px(12.0).py(10.0).radius(theme::craft::KEY).craft_well(k.dark).child(field))
        .child(under)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(el().grow(1.0))
                .child(super::accounts::quiet::<S>(k, "own-address-cancel", "Cancel", |s, tx| s.account(Action::CancelAddress, tx)))
                .child(super::accounts::strong::<S>(k, "own-address-keep", w::OWN_ADDRESS_YES, move |s, tx| s.account(Action::KeepAddress(keep.clone()), tx))),
        )
}
