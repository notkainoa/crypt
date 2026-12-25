//! What a second press of Send does once the first has asked something. The presses go straight to
//! the composer: `App::step` lets the engine answer too, and the demo's has no account to begin the
//! draft in, so it would refuse it and close the message.

use super::*;
use crate::compose::{Field, SendState};

/// A new message of an account's, ready to send: Send later is only for those.
fn writing(name: &str, subject: &str, body: &str) -> App {
    let path = std::env::temp_dir().join(format!("inbox-asked-{}-{name}", std::process::id()));
    let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
    app.step(Event::DismissNotice);
    app.step(Event::Compose(Mode::New));
    let begun = app.composer.draft.clone().expect("a new message");
    let draft = app.composer.outbox.begin(&begun.account, true, Mode::New, None, None, begun.fields);
    app.composer.load(draft);
    app.composer.pick(Field::To, "Priya Shah <priya.shah@example.com>".to_owned());
    app.composer.edit(Field::Subject).replace_text(subject.to_owned());
    app.composer.edited(Field::Subject);
    app.composer.edit(Field::Body).replace_text(body.to_owned());
    app.composer.edited(Field::Body);
    app
}

/// Long enough after the question to have read it.
fn read_it(app: &mut App) {
    app.composer.asked_at = Instant::now().checked_sub(Duration::from_secs(1));
}

fn state(app: &App) -> Option<&SendState> {
    app.composer.outbox.outgoing.last().map(|o| &o.state)
}

const ASKED: [(&str, &str, &str); 2] = [("file", "The deck", "Hi Priya,\n\nThe deck is attached."), ("subject", "", "Hi Priya,\n\nSee you at seven.")];

#[test]
fn a_double_click_on_send_doesnt_answer_its_question() {
    for (name, subject, body) in ASKED {
        let mut app = writing(&format!("twice-{name}"), subject, body);
        app.compose(ComposeAct::Send, None);
        app.compose(ComposeAct::Send, None);
        assert!(app.composer.draft.is_some() && state(&app).is_none(), "{name}: sent before it could be read");
        assert!(app.composer.line.is_some(), "{name}: the question is there");
        read_it(&mut app);
        app.compose(ComposeAct::Send, None);
        assert!(app.composer.draft.is_none(), "{name}: sent once it was answered");
        assert!(matches!(state(&app), Some(SendState::Held { .. })), "{name}");
    }
}

#[test]
fn send_later_keeps_its_time_after_a_question() {
    let at = crate::compose::now_ms() + 20 * 3_600_000;
    for (name, subject, body) in ASKED {
        let mut app = writing(&format!("later-{name}"), subject, body);
        app.compose(ComposeAct::SendLater(at), None);
        assert!(app.composer.draft.is_some() && state(&app).is_none(), "{name}: asked first");
        assert!(app.composer.line.as_ref().is_some_and(|(line, _)| line.ends_with(crate::words::STILL_LATER)), "{name}: it says so");
        read_it(&mut app);
        app.compose(ComposeAct::Send, None);
        assert!(matches!(state(&app), Some(SendState::Scheduled { at_ms }) if *at_ms == at), "{name}: at the time chosen, not now");
    }
}

#[test]
fn send_later_keeps_its_time_once_what_was_asked_about_is_fixed() {
    let at = crate::compose::now_ms() + 20 * 3_600_000;
    let mut app = writing("fixed", "", "Hi Priya,\n\nSee you at seven.");
    app.compose(ComposeAct::SendLater(at), None);
    app.composer.edit(Field::Subject).replace_text("Seven".to_owned());
    app.composer.edited(Field::Subject);
    assert!(app.composer.line.is_none(), "nothing left to ask");
    read_it(&mut app);
    app.compose(ComposeAct::Send, None);
    assert!(matches!(state(&app), Some(SendState::Scheduled { at_ms }) if *at_ms == at));
}

#[test]
fn a_time_belongs_to_its_own_message() {
    let mut app = writing("own", "", "Hi Priya,\n\nSee you at seven.");
    app.compose(ComposeAct::SendLater(crate::compose::now_ms() + 20 * 3_600_000), None);
    let draft = app.composer.draft.clone().expect("still being written");
    app.composer.load(draft);
    assert_eq!(app.composer.goes_at(crate::compose::now_ms()), None);
}
