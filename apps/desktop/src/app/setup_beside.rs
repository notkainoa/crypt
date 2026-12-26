//! The setup beside its straight path, in the whole app on the demo's mail with the engine answering:
//! keys pressed over the real inbox behind it, AI turned on in Settings or before its settings were
//! known, a key for another provider, one that couldn't be saved, and the account taken away.

use super::questions::Ran;
use super::*;
use crate::mail::ai_state::AiReq;
use crate::onboard::setup::{Act, Brain, Try};
use inbox_api::{AiConfigPatch, AiProviderId};
use std::io::{Read as _, Write as _};

fn window(name: &str) -> Ran {
    let mut ran = Ran::new(name);
    ran.rt.on_key = Some(on_key);
    ran.rt.state.onboard.resume_setup();
    ran.wait(1.5);
    ran
}

fn go(ran: &mut Ran, act: Act) {
    ran.rt.update(|s, tx| s.setup_go(act, tx));
    ran.wait(0.4);
}

fn act(ran: &Ran) -> Option<Act> {
    ran.rt.state.onboard.setup.as_ref().map(|x| x.act)
}

fn brain(ran: &Ran) -> Option<Brain> {
    ran.rt.state.onboard.setup.as_ref().map(|x| x.brain.clone())
}

fn key(ran: &mut Ran, key: rune::Key, cmd: bool) {
    ran.rt.key(KeyEvent { key, mods: rune::Mods { cmd, ..rune::Mods::default() } });
    ran.wait(0.3);
}

/// What the engine has: whether it sorts with an AI, and which.
fn engine(ran: &mut Ran) -> (bool, AiProviderId) {
    ran.rt.state.mail.ai.ask(AiReq::ConfigGet);
    ran.wait(0.4);
    let c = ran.rt.state.mail.ai.config.as_ref().expect("the settings");
    (c.auto_triage, c.provider)
}

fn settings(ran: &mut Ran, patch: AiConfigPatch) {
    ran.rt.state.mail.ai.ask(AiReq::ConfigSet(patch));
    ran.frames();
}

/// What a key could have changed in the inbox behind: the mail that's open, the list's cursor and
/// place, what's written, search or the chat, and what's unread.
fn behind(ran: &Ran) -> String {
    let s = &ran.rt.state;
    let unread: Vec<_> = s.mail.list().held().iter().filter_map(|r| if let inbox_api::Row::Thread(t) = r { Some(t.facts.unread) } else { None }).collect();
    format!("{:?} {:?} {:?} {} {} {:?} {unread:?}", s.mail.open_key(), s.mail.cursor(), s.mail.band_scope(), s.composer.draft.is_some(), s.mail.unified_chat.open, s.mail.overlay())
}

#[test]
fn return_goes_on_and_no_key_reaches_the_inbox_behind() {
    let mut ran = window("setup-keys");
    let was = behind(&ran);
    let others = |ran: &mut Ran, was: &str, on: &str| {
        use rune::Key as K;
        let keys = [K::Down, K::Up, K::PageDown, K::Home, K::Escape, K::Backspace, K::Text("j".into()), K::Text("u".into())];
        for k in keys.into_iter().map(|k| (k, false)).chain(['k', 'l', 'f', '2', 'n', 'z', 'r'].map(|c| (K::Command(c), true))) {
            key(ran, k.0.clone(), k.1);
            assert_eq!(behind(ran), was, "{:?} on {on}", k.0);
        }
    };
    others(&mut ran, &was, "the first page");
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!((behind(&ran), act(&ran)), (was.clone(), Some(Act::Sort)), "Return is Continue");
    // The key field has the keys: its letters are its own, every chord stays here.
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Anthropic, tx));
    ran.wait(0.6);
    assert!(ran.rt.elements().iter().any(|e| e.focused && e.key.as_deref() == Some("input")), "the field has the keys");
    key(&mut ran, rune::Key::Text("s".into()), false);
    assert_eq!(ran.rt.state.mail.ai_key_input.text, "s");
    let was_picked = behind(&ran);
    others(&mut ran, &was_picked, "the key field");
    // Nothing has the keys in the practice: Return is nobody's.
    go(&mut ran, Act::Play);
    let was_play = behind(&ran);
    for _ in 0..2 {
        key(&mut ran, rune::Key::Enter, false);
        assert_eq!((behind(&ran), act(&ran)), (was_play.clone(), Some(Act::Play)));
    }
    go(&mut ran, Act::Yours);
    // At once, before the page has come in, it's nobody's either; then it's the button's.
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!(ran.rt.state.mail.open_key(), None);
    ran.wait(1.0);
    if ran.rt.state.onboard.setup.is_some() {
        key(&mut ran, rune::Key::Enter, false);
    }
    ran.wait(0.4);
    assert!(ran.rt.state.onboard.setup.is_none(), "Return is Open inbox");
    assert_eq!(ran.rt.state.mail.open_key(), None, "and opens no mail");
}

