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
    ran.rt.update(|s, tx| s.setup_next(tx));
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

/// Add account in Settings over it: the form is there to be typed in, and closed again the keys are the
/// setup's.
#[test]
fn an_account_can_be_added_from_settings_over_it() {
    let mut ran = window("setup-add-account");
    key(&mut ran, rune::Key::Command(','), true);
    ran.send(Event::AddAccount);
    ran.wait(0.4);
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::AddAccount { from_settings: true });
    assert!(ran.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some("account-field-address")), "no form to be seen");
    key(&mut ran, rune::Key::Text("r".into()), false);
    assert_eq!(ran.rt.state.accounts.form.address.text, "r");
    key(&mut ran, rune::Key::Escape, false);
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::Settings);
    key(&mut ran, rune::Key::Escape, false);
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::None);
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
    let tile = Some("setup-ai-anthropic");
    ran.rt.update(|s, tx| s.setup_focus(tx));
    ran.wait(0.4);
    look(&mut ran);
    assert_eq!(on(&ran).as_deref(), tile);
    key(&mut ran, rune::Key::Enter, false);
    assert!(field(&ran), "Return on it goes to its key");
    look(&mut ran);
    assert!(field(&ran), "the key's field, not {:?}", on(&ran));
    tab_to(&mut ran, "setup-no-ai");
    look(&mut ran);
    assert_eq!(on(&ran).as_deref(), Some("setup-no-ai"));
    // "Turn on AI" is off once the key typed is gone: the AI's tile.
    ran.rt.state.mail.ai_key_input = TextEdit::new("sk-ant-made-up").secure();
    ran.wait(0.1);
    tab_to(&mut ran, "setup-turn-on");
    look(&mut ran);
    assert_eq!(on(&ran).as_deref(), tile);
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

/// A login code that comes during the setup waits for the inbox, however long that takes: the setup has the
/// window to itself. So it does behind Your iPhone in Settings. (The codes the demo's mail brings along were
/// there before, and don't come up at all.)
#[test]
fn a_sign_in_code_waits_for_the_inbox() {
    let mut ran = window("setup-code");
    let shown = |ran: &Ran| ran.rt.elements().iter().any(|e| e.key.as_deref() == Some("login-card"));
    let code = crate::mail::login_card::Card::new(None, "Harbor".into(), Some("harbor.example".into()), None, "482913".into(), i64::MAX);
    ran.rt.update(|s, _| s.mail.show_login_codes(|d| _ = d.arrive(code, Instant::now())));
    ran.wait(0.4);
    assert!(crate::parts::signin::toast_room(&ran.rt.state.mail, 0.0) > 0.0, "it has come");
    let waits = |ran: &Ran| ran.rt.state.mail.login_cards().is_covered();
    assert!(!shown(&ran) && waits(&ran));
    ran.rt.update(|s, tx| s.setup_done(tx));
    ran.wait(1.0);
    assert!(shown(&ran) && !waits(&ran));
    key(&mut ran, rune::Key::Command(','), true);
    ran.rt.state.settings_section = crate::parts::settings::Section::Phone;
    ran.wait(1.0);
    assert!(!shown(&ran) && waits(&ran));
    key(&mut ran, rune::Key::Escape, false);
    ran.wait(1.0);
    assert!(shown(&ran) && !waits(&ran));
    // Nor under the question of a phone.
    ran.rt.state.phone = crate::phone::Phone::sample("asking");
    ran.wait(1.0);
    assert!(ran.rt.state.phone.over_mail() && !shown(&ran) && waits(&ran));
    ran.rt.state.phone = crate::phone::Phone::sample("phones");
    ran.wait(1.0);
    assert!(shown(&ran) && !waits(&ran));
}

