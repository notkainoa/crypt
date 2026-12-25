//! The keys after an action on search's results, in the whole app on the demo's mail: they stay with
//! the results, also when the last of them has gone.

use super::questions::Ran;
use super::*;
use rune::Key as K;

fn press(ran: &mut Ran, key: K) {
    ran.rt.key(KeyEvent { key, mods: rune::Mods::default() });
    ran.frames();
}

fn letters(ran: &mut Ran, words: &str) {
    for c in words.chars() {
        press(ran, K::Text(c.to_string()));
    }
}

/// Search for `words`, the keys moved into what it found: how many there are.
fn search(ran: &mut Ran, words: &str) -> usize {
    // The window's own keys, as main gives them to it.
    ran.rt.on_key = Some(on_key);
    letters(ran, "/");
    letters(ran, words);
    press(ran, K::Down);
    found(ran)
}

fn found(ran: &Ran) -> usize {
    ran.rt.state.mail.finder().expect("a search").hits.len()
}

fn query(ran: &Ran) -> String {
    ran.rt.state.mail.finder().expect("a search").query.clone()
}

const ONE: &str = "conflict viewer design";

#[test]
fn z_brings_back_the_only_result_deleted() {
    let mut ran = Ran::new("found-undo");
    assert_eq!(search(&mut ran, ONE), 1);
    letters(&mut ran, "#");
    assert_eq!(found(&ran), 0);
    // Nothing is left to act on, the mailbox behind the search least of all, and nothing is typed.
    let inbox = ran.rt.state.mail.list().total();
    letters(&mut ran, "e");
    assert_eq!((ran.rt.state.mail.list().total(), query(&ran).as_str()), (inbox, ONE));
    letters(&mut ran, "z");
    assert_eq!((found(&ran), query(&ran).as_str()), (1, ONE));
    // On it again: the next key acts on it, and Z takes that back too.
    letters(&mut ran, "#");
    assert_eq!(found(&ran), 0);
    letters(&mut ran, "z");
    assert_eq!(found(&ran), 1);
}

#[test]
fn a_search_that_found_nothing_goes_on_being_typed() {
    let mut ran = Ran::new("found-nothing");
    assert_eq!(search(&mut ran, "qqzz"), 0);
    letters(&mut ran, "z");
    assert_eq!(query(&ran), "qqzzz");
}

#[test]
fn slash_goes_back_to_the_field_once_the_results_are_gone() {
    let mut ran = Ran::new("found-slash");
    assert_eq!(search(&mut ran, ONE), 1);
    letters(&mut ran, "#");
    letters(&mut ran, "/");
    letters(&mut ran, "z");
    assert!(query(&ran).contains('z'), "{}", query(&ran));
    assert_eq!(found(&ran), 0);
}

/// Z over the results takes back what was done before the search, and the next key is still the
/// result's: never that other mail's, which isn't on screen.
#[test]
fn z_over_the_results_never_puts_the_keys_on_mail_behind_them() {
    let mut ran = Ran::new("found-behind");
    ran.rt.on_key = Some(on_key);
    let inbox = ran.rt.state.mail.list().total();
    letters(&mut ran, "je");
    assert!(ran.rt.state.mail.list().total() < inbox, "one is done");
    assert_eq!(search(&mut ran, ONE), 1);
    let on = ran.rt.state.mail.cursor();
    letters(&mut ran, "z");
    assert_eq!((found(&ran), ran.rt.state.mail.cursor()), (1, on));
    letters(&mut ran, "#");
    assert_eq!(found(&ran), 0, "the result itself is what's deleted");
}

