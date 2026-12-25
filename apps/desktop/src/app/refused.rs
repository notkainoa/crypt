//! What is said of messages the mail server refused: one notice takes another's place, so ones that
//! come together are said together.

use super::*;
use crate::compose::{Fields, Happened};

fn notice(app: &App) -> &str {
    match app.mail.notice() {
        crate::mail::Notice::Shown { text, .. } => text,
        crate::mail::Notice::None => "",
    }
}

#[test]
fn refusals_that_come_together_are_said_together() {
    let path = std::env::temp_dir().join(format!("inbox-refused-{}", std::process::id()));
    let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
    app.step(Event::DismissNotice);
    let mut refuse = |subject: &str, now: f64| {
        let d = app.composer.outbox.begin("work", false, Mode::New, None, None, Fields { subject: subject.into(), ..Fields::default() });
        app.happened(Happened::Failed(d, "The message is larger than the server allows.".into()), now);
        notice(&app).to_owned()
    };
    assert_eq!(refuse("Keys", 10.0), "“Keys”: The message is larger than the server allows.");
    assert_eq!(refuse("Lease", 10.2), "2 messages weren't sent. They're in Drafts, each with the reason.");
    assert_eq!(refuse("Plan", 11.0), "3 messages weren't sent. They're in Drafts, each with the reason.");
    // Long after that notice went: news of its own.
    assert_eq!(refuse("Rent", 500.0), "“Rent”: The message is larger than the server allows.");
}

/// A change asked for on an account's page in Settings and turned down is said there: Settings covers
/// the window, and the notice under it came out only after Settings had closed.
#[test]
fn an_account_change_that_fails_is_said_where_it_was_asked_for() {
    let path = std::env::temp_dir().join(format!("inbox-not-done-{}", std::process::id()));
    let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
    app.step(Event::DismissNotice);
    app.step(Event::OpenSettings);
    assert_eq!(*app.mail.overlay(), Overlay::Settings);
    app.accounts.detail = Some("work".into());
    app.account_answer(Pending::Rename("work".into()), 1, Err(Fault::Storage));
    let (account, line) = app.accounts.not_done.clone().expect("on the page");
    assert_eq!(account, "work");
    assert!(line.starts_with("Couldn't rename the account. "), "{line}");
    assert_eq!(notice(&app), "", "and once is enough");
    // Another account's page is open by now: not about that one.
    app.accounts.not_done = None;
    app.accounts.detail = Some("home".into());
    app.account_answer(Pending::Role("work".into()), 2, Err(Fault::Storage));
    assert_eq!(app.accounts.not_done, None);
}
