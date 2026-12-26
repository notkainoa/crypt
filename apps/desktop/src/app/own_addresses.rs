//! An IMAP account's other addresses, on its page in Settings and in From.

use super::*;
use inbox_api::mail::SuggestedAddress;

const ICLOUD: &str = "jordan@icloud.example";
const OTHER: &str = "jordan@fieldnote.example";

/// The app on an iCloud account's page, with these addresses.
fn on_its_page(name: &str, all: &[&str]) -> (App, String) {
    let path = std::env::temp_dir().join(format!("inbox-own-{name}-{}", std::process::id()));
    let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
    app.step(Event::DismissNotice);
    app.step(Event::OpenSettings);
    app.mail.show_addresses(all.iter().map(|a| (*a).to_owned()).collect(), None);
    let id = app.mail.directory().accounts[0].info.id.clone();
    app.accounts.detail = Some(id.clone());
    app.accounts.own.account.clone_from(&id);
    (app, id)
}

/// Mail that only came to an address may be a list's or somebody else's: shown, not ticked, until
/// the person ticks it. (Ticked with the rest, one press sent from it.)
#[test]
fn only_an_address_they_sent_from_is_ticked_for_them() {
    let (mut app, _) = on_its_page("ticked", &[ICLOUD]);
    let s = |address: &str, sent| crate::accounts::Offered::found(SuggestedAddress { address: address.into(), name: String::new(), sent, received: 9 }, false);
    app.accounts.own.suggested = vec![s(OTHER, 1), s("orders@fieldnote.example", 0)];
    let ticked = |app: &App| app.accounts.own.suggested.iter().map(|x| app.accounts.own.ticked(x)).collect::<Vec<_>>();
    assert_eq!(ticked(&app), [true, false]);
    app.accounts.own.picked.insert("orders@fieldnote.example".into(), true);
    app.accounts.own.picked.insert(OTHER.into(), false);
    assert_eq!(ticked(&app), [false, true]);
}

#[test]
fn an_address_that_is_not_taken_is_said_on_the_page() {
    let (mut app, id) = on_its_page("said", &[ICLOUD]);
    app.account_answer(Pending::OwnAddress(id.clone()), 1, Err(Fault::Storage));
    let (account, line) = app.accounts.not_done.clone().expect("on the page");
    assert_eq!(account, id);
    assert!(line.starts_with(crate::words::OWN_ADDRESS_NOT_SAVED), "{line}");
}

#[test]
fn a_typed_address_is_whole_and_new() {
    use crate::compose::own_address_problem as problem;
    let (app, id) = on_its_page("typed", &[ICLOUD, OTHER]);
    let dir = app.mail.directory();
    for bad in ["", "jordan", "jordan@", "@fieldnote.example", "a@b", "a@b@c.example", "a b@c.example", "Jo <a@c.example>", "a@c.example, d@c.example"] {
        assert_eq!(problem(dir, &id, bad), Some(crate::words::OWN_ADDRESS_WHOLE), "{bad}");
    }
    assert_eq!(problem(dir, &id, "Jordan@Fieldnote.example"), Some(crate::words::OWN_ADDRESS_HERE));
    assert_eq!(problem(dir, &id, "hello@fieldnote.example"), None);
}

/// A draft from an address since taken off the account says so; another is never put in its place.
#[test]
fn from_lists_what_is_confirmed_and_says_what_is_gone() {
    use crate::compose::{own_addresses_of, unusable};
    let (app, id) = on_its_page("from", &[ICLOUD, OTHER]);
    let dir = app.mail.directory();
    assert_eq!(unusable(dir, &id, OTHER), None);
    assert_eq!(unusable(dir, &id, "gone@fieldnote.example"), Some("notConfirmed"));
    let own = own_addresses_of(dir, &id);
    assert!(own.contains(&ICLOUD.to_owned()) && own.contains(&OTHER.to_owned()));
}