/// Every key there is, with the cursor on mail that the search doesn't show: it's left as it was, and
/// not opened, answered or offered a menu. However the cursor got there. A fourth of the keys each, side
/// by side: many open something, and the next then needs a fresh window.
fn no_key_acts_on_hidden_mail(part: usize) {
    let mods = |cmd, shift| rune::Mods { cmd, shift, ..Default::default() };
    let mut keys: Vec<(K, rune::Mods)> = (' '..='~').map(|c| (K::Text(c.to_string()), mods(false, c.is_ascii_uppercase()))).collect();
    keys.extend(('a'..='z').map(|c| (K::Command(c), mods(true, false))));
    keys.extend([K::Enter, K::Delete, K::Backspace, K::Left, K::Right].into_iter().flat_map(|k| [(k.clone(), mods(false, false)), (k.clone(), mods(false, true)), (k, mods(true, false))]));
    // Nothing done before it for Z to take back.
    let at_rest = |ran: &Ran, hidden: &inbox_api::Key| {
        let m = &ran.rt.state.mail;
        m.finder().is_some_and(|f| f.query == ONE && f.hits.len() == 1 && !f.in_field) && m.list_shown() && *m.overlay() == Overlay::None && !m.can_undo() && ran.rt.popup_menu().is_none() && ran.rt.state.composer.draft.is_none() && m.list().summary(hidden).is_some()
    };
    let begin = |n: usize| {
        let mut ran = Ran::many(&format!("found-every-{part}-{n}"));
        ran.rt.on_key = Some(on_key);
        for key in [K::Text("/".into()), K::Text(ONE.into()), K::Down] {
            press(&mut ran, key);
        }
        assert_eq!(found(&ran), 1);
        let on = ran.rt.state.mail.cursor();
        let hidden = ran.rt.state.mail.list().held().iter().find_map(|r| match r {
            inbox_api::Row::Thread(t) if Some(crate::mail::Item::Thread(t.key.clone())) != on => Some(t.key.clone()),
            _ => None,
        });
        (ran, hidden.expect("mail behind the search"))
    };
    let (mut ran, mut hidden) = begin(0);
    let mut wrong = Vec::new();
    for (n, (key, mods)) in keys.into_iter().skip(part).step_by(4).enumerate() {
        if !at_rest(&ran, &hidden) {
            (ran, hidden) = begin(n + 1);
        }
        ran.rt.state.mail.lose_cursor(hidden.clone());
        let was = format!("{:?}", ran.rt.state.mail.list().summary(&hidden).map(|s| &s.facts));
        ran.rt.key(KeyEvent { key: key.clone(), mods });
        ran.frames();
        let m = &ran.rt.state.mail;
        let menu = matches!(m.overlay(), Overlay::Commands { .. }) && m.cursor() == Some(crate::mail::Item::Thread(hidden.clone()));
        if m.open_key() == Some(&hidden) || menu || format!("{:?}", m.list().summary(&hidden).map(|s| &s.facts)) != was {
            wrong.push(format!("{key:?} {mods:?}: {:?} {:?}", m.notice(), m.overlay()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn no_key_acts_on_mail_the_search_does_not_show_1() {
    no_key_acts_on_hidden_mail(0);
}

#[test]
fn no_key_acts_on_mail_the_search_does_not_show_2() {
    no_key_acts_on_hidden_mail(1);
}

#[test]
fn no_key_acts_on_mail_the_search_does_not_show_3() {
    no_key_acts_on_hidden_mail(2);
}

#[test]
fn no_key_acts_on_mail_the_search_does_not_show_4() {
    no_key_acts_on_hidden_mail(3);
}

/// A result scrolled out of sight isn't acted on either: the key brings it into view, the next one acts.
#[test]
fn a_result_out_of_sight_is_shown_before_a_key_acts_on_it() {
    let mut ran = Ran::many("found-scrolled");
    assert!(search(&mut ran, "e") > 24, "more than a window of them");
    let on = ran.rt.state.mail.cursor();
    for _ in 0..4 {
        ran.rt.wheel(590.0, 500.0, -900.0);
        ran.frames();
    }
    // (Further pages of them come as the end nears.)
    let n = found(&ran);
    letters(&mut ran, "#");
    assert_eq!((found(&ran), ran.rt.state.mail.cursor()), (n, on), "nothing yet");
    letters(&mut ran, "#");
    assert_eq!(found(&ran), n - 1);
}

/// Nor is a receipt, whose rows stand under their months.
#[test]
fn a_receipt_out_of_sight_is_shown_before_a_key_acts_on_it() {
    let mut ran = Ran::many("receipts-scrolled");
    ran.rt.on_key = Some(on_key);
    ran.send(Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)));
    press(&mut ran, K::Down);
    let drawn = |ran: &Ran| ran.rt.state.mail.receipts_drawn().expect("Receipts is on screen").keys.clone();
    let on = drawn(&ran)[0].clone();
    ran.send(Event::Point(crate::mail::Item::Thread(on.clone())));
    let shows = |ran: &Ran| {
        let row = crate::mail::receipts_view::receipt_row_key(&on);
        ran.rt.elements().into_iter().any(|e| e.key.as_deref() == Some(row.as_str()) && e.rect[1] + e.rect[3] > 60.0 && e.rect[1] < 760.0)
    };
    assert!(shows(&ran));
    for _ in 0..4 {
        ran.rt.wheel(590.0, 500.0, -900.0);
        ran.frames();
    }
    assert!(!shows(&ran), "more than a window of them");
    let n = drawn(&ran).len();
    letters(&mut ran, "#");
    assert_eq!((drawn(&ran).len(), ran.rt.state.mail.cursor()), (n, Some(crate::mail::Item::Thread(on.clone()))), "nothing yet");
    ran.wait(1.0);
    assert!(shows(&ran), "it is brought into view");
    letters(&mut ran, "#");
    assert!(!drawn(&ran).contains(&on), "and the next press is for it");
}

/// Nor by its name in the box: the mail is shown first, and the next Return acts.
#[test]
fn a_command_from_the_box_shows_a_mail_out_of_sight_first() {
    let mut ran = Ran::new("box-scrolled");
    ran.rt.on_key = Some(on_key);
    let rows = |ran: &Ran| ran.rt.state.mail.list().total();
    // (The pointer rests where the wheel turns: a move of it would take the cursor along.)
    ran.rt.pointer_move(590.0, 500.0);
    ran.frames();
    press(&mut ran, K::Down);
    let on = ran.rt.state.mail.cursor().expect("a mail");
    for _ in 0..4 {
        ran.rt.wheel(590.0, 500.0, -900.0);
        ran.frames();
    }
    let hidden = |ran: &Ran| ran.rt.state.mail.out_of_sight(&Event::Delete, 1.0e9).is_some();
    assert!(ran.rt.state.mail.cursor() == Some(on.clone()) && hidden(&ran), "scrolled away from it");
    ran.rt.key(KeyEvent { key: K::Command('k'), mods: rune::Mods { cmd: true, ..rune::Mods::default() } });
    ran.frames();
    letters(&mut ran, "delete");
    assert_eq!(ran.rt.state.unified_search.text, "delete", "typed in the box");
    let n = rows(&ran);
    press(&mut ran, K::Enter);
    assert_eq!(rows(&ran), n, "nothing yet");
    ran.wait(1.0);
    assert!(!hidden(&ran), "it is shown: {:?} of {:?}, {:?}", ran.rt.state.mail.list().position(&on), ran.rt.state.mail.visible(), ran.rt.state.mail.cursor());
    press(&mut ran, K::Enter);
    assert!(!ran.rt.state.mail.list().items().contains(&on) && rows(&ran) < n, "and the next Return is for it");
}
