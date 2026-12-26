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

/// Removed a moment ago, its Undo still there, and added again: the steps go on as for any address,
/// and it is gone before it is added, or the engine would say that it is here already. Another
/// account's removal goes on waiting for its Undo.
#[test]
fn an_account_added_again_does_not_wait_for_its_own_removal() {
    for (address, goes) in [("jordan@icloud.example", true), ("sam@icloud.example", false)] {
        let path = std::env::temp_dir().join(format!("inbox-back-{goes}-{}", std::process::id()));
        let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
        app.step(Event::DismissNotice);
        app.mail.show_addresses(vec!["Jordan@icloud.example".to_owned()], None);
        let account = app.mail.directory().accounts[0].clone();
        app.accounts.held_remove = Some((account.info.id.clone(), Instant::now()));
        app.accounts.form.address.replace_text(address.to_owned());
        app.accounts.form.edited(crate::accounts::Field::Address);
        app.continue_from_address();
        assert!(matches!(app.accounts.form.status, Status::Looking), "{address}: sent back to the account that goes: {:?}", app.accounts.form.status);
        assert!(app.accounts.held_remove.is_some(), "only looked up yet");
        let form = inbox_api::ImapInput {
            name: "jordan".into(), host: "imap.mail.me.com".into(), user: address.into(), port: 993, tls: inbox_api::Tls::Implicit,
            password: zeroize::Zeroizing::new("made-up".into()), test_ca: None, fixture_secret_file: true, smtp: None, receive_only: true,
        };
        app.gone_before_added(&[account], &form);
        assert_eq!(app.accounts.held_remove.is_none(), goes, "{address}");
    }
}

/// The start of the app asks every account for new mail, and the engine takes that for the person's
/// press: a refused password was tried again at every start, and some servers lock an account for that.
/// Check for new mail still asks.
#[test]
fn a_start_leaves_an_account_with_a_refused_password_alone() {
    use inbox_api::{Trouble, TroubleKind};
    let trouble = |kind, reason| Trouble { kind, since_ms: 1, attempts: 1, next_attempt_ms: None, reason };
    for (name, trouble, asked) in [
        ("fine", None, true),
        ("needed", Some(trouble(TroubleKind::SignIn, None)), false),
        ("waited-out", Some(trouble(TroubleKind::Unavailable, Some("signInUnsure"))), false),
        ("away", Some(trouble(TroubleKind::Unavailable, Some("serverUnreachable"))), true),
    ] {
        let path = std::env::temp_dir().join(format!("inbox-start-{name}-{}", std::process::id()));
        let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
        app.mail.show_addresses(vec!["jordan@icloud.example".to_owned()], None);
        if let Some(t) = trouble {
            app.mail.show_trouble(t);
        }
        // (The demo's other accounts are well, and asked.)
        let id = app.mail.directory().accounts[0].info.id.clone();
        let asks = |app: &App| app.pending.values().any(|p| matches!(p, Pending::Sync(a) if *a == id));
        // As at a start: nothing has been asked yet, and the accounts are known.
        app.checked = None;
        app.accounts.busy.clear();
        app.pending.retain(|_, p| !matches!(p, Pending::Sync(_)));
        app.drain(0.0, None);
        assert!(app.checked.is_some(), "{name}: the start looks for mail");
        assert_eq!(asks(&app), asked, "{name}");
        app.accounts.busy.clear();
        app.pending.retain(|_, p| !matches!(p, Pending::Sync(_)));
        app.check_mail(true);
        assert!(asks(&app), "{name}: the person's press");
    }
}
