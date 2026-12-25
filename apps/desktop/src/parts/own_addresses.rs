//! An IMAP account's page in Settings: the person's other addresses in the same mailbox. No mail
//! server lists them, so the ones the account's own mail shows are offered, for the person to say
//! which are theirs, and any other can be typed. Nothing is sent from one before that.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Checkbox, Kit};

use crate::accounts::{Accounts, Action, Field};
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
        out = out.child(suggestions::<S>(k, accounts, a));
    }
    Some(out.child(typed::<S>(k, accounts, a)))
}

fn heading(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    text(w::OWN_ADDRESSES_ASK).key("own-addresses-ask").role("heading").font(ty::UI_MEDIUM).color(i.text)
}

fn seen(k: &Kit, s: &inbox_api::mail::SuggestedAddress) -> El {
    let i = theme::ink(k.dark);
    col()
        .grow(1.0)
        .min_w(0.0)
        .gap(1.0)
        .child(text(s.address.clone()).font(ty::UI).color(i.text).truncate().a11y_hidden())
        .child(text(w::own_address_seen(s.sent, s.received)).font(ty::META).color(i.muted).truncate().a11y_hidden())
}

/// The name an address is confirmed with: the one the person's own mail from it carries.
fn named(s: &inbox_api::mail::SuggestedAddress) -> inbox_api::mail::OwnAddress {
    inbox_api::mail::OwnAddress { address: s.address.clone(), name: Some(s.name.clone()).filter(|n| !n.trim().is_empty()) }
}

/// The likely ones ticked, one button for all: the usual answer is one press. One the person
/// unticks themselves is answered with the rest (it isn't theirs); one they never touched stays.
fn suggestions<S: Host>(k: &Kit, accounts: &Accounts, a: &Account) -> El {
    let own = &accounts.own;
    let mut card = col().w_full().px(12.0).py(12.0).gap(6.0).radius(theme::craft::KEY).craft_well(k.dark).child(heading(k));
    for s in &own.suggested {
        let on = own.ticked(s);
        let pick = s.address.clone();
        let tick = Checkbox::new(on)
            .on_toggle_tx(move |h: &mut S, tx: &mut Tx| h.account(Action::PickAddress(pick.clone()), tx))
            .build(&theme::box_kit(k))
            .key(format!("own-address-pick-{}", s.address))
            .label(format!("{}, {}", s.address, w::own_address_seen(s.sent, s.received)))
            .grow(1.0)
            .min_w(0.0)
            .min_h(40.0)
            .gap(10.0)
            .cursor(rune::Cursor::Pointer)
            .child(seen(k, s));
        card = card.child(row().key(format!("own-address-{}", s.address)).w_full().gap(4.0).center_y().child(tick).children((!on).then(|| not_mine::<S>(k, a, &s.address))));
    }
    let yes: Vec<_> = own.suggested.iter().filter(|s| own.ticked(s)).map(named).collect();
    if !yes.is_empty() {
        let no: Vec<String> = own.suggested.iter().filter(|s| own.picked.get(&s.address) == Some(&false)).map(|s| s.address.clone()).collect();
        let (account, label) = (a.info.id.clone(), w::own_addresses_add(yes.len()));
        card = card.child(row().w_full().justify_end().child(super::accounts::strong::<S>(k, "own-addresses-add", &label, move |h, tx| {
            h.account(Action::AnswerAddresses { account: account.clone(), yes: yes.clone(), no: no.clone() }, tx);
        })));
    }
    col().key("own-addresses-suggested").w_full().px(24.0).pt(8.0).pb(4.0).child(card)
}

fn not_mine<S: Host>(k: &Kit, a: &Account, address: &str) -> El {
    let (account, address) = (a.info.id.clone(), address.to_owned());
    super::accounts::quiet::<S>(k, &format!("own-address-no-{address}"), w::OWN_ADDRESS_NO, move |h, tx| {
        h.account(Action::AnswerAddresses { account: account.clone(), yes: vec![], no: vec![address.clone()] }, tx);
    })
}

/// Add an address, which opens into its field.
fn typed<S: Host>(k: &Kit, accounts: &Accounts, a: &Account) -> El {
    let i = theme::ink(k.dark);
    let own = &accounts.own;
    if !own.typing || own.account != a.info.id {
        return row().key("own-address-row").w_full().px(12.0).pt(2.0).child(super::accounts::quiet::<S>(k, "own-address-add", w::OWN_ADDRESS_ADD, |s, tx| s.account(Action::TypeAddress, tx)));
    }
    let (keep, key) = (a.info.id.clone(), a.info.id.clone());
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
