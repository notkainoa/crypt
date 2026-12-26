//! Undo of what the person filed by hand, in the whole app on the demo's mail: "Doesn't need me", a
//! move to another tab or place, and "Always" for a sender. Z takes back the last thing they did,
//! whichever it was, for as long as a Done can be taken back, not only while its notice is up.

use super::questions::Ran;
use super::*;
use crate::mail::Item;
use crate::mail::ai_state::AiReq;
use inbox_api::{HomeSection, SidebarBucket};

/// Longer than any notice stays.
const GONE: f64 = 15.0;

/// The first conversations in Needs you, two of them from different senders.
fn two(ran: &Ran) -> (Key, Key) {
    let mail = &ran.rt.state.mail;
    let keys: Vec<Key> = mail.list().items().iter().filter_map(|i| if let Item::Thread(k) = i { Some(k.clone()) } else { None }).filter(|k| mail.in_needs_you(k)).collect();
    let from = |k: &Key| mail.summary(k).and_then(|s| s.facts.sender_address.clone());
    let second = keys.iter().find(|k| from(k) != from(&keys[0])).expect("another sender").clone();
    (keys[0].clone(), second)
}

fn needs(ran: &Ran, key: &Key) -> bool {
    ran.rt.state.mail.in_needs_you(key) && ran.rt.state.mail.list().items().contains(&Item::Thread(key.clone()))
}

fn said(ran: &Ran) -> String {
    match ran.rt.state.mail.notice() {
        Notice::Shown { text, .. } => text.clone(),
        Notice::None => String::new(),
    }
}

/// How many rules for senders the person has made in this account, as the engine has them now.
fn rules(ran: &mut Ran, key: &Key) -> usize {
    ran.rt.state.mail.ai.ask(AiReq::ListRules);
    ran.frames();
    ran.rt.state.mail.ai.rules.iter().filter(|r| r.account == key.account && r.source == "user").count()
}

fn always(ran: &mut Ran, key: &Key, section: HomeSection) {
    ran.send(Event::AlwaysFileSender { key: key.clone(), bucket: Some(SidebarBucket::Home), section: Some(section), label: section.label().to_owned() });
}

#[test]
fn z_takes_back_a_move_after_its_notice_has_gone() {
    let mut ran = Ran::new("undo-move-late");
    let (done, moved) = two(&ran);
    ran.send(Event::ArchiveItem(Item::Thread(done.clone())));
    ran.send(Event::NotNeeded(moved.clone()));
    assert!(!needs(&ran, &done) && !needs(&ran, &moved));
    ran.wait(GONE);
    assert_eq!(said(&ran), "", "its notice has gone");
    // The last thing done comes back first, then the one before it.
    ran.send(Event::Undo);
    assert!(needs(&ran, &moved), "the move is what was done last");
    assert!(!needs(&ran, &done), "the Done before it stays");
    ran.send(Event::Undo);
    assert!(needs(&ran, &moved) && needs(&ran, &done));
}

#[test]
fn a_move_before_a_done_waits_its_turn() {
    let mut ran = Ran::new("undo-move-first");
    let (done, moved) = two(&ran);
    ran.send(Event::NotNeeded(moved.clone()));
    ran.send(Event::ArchiveItem(Item::Thread(done.clone())));
    ran.send(Event::Undo);
    assert!(needs(&ran, &done) && !needs(&ran, &moved));
    ran.send(Event::Undo);
    assert!(needs(&ran, &done) && needs(&ran, &moved));
}

#[test]
fn two_moves_come_back_one_at_a_time() {
    let mut ran = Ran::new("undo-two-moves");
    let (first, second) = two(&ran);
    ran.send(Event::NotNeeded(first.clone()));
    ran.send(Event::NotNeeded(second.clone()));
    ran.send(Event::Undo);
    assert!(needs(&ran, &second) && !needs(&ran, &first));
    ran.send(Event::Undo);
    assert!(needs(&ran, &second) && needs(&ran, &first));
}