/// An address that is an account of its own here stays that account's, and one two accounts have is on
/// each one's page, so that it can be taken off there.
#[test]
fn another_accounts_address_is_not_taken_and_a_shared_one_is_shown_on_both() {
    use crate::compose::{identities, own_address_problem as problem};
    let (mut app, id) = on_its_page("shared", &[ICLOUD, OTHER]);
    let mut second = app.mail.directory().accounts[0].clone();
    second.info.id = "second".into();
    second.info.name = "Fieldnote".into();
    second.info.address = Some("jordan@work.example".into());
    second.info.owner = "jordan@work.example".into();
    second.identities[0].address = "jordan@work.example".into();
    app.mail.directory_mut().accounts.push(second);
    let dir = app.mail.directory();
    assert_eq!(problem(dir, &id, "Jordan@Work.example"), Some(crate::words::OWN_ADDRESS_ELSEWHERE));
    let shown = |only| identities(dir, only).into_iter().map(|(a, x, _)| (a, x)).collect::<Vec<_>>();
    assert_eq!(shown(Some("second")), [("second".to_owned(), "jordan@work.example".to_owned()), ("second".to_owned(), OTHER.to_owned())]);
    assert_eq!(shown(None).iter().filter(|(_, x)| x == OTHER).count(), 1, "and once where it's about the address");
}

/// Gmail with an app password sends from the sign-in address whatever From says: nothing is asked there.
#[test]
fn gmail_with_an_app_password_is_not_asked_for_others() {
    let (mut app, _) = on_its_page("gmail", &[ICLOUD]);
    let takes = |app: &App| crate::compose::takes_addresses(&app.mail.directory().accounts[0]);
    assert!(takes(&app));
    app.mail.directory_mut().accounts[0].server = Some("imap.gmail.com".into());
    assert!(!takes(&app));
}

/// What the person is told when their server put another address on a message: once for each time.
#[test]
fn a_from_the_server_replaced_is_told_once() {
    let (mut app, _) = on_its_page("replaced", &[ICLOUD, OTHER]);
    app.step(Event::CloseOverlay);
    let fact = |at| inbox_api::mail::IdentityFact { address: OTHER.into(), unusable: None, checked_ms: Some(at), passed: Some(false), why: Some("rewritten".into()) };
    let told = |app: &mut App, at| {
        app.step(Event::DismissNotice);
        app.mail.directory_mut().accounts[0].identity_facts = vec![fact(at)];
        app.tell_rewritten(1.0);
        matches!(app.mail.notice(), crate::mail::Notice::Shown { text, .. } if text.contains(OTHER))
    };
    let now = app.began_ms;
    assert!(!told(&mut app, now - 1), "from before this start: on the account's page");
    assert!(told(&mut app, now + 1));
    assert!(!told(&mut app, now + 1));
    assert!(told(&mut app, now + 2));
}

/// The warning is about what the server did to a message from this address of this account: not another
/// account's of the same name, and not a test that failed for another reason.
#[test]
fn the_warning_is_about_the_one_address_the_server_replaced() {
    let (mut app, id) = on_its_page("whose", &[ICLOUD, OTHER]);
    let mut second = app.mail.directory().accounts[0].clone();
    second.info.id = "second".into();
    app.mail.directory_mut().accounts.push(second);
    let fact = |why: &str| inbox_api::mail::IdentityFact { address: OTHER.into(), unusable: None, checked_ms: Some(5), passed: Some(false), why: Some(why.into()) };
    app.mail.directory_mut().accounts[0].identity_facts = vec![fact("did not arrive")];
    assert_eq!(crate::compose::rewritten(app.mail.directory()), []);
    app.mail.directory_mut().accounts[0].identity_facts = vec![fact("rewritten")];
    assert_eq!(crate::compose::rewritten(app.mail.directory()), [(id, OTHER.to_owned(), 5)]);
}