#[test]
fn settings_still_opens_over_it() {
    let mut ran = window("setup-settings");
    key(&mut ran, rune::Key::Command(','), true);
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::Settings);
    key(&mut ran, rune::Key::Escape, false);
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::None);
    // And gives the keys back.
    ran.wait(1.0);
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!((act(&ran), ran.rt.state.mail.open_key()), (Some(Act::Sort), None));
}

#[test]
fn an_ai_turned_on_in_settings_over_the_page_is_what_it_shows() {
    let mut ran = window("setup-beside-on");
    go(&mut ran, Act::Sort);
    assert_eq!(brain(&ran), Some(Brain::Pick(None)));
    settings(&mut ran, AiConfigPatch { provider: Some(AiProviderId::Ollama), auto_triage: Some(true), ..Default::default() });
    ran.wait(0.4);
    assert!(matches!(brain(&ran), Some(Brain::On(Some(AiProviderId::Ollama), _))), "{:?}", brain(&ran));
    // And off again there: it's asked about again.
    settings(&mut ran, AiConfigPatch { auto_triage: Some(false), ..Default::default() });
    ran.wait(0.4);
    assert_eq!(brain(&ran), Some(Brain::Pick(None)));
}

/// In the moment before the page has caught up, too: a press never sends mail, or leaves it going out
/// under words that say it isn't.
#[test]
fn not_now_and_a_pick_turn_sorting_with_ai_off() {
    for pick in [None, Some(AiProviderId::Ollama)] {
        let mut ran = window(if pick.is_some() { "setup-beside-pick" } else { "setup-beside-not-now" });
        go(&mut ran, Act::Sort);
        settings(&mut ran, AiConfigPatch { provider: Some(AiProviderId::OpenRouter), auto_triage: Some(true), ..Default::default() });
        if let Some(x) = &mut ran.rt.state.onboard.setup {
            x.brain = Brain::Pick(None);
        }
        ran.rt.update(|s, tx| if let Some(p) = pick { s.setup_pick(p, tx) } else { s.setup_no_ai(tx) });
        assert!(!engine(&mut ran).0, "{pick:?}: an AI goes on sorting");
    }
}

#[test]
fn nothing_is_chosen_before_the_settings_are_known() {
    let mut ran = window("setup-unknown");
    go(&mut ran, Act::Sort);
    ran.rt.state.mail.ai.config = None;
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Ollama, tx));
    assert_eq!(brain(&ran), Some(Brain::Pick(None)));
    // They come, and the page goes on.
    ran.wait(1.5);
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Ollama, tx));
    assert_eq!(brain(&ran), Some(Brain::Pick(Some(AiProviderId::Ollama))));
}

#[test]
fn a_key_typed_for_one_is_never_anothers() {
    let mut ran = window("setup-other-key");
    go(&mut ran, Act::Sort);
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Anthropic, tx));
    ran.rt.state.mail.ai_key_input = TextEdit::new("sk-ant-made-up").secure();
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Gemini, tx));
    assert_eq!(ran.rt.state.mail.ai_key_input.text, "");
}

/// A made-up OpenAI on this computer that likes every key, and how often it was asked.
fn likes_every_key() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let at = format!("http://{}", listener.local_addr().expect("address"));
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
            let mut buf = [0u8; 65536];
            let _ = stream.read(&mut buf);
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let answer = r#"{"id":"x","object":"chat.completion","data":[{"id":"gpt-5.6-mini"}],"choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
        }
    });
    (at, asked)
}