#[test]
fn a_mail_filed_twice_goes_back_one_step_at_a_time() {
    let mut ran = Ran::new("undo-filed-twice");
    let (_, key) = two(&ran);
    ran.send(Event::NotNeeded(key.clone()));
    // Its row is in another list by now.
    ran.send(Event::MoveTriage { key: key.clone(), bucket: Some(SidebarBucket::Newsletters), section: None, label: String::new() });
    ran.send(Event::Undo);
    assert_eq!(said(&ran), "Back in Updates");
    assert!(!needs(&ran, &key));
    ran.send(Event::Undo);
    assert_eq!(said(&ran), "Back in Needs you");
    assert!(needs(&ran, &key));
}

#[test]
fn z_takes_back_a_senders_rule_and_all_it_moved() {
    let mut ran = Ran::new("undo-rule");
    let (_, key) = two(&ran);
    let before = rules(&mut ran, &key);
    ran.send(Event::NotNeeded(key.clone()));
    always(&mut ran, &key, HomeSection::Updates);
    assert_eq!(rules(&mut ran, &key), before + 1);
    ran.wait(GONE);
    // One Z for the rule and the move it followed: they were one thing to the person.
    ran.send(Event::Undo);
    assert_eq!(rules(&mut ran, &key), before, "the rule goes");
    assert!(needs(&ran, &key), "and the mail comes back");
    // The engine decides about it again: nobody moved it here.
    let t = ran.rt.state.mail.summary(&key).and_then(|s| s.triage.clone()).expect("sorted");
    assert_ne!(t.decided_by, inbox_api::DecidedBy::User, "{:?}", t.why);
}

#[test]
fn a_rule_the_sender_had_before_comes_back_as_a_rule() {
    let mut ran = Ran::new("undo-rule-before");
    let (_, key) = two(&ran);
    always(&mut ran, &key, HomeSection::NeedsYou);
    let kept = rules(&mut ran, &key);
    always(&mut ran, &key, HomeSection::Updates);
    assert_eq!(rules(&mut ran, &key), kept, "changed, not another");
    ran.wait(GONE);
    ran.send(Event::Undo);
    assert!(needs(&ran, &key));
    // Without asking again: what Settings shows is what is so now.
    let from = ran.rt.state.mail.summary(&key).and_then(|s| s.facts.sender_address.clone()).expect("a sender").to_lowercase();
    let rule = ran.rt.state.mail.ai.rules.iter().find(|r| r.account == key.account && r.sender == from && r.shape.is_empty()).expect("the rule before");
    assert_eq!(rule.section, Some(HomeSection::NeedsYou));
}

#[test]
fn mail_that_has_moved_again_since_is_left_where_it_is() {
    let mut ran = Ran::new("undo-moved-since");
    let (_, key) = two(&ran);
    ran.send(Event::NotNeeded(key.clone()));
    // Moved on another device: the engine has it from there, not from this app's own list of things to undo.
    let elsewhere = inbox_api::TriageFeedback { thread_key: key.clone(), bucket: Some(SidebarBucket::Newsletters), section: None, treatment: None, remember_sender: false };
    ran.rt.state.mail.ai.ask(AiReq::Feedback(elsewhere));
    ran.wait(GONE);
    ran.send(Event::Undo);
    ran.wait(1.0);
    assert!(!needs(&ran, &key), "it isn't put back over the newer move");
    assert_eq!(said(&ran), crate::words::moved_since(1, 1));
}

/// A service older than the app doesn't know the request and answers that it can't: Undo says that it
/// didn't happen, and where the mail still is.
#[test]
fn an_undo_the_service_doesnt_know_never_looks_as_if_it_worked() {
    let mut ran = Ran::new("undo-old-service");
    let (_, key) = two(&ran);
    ran.send(Event::NotNeeded(key.clone()));
    ran.rt.state.mail.ai.taken_back.push_back((1, Err(Fault::Invalid)));
    ran.frames();
    assert_eq!(said(&ran), "Couldn't undo. It's still in Updates.");
    assert!(!needs(&ran, &key));
}

