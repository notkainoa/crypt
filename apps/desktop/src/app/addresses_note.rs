//! The standing note about an account's other addresses, in the whole window on the demo's mail.

use super::questions::Ran;
use super::*;
use crate::mail::Item;

const NOTE: &str = "own-addresses-note";

/// Past the card that says a sign-in code has come, which the note waits for: the demo's codes are read a
/// moment after their rows, and count as new then.
pub(super) fn past_its_codes(app: &mut App) {
    let until = Instant::now() + Duration::from_secs(20);
    while !app.mail.signins().iter().any(|f| f.sign.code.is_some()) && Instant::now() < until {
        app.settle(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(2));
    }
    app.mail.clear_expired_signin_arrival(Instant::now() + Duration::from_secs(60));
}

/// The window with what was found in this many of the demo's accounts, and the first asked about.
fn noted(name: &str, accounts: usize) -> (Ran, Vec<String>) {
    let mut ran = Ran::new(name);
    past_its_codes(&mut ran.rt.state);
    let ids: Vec<String> = ran.rt.state.mail.directory().accounts.iter().take(accounts).map(|a| a.info.id.clone()).collect();
    assert_eq!(ids.len(), accounts);
    for id in &ids {
        ran.rt.state.accounts.found.insert(id.clone(), 3);
    }
    ran.frames();
    (ran, ids)
}
fn rect(ran: &Ran, key: &str) -> Option<[f32; 4]> {
    ran.rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key)).map(|e| e.rect)
}
fn focused(ran: &Ran) -> Option<String> {
    ran.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key)
}
fn first(ran: &Ran) -> Key {
    ran.rt.state.mail.list().items().iter().find_map(|i| if let Item::Thread(k) = i { Some(k.clone()) } else { None }).expect("a mail")
}

/// It has no time of its own, and an Undo comes and goes under it: both whole, both to be pressed.
#[test]
fn it_stands_and_undo_keeps_its_place() {
    let (mut ran, ids) = noted("note-undo", 1);
    let alone = rect(&ran, NOTE).expect("the note");
    assert!(focused(&ran).is_none_or(|k| !crate::parts::own_addresses::note_holds(&k)), "it takes no keys");
    ran.wait(60.0);
    assert_eq!(rect(&ran, NOTE), Some(alone), "a minute later");
    assert!(rect(&ran, "timer").is_none(), "no line runs along its foot");
    let mail = first(&ran);
    ran.send(Event::ArchiveItem(Item::Thread(mail.clone())));
    let (note, undo) = (rect(&ran, NOTE).expect("the note"), rect(&ran, "notice").expect("Undo's notice"));
    assert!(note[1] + note[3] <= undo[1], "the note {note:?} is over the notice {undo:?}");
    assert!((undo[1] + undo[3] - alone[1] - alone[3]).abs() < 1.0, "Undo is where it always is");
    ran.press("undo");
    ran.frames();
    assert!(ran.rt.state.mail.list().items().contains(&Item::Thread(mail)), "Undo works");
    // (A notice stays while the pointer is on it.)
    ran.rt.pointer_move(5.0, 5.0);
    ran.wait(15.0);
    assert_eq!(rect(&ran, NOTE), Some(alone), "back at the foot");
    assert_eq!(ran.rt.state.accounts.note.as_ref(), ids.first());
}

/// Nothing being read is under it: it goes while a mail is open, and is there again on the list.
#[test]
fn it_is_not_over_an_open_mail() {
    let (mut ran, _) = noted("note-reading", 1);
    assert!(rect(&ran, NOTE).is_some());
    let mail = first(&ran);
    ran.send(Event::Activate(Item::Thread(mail)));
    assert!(rect(&ran, NOTE).is_none(), "over the mail");
    ran.send(Event::Back);
    assert!(rect(&ran, NOTE).is_some(), "back on the list");
    ran.send(Event::Compose(crate::compose::Mode::New));
    assert!(ran.rt.state.composer.draft.is_some() && rect(&ran, NOTE).is_none(), "over what is being written");
    ran.send(Event::Back);
    ran.send(Event::OpenSettings);
    assert!(rect(&ran, NOTE).is_none(), "over Settings");
}

/// Beside the list, a mail and an answer to it keep the whole of their pane.
#[test]
fn beside_an_open_mail_it_keeps_to_the_list() {
    let (mut ran, _) = noted("note-split", 1);
    ran.rt.set_viewport((1480.0, 1600.0), 1.0);
    ran.frames();
    ran.send(Event::SetViewLayout(inbox_core::settings::ViewLayout::Split));
    let mail = first(&ran);
    ran.send(Event::Activate(Item::Thread(mail)));
    for step in ["reading", "answering"] {
        if step == "answering" {
            ran.send(Event::OpenReply);
        }
        let list = rect(&ran, "split-list").expect("the list");
        let note = rect(&ran, NOTE).expect("the note, over the list");
        assert!(note[0] >= list[0] && note[0] + note[2] <= list[0] + list[2], "{step}: the note {note:?} reaches out of the list {list:?}");
    }
}