fn found(ran: &mut Ran, here: inbox_api::OpenCodeHere, connected: bool) {
    let status = serde_json::json!({ "on": connected, "model": null, "models": [], "address": null, "absent": false, "here": here, "problem": null, "resumes_at_ms": null });
    ran.rt.state.mail.set_opencode(serde_json::from_value(status).expect("a status"));
    if let Some(c) = ran.rt.state.mail.ai.config.as_mut().filter(|_| connected) {
        (c.provider, c.triage_model) = (AiProviderId::OpenCode, "opencode/made-up".to_owned());
    }
    ran.rt.state.accounts.revision += 1;
}

/// The question about AI with OpenCode as `here`, where from now on only the test says what's found of it.
fn asked_about_opencode(name: &str, here: inbox_api::OpenCodeHere, connected: bool) -> Ran {
    let mut ran = window(name);
    ran.rt.state.take_engine().expect("an engine").join();
    found(&mut ran, here, connected);
    go(&mut ran, Act::Sort);
    ran
}

/// A key pressed with nothing between it and the next.
fn at_once(ran: &mut Ran, key: rune::Key) {
    ran.rt.key(KeyEvent { key, mods: rune::Mods::default() });
}

/// Nothing sorts, is being turned on, started or connected, and "Not now" wasn't pressed either.
fn untouched(ran: &Ran, picked: AiProviderId, how: &str) {
    assert_eq!(brain(ran), Some(Brain::Pick(Some(picked))), "{how}");
    assert!(!ran.rt.state.mail.opencode().busy, "{how}: something was started");
    assert!(!ran.rt.state.mail.ai.config.as_ref().is_some_and(|c| c.auto_triage), "{how}");
}

/// However many Returns come at once, or Spaces, and an arrow before them: an AI is picked, and no more.
#[test]
fn returns_in_a_row_turn_nothing_on() {
    use inbox_api::OpenCodeHere as Here;
    for (n, (picked, here, connected)) in [(AiProviderId::Ollama, Here::Missing, false), (AiProviderId::OpenCode, Here::Running, true), (AiProviderId::OpenCode, Here::Stopped, false), (AiProviderId::OpenCode, Here::Running, false)].into_iter().enumerate() {
        for arrow in [false, true] {
            let how = format!("{picked:?} {here:?} {connected}, by an arrow: {arrow}");
            let mut ran = asked_about_opencode(&format!("setup-row-{n}-{arrow}"), here, connected);
            // The tile before it, and on to it with an arrow; or the tile itself, picked by Return.
            let of = ran.rt.state.onboard.setup.as_ref().map(|x| x.offered.clone()).expect("the setup");
            let at = of.iter().position(|p| *p == picked).expect("its tile");
            ran.rt.update(|_, tx| tx.focus(format!("setup-ai-{}", of[at - usize::from(arrow)].slug()), true));
            ran.wait(0.8);
            if arrow {
                at_once(&mut ran, rune::Key::Right);
            }
            for _ in 0..4 {
                at_once(&mut ran, rune::Key::Enter);
            }
            // (`wait` would be a pause long enough to have looked.)
            for _ in 0..3 {
                ran.beat();
            }
            untouched(&ran, picked, &how);
            // And with a tenth of a second between them, for as long as it goes on.
            for n in 0..12 {
                at_once(&mut ran, if n % 3 == 2 { rune::Key::Text(" ".into()) } else { rune::Key::Enter });
                ran.beat();
                untouched(&ran, picked, &how);
            }
        }
    }
}

/// The arrows go from tile to tile, whatever is picked by it.
#[test]
fn the_arrows_stay_on_the_tiles() {
    let mut ran = asked_about_opencode("setup-arrows", inbox_api::OpenCodeHere::Running, true);
    tab_to(&mut ran, "setup-ai-gemini");
    let of = ran.rt.state.onboard.setup.as_ref().map(|x| x.offered.clone()).expect("the setup");
    for p in &of[1..] {
        key(&mut ran, rune::Key::Right, false);
        assert_eq!(on(&ran), Some(format!("setup-ai-{}", p.slug())));
    }
}