/// A move the service refuses, as an older one does: the person is told it didn't happen and where the
/// mail still is, and Z goes on to what they did before it.
#[test]
fn a_move_that_didnt_happen_says_so_and_isnt_there_to_undo() {
    let mut ran = Ran::new("move-refused");
    let (done, key) = two(&ran);
    ran.send(Event::ArchiveItem(Item::Thread(done.clone())));
    let app = &mut ran.rt.state;
    let id = app.new_filing(&key, "Updates");
    let _ = app.mail.compose_notice(NoticeKind::Moved, "Moved to Updates".to_owned(), None, UndoRef::Filed(id), 9.0, app.mail.last_now());
    app.mail.ai.filed.push_back((id, Err(Fault::Invalid)));
    ran.frames();
    assert_eq!(said(&ran), "Couldn't move it to Updates. It's still where it was.");
    assert!(needs(&ran, &key));
    ran.send(Event::Undo);
    assert!(needs(&ran, &done), "the Done before it comes back");
}

/// The notice of a move, as drawn beside an open mail with the sign-ins' pill up: the rule's words are
/// inside it, Undo is nowhere near them, and the pill stands on it, not over it.
#[test]
fn the_rule_stands_inside_its_notice_and_away_from_undo() {
    let mut ran = Ran::new("rule-drawn");
    let (_, key) = two(&ran);
    ran.send(Event::Activate(Item::Thread(key.clone())));
    ran.send(Event::NotNeeded(key));
    // One that has just arrived: the only pill that shows over an open mail.
    let code = ran.rt.state.mail.signins()[0].key.clone();
    ran.rt.state.mail.trigger_signin_arrival_at(code, Instant::now());
    ran.wait(1.0);
    let els = ran.rt.elements();
    let find = |key: &str| els.iter().filter(|e| !e.exiting).find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}"));
    let (notice, rule, undo) = (find("notice"), find("notice-always-file"), find("undo"));
    let within = |r: [f32; 4]| r[0] >= notice.rect[0] && r[0] + r[2] <= notice.rect[0] + notice.rect[2] && r[1] + r[3] <= notice.rect[1] + notice.rect[3];
    assert!(within(rule.rect) && within(undo.rect), "{:?} and {:?} in {:?}", rule.rect, undo.rect, notice.rect);
    let words = els.iter().find(|e| e.path.starts_with(&rule.path) && e.text.is_some()).expect("its words");
    assert!(words.text.as_deref().is_some_and(|t| t.starts_with("Always put ") && t.contains("'s mail in Updates")), "{:?}", words.text);
    assert!(within(words.rect), "{:?} runs out of {:?}", words.rect, notice.rect);
    assert!(rule.rect[1] >= undo.rect[1] + undo.rect[3], "a line of its own, under Undo's");
    let pill = find(crate::parts::signin::TOAST_KEY).rect;
    assert!(pill[1] + pill[3] <= notice.rect[1], "the sign-ins' pill {pill:?} is over the notice {:?}", notice.rect);
}

/// By the keys: F6 to Undo, then on to the rule, which makes it. One Undo takes back both.
#[test]
fn the_keys_reach_undo_first_and_then_the_rule() {
    let mut ran = Ran::new("rule-keys");
    let (_, key) = two(&ran);
    ran.send(Event::NotNeeded(key.clone()));
    let press = |ran: &mut Ran, key: rune::Key| {
        ran.rt.key(KeyEvent { key, mods: rune::Mods::default() });
        ran.frames();
    };
    let on = |ran: &Ran| ran.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
    press(&mut ran, rune::Key::Function(6));
    assert_eq!(on(&ran).as_deref(), Some("undo"));
    // The notice waits for as long as the keys are on it.
    ran.wait(GONE);
    assert_eq!(on(&ran).as_deref(), Some("undo"), "gone from under the keys");
    press(&mut ran, rune::Key::Function(6));
    assert!(on(&ran).is_none_or(|k| !crate::parts::notice::holds(&k)), "F6 again goes back");
    press(&mut ran, rune::Key::Function(6));
    assert_eq!(on(&ran).as_deref(), Some("undo"), "from the list too");
    press(&mut ran, rune::Key::Tab);
    assert_eq!(on(&ran).as_deref(), Some(crate::parts::notice::ALWAYS));
    press(&mut ran, rune::Key::Enter);
    assert!(said(&ran).ends_with("'s mail goes to Updates from now on.") || said(&ran).contains("from now on. "), "{}", said(&ran));
    ran.send(Event::Undo);
    assert!(needs(&ran, &key));
}