/// With an older key saved, one that can't be saved (it's too long) turns nothing on by the older
/// one's answer. One that can be does.
#[test]
fn only_the_key_that_was_saved_turns_it_on() {
    let mut ran = window("setup-not-saved");
    let (at, _) = likes_every_key();
    settings(&mut ran, AiConfigPatch { provider: Some(AiProviderId::OpenAi), custom_base_url: Some(at), ..Default::default() });
    ran.rt.state.mail.ai.ask(AiReq::KeySet { provider: AiProviderId::OpenAi, key: Zeroizing::new("sk-older".into()) });
    ran.wait(0.5);
    go(&mut ran, Act::Sort);
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::OpenAi, tx));
    ran.wait(0.4);
    let press = |ran: &mut Ran, key: &str| {
        ran.rt.state.mail.ai_key_input = TextEdit::new(key).secure();
        ran.rt.update(|s, tx| s.setup_turn_on(tx));
        let end = Instant::now() + Duration::from_secs(20);
        while matches!(brain(ran), Some(Brain::Trying(..))) {
            assert!(Instant::now() < end, "no end to it");
            ran.beat();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    press(&mut ran, &"k".repeat(5000));
    assert!(matches!(brain(&ran), Some(Brain::Refused(AiProviderId::OpenAi, _))), "{:?}", brain(&ran));
    assert!(!engine(&mut ran).0);
    press(&mut ran, "sk-newer");
    assert!(matches!(brain(&ran), Some(Brain::On(Some(AiProviderId::OpenAi), _))), "{:?}", brain(&ran));
    assert_eq!(engine(&mut ran), (true, AiProviderId::OpenAi));
}

/// The only account taken away in Settings over the setup: the first page, once, ready for another.
#[test]
fn without_its_account_the_first_page_is_back() {
    let mut ran = window("setup-removed");
    // As when the account was added a moment ago.
    ran.rt.state.onboard.connected_at = Some(0.1);
    ran.rt.state.step(Event::OpenSettingsAt("accounts-heading"));
    // From here on only the test says what the engine would.
    let s = &mut ran.rt.state;
    s.take_engine().expect("an engine").join();
    let none = serde_json::json!({ "total": 0, "unread": 0 });
    let page = serde_json::from_value(serde_json::json!({
        "repairing": false, "network": "Unknown", "download_anyway": false, "disk_full": false, "damaged": false,
        "repaired": null, "failed_sign_in": null, "revision": 99, "accounts": [], "boxes": [], "unified": [],
        "inbox": none, "provider_inbox": null, "provider_starred": null, "starred": none,
    }))
    .expect("a directory");
    let _asked = s.mail.pump();
    let _fx = s.mail.answer(Req::Directory, Ok(Answer::Directory(page)), 9.0);
    assert!(s.mail.directory().none());
    for n in 0..30 {
        ran.rt.update(|s, tx| {
            poll(s, 10.0 + f64::from(n) * 0.1, tx);
        });
        ran.rt.frame(0.1);
        assert!(ran.rt.state.onboard.setup.is_none(), "the setup is back at look {n}");
    }
    let o = &ran.rt.state.onboard;
    assert!(o.shown && !o.unfinished && o.stage == crate::onboard::Stage::Welcome);
    assert_ne!(*ran.rt.state.mail.overlay(), Overlay::Settings);
}

/// Settings has the same key field: what's left in it there isn't the page's, also while the page asks
/// a provider, and where Settings was up before the page's first look.
#[test]
fn a_sheet_over_it_leaves_no_key_behind() {
    for how in ["picking", "asking", "up before"] {
        let mut ran = if how == "up before" { Ran::new("setup-sheet-before") } else { window(&format!("setup-sheet-{how}")) };
        if how == "up before" {
            ran.send(Event::OpenSettingsAt("ai-heading"));
            ran.rt.state.onboard.resume_setup();
        } else {
            go(&mut ran, Act::Sort);
            ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Anthropic, tx));
            ran.wait(0.4);
            ran.send(Event::OpenSettingsAt("ai-heading"));
        }
        if how == "asking" {
            let s = &mut ran.rt.state;
            s.mail.ai.testing = Some(AiProviderId::Anthropic);
            let x = s.onboard.setup.as_mut().expect("the setup");
            x.brain = Brain::Trying(AiProviderId::Anthropic, Try::Asking, x.now);
        }
        ran.wait(0.4);
        assert_eq!(*ran.rt.state.mail.overlay(), Overlay::Settings, "{how}");
        ran.rt.state.mail.ai_key_input = TextEdit::new("AIza-for-another").secure();
        ran.send(Event::CloseOverlay);
        ran.wait(0.4);
        assert_eq!(matches!(brain(&ran), Some(Brain::Trying(..))), how == "asking", "{how}");
        assert_eq!(ran.rt.state.mail.ai_key_input.text, "", "{how}");
    }
}