/// The cross is Don't ask again: that account isn't asked about again, and the next one's note waits a while.
#[test]
fn its_cross_puts_it_away_for_good() {
    let (mut ran, ids) = noted("note-cross", 2);
    ran.press("own-addresses-note-close");
    ran.frames();
    let s = &ran.rt.state;
    assert_eq!((&s.accounts.asked, &s.accounts.note), (&vec![ids[0].clone()], &None));
    assert_eq!(s.panes().addresses_asked.iter().map(|(_, a)| a).collect::<Vec<_>>(), [&ids[0]]);
    assert!(rect(&ran, NOTE).is_none());
    // As a minute later.
    ran.rt.state.note_answered = None;
    ran.frames();
    assert_eq!(ran.rt.state.accounts.note.as_ref(), Some(&ids[1]), "one account at a time");
}

/// Show is an answer too: the account's page, where the addresses are.
#[test]
fn show_opens_the_accounts_page() {
    let (mut ran, ids) = noted("note-show", 1);
    ran.press("own-addresses-note-show");
    ran.frames();
    let s = &ran.rt.state;
    assert_eq!((s.accounts.detail.as_ref(), s.mail.overlay()), (ids.first(), &Overlay::Settings));
    assert_eq!((&s.accounts.asked, &s.accounts.note), (&ids, &None));
}

/// It doesn't come while another notice is up; and F6 reaches it, and leaves it standing.
#[test]
fn it_waits_for_other_notices_and_f6_reaches_it() {
    let mut ran = Ran::new("note-waits");
    past_its_codes(&mut ran.rt.state);
    let mail = first(&ran);
    ran.send(Event::ArchiveItem(Item::Thread(mail)));
    let id = ran.rt.state.mail.directory().accounts[0].info.id.clone();
    ran.rt.state.accounts.found.insert(id, 3);
    ran.frames();
    assert!(rect(&ran, "notice").is_some() && rect(&ran, NOTE).is_none(), "beside another");
    ran.wait(15.0);
    assert!(rect(&ran, NOTE).is_some());
    let f6 = |ran: &mut Ran| {
        ran.rt.key(KeyEvent { key: rune::Key::Function(6), mods: rune::Mods::default() });
        ran.frames();
    };
    f6(&mut ran);
    assert_eq!(focused(&ran).as_deref(), Some("own-addresses-note-show"));
    f6(&mut ran);
    assert!(focused(&ran).is_none_or(|k| !crate::parts::own_addresses::note_holds(&k)) && rect(&ran, NOTE).is_some());
}

/// The step after adding an account takes a typed address too: one more of the list, ticked, and added
/// with the others by the one button.
#[test]
fn the_step_after_adding_takes_a_typed_address() {
    let mut ran = Ran::new("step-typed");
    ran.rt.state.step(Event::AddAccount);
    crate::onboard::scenes::asking(&mut ran.rt.state);
    ran.frames();
    let label = |ran: &Ran, key: &str| ran.rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key)).and_then(|e| e.label);
    assert_eq!(label(&ran, "own-addresses-add").as_deref(), Some("Add 3 addresses"));
    let keep = |ran: &mut Ran, typed: &str| {
        ran.press("own-address-add");
        ran.frames();
        assert!(rect(ran, "own-addresses-add").is_none(), "one button that adds at a time");
        ran.rt.state.accounts.form.own_address = TextEdit::new(typed);
        ran.press("own-address-keep");
        ran.frames();
    };
    keep(&mut ran, "new@fieldnote.example");
    assert_eq!(label(&ran, "own-addresses-add").as_deref(), Some("Add 4 addresses"));
    // One that is on the list already is ticked there.
    keep(&mut ran, "Orders@postbox.example");
    assert_eq!(label(&ran, "own-addresses-add").as_deref(), Some("Add 5 addresses"));
    assert_eq!(ran.rt.state.accounts.own.suggested.len(), 5);
    // Not an address: said under the field, and nothing is added.
    ran.press("own-address-add");
    ran.frames();
    ran.rt.state.accounts.form.own_address = TextEdit::new("nobody");
    ran.press("own-address-keep");
    ran.frames();
    assert!(rect(&ran, "own-address-problem").is_some() && ran.rt.state.accounts.own.suggested.len() == 5);
    assert!(rect(&ran, "own-addresses-icloud").is_some(), "Apple's own list, for iCloud");
}