/// Return meant for what was there before, in the very look in which OpenCode connects.
#[test]
fn return_as_it_connects_turns_nothing_on() {
    use inbox_api::OpenCodeHere as Here;
    let mut ran = asked_about_opencode("setup-connects", Here::Stopped, false);
    tab_to(&mut ran, "setup-ai-gemini");
    ran.rt.update(|_, tx| tx.focus("setup-ai-open_code", true));
    ran.wait(0.4);
    key(&mut ran, rune::Key::Enter, false);
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!(on(&ran).as_deref(), Some("setup-open-start"));
    ran.wait(0.6);
    key(&mut ran, rune::Key::Enter, false);
    assert!(ran.rt.state.mail.opencode().busy, "started");
    assert_eq!(on(&ran).as_deref(), Some("setup-ai-open_code"));
    found(&mut ran, Here::Running, true);
    at_once(&mut ran, rune::Key::Enter);
    at_once(&mut ran, rune::Key::Enter);
    ran.wait(0.2);
    untouched(&ran, AiProviderId::OpenCode, "as it connects");
}

/// OpenCode changes by itself: the keys stay where the person has them, and where their button goes
/// they're on its tile, or nowhere where it has none.
#[test]
fn the_keys_never_go_to_a_button_by_themselves() {
    use inbox_api::OpenCodeHere as Here;
    let states = [(Here::Stopped, false), (Here::Running, false), (Here::Running, true), (Here::Missing, false), (Here::Old, false), (Here::Stopped, false)];
    for tile in [true, false] {
        let mut ran = asked_about_opencode(&format!("setup-by-itself-{tile}"), if tile { Here::Stopped } else { Here::Missing }, false);
        ran.rt.update(|s, tx| s.setup_pick(AiProviderId::OpenCode, tx));
        ran.wait(0.4);
        for stay in ["setup-ai-open_code", "setup-back", "setup-no-ai"].into_iter().skip(usize::from(!tile)) {
            ran.rt.update(|_, tx| tx.focus(stay, true));
            for (here, connected) in states {
                found(&mut ran, here, connected);
                ran.wait(0.3);
                assert_eq!(on(&ran).as_deref(), Some(stay), "{here:?} {connected}");
            }
        }
        // From each of its own buttons, as that goes.
        for (n, (here, connected)) in states.into_iter().enumerate().skip(1) {
            let (was, was_on) = states[n - 1];
            found(&mut ran, was, was_on);
            ran.wait(0.3);
            ran.rt.update(|s, tx| s.setup_next(tx));
            ran.wait(0.3);
            let from = on(&ran);
            assert!(from.as_deref().is_some_and(|k| k.starts_with("setup-open-") || k == "setup-turn-on"), "{from:?}");
            found(&mut ran, here, connected);
            ran.wait(0.3);
            let to = on(&ran);
            let stayed = to == from && (was, here) == (Here::Missing, Here::Old);
            assert!(stayed || to.as_deref() == tile.then_some("setup-ai-open_code"), "{from:?} to {to:?}: {was:?} {here:?}");
        }
        untouched(&ran, AiProviderId::OpenCode, "by itself");
    }
}

