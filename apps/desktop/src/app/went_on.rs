//! Done on an open conversation goes on to the next one, which opens by itself; Undo right after
//! takes that back whole, in the whole app on the demo's mail.

use super::questions::Ran;
use super::*;
use crate::mail::Item;
use inbox_api::Row;

#[test]
fn undo_after_done_leaves_the_next_one_unread() {
    let mut ran = Ran::new("went-on");
    let rows = |ran: &Ran| ran.rt.state.mail.list().held().iter().filter_map(|r| if let Row::Thread(s) = r { Some((s.key.clone(), s.facts.unread)) } else { None }).collect::<Vec<_>>();
    let all: Vec<_> = ran.rt.state.mail.list().held().iter().map(|r| if let Row::Thread(s) = r { Some((s.key.clone(), s.facts.unread)) } else { None }).collect();
    let (first, next) = all.windows(2).find_map(|w| match w {
        [Some((a, _)), Some((b, true))] => Some((a.clone(), b.clone())),
        _ => None,
    }).expect("two in a row, the second unread");
    let unread = |ran: &Ran| rows(ran).into_iter().find(|(k, _)| *k == next).map(|(_, u)| u);
    ran.rt.state.step(Event::Point(Item::Thread(first.clone())));
    ran.rt.state.step(Event::OpenCursor);
    ran.frames();
    assert_eq!(ran.rt.state.mail.open_key(), Some(&first));
    ran.rt.state.step(Event::Archive);
    for _ in 0..5 {
        ran.frames();
    }
    assert_eq!(ran.rt.state.mail.open_key(), Some(&next), "it went on to the next");
    assert_eq!(unread(&ran), Some(false), "which was read as it lay open");
    ran.rt.state.step(Event::Undo);
    for _ in 0..3 {
        ran.frames();
    }
    assert_eq!(unread(&ran), Some(true), "nobody asked to read it");
    assert!(rows(&ran).iter().any(|(k, _)| *k == first), "and the first is back");
}

/// E in the Done list: nothing to do, so the row stays and that is said. It hid the row, and a second
/// E the next one. And no number stands beside the place's name: the sidebar has none there either.
#[test]
fn done_does_nothing_to_what_is_done_and_says_so() {
    let mut ran = Ran::new("in-done");
    let dir = ran.rt.state.mail.directory();
    let id = dir.unified.iter().chain(&dir.boxes).find(|b| b.role == "archive").map(|b| b.id.clone()).expect("a Done list");
    ran.rt.state.step(Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(id))));
    ran.frames();
    let rows = |ran: &Ran| ran.rt.state.mail.list().items();
    let was = rows(&ran);
    ran.rt.state.step(Event::Point(was[0].clone()));
    let e = inbox_core::Hotkey { key: inbox_core::Key::Char('e'), primary: false, shift: false };
    let event = ran.rt.state.mail.event_for_key(e).expect("E answers");
    ran.rt.state.step(event);
    // As the row's own Done does.
    ran.rt.state.step(Event::ArchiveItem(was[1].clone()));
    ran.frames();
    assert_eq!(rows(&ran), was);
    assert!(matches!(ran.rt.state.mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::IN_DONE), "{:?}", ran.rt.state.mail.notice());
    assert_eq!(ran.rt.state.mail.band_unread(), 0);
}