/// What the offer promised is what happens: that sender by name, and as many more of theirs as it said,
/// though the mail it began with has left the list. One Undo brings them all back.
#[test]
fn always_moves_the_others_it_promised() {
    let mut ran = Ran::new("rule-others");
    let mail = &ran.rt.state.mail;
    let keys: Vec<Key> = mail.list().items().iter().filter_map(|i| if let Item::Thread(k) = i { Some(k.clone()) } else { None }).filter(|k| mail.in_needs_you(k)).collect();
    let from = |k: &Key| mail.summary(k).and_then(|s| s.facts.sender_address.clone()).map(|a| (k.account.clone(), a));
    let theirs = keys.iter().map(|k| keys.iter().filter(|o| from(o).is_some() && from(o) == from(k)).cloned().collect::<Vec<Key>>()).max_by_key(Vec::len).expect("mail");
    assert!(theirs.len() > 1, "one sender with several");
    ran.send(Event::NotNeeded(theirs[0].clone()));
    let offered = match ran.rt.state.mail.notice() {
        Notice::Shown { undo: UndoRef::AlwaysFile { sender, more, .. }, .. } => (sender.clone(), *more),
        other => panic!("no offer: {other:?}"),
    };
    assert_eq!(offered.1, theirs.len() - 1);
    always(&mut ran, &theirs[0], HomeSection::Updates);
    assert_eq!(said(&ran), crate::words::rule_made(&offered.0, "Updates", offered.1, offered.1, false));
    assert!(theirs.iter().all(|k| !needs(&ran, k)), "all of them went");
    ran.wait(GONE);
    ran.send(Event::Undo);
    assert!(theirs.iter().all(|k| needs(&ran, k)), "and all came back");
}

/// The count is the engine's: where it moved fewer than were offered, or none, the notice says so.
#[test]
fn the_notice_says_what_was_moved_not_what_was_offered() {
    let say = |moved, offered, rest| crate::words::rule_made("Priya Raman", "Updates", moved, offered, rest);
    assert_eq!(say(0, 0, false), "Priya Raman's mail goes to Updates from now on.");
    assert_eq!(say(1, 1, false), "Priya Raman's mail goes to Updates from now on. 1 more conversation moved.");
    assert_eq!(say(2, 3, false), "Priya Raman's mail goes to Updates from now on. 2 more conversations moved.");
    assert_eq!(say(1000, 1000, true), "Priya Raman's mail goes to Updates from now on. 1,000 more conversations moved. Any others stay where they are.");
    assert_eq!(say(0, 2, false), "Priya Raman's mail goes to Updates from now on. None of their other mail moved.");

    // In the app: the engine answers that only the first one was there to move.
    let mut ran = Ran::new("rule-none");
    let (_, key) = two(&ran);
    ran.send(Event::NotNeeded(key.clone()));
    let app = &mut ran.rt.state;
    let filing = app.filings.last_mut().expect("the move");
    (filing.others, filing.waiting) = (vec![Key::new("work", "gone-1"), Key::new("work", "gone-2")], 0);
    let sender = filing.sender.clone().expect("a sender");
    always(&mut ran, &key, HomeSection::Updates);
    assert_eq!(said(&ran), format!("{sender}'s mail goes to Updates from now on. None of their other mail moved."));
    ran.send(Event::Undo);
    assert!(needs(&ran, &key));
}