/// The whole way by keys, at a person's pace: pick, Return, look, Return.
#[test]
fn by_keys_from_a_missing_opencode_to_turning_it_on() {
    use inbox_api::OpenCodeHere as Here;
    let mut ran = asked_about_opencode("setup-by-keys", Here::Missing, false);
    tab_to(&mut ran, "setup-ai-open_code");
    let press = |ran: &mut Ran, step: &str| {
        key(ran, rune::Key::Enter, false);
        assert_eq!(on(ran).as_deref(), Some(step));
        assert!(ran.rt.elements().iter().any(|e| e.focused && e.key.as_deref() == Some(step)));
        ran.wait(0.4);
    };
    // Picked, it has no tile: the keys are nowhere, and Return brings them to its next step.
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!(on(&ran), None);
    press(&mut ran, "setup-open-get");
    found(&mut ran, Here::Stopped, false);
    ran.wait(0.3);
    press(&mut ran, "setup-open-start");
    key(&mut ran, rune::Key::Enter, false);
    assert!(ran.rt.state.mail.opencode().busy, "started");
    found(&mut ran, Here::Running, false);
    ran.wait(0.3);
    press(&mut ran, "setup-open-connect");
    key(&mut ran, rune::Key::Enter, false);
    assert!(ran.rt.state.mail.opencode().busy, "connecting");
    found(&mut ran, Here::Running, true);
    ran.wait(0.3);
    press(&mut ran, "setup-turn-on");
    key(&mut ran, rune::Key::Enter, false);
    assert!(matches!(brain(&ran), Some(Brain::Trying(AiProviderId::OpenCode, Try::Turning, _))), "{:?}", brain(&ran));
}

/// With a key saved before, Return in its empty field would turn AI on: not by one too many either.
#[test]
fn a_saved_key_is_not_turned_on_by_one_return_too_many() {
    let mut ran = asked_about_opencode("setup-kept", inbox_api::OpenCodeHere::Missing, false);
    if let Some(c) = &mut ran.rt.state.mail.ai.config {
        (c.provider, c.key_source) = (AiProviderId::Gemini, inbox_api::KeySource::Keychain);
    }
    ran.rt.update(|_, tx| tx.focus("setup-ai-gemini", true));
    ran.wait(0.8);
    for _ in 0..16 {
        at_once(&mut ran, rune::Key::Enter);
        ran.beat();
    }
    untouched(&ran, AiProviderId::Gemini, "in a row");
    assert_eq!(on(&ran).as_deref(), Some("input"));
    ran.wait(0.6);
    key(&mut ran, rune::Key::Enter, false);
    assert!(matches!(brain(&ran), Some(Brain::Trying(AiProviderId::Gemini, ..))), "{:?}", brain(&ran));
}

/// The pointer's press is its own word, and moves the keys to no button: a Return after it does nothing
/// but show where they go.
#[test]
fn the_mouse_presses_at_once_and_moves_no_keys_to_a_button() {
    let mut ran = asked_about_opencode("setup-mouse", inbox_api::OpenCodeHere::Running, true);
    for (tile, picked) in [("setup-ai-ollama", AiProviderId::Ollama), ("setup-ai-open_code", AiProviderId::OpenCode)] {
        ran.press(tile);
        assert!(on(&ran).is_none_or(|k| k == tile), "{:?}", on(&ran));
        for _ in 0..8 {
            at_once(&mut ran, rune::Key::Enter);
            ran.beat();
        }
        // (The last one, sent on as Space, comes with the next frame: before the next click.)
        ran.beat();
        untouched(&ran, picked, tile);
    }
    ran.press("setup-turn-on");
    assert!(matches!(brain(&ran), Some(Brain::Trying(AiProviderId::OpenCode, ..))), "{:?}", brain(&ran));
    assert_ne!(on(&ran).as_deref(), Some("setup-no-ai"));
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

/// A button of OpenCode's that has the keys by the pointer, so without a ring: pressed and dragged off.
fn on_start_without_a_ring(name: &str) -> Ran {
    let mut ran = asked_about_opencode(name, inbox_api::OpenCodeHere::Stopped, false);
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::OpenCode, tx));
    ran.wait(0.4);
    ran.rt.update(|_, tx| tx.focus("setup-open-start", false));
    ran.wait(1.0);
    assert_eq!(on(&ran).as_deref(), Some("setup-open-start"));
    ran
}

