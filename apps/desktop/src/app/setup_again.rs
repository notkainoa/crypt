//! The setup after an account is added, closed halfway, in the whole app on the demo's mail: it's
//! what opens next time, so nobody meets sorted mail without having been asked about AI. And its try-out
//! (`trying.rs`), where nothing that's typed goes anywhere.

use super::questions::Ran;
use super::*;
use crate::onboard::setup::{Act, Brain};
use inbox_api::{AiConfigView, AiProviderId};

fn again(name: &str) -> Ran {
    let mut ran = Ran::new(name);
    ran.rt.state.onboard.resume_setup();
    ran.wait(0.5);
    ran
}

fn go(ran: &mut Ran, act: Act) {
    ran.rt.update(|s, tx| s.setup_go(act, tx));
    ran.wait(0.2);
}

#[test]
fn a_setup_closed_halfway_is_up_until_it_is_finished() {
    let mut ran = again("setup-again");
    let shown = |ran: &Ran, key: &str| ran.rt.elements().iter().any(|e| e.key.as_deref() == Some(key));
    assert!(ran.rt.state.onboard.unfinished && shown(&ran, "setup-stage"));
    go(&mut ran, Act::Sort);
    // The question, with nothing chosen for them.
    assert!(matches!(ran.rt.state.onboard.setup.as_ref().map(|x| &x.brain), Some(Brain::Pick(None))));
    ran.rt.update(|s, tx| s.setup_done(tx));
    ran.wait(0.5);
    assert!(!ran.rt.state.onboard.unfinished && !shown(&ran, "setup-stage"));
}

#[test]
fn an_ai_turned_on_before_it_was_closed_is_not_asked_about_again() {
    let mut ran = again("setup-again-ai");
    ran.rt.state.mail.ai.config = Some(AiConfigView { auto_triage: true, provider: AiProviderId::Anthropic, ..Default::default() });
    go(&mut ran, Act::Sort);
    assert!(matches!(ran.rt.state.onboard.setup.as_ref().map(|x| &x.brain), Some(Brain::On(Some(AiProviderId::Anthropic), _))));
}

/// The try-out, from the address to the inbox: each page as a new person has it, and the engine never
/// told of an address, a password or a key.
#[test]
fn a_try_out_goes_from_an_address_to_the_inbox_and_asks_the_engine_nothing() {
    let mut ran = Ran::new("try-out");
    ran.rt.state.try_out();
    ran.wait(1.5);
    let shown = |ran: &Ran, key: &str| ran.rt.elements().iter().any(|e| e.key.as_deref() == Some(key));
    assert!(shown(&ran, "onboard-field-address"));
    ran.rt.state.accounts.form.address = rune::TextEdit::new("nora@gmail.com");
    ran.rt.update(|s, tx| s.onboard_act(crate::onboard::Act::Continue, tx));
    wait_for(&mut ran, |s| s.onboard.stage == crate::onboard::Stage::GmailWhy);
    ran.rt.update(|s, tx| s.onboard_act(crate::onboard::Act::MakeOne, tx));
    ran.rt.state.accounts.form.password = rune::TextEdit::new("abcdefghijklmnop").secure();
    ran.rt.update(|s, tx| s.onboard_act(crate::onboard::Act::Connect, tx));
    wait_for(&mut ran, |s| s.onboard.setup.is_some());
    assert!(ran.rt.state.accounts.form.password.text.is_empty(), "nothing typed is kept");
    // A key typed there is taken for one, and none is kept.
    go(&mut ran, Act::Sort);
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Anthropic, tx));
    ran.rt.state.mail.ai_key_input = rune::TextEdit::new("sk-made-up").secure();
    ran.rt.update(|s, tx| s.setup_turn_on(tx));
    wait_for(&mut ran, |s| s.onboard.setup.as_ref().is_some_and(|x| x.brain.on()));
    assert!(ran.rt.state.mail.ai.config.as_ref().is_none_or(|c| c.key_source == inbox_api::KeySource::None));
    ran.rt.update(|s, tx| s.setup_done(tx));
    ran.wait(0.5);
    assert!(!ran.rt.state.onboard.shown && !shown(&ran, "setup-stage"));
}

/// Answers there come by the real clock.
fn wait_for(ran: &mut Ran, done: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(&ran.rt.state) {
        assert!(Instant::now() < end, "it never came");
        std::thread::sleep(Duration::from_millis(40));
        ran.beat();
    }
}

/// Picking OpenCode or connecting to it turns nothing on; it can be turned on once it's connected and
/// has a model to sort with.
#[test]
fn opencode_waits_for_turn_on_ai() {
    use inbox_api::{OpenCode, OpenCodeHere};
    let mut ran = again("setup-opencode");
    let status = |on: bool, here: OpenCodeHere| OpenCode { on, model: None, models: vec![], address: None, absent: false, here, problem: None, resumes_at_ms: None, sorting_off: false, writes: false };
    ran.rt.state.mail.set_opencode(status(false, OpenCodeHere::Missing));
    go(&mut ran, Act::Sort);
    let tiles = |ran: &Ran| ran.rt.state.onboard.setup.as_ref().map(|x| x.offered.len());
    assert_eq!(tiles(&ran), Some(5), "not on this Mac: no tile of its own");
    go(&mut ran, Act::Pour);
    ran.rt.state.mail.set_opencode(status(false, OpenCodeHere::Stopped));
    go(&mut ran, Act::Sort);
    assert_eq!(tiles(&ran), Some(6));
    let ready = |ran: &Ran| crate::onboard::setup::ready(&ran.rt.state, AiProviderId::OpenCode);
    let sorts = |ran: &Ran| ran.rt.state.mail.ai.config.as_ref().is_some_and(|c| c.auto_triage);
    assert!(!ready(&ran));
    ran.rt.state.mail.set_opencode(status(true, OpenCodeHere::Running));
    ran.rt.state.mail.ai.config = Some(AiConfigView { provider: AiProviderId::OpenCode, triage_model: String::new(), ..Default::default() });
    assert!(!ready(&ran), "no model yet");
    ran.rt.state.mail.ai.config = Some(AiConfigView { provider: AiProviderId::OpenCode, triage_model: "opencode/jev-1.13-free".to_owned(), ..Default::default() });
    assert!(ready(&ran) && !sorts(&ran));
}
