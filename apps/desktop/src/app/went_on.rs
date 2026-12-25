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

/// A reply comes into the open conversation, drawn in a real window. In a tall one it's in sight, and seen after a
/// second. In a low one it stands below the edge, or behind the bar there, and isn't: Done brings it into sight
/// first, and goes the next time.
#[test]
fn a_reply_below_the_edge_is_shown_before_done_takes_it() {
    for (height, in_sight) in [(4_000.0, true), (420.0, false)] {
        let mut ran = Ran::sized("came-below", height, (6, 0.1));
        let long = ran.rt.state.mail.list().held().iter().find_map(|r| if let Row::Thread(s) = r { (s.facts.messages > 2).then(|| s.key.clone()) } else { None }).expect("a conversation of some length");
        ran.send(Event::Activate(Item::Thread(long.clone())));
        ran.wait(3.0);
        // Read again as opening it marked it read; from here on nothing changes but what comes.
        let mut reply = ran.rt.state.mail.reader().page.as_ref().and_then(|p| p.messages.iter().rev().find(|m| !m.from_me)).expect("its page").clone();
        (reply.header.id, reply.header.unread) = ("just-came".into(), true);
        reply.header.date += 60_000;
        if !in_sight {
            // The reader stands at its top, whatever it opened on.
            ran.rt.update(|s, tx| s.run(vec![Effect::ScrollReader(0.0)], Some(tx)));
            ran.wait(1.0);
        }
        ran.rt.update(|s, tx| {
            let fx = s.mail.comes_in(vec![reply]);
            s.run(fx, Some(tx));
        });
        ran.wait(3.0);
        let new = |ran: &Ran| ran.rt.state.mail.came_unseen("just-came");
        ran.send(Event::Tick);
        assert_eq!(new(&ran), !in_sight, "in a window {height} high");
        if !in_sight {
            ran.send(Event::Archive);
            assert_eq!(ran.rt.state.mail.open_key(), Some(&long), "it stays");
            let top = |ran: &Ran| ran.rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some("m-just-came")).map(|e| e.rect[1]).expect("drawn");
            ran.wait(1.5);
            assert!(top(&ran) < height - 60.0, "and is in sight now: {}", top(&ran));
        }
        ran.send(Event::Archive);
        assert_ne!(ran.rt.state.mail.open_key(), Some(&long), "seen, it goes");
    }
}

/// The Summary stands in the mails' place, so a reply that comes isn't drawn at all: Done opens the whole
/// conversation and shows it.
#[test]
fn a_reply_the_summary_hides_is_shown_before_done_takes_it() {
    use crate::parts::thread::summary;
    let mut ran = Ran::new("came-under-summary");
    let all: Vec<_> = ran.rt.state.mail.list().held().iter().filter_map(|r| if let Row::Thread(s) = r { Some(s.key.clone()) } else { None }).collect();
    let key = all.into_iter().find(|key| {
        ran.send(Event::Activate(Item::Thread(key.clone())));
        ran.wait(1.0);
        summary::has_summary(&ran.rt.state.mail, key)
    }).expect("a conversation with a summary");
    summary::set_mode(&key, summary::ViewMode::Summary);
    ran.wait(2.0);
    let mut reply = ran.rt.state.mail.reader().page.as_ref().and_then(|p| p.messages.iter().rev().find(|m| !m.from_me)).expect("its page").clone();
    (reply.header.id, reply.header.unread) = ("just-came".into(), true);
    reply.header.date += 60_000;
    ran.rt.update(|s, tx| {
        let fx = s.mail.comes_in(vec![reply]);
        s.run(fx, Some(tx));
    });
    ran.wait(3.0);
    let drawn = |ran: &Ran| ran.rt.elements().into_iter().any(|e| !e.exiting && e.key.as_deref() == Some("m-just-came"));
    assert!(summary::is_summary(&ran.rt.state.mail, &key, false) && !drawn(&ran), "the summary has its place");
    ran.send(Event::Archive);
    assert_eq!(ran.rt.state.mail.open_key(), Some(&key), "it stays");
    ran.wait(1.5);
    assert!(drawn(&ran), "and is there to be read");
    ran.send(Event::Archive);
    assert_ne!(ran.rt.state.mail.open_key(), Some(&key), "seen, it goes");
}