/// The half second is from when the ring shows, not from when the keys came without one.
#[test]
fn a_ring_that_has_only_just_come_presses_nothing() {
    let mut ran = on_start_without_a_ring("setup-new-ring");
    // An arrow shows the ring, and Return comes with the next frame, and the next.
    at_once(&mut ran, rune::Key::Down);
    for _ in 0..4 {
        ran.beat();
        at_once(&mut ran, rune::Key::Enter);
    }
    ran.beat();
    untouched(&ran, AiProviderId::OpenCode, "the ring has just come");
}

/// Without one, a Return shows it and does no more; the next, once it has been seen, presses.
#[test]
fn return_without_a_ring_shows_it_and_the_next_one_counts() {
    let mut ran = on_start_without_a_ring("setup-no-ring");
    key(&mut ran, rune::Key::Enter, false);
    untouched(&ran, AiProviderId::OpenCode, "no ring yet");
    assert_eq!(on(&ran).as_deref(), Some("setup-open-start"));
    ran.wait(0.6);
    key(&mut ran, rune::Key::Enter, false);
    assert!(ran.rt.state.mail.opencode().busy, "started");
}

/// A click on one that needs a key, with none saved, is there to paste it; with one saved, and by the
/// keys, the tile keeps them.
#[test]
fn a_click_goes_to_the_key_where_none_is_saved() {
    use inbox_api::KeySource;
    for (saved, click) in [(false, true), (true, true), (false, false)] {
        let how = format!("saved {saved}, by a click {click}");
        let mut ran = asked_about_opencode(&format!("setup-click-{saved}-{click}"), inbox_api::OpenCodeHere::Missing, false);
        if click {
            ran.press("setup-ai-anthropic");
        } else {
            ran.rt.update(|_, tx| tx.focus("setup-ai-anthropic", true));
            ran.wait(0.4);
            key(&mut ran, rune::Key::Enter, false);
        }
        untouched(&ran, AiProviderId::Anthropic, &how);
        // Whether one is saved is the engine's to say: until then the keys go nowhere.
        ran.wait(0.2);
        assert_ne!(on(&ran).as_deref(), Some("input"), "{how}: before it's known");
        let ai = &mut ran.rt.state.mail.ai;
        ai.saving_config = false;
        let c = ai.config.as_mut().expect("the settings");
        (c.provider, c.key_source) = (AiProviderId::Anthropic, if saved { KeySource::Keychain } else { KeySource::None });
        ran.wait(0.2);
        assert_eq!(on(&ran).as_deref() == Some("input"), click && !saved, "{how}");
        untouched(&ran, AiProviderId::Anthropic, &how);
        if click && !saved {
            for _ in 0..3 {
                key(&mut ran, rune::Key::Enter, false);
            }
            untouched(&ran, AiProviderId::Anthropic, "Return with nothing in the field");
        }
    }
}

/// The same with the engine's own answers, from another AI's settings to this one's.
#[test]
fn a_click_waits_for_what_the_engine_says_of_the_key() {
    let mut ran = window("setup-click-engine");
    ran.rt.state.mail.ai.ask(AiReq::KeySet { provider: AiProviderId::OpenAi, key: Zeroizing::new("sk-made-up".into()) });
    ran.wait(0.5);
    go(&mut ran, Act::Sort);
    for (p, field) in [(AiProviderId::Anthropic, true), (AiProviderId::OpenAi, false), (AiProviderId::Gemini, true)] {
        let tile = format!("setup-ai-{}", p.slug());
        ran.press(&tile);
        ran.wait(0.5);
        assert_eq!(on(&ran).as_deref() == Some("input"), field, "{tile}: {:?}", on(&ran));
        assert!(!engine(&mut ran).0, "{tile}");
    }
}

