//! An account is removed just as one of its emails begins to go, and this window hasn't heard of that:
//! what the engine says of it counts. (It was in Drafts as "What it hadn't sent", and sent.)

use super::on_service::{Service, window};
use super::*;
use crate::compose::Fields;

#[test]
fn an_email_the_engine_has_begun_is_never_called_unsent() {
    let service = Service::start("too-late");
    let (mut ran, account) = window("too-late", service.target(true), &service.path);
    let app = &mut ran.rt.state;
    let d = app.composer.outbox.begin(&account, false, Mode::New, None, None, Fields { subject: "Keys".into(), ..Fields::default() });
    app.composer.outbox.send(&d.id, inbox_core::time::now_ms() - 9_990);
    // The engine has it, and as far as this window knows it only waits. (It has no such email to give
    // back: its answer is the one for an email that has begun.)
    app.composer.outbox.on_its_way(&d.id, 999, false);
    std::thread::sleep(Duration::from_millis(20));
    app.accounts.held_remove = Some((account.clone(), Instant::now() - Duration::from_secs(9)));
    let until = Instant::now() + Duration::from_secs(30);
    let mut asked = false;
    loop {
        ran.rt.update(|s, tx| {
            poll(s, 1000.0, tx);
        });
        let app = &ran.rt.state;
        assert!(app.unsent.iter().all(|d| d.went), "called unsent with nobody asked");
        asked |= !app.accounts.removing.is_empty();
        // (The demo's account can't be removed: that is refused at the end.)
        if asked && app.accounts.removing.is_empty() {
            break;
        }
        assert!(Instant::now() < until, "no answer");
        std::thread::sleep(Duration::from_millis(5));
    }
    let said = ran.rt.state.accounts.not_done.clone().map(|(_, line)| line).unwrap_or_default();
    assert!(said.starts_with(crate::words::NOT_REMOVED), "{said}");
    assert!(!said.contains("in Drafts"), "nothing was taken back: {said}");
}
