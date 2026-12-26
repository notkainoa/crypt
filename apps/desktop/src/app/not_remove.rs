//! Removing an account is for the app on the Mac the mail is on. A window that is another device to the
//! service (the web page, another Mac's window) says so before anything is asked or taken back. The
//! service here is the real one with the demo's mail, and the window is let in with a one-use code, as
//! a phone is.

use super::on_service::{Service, window};
use super::*;

#[test]
fn only_the_app_where_the_mail_is_removes_an_account() {
    let service = Service::start("not-remove");
    let words = format!("{} {}", crate::words::NOT_REMOVED, crate::words::ONLY_ON_THE_MAC);

    let (mut ran, account) = window("not-remove-device", service.target(false), &service.path);
    ran.rt.update(|s, tx| s.account(Action::AskRemove(account.clone()), tx));
    let accounts = &mut ran.rt.state.accounts;
    assert_eq!(accounts.confirm, None, "not even asked");
    assert_eq!(accounts.not_done.take(), Some((account.clone(), words.clone())));

    // Asked while the mail was still this Mac's, and confirmed when it was another's.
    ran.rt.state.accounts.confirm = Some(account.clone());
    ran.rt.update(|s, tx| s.account(Action::Remove(account.clone()), tx));
    let accounts = &ran.rt.state.accounts;
    assert!(accounts.held_remove.is_none() && accounts.confirm.is_none());
    assert_eq!(accounts.not_done, Some((account.clone(), words.clone())));

    // Confirmed while the mail was still this Mac's, and its eight seconds end on another's: nothing that
    // waits to be sent is taken back, and nothing is asked of the service.
    ran.rt.state.accounts.not_done = None;
    let outbox = &mut ran.rt.state.composer.outbox;
    let waits = outbox.begin(&account, false, Mode::New, None, None, crate::compose::Fields { subject: "Dinner".into(), ..Default::default() }).id;
    outbox.send(&waits, inbox_core::time::now_ms() + 3_600_000);
    ran.rt.state.accounts.held_remove = Some((account.clone(), Instant::now() - Duration::from_secs(9)));
    ran.rt.update(|s, tx| {
        poll(s, 1000.0, tx);
    });
    let accounts = &ran.rt.state.accounts;
    assert!(accounts.held_remove.is_none() && accounts.removing.is_empty());
    assert_eq!(accounts.not_done, Some((account.clone(), words)));
    let (still, _) = ran.rt.state.composer.outbox.take_sending(&account, 0);
    assert_eq!(still.iter().map(|s| s.draft.id.as_str()).collect::<Vec<_>>(), [waits], "it still waits to go");

    // And the service itself says no to this window, over its open connection.
    let engine = ran.rt.state.engine.as_mut().expect("the service");
    let asked = engine.submit(Command::Remove(account)).expect("asked");
    let until = Instant::now() + Duration::from_secs(30);
    let said = loop {
        match engine.try_event() {
            Some(EngineEvent::Reply { id, result }) if id == asked => break result,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
        assert!(Instant::now() < until, "no answer");
    };
    assert!(matches!(said, Err(Fault::Provider(p)) if p.reason == "onlyOnTheMac"), "{said:?}");

    // The app on the Mac itself is asked whether it's sure, as before.
    let (mut ran, account) = window("not-remove-own", service.target(true), &service.path);
    ran.rt.update(|s, tx| s.account(Action::AskRemove(account.clone()), tx));
    assert_eq!(ran.rt.state.accounts.confirm, Some(account));
    assert_eq!(ran.rt.state.accounts.not_done, None);
}