/// "No AI", pressed in Settings over the page with nothing picked yet, and Settings closed by its cross:
/// the page has that for its answer, and one Return goes on. It went to the first AI, and asked for its key.
#[test]
fn no_ai_chosen_in_settings_is_the_answer() {
    let mut ran = window("setup-none-pressed");
    go(&mut ran, Act::Sort);
    assert_eq!(on(&ran).as_deref(), Some("setup-ai-gemini"));
    key(&mut ran, rune::Key::Command(','), true);
    for at in ["settings-line-sorting", "ai-pick-none", "sheet-close"] {
        ran.press(at);
        ran.wait(0.4);
    }
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::None);
    assert!(matches!(brain(&ran), Some(Brain::On(None, _))), "{:?}", brain(&ran));
    assert_eq!(on(&ran).as_deref(), Some("setup-next-sort"));
    key(&mut ran, rune::Key::Enter, false);
    assert_eq!(act(&ran), Some(Act::Play));
    assert!(!engine(&mut ran).0 && ran.rt.state.mail.ai.config.as_ref().expect("the settings").off, "and it stays chosen");
}

/// The same with one picked on the page, and its key's field or button in use: nothing stays picked.
#[test]
fn no_ai_chosen_in_settings_drops_the_pick() {
    for p in [AiProviderId::Ollama, AiProviderId::Anthropic] {
        let mut ran = window(&format!("setup-none-{}", p.slug()));
        go(&mut ran, Act::Sort);
        ran.rt.update(|s, tx| s.setup_pick(p, tx));
        ran.wait(0.4);
        assert_eq!(brain(&ran), Some(Brain::Pick(Some(p))));
        ran.rt.update(|s, tx| s.setup_next(tx));
        ran.wait(0.4);
        key(&mut ran, rune::Key::Command(','), true);
        settings(&mut ran, AiConfigPatch { off: Some(true), ..Default::default() });
        ran.wait(0.4);
        assert!(matches!(brain(&ran), Some(Brain::On(None, _))), "{p:?}: {:?}", brain(&ran));
        key(&mut ran, rune::Key::Escape, false);
        ran.wait(0.4);
        assert_eq!(on(&ran).as_deref(), Some("setup-next-sort"), "{p:?}");
        assert!(ran.rt.state.mail.ai.config.as_ref().expect("the settings").off, "{p:?}: and it stays chosen");
    }
}

/// One that's being asked as "No AI" is chosen, or another AI: its answer turns nothing on, whether it
/// comes before that is saved or after.
#[test]
fn an_answer_after_no_ai_turns_nothing_on() {
    let none = AiConfigPatch { off: Some(true), ..Default::default() };
    let other = AiConfigPatch { provider: Some(AiProviderId::Ollama), ..Default::default() };
    for (n, (patch, early)) in [(&none, true), (&none, false), (&other, true), (&other, false)].into_iter().enumerate() {
        let mut ran = window(&format!("setup-none-asked-{n}"));
        go(&mut ran, Act::Sort);
        ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Anthropic, tx));
        ran.wait(0.4);
        let s = &mut ran.rt.state;
        s.mail.ai.testing = Some(AiProviderId::Anthropic);
        let x = s.onboard.setup.as_mut().expect("the setup");
        x.brain = Brain::Trying(AiProviderId::Anthropic, Try::Asking, x.now);
        let answer = |ran: &mut Ran| {
            let ai = &mut ran.rt.state.mail.ai;
            ai.testing = None;
            ai.test = Some(inbox_api::AiProviderTestResult { provider: AiProviderId::Anthropic, ok: true, model: None, latency_ms: None, message: "Connected".to_owned() });
        };
        ran.rt.state.mail.ai.ask(AiReq::ConfigSet(patch.clone()));
        if early {
            answer(&mut ran);
        }
        ran.wait(0.4);
        if !early {
            answer(&mut ran);
            ran.wait(0.4);
        }
        // ("No AI" is the page's answer then; another AI is a question again.)
        let said = brain(&ran);
        assert!(if patch.off == Some(true) { matches!(said, Some(Brain::On(None, _))) } else { said == Some(Brain::Pick(None)) }, "{n}: {said:?}");
        assert!(!engine(&mut ran).0, "{n}: an AI sorts");
        let c = ran.rt.state.mail.ai.config.as_ref().expect("the settings");
        assert_eq!((c.off, c.provider == AiProviderId::Ollama), (patch.off == Some(true), patch.provider.is_some()), "{n}");
    }
}

