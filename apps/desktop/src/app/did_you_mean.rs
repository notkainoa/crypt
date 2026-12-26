//! An address that looks mistyped is asked about before anything is looked up from it or a password
//! is asked for: a domain one letter from Gmail's may be anybody's.

use super::*;

fn typed(name: &str, address: &str) -> App {
    let path = std::env::temp_dir().join(format!("inbox-typo-{name}-{}", std::process::id()));
    let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
    app.step(Event::DismissNotice);
    write(&mut app, address);
    app
}
fn write(app: &mut App, address: &str) {
    app.accounts.form.address.replace_text(address.to_owned());
    app.accounts.form.edited(Field::Address);
}

#[test]
fn a_slip_stops_until_the_person_has_answered() {
    let mut app = typed("asks", "user@gmial.com");
    app.continue_from_address();
    let f = &app.accounts.form;
    assert_eq!(f.typo, Some("gmail.com"));
    assert!(matches!(f.status, Status::Editing) && f.step == crate::accounts::Step::Address, "it went on: {:?}", f.status);
    // Corrected: nothing to ask.
    write(&mut app, "user@gmail.com");
    assert_eq!(app.accounts.form.typo, None);
    app.continue_from_address();
    assert_eq!(app.accounts.form.typo, None);
    assert!(!matches!(app.accounts.form.status, Status::Editing), "it goes on");
}

#[test]
fn an_address_the_person_says_is_right_is_asked_about_once() {
    let mut app = typed("right", "user@Gmial.com");
    app.continue_from_address();
    assert_eq!(app.accounts.form.typo, Some("gmail.com"));
    app.accounts.form.address_is_right();
    app.continue_from_address();
    assert_eq!(app.accounts.form.typo, None);
    assert!(!matches!(app.accounts.form.status, Status::Editing), "it goes on");
    // Another one is another question.
    app.accounts.form.status = Status::Editing;
    write(&mut app, "user@outlok.com");
    app.continue_from_address();
    assert_eq!(app.accounts.form.typo, Some("outlook.com"));
}

/// As the person pauses in typing, the address is looked up; a slip's domain isn't told of it, and the
/// right one is offered in the same moment.
#[test]
fn a_slip_is_not_looked_up_while_it_is_typed() {
    for (address, asked) in [("user@gmial.com", false), ("user@fieldnote.example", true)] {
        let mut ran = super::questions::Ran::new(if asked { "looked-up" } else { "typo-looked-up" });
        // (In the try-out, so nobody is asked in earnest.)
        ran.rt.state.try_out();
        write(&mut ran.rt.state, address);
        ran.rt.update(|s, tx| s.retarget(tx));
        ran.wait(1.5);
        let f = &ran.rt.state.accounts.form;
        assert_eq!(f.peeked.is_some() || f.lookup.as_ref().is_some_and(|l| l.request.is_some()), asked, "{address}");
        assert_eq!(f.lookup.as_ref().is_some_and(|l| l.held), !asked, "{address}");
    }
}

/// In Settings the question stands in the line that said something else before: an address looked up, or
/// the one typed before.
#[test]
fn the_question_goes_before_whatever_else_is_said() {
    let mut ran = super::questions::Ran::new("typo-first");
    ran.send(Event::AddAccount);
    write(&mut ran.rt.state, "user@icloud.com");
    ran.rt.update(|s, tx| s.retarget(tx));
    write(&mut ran.rt.state, "user@gmial.com");
    ran.rt.update(|s, _| s.continue_from_address());
    ran.frames();
    let tree = ran.rt.accessibility_json().to_string();
    assert!(tree.contains("Did you mean gmail.com?") && tree.contains("Use gmail.com"), "the question isn't on screen");
}

#[test]
fn providers_that_look_alike_are_not_slips() {
    // Real ones a letter or two from another, and a domain of one's own.
    for fine in ["a@mail.com", "a@gmail.com", "a@ymail.com", "a@gmx.com", "a@gmx.net", "a@me.com", "a@live.com", "a@hotmail.co.uk", "a@yahoo.co.uk", "a@fastmail.fm", "a@fieldnote.example"] {
        assert_eq!(crate::accounts::near_miss(fine), None, "{fine}");
    }
}