fn on(ran: &Ran) -> Option<String> {
    ran.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key)
}

fn tab_to(ran: &mut Ran, want: &str) {
    for _ in 0..30 {
        if on(ran).as_deref() == Some(want) {
            return;
        }
        key(ran, rune::Key::Tab, false);
    }
    panic!("Tab never came to {want}");
}

/// From a button that's gone once Settings closes, the keys go to the page's own, whichever way it
/// changed there: Return goes on with one press.
#[test]
fn a_button_that_went_under_settings_has_no_claim_to_the_keys() {
    let mut ran = window("setup-went");
    go(&mut ran, Act::Sort);
    tab_to(&mut ran, "setup-no-ai");
    key(&mut ran, rune::Key::Command(','), true);
    settings(&mut ran, AiConfigPatch { provider: Some(AiProviderId::Ollama), auto_triage: Some(true), ..Default::default() });
    ran.wait(0.4);
    key(&mut ran, rune::Key::Escape, false);
    assert_eq!(on(&ran).as_deref(), Some("setup-next-sort"));
    tab_to(&mut ran, "setup-back");
    tab_to(&mut ran, "setup-next-sort");
    key(&mut ran, rune::Key::Command(','), true);
    settings(&mut ran, AiConfigPatch { auto_triage: Some(false), ..Default::default() });
    ran.wait(0.4);
    key(&mut ran, rune::Key::Escape, false);
    assert_eq!(on(&ran).as_deref(), Some("setup-ai-gemini"));
    // And on again, with one Return after it.
    tab_to(&mut ran, "setup-no-ai");
    key(&mut ran, rune::Key::Command(','), true);
    settings(&mut ran, AiConfigPatch { auto_triage: Some(true), ..Default::default() });
    ran.wait(0.4);
    key(&mut ran, rune::Key::Escape, false);
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!(act(&ran), Some(Act::Play));
}

/// Settings closed with nothing changed: the keys are where they were, not on another provider's tile.
#[test]
fn settings_closed_as_it_was_gives_the_keys_back_where_they_were() {
    let mut ran = window("setup-same");
    go(&mut ran, Act::Sort);
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Anthropic, tx));
    ran.wait(0.4);
    let look = |ran: &mut Ran| {
        key(ran, rune::Key::Command(','), true);
        assert_eq!(*ran.rt.state.mail.overlay(), Overlay::Settings);
        key(ran, rune::Key::Escape, false);
    };
    let field = |ran: &Ran| ran.rt.elements().iter().any(|e| e.focused && e.key.as_deref() == Some("input"));
    assert!(field(&ran));
    look(&mut ran);
    assert!(field(&ran), "the key's field, not {:?}", on(&ran));
    tab_to(&mut ran, "setup-no-ai");
    look(&mut ran);
    assert_eq!(on(&ran).as_deref(), Some("setup-no-ai"));
    // "Turn on AI" is off once the key typed is gone: the page's own button.
    ran.rt.state.mail.ai_key_input = TextEdit::new("sk-ant-made-up").secure();
    ran.wait(0.1);
    tab_to(&mut ran, "setup-turn-on");
    look(&mut ran);
    assert!(field(&ran), "the key's field, not {:?}", on(&ran));
}