/// What's here was sorted on this computer only where no AI was on before OpenCode, whoever turned that on.
#[test]
fn what_is_here_was_sorted_here_only_if_no_ai_was_on() {
    use AiProviderId::{Anthropic, OpenCode};
    // What was on, one after the other, and whether the page can say it.
    for (n, (first, then, said)) in [(None, vec![Some(OpenCode)], true), (None, vec![Some(Anthropic), Some(OpenCode)], false), (None, vec![Some(Anthropic), None, Some(OpenCode)], false), (None, vec![Some(OpenCode), None, Some(OpenCode)], false), (Some(OpenCode), vec![Some(OpenCode)], false)].into_iter().enumerate() {
        let mut ran = asked_about_opencode(&format!("setup-by-rules-{n}"), inbox_api::OpenCodeHere::Running, true);
        let set = |ran: &mut Ran, on: Option<AiProviderId>| {
            let c = ran.rt.state.mail.ai.config.as_mut().expect("the settings");
            c.auto_triage = on.is_some();
            c.provider = on.unwrap_or(c.provider);
            ran.wait(0.3);
        };
        // (`window` opens one that was closed halfway, which can't know.) From here on, one that has just
        // come up after its account.
        let x = ran.rt.state.onboard.setup.as_mut().expect("the setup");
        assert_eq!(std::mem::take(&mut x.by_rules), Some(false), "{n}");
        set(&mut ran, first);
        for on in then {
            set(&mut ran, on);
        }
        assert!(matches!(brain(&ran), Some(Brain::On(Some(OpenCode), _))), "{n}: {:?}", brain(&ran));
        assert_eq!(ran.rt.state.onboard.setup.as_ref().and_then(|x| x.by_rules), Some(said), "{n}");
    }
}

/// A click waits for the engine only as long as the person does: gone on to something else and back, they
/// aren't put into the key's field.
#[test]
fn a_click_waits_no_longer_than_the_person() {
    let mut ran = asked_about_opencode("setup-click-left", inbox_api::OpenCodeHere::Missing, false);
    ran.press("setup-ai-anthropic");
    ran.wait(0.2);
    ran.rt.update(|_, tx| tx.focus("setup-back", true));
    ran.wait(0.2);
    ran.rt.update(|_, tx| tx.focus("setup-ai-anthropic", true));
    ran.wait(0.2);
    let ai = &mut ran.rt.state.mail.ai;
    ai.saving_config = false;
    let c = ai.config.as_mut().expect("the settings");
    (c.provider, c.key_source) = (AiProviderId::Anthropic, inbox_api::KeySource::None);
    ran.wait(0.3);
    assert_eq!(on(&ran).as_deref(), Some("setup-ai-anthropic"));
}

/// What's typed over the page stays there, also with nothing picked on it: into a field like the page's own
/// for the key.
#[test]
fn the_page_leaves_the_fields_over_it_alone() {
    let mut ran = window("setup-settings-typing");
    go(&mut ran, Act::Sort);
    assert_eq!(brain(&ran), Some(Brain::Pick(None)));
    key(&mut ran, rune::Key::Command(','), true);
    ran.send(Event::AddAccount);
    ran.wait(0.4);
    for c in ["r", "u"] {
        key(&mut ran, rune::Key::Text(c.into()), false);
    }
    assert_eq!(ran.rt.state.accounts.form.address.text, "ru");
}

