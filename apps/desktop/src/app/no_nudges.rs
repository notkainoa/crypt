//! Nobody is told that an answer is overdue, nor offered words to push for one: in the whole window on
//! the demo's mail, whose stored records say both, with no AI connected.

use super::questions::Ran;
use super::*;
use crate::mail::Item;
use inbox_api::{ActionKind, Row};

/// Nothing on screen says it: no mark, no button by its name or its words, and no row among what it
/// says it offers. (A mail may say what it likes.)
fn check(ran: &Ran, at: &str) {
    let pushes = |s: &str| ["overdue", "follow up", "follow-up", "nudge"].iter().any(|w| s.to_lowercase().contains(w));
    let mut buttons = 0;
    for e in ran.rt.elements().into_iter().filter(|e| !e.exiting) {
        let (label, text) = (e.label.unwrap_or_default(), e.text.unwrap_or_default());
        assert!(!text.starts_with("Overdue") && text != "Follow up", "{at}: {text}");
        if e.role == "button" {
            buttons += 1;
            assert!(!pushes(&label), "{at}: a button says {label}");
        }
        if let Some((_, offered)) = label.split_once(", actions: ") {
            assert!(!pushes(offered), "{at}: a row offers {offered}");
        }
    }
    assert!(buttons > 0, "{at}: nothing on screen to check");
}

#[test]
fn waiting_on_pushes_nobody_for_an_answer() {
    let mut ran = Ran::new("no-nudges");
    ran.rt.state.step(Event::SetTab(inbox_core::views::HOME_WAITING_ON));
    ran.frames();
    let rows: Vec<inbox_api::Summary> = ran.rt.state.mail.list().held().iter().filter_map(|r| if let Row::Thread(t) = r { Some(t.clone()) } else { None }).collect();
    // What is stored says both, on rows and for the open mail.
    let stored = |t: &inbox_api::Summary| t.triage.as_ref().is_some_and(|r| r.waiting_overdue && r.row_actions.iter().any(|a| a.live() && a.label == "Follow up"));
    assert!(rows.iter().filter(|t| stored(t)).count() >= 2, "the demo has such mail");
    check(&ran, "the list");
    let mut nudged = 0;
    for t in &rows {
        // With the cursor on it, a row shows all it offers.
        ran.rt.state.step(Event::Point(Item::Thread(t.key.clone())));
        ran.frames();
        check(&ran, &format!("the row of {:?}", t.facts.subject));
        ran.rt.state.step(Event::Activate(Item::Thread(t.key.clone())));
        ran.frames();
        let page = ran.rt.state.mail.reader().page.as_ref().filter(|p| p.key == t.key).expect("the mail, open");
        nudged += usize::from(page.triage.as_ref().is_some_and(|r| r.reader_actions.iter().any(|a| a.live() && a.kind == ActionKind::FollowUp)));
        check(&ran, &format!("{:?}, open", t.facts.subject));
        ran.rt.state.step(Event::Back);
        ran.frames();
    }
    assert!(nudged > 0, "the demo's open mail has such an action");
}