/// The practice over, Continue has the keys, after a sheet over it as well.
#[test]
fn continue_has_the_keys_once_the_practice_is_over() {
    let mut ran = window("setup-practised");
    // A sheet over any page gives the keys back to its button.
    key(&mut ran, rune::Key::Command(','), true);
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::Settings);
    key(&mut ran, rune::Key::Escape, false);
    ran.wait(1.0);
    assert_eq!(on(&ran).as_deref(), Some("setup-next-pour"));
    go(&mut ran, Act::Play);
    for k in ["e", "h", "#", "s", "e", "e"] {
        key(&mut ran, rune::Key::Text(k.into()), false);
    }
    ran.wait(1.0);
    assert!(ran.rt.state.onboard.setup.as_ref().is_some_and(|x| x.game.over()), "every message is cleared");
    assert_eq!(on(&ran).as_deref(), Some("setup-next-play"));
    key(&mut ran, rune::Key::Command(','), true);
    key(&mut ran, rune::Key::Escape, false);
    ran.wait(1.0);
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!((act(&ran), ran.rt.state.mail.open_key()), (Some(Act::Yours), None));
}

/// OpenCode picked where it isn't installed: it has no tile then, only a line that goes as it's pressed.
/// Return is the page's next step all the same, and stays so as what's found of it changes.
#[test]
fn return_is_the_next_step_with_opencode() {
    use inbox_api::OpenCodeHere;
    let mut ran = window("setup-opencode-return");
    // From here on only the test says what the engine found.
    ran.rt.state.take_engine().expect("an engine").join();
    let found = |ran: &mut Ran, here: OpenCodeHere, on: bool| {
        let status = serde_json::json!({ "on": on, "model": null, "models": [], "address": null, "absent": false, "here": here, "problem": null, "resumes_at_ms": null });
        ran.rt.state.mail.set_opencode(serde_json::from_value(status).expect("a status"));
        ran.rt.state.accounts.revision += 1;
        ran.wait(0.4);
    };
    found(&mut ran, OpenCodeHere::Missing, false);
    go(&mut ran, Act::Sort);
    tab_to(&mut ran, "setup-ai-open_code");
    key(&mut ran, rune::Key::Enter, false);
    found(&mut ran, OpenCodeHere::Missing, false);
    assert_eq!(brain(&ran), Some(Brain::Pick(Some(AiProviderId::OpenCode))));
    assert_eq!(on(&ran).as_deref(), Some("setup-open-get"));
    // Installed meanwhile, and looked for again.
    tab_to(&mut ran, "setup-open-look");
    key(&mut ran, rune::Key::Enter, false);
    found(&mut ran, OpenCodeHere::Stopped, false);
    assert_eq!(on(&ran).as_deref(), Some("setup-open-start"));
    key(&mut ran, rune::Key::Enter, false);
    found(&mut ran, OpenCodeHere::Running, false);
    assert_eq!(on(&ran).as_deref(), Some("setup-open-connect"));
    key(&mut ran, rune::Key::Enter, false);
    if let Some(c) = &mut ran.rt.state.mail.ai.config {
        (c.provider, c.triage_model) = (AiProviderId::OpenCode, "opencode/made-up".to_owned());
    }
    found(&mut ran, OpenCodeHere::Running, true);
    assert_eq!(on(&ran).as_deref(), Some("setup-turn-on"));
    // Gone on to something else, the keys stay there.
    tab_to(&mut ran, "setup-back");
    found(&mut ran, OpenCodeHere::Stopped, false);
    assert_eq!(on(&ran).as_deref(), Some("setup-back"));
}

/// One that needs no key: picked by Return, Return again turns it on.
#[test]
fn return_turns_on_one_that_needs_no_key() {
    let mut ran = window("setup-ollama-return");
    go(&mut ran, Act::Sort);
    tab_to(&mut ran, "setup-ai-gemini");
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Ollama, tx));
    ran.wait(0.4);
    assert_eq!(on(&ran).as_deref(), Some("setup-turn-on"));
}

/// Settings opened while the first run still said "Connected": its button is gone by the time Settings
/// closes over the setup, and has no claim to the keys.
#[test]
fn settings_opened_just_before_it_gives_the_keys_to_its_button() {
    let mut ran = Ran::new("setup-just-before");
    ran.rt.on_key = Some(on_key);
    ran.rt.state.focus_next = Some("nav-settings".to_owned());
    ran.frames();
    assert_eq!(on(&ran).as_deref(), Some("nav-settings"), "a button of the page before");
    key(&mut ran, rune::Key::Command(','), true);
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::Settings);
    ran.rt.state.onboard.resume_setup();
    ran.wait(1.0);
    key(&mut ran, rune::Key::Escape, false);
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!(act(&ran), Some(Act::Sort));
}