/// "Turn on AI" while a key is being saved, and "No AI" chosen before that has answered: the provider isn't
/// asked any more. (One on this computer here: should it be asked after all, nothing leaves it.)
#[test]
fn no_ai_chosen_while_a_key_is_saved_asks_nobody() {
    let mut ran = window("setup-none-while-saving");
    go(&mut ran, Act::Sort);
    ran.rt.update(|s, tx| s.setup_pick(AiProviderId::Ollama, tx));
    ran.wait(0.4);
    let s = &mut ran.rt.state;
    s.mail.ai.saving_key = true;
    // (No key has been saved yet, as a new setup has it.)
    assert_eq!(s.mail.ai.key_saved_rev, 0);
    let x = s.onboard.setup.as_mut().expect("the setup");
    x.brain = Brain::Trying(AiProviderId::Ollama, Try::Keeping, x.now);
    ran.wait(0.2);
    // "No AI" is on its way to be saved as the key's answer comes.
    let ai = &mut ran.rt.state.mail.ai;
    (ai.saving_config, ai.saving_key, ai.key_saved_rev) = (true, false, 1);
    ran.wait(0.4);
    assert!(matches!(brain(&ran), Some(Brain::Trying(AiProviderId::Ollama, Try::Waiting, _))), "{:?}", brain(&ran));
    let ai = &mut ran.rt.state.mail.ai;
    assert!(ai.testing.is_none() && ai.test.is_none(), "asked: {:?} {:?}", ai.testing, ai.test);
    ai.saving_config = false;
    ai.config.as_mut().expect("the settings").off = true;
    ran.wait(0.4);
    assert!(matches!(brain(&ran), Some(Brain::On(None, _))), "{:?}", brain(&ran));
    assert!(ran.rt.state.mail.ai.testing.is_none());
}

/// Another AI chosen in Settings over the page: the page's pick goes then, not without a word once it's
/// turned on. Picked again, it's turned on as ever.
#[test]
fn another_ai_chosen_in_settings_drops_the_pick() {
    for (n, p) in [AiProviderId::Ollama, AiProviderId::Anthropic, AiProviderId::Anthropic].into_iter().enumerate() {
        let mut ran = window(&format!("setup-another-{n}"));
        go(&mut ran, Act::Sort);
        ran.rt.update(|s, tx| s.setup_pick(p, tx));
        ran.wait(0.4);
        assert_eq!(brain(&ran), Some(Brain::Pick(Some(p))), "{n}");
        if n == 2 {
            ran.rt.state.onboard.setup.as_mut().expect("the setup").brain = Brain::Refused(p, "Made up".to_owned());
        }
        key(&mut ran, rune::Key::Command(','), true);
        settings(&mut ran, AiConfigPatch { provider: Some(AiProviderId::Gemini), ..Default::default() });
        key(&mut ran, rune::Key::Escape, false);
        ran.wait(0.4);
        assert_eq!(brain(&ran), Some(Brain::Pick(None)), "{n}");
        ran.rt.update(|s, tx| s.setup_turn_on(tx));
        ran.wait(0.4);
        assert_eq!(brain(&ran), Some(Brain::Pick(None)), "{n}: with nothing picked there's nothing to turn on");
        // Again, with another try still running, so that nobody is asked here: it waits its turn, and stays.
        ran.rt.update(|s, tx| s.setup_pick(p, tx));
        ran.wait(0.4);
        assert_eq!(brain(&ran), Some(Brain::Pick(Some(p))), "{n}: again");
        assert_eq!(ran.rt.state.mail.ai.config.as_ref().map(|c| c.provider), Some(p), "{n}");
        ran.rt.state.mail.ai.testing = Some(AiProviderId::Gemini);
        let x = ran.rt.state.onboard.setup.as_mut().expect("the setup");
        if p.needs_key() {
            // (A key typed would be saved on this computer: from where it has been.)
            x.brain = Brain::Trying(p, Try::Waiting, x.now);
        } else {
            ran.rt.update(|s, tx| s.setup_turn_on(tx));
        }
        ran.wait(0.6);
        assert!(matches!(brain(&ran), Some(Brain::Trying(q, Try::Waiting, _)) if q == p), "{n}: {:?}", brain(&ran));
    }
}