fn ticks(ran: &Ran) -> Vec<bool> {
    let own = &ran.rt.state.accounts.own;
    own.suggested.iter().map(|s| own.ticked(s)).collect()
}
/// The sheet, waiting, and then with these addresses found (how many were sent from each).
fn found_on_the_sheet(name: &str, sent: &[usize]) -> Ran {
    let mut ran = Ran::new(name);
    ran.rt.on_key = Some(on_key);
    let s = &mut ran.rt.state;
    s.step(Event::AddAccount);
    let account = s.mail.directory().accounts[0].info.id.clone();
    s.accounts.asking = Some(crate::accounts::Asking { account: account.clone(), since: Instant::now(), shown: false, icloud: false });
    let found = sent.iter().enumerate().map(|(n, sent)| inbox_api::mail::SuggestedAddress { address: format!("p{n}@fieldnote.example"), name: String::new(), sent: *sent, received: 3 }).collect();
    s.looked_for_addresses(account, found);
    ran.frames();
    ran
}

/// Return pressed again on the password reaches the question instead: it answers nothing.
#[test]
fn an_impatient_return_answers_nothing() {
    for (name, sent) in [("return-ticked", [2, 0]), ("return-none", [0, 0])] {
        let mut ran = found_on_the_sheet(name, &sent);
        let before = ticks(&ran);
        assert_eq!(focused(&ran).as_deref(), Some("own-address-pick-p0@fieldnote.example"));
        for _ in 0..4 {
            ran.rt.key(KeyEvent { key: rune::Key::Enter, mods: rune::Mods::default() });
            ran.frames();
        }
        let s = &ran.rt.state;
        assert!(s.accounts.asking.is_some() && s.accounts.own.saving.is_none() && s.accounts.own.suggested.len() == 2);
        assert_eq!(ticks(&ran), before);
        ran.rt.key(KeyEvent { key: rune::Key::Text(" ".into()), mods: rune::Mods::default() });
        ran.frames();
        assert_ne!(ticks(&ran), before, "Space is what ticks");
    }
}

/// An answer that can't be kept is said on the step, which stays as it was.
#[test]
fn an_answer_that_is_not_kept_stays_asked() {
    let mut ran = found_on_the_sheet("not-kept", &[2, 0]);
    // (The demo's accounts take none, so the engine turns it down.)
    ran.press("own-addresses-add");
    let until = Instant::now() + Duration::from_secs(20);
    while ran.rt.state.accounts.own.saving.is_some() && Instant::now() < until {
        ran.frames();
    }
    ran.frames();
    let said = |ran: &Ran| ran.rt.state.accounts.own.failed.clone().unwrap_or_default();
    assert!(said(&ran).starts_with(crate::words::OWN_ADDRESS_NOT_SAVED), "{}", said(&ran));
    assert!(rect(&ran, "own-addresses-failed").is_some() && rect(&ran, "own-addresses-add").is_some());
    assert!(ran.rt.state.accounts.asked.is_empty() && ticks(&ran) == [true, false]);
    // With the service away nothing is even sent.
    ran.rt.state.accounts.own.failed = None;
    ran.rt.state.take_engine().expect("an engine").join();
    ran.press("own-addresses-add");
    ran.rt.frame(0.1);
    assert!(said(&ran).starts_with(crate::words::OWN_ADDRESS_NOT_SAVED), "{}", said(&ran));
    assert!(ran.rt.state.accounts.asking.is_some() && ran.rt.state.accounts.asked.is_empty());
}

/// Two accounts that say theirs in the same moment: one note, then the other.
#[test]
fn two_answers_at_once_are_two_notes() {
    let mut ran = Ran::new("note-two");
    past_its_codes(&mut ran.rt.state);
    let ids: Vec<String> = ran.rt.state.mail.directory().accounts.iter().take(2).map(|a| a.info.id.clone()).collect();
    let found = vec![inbox_api::mail::SuggestedAddress { address: "p@fieldnote.example".into(), name: String::new(), sent: 1, received: 0 }];
    for id in ids.iter().rev() {
        ran.rt.state.late_addresses(id.clone(), &found);
    }
    for id in &ids {
        ran.rt.state.note_answered = None;
        ran.frames();
        assert_eq!(ran.rt.state.accounts.note.as_ref(), Some(id));
        ran.press("own-addresses-note-close");
        ran.frames();
    }
    assert_eq!(ran.rt.state.accounts.asked, ids);
}
