//! On the way to another place its list isn't there yet, and the last place's rows stay on screen: as
//! they were. They took on the new place's row for those frames, shorter and without their buttons.

use super::questions::Ran;
use super::*;

/// Each row on screen and its buttons' line, by key, and how tall each is.
fn rows(ran: &Ran) -> Vec<(String, i32)> {
    let mut rows: Vec<_> = ran.rt.elements().into_iter().filter(|e| !e.exiting).filter_map(|e| Some((e.key?, e.rect[3].round() as i32))).filter(|(key, _)| key.starts_with("work:") || key.starts_with("family:") || key.starts_with("personal:")).collect();
    rows.sort();
    rows
}

#[test]
fn rows_left_for_another_place_stay_as_they_were_until_its_list_is_there() {
    let mut ran = Ran::new("held-rows");
    ran.rt.state.step(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU));
    ran.frames();
    assert!(crate::parts::list::needs_you(&ran.rt.state.mail));
    let before = rows(&ran);
    assert!(before.len() > 4, "{before:?}");

    ran.rt.update(|s, tx| s.send(Event::Go('a'), tx));
    ran.rt.frame(0.016);
    assert!(ran.rt.state.mail.arriving(), "All mail is still being read");
    assert_eq!(rows(&ran), before);

    ran.frames();
    assert!(!ran.rt.state.mail.arriving() && !crate::parts::list::needs_you(&ran.rt.state.mail));
    assert_ne!(rows(&ran), before, "All mail's own rows, one height");

    // Back, by the same way: All mail's rows don't grow the inbox's buttons either.
    let before = rows(&ran);
    ran.rt.update(|s, tx| s.send(Event::Go('i'), tx));
    ran.rt.frame(0.016);
    if ran.rt.state.mail.arriving() {
        assert_eq!(rows(&ran), before);
    }
    ran.frames();
    assert!(crate::parts::list::needs_you(&ran.rt.state.mail));
}