/// Moved out of Needs you and put back: it's in sight again with the cursor on it, though the pointer
/// rests on the list, which waits for others' changes and not for the person's own.
#[test]
fn what_undo_puts_back_is_in_sight_though_the_pointer_rests_on_the_list() {
    let mut ran = Ran::new("filed-back");
    let (other, key) = two(&ran);
    ran.send(Event::NotNeeded(key.clone()));
    ran.wait(1.0);
    assert!(!needs(&ran, &key));
    ran.send(Event::Hover(Item::Thread(other), [600.0, 400.0]));
    ran.send(Event::Undo);
    ran.wait(2.0);
    assert!(needs(&ran, &key) && ran.rt.state.mail.list().position(&Item::Thread(key.clone())).is_some(), "on screen, not waiting");
    assert_eq!(ran.rt.state.mail.cursor(), Some(Item::Thread(key)));
}

/// One of several picked, dropped on a place of the sidebar: all that are picked go, and one Z
/// brings them back. One that isn't picked goes alone.
#[test]
fn several_picked_are_dragged_together() {
    let mut ran = Ran::new("undo-dragged");
    let (first, second) = two(&ran);
    let to = |key: &Key| Event::MoveTriage { key: key.clone(), bucket: Some(SidebarBucket::Newsletters), section: None, label: String::new() };
    ran.send(Event::TogglePickOf(first.clone()));
    ran.send(to(&second));
    assert!(needs(&ran, &first) && !needs(&ran, &second), "that one was not picked");
    ran.send(Event::Undo);
    ran.send(Event::ClearPicks);
    ran.send(Event::TogglePickOf(first.clone()));
    ran.send(Event::TogglePickOf(second.clone()));
    ran.send(to(&second));
    assert!(!needs(&ran, &first) && !needs(&ran, &second), "{}", said(&ran));
    ran.send(Event::Undo);
    assert!(needs(&ran, &first) && needs(&ran, &second));
}

/// Three picked emails moved together via one MoveTriage come back on a single Undo, and moving an
/// unpicked email leaves existing picks intact.
#[test]
fn three_picked_dragged_together_undo_in_one_step_and_unpicked_drag_keeps_picks() {
    let mut ran = Ran::new("undo-three-picked");
    let keys: Vec<Key> = (0..ran.rt.state.mail.list().total())
        .filter_map(|i| match ran.rt.state.mail.list().row(i) {
            Some(inbox_api::Row::Thread(t)) => Some(t.key.clone()),
            _ => None,
        })
        .take(4)
        .collect();
    assert!(keys.len() >= 4, "need at least 4 threads in Needs you");
    let (a, b, c, d) = (keys[0].clone(), keys[1].clone(), keys[2].clone(), keys[3].clone());
    let to = |key: &Key| Event::MoveTriage { key: key.clone(), bucket: Some(SidebarBucket::Newsletters), section: None, label: "Newsletters".into() };

    // Pick A and B, drag unpicked D -> only D moves, and A/B remain picked.
    ran.send(Event::TogglePickOf(a.clone()));
    ran.send(Event::TogglePickOf(b.clone()));
    ran.send(to(&d));
    assert!(needs(&ran, &a) && needs(&ran, &b) && !needs(&ran, &d));
    assert!(ran.rt.state.mail.is_picked(&a) && ran.rt.state.mail.is_picked(&b), "unpicked drag must keep existing picks");
    ran.send(Event::Undo);
    assert!(needs(&ran, &d));

    // Pick A, B, C, drag A -> all three move in one filing and one Undo brings all three back.
    ran.send(Event::TogglePickOf(c.clone()));
    assert_eq!(ran.rt.state.mail.picked().len(), 3);
    ran.send(to(&a));
    assert!(!needs(&ran, &a) && !needs(&ran, &b) && !needs(&ran, &c), "all three should move together");
    ran.send(Event::Undo);
    assert!(needs(&ran, &a) && needs(&ran, &b) && needs(&ran, &c), "one Undo must restore all three");
}