/// Refused once, it can still be chosen (the provider may allow it by now), and says so.
#[test]
fn a_refused_address_says_so_and_stays() {
    let (mut app, id) = on_its_page("refused", &[ICLOUD, OTHER]);
    app.mail.directory_mut().accounts[0].identity_facts = vec![inbox_api::mail::IdentityFact { address: OTHER.into(), unusable: None, checked_ms: Some(5), passed: Some(false), why: Some("refused".into()) }];
    let dir = app.mail.directory();
    assert!(crate::compose::refused_before(dir, &id, "Jordan@fieldnote.example") && !crate::compose::refused_before(dir, &id, ICLOUD));
    assert_eq!(crate::compose::unusable(dir, &id, OTHER), None);
    assert_eq!(crate::compose::rewritten(dir), [], "the server put no other in its place");
    assert_eq!(crate::words::identity_check_failed(Some("refused")), crate::words::FROM_REFUSED_BEFORE);
}

/// One line for an iCloud account just added whose mail names no other address; nothing for another
/// provider's, or for an account that was here before.
#[test]
fn only_a_new_icloud_account_without_others_says_where_to_add_them() {
    let said = |name: &str, server: &str, new: bool| {
        let (mut app, id) = on_its_page(name, &[ICLOUD]);
        app.step(Event::CloseOverlay);
        app.coached = true;
        super::addresses_note::past_its_codes(&mut app);
        app.mail.directory_mut().accounts[0].server = Some(server.into());
        if new {
            app.added_now.push(id.clone());
        }
        app.late_addresses(id, &[]);
        app.addresses_tick();
        matches!(app.mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::OWN_ADDRESSES_ICLOUD_NONE)
    };
    assert!(said("none-icloud", "imap.mail.me.com", true));
    assert!(!said("none-before", "imap.mail.me.com", false));
    assert!(!said("none-other", "mail.fieldnote.example", true));
}

/// Google's own list, Gmail with an app password and Microsoft's: never looked at for the note.
#[test]
fn the_note_is_for_accounts_that_take_addresses() {
    let looked = |name: &str, kind: &str, server: &str| {
        let (mut app, id) = on_its_page(name, &[ICLOUD]);
        let a = &mut app.mail.directory_mut().accounts[0];
        (a.info.kind, a.server, a.backfill) = (kind.into(), Some(server.into()), inbox_api::BackfillState::Complete);
        app.addresses_tick();
        app.ask_looked.contains_key(&id)
    };
    assert!(looked("looks-icloud", "imap", "imap.mail.me.com"));
    for (name, kind, server) in [("looks-google", "google", "gmail.googleapis.com"), ("looks-gmail", "imap", "imap.gmail.com"), ("looks-ms", "microsoft", "outlook.office365.com")] {
        assert!(!looked(name, kind, server), "{name}");
    }
}

/// Listed for a moment before its outgoing server is saved, a new account isn't taken for one that
/// can't send: the next list says so, and it's asked about on its sheet.
#[test]
fn a_new_account_waits_for_the_list_that_has_its_outgoing_server() {
    let (mut app, _) = on_its_page("half-listed", &[ICLOUD]);
    app.step(Event::CloseOverlay);
    app.step(Event::AddAccount);
    app.accounts.form.out_server = TextEdit::new("smtp.mail.me.com");
    app.accounts.added = Some(crate::accounts::Added { known: vec![], google: false, name: None, by_address: false, since: Instant::now(), shown: false });
    app.mail.directory_mut().accounts[0].rights.can_send = false;
    app.added_tick();
    assert!(app.accounts.added.as_ref().is_some_and(|a| !a.shown) && app.accounts.asking.is_none());
    app.mail.directory_mut().accounts[0].rights.can_send = true;
    app.added_tick();
    assert!(app.accounts.asking.is_some());
}

/// Opened by hand with nothing left to ask, the account's page ends its note.
#[test]
fn an_empty_page_ends_the_note() {
    let (mut app, id) = on_its_page("empty-page", &[ICLOUD]);
    app.accounts.found.insert(id.clone(), 2);
    app.accounts.note = Some(id.clone());
    app.account_answer(Pending::SuggestedAddresses(id), 1, Ok(Answer::SuggestedAddresses(vec![])));
    assert!(app.accounts.note.is_none() && app.accounts.found.is_empty());
}
