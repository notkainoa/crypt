//! Settings › Your iPhone, pressed as a person would, in the whole app on the demo's mail and
//! made-up phones.

use super::questions::Ran;
use super::*;
use crate::parts::settings::Section;
use crate::phone::{Act, Phone, Screen, Step};

fn open(name: &str, state: &str) -> Ran {
    open_in(name, state, (1180.0, 760.0))
}

fn open_in(name: &str, state: &str, size: (f32, f32)) -> Ran {
    let mut ran = Ran::window(&format!("phone-{name}"), size, (4, 0.15));
    ran.rt.on_key = Some(on_key);
    ran.rt.state.phone = Phone::sample(state);
    ran.send(Event::OpenSettings);
    ran
}

fn has(ran: &Ran, key: &str) -> bool {
    ran.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn words(ran: &Ran, key: &str) -> String {
    let at = format!("/{key}");
    let inside = |p: &str| p.ends_with(&at) || p.contains(&format!("{at}/"));
    ran.rt.elements().iter().filter(|e| !e.exiting && inside(&e.path)).filter_map(|e| e.text.clone()).collect::<Vec<_>>().join(" ")
}

fn key(ran: &mut Ran, key: rune::Key) {
    ran.rt.key(rune::KeyEvent { key, mods: rune::Mods::default() });
    ran.frames();
}

fn press(ran: &mut Ran, key: &str) {
    ran.press(key);
    ran.frames();
}

/// From Settings' first page to a code and back out again, one step at a time.
#[test]
fn the_line_in_settings_leads_to_a_code_and_back() {
    let mut ran = open("way", "start");
    assert!(words(&ran, "settings-line-phone").contains("Not connected"));
    press(&mut ran, "settings-line-phone");
    assert_eq!(ran.rt.state.settings_section, Section::Phone);
    assert_eq!(words(&ran, "phone-head"), "Your mail, on your iPhone too");
    press(&mut ran, "phone-connect");
    assert!(matches!(ran.rt.state.phone.screen(), Screen::Code { .. }), "{:?}", ran.rt.state.phone.screen());
    press(&mut ran, "settings-back");
    assert_eq!(ran.rt.state.phone.screen(), Screen::Start);
    key(&mut ran, rune::Key::Escape);
    assert_eq!(ran.rt.state.settings_section, Section::Front, "Escape goes back to the first page");
    assert!(has(&ran, "settings-line-phone"));
    press(&mut ran, "settings-line-phone");
    press(&mut ran, "sheet-close");
    assert_eq!(*ran.rt.state.mail.overlay(), Overlay::None, "the cross closes all of it");
}

/// Connected, then once what a sleeping Mac means, then the phones; and the question before one goes.
#[test]
fn after_connecting_each_press_leads_on() {
    let mut ran = open("after", "connected");
    press(&mut ran, "settings-line-phone");
    assert_eq!(words(&ran, "phone-head"), "Your mail is on your iPhone");
    assert!(has(&ran, "phone-not-mine"), "a yes by mistake can be taken back at once");
    press(&mut ran, "phone-done");
    assert_eq!(ran.rt.state.phone.step, Step::Sleep);
    assert!(has(&ran, "phone-awake-switch"), "what this Mac can do about it is there");
    press(&mut ran, "phone-understood");
    assert!(matches!(ran.rt.state.phone.screen(), Screen::Phones { sure: None }));
    press(&mut ran, "phone-sample-1-off");
    assert_eq!(words(&ran, "phone-head"), "Disconnect iPhone 17 Pro?");
    press(&mut ran, "phone-keep");
    assert!(has(&ran, "phone-connect"), "kept, and back to the phones");
    press(&mut ran, "phone-sleep");
    assert_eq!(ran.rt.state.phone.screen(), Screen::Sleep);
}

/// The connection from before goes only after a yes, and each device that goes with it is named.
#[test]
fn the_old_connection_is_asked_about_by_name() {
    let mut ran = open("old", "phones");
    let now = &mut ran.rt.state.phone.now;
    now.phones[1].old_way = true;
    now.old_way = Some(crate::phone::OldWay { devices: vec!["sample-2".to_owned()], ready: false });
    press(&mut ran, "settings-line-phone");
    assert!(!has(&ran, "phone-old-ask"), "not while somebody would be locked out");
    ran.rt.state.phone.now.old_way.as_mut().expect("set above").ready = true;
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    press(&mut ran, "phone-old-ask");
    assert_eq!(words(&ran, "phone-head"), "Remove the old connection?");
    assert!(has(&ran, "phone-sample-2") && !has(&ran, "phone-sample-1"), "only what goes is listed");
    assert!(words(&ran, "phone-under").contains("The iPhone you connected here stays connected."));
    press(&mut ran, "phone-old-keep");
    assert!(ran.rt.state.phone.leaving().is_none() && has(&ran, "phone-old-ask"), "kept, and still offered");
}

/// The bar with a sign-in code floats where this page has its buttons: it waits for the page to close.
#[test]
fn a_sign_in_code_never_covers_the_buttons() {
    let mut ran = open("code-bar", "phones");
    ran.send(Event::CloseOverlay);
    ran.frames();
    let bar = |ran: &Ran| ran.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(crate::parts::signin::TOAST_LAYER));
    assert!(bar(&ran), "it has its place over the list");
    ran.send(Event::OpenSettingsAt("settings-phone"));
    ran.frames();
    assert!(!bar(&ran) && has(&ran, "phone-connect"));
}

/// Something on this Mac that reads the mail got in without a question, so the page is the only place
/// where the person sees it: named as what it is, however it calls itself, and it can be put out.
#[test]
fn a_program_on_this_mac_never_hides() {
    let mut ran = open("here", "phones");
    let d = &mut ran.rt.state.phone.now.phones[1];
    (d.name, d.model, d.here) = ("iPhone".to_owned(), None, true);
    press(&mut ran, "settings-line-phone");
    let said = words(&ran, "phone-sample-2");
    assert!(said.contains("A program on this Mac"), "{said}");
    assert_eq!(words(&ran, "phone-head"), "Your iPhone", "it isn't counted as one");
    press(&mut ran, "phone-sample-2-off");
    assert!(words(&ran, "phone-under").contains("a program on this Mac, not a phone"));
    // Alone it is listed all the same, and isn't taken for a phone that is connected.
    press(&mut ran, "phone-keep");
    ran.rt.state.phone.now.phones.remove(0);
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert!(words(&ran, "phone-sample-2").contains("A program on this Mac"));
    press(&mut ran, "settings-back");
    assert!(words(&ran, "settings-line-phone").contains("Not connected"));
}

/// The page of the other devices sends a phone to its own.
#[test]
fn the_page_of_other_devices_leads_a_phone_here() {
    let mut ran = open("other", "start");
    ran.rt.state.remote = crate::remote::Remote::sample(false);
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    press(&mut ran, "remote-to-iphone");
    assert_eq!(ran.rt.state.settings_section, Section::Phone);
    assert!(!ran.rt.state.remote.page && has(&ran, "phone-connect"));
}

/// Without Tailscale an iPhone gets no mail; a browser that comes another way, and one that is here, do.
#[test]
fn only_a_phone_that_is_cut_off_is_said_to_be() {
    use crate::phone::Tailscale;
    let mut ran = open("cut-off", "phones");
    let mut say = |tailscale: Tailscale, name: Option<&str>| {
        let mut p = Phone::sample("phones");
        p.now.tailscale = tailscale;
        p.now.phones.truncate(1);
        let d = &mut p.now.phones[0];
        d.connected = false;
        if let Some(name) = name {
            (d.name, d.model, d.connected) = (name.to_owned(), None, true);
        }
        ran.rt.state.phone = p;
        ran.rt.state.accounts.revision += 1;
        ran.frames();
        words(&ran, "settings-line-phone")
    };
    assert!(say(Tailscale::Off, None).contains("Gets no mail now: Tailscale is off on this Mac"));
    assert!(say(Tailscale::Missing, None).contains("Tailscale isn't on this Mac"));
    assert!(say(Tailscale::SignedOut, None).contains("Tailscale needs you to sign in"));
    assert!(say(Tailscale::Missing, Some("Chrome on Windows")).contains("Chrome on Windows, here now"));
    // One that came the old way needs it only where that way led through it.
    for (old_way, cut) in [(None, false), (Some(crate::phone::OldWay::default()), true)] {
        let mut p = Phone::sample("phones");
        (p.now.tailscale, p.now.old_way) = (Tailscale::Missing, old_way);
        p.now.phones.truncate(1);
        (p.now.phones[0].connected, p.now.phones[0].old_way) = (false, true);
        assert_eq!(crate::parts::phone::standing(&ran.rt.state.mail, &p).1, cut);
    }
    // Nothing read yet: nothing said of any phone, and nothing offered.
    ran.rt.state.phone = Phone::default();
    ran.rt.state.phone.available = true;
    ran.rt.state.accounts.revision += 1;
    ran.rt.frame(0.1);
    assert!(!crate::parts::phone::standing(&ran.rt.state.mail, &ran.rt.state.phone).0.contains("Not connected"));
}

/// The search and ⌘K lead there.
#[test]
fn it_is_found_in_everyday_words() {
    let mut ran = open("found", "phones");
    ran.rt.state.settings_search = TextEdit::new("get mail on my phone");
    ran.frames();
    assert!(words(&ran, "settings-found").starts_with("Your iPhone"), "{}", words(&ran, "settings-found"));
    ran.send(Event::CloseOverlay);
    ran.send(Event::OpenSettingsAt("settings-phone"));
    ran.frames();
    assert!(has(&ran, "phone-cards"));
}

/// Every state in the smallest window and in a usual one: the words are there, and every button is
/// inside the sheet.
#[test]
fn everything_fits_in_every_window() {
    let mut out = Vec::new();
    for (w, h) in [(520.0, 520.0), (700.0, 560.0), (520.0, 900.0), (860.0, 640.0), (1180.0, 760.0)] {
        // One window for all of a size's states: starting the app is most of what this costs.
        let mut ran = open_in(&format!("fits-{w}-{h}"), "start", (w, h));
        ran.send(Event::OpenSettingsAt("settings-phone"));
        for state in ["start", "missing", "off", "signed-out", "code", "quiet", "offline", "asking", "asking-old", "connected", "sleep", "phones", "sure"] {
            ran.rt.state.phone = Phone::sample(state);
            ran.rt.state.accounts.revision += 1;
            ran.frames();
            let all = ran.rt.elements();
            let rect = |key: &str| all.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key)).map(|e| e.rect);
            let Some(sheet) = rect("settings-phone") else {
                out.push(format!("no sheet: {state} at {w}x{h}"));
                continue;
            };
            if rect("phone-head").is_none() || (matches!(state, "code" | "quiet" | "offline") && rect("phone-code").is_none()) {
                out.push(format!("nothing to read or scan: {state} at {w}x{h}"));
            }
            for e in all.iter().filter(|e| !e.exiting && e.role == "button") {
                let Some(key) = e.key.as_deref().filter(|k| k.starts_with("phone-") && !k.ends_with("-off")) else { continue };
                let [x, y, bw, bh] = e.rect;
                if x < sheet[0] || y < sheet[1] || x + bw > sheet[0] + sheet[2] + 0.5 || y + bh > sheet[1] + sheet[3] + 0.5 {
                    out.push(format!("{key} of {state} is outside at {w}x{h}"));
                }
            }
        }
    }
    assert!(out.is_empty(), "{out:#?}");
}

/// A phone that asks while the person reads: only a press on Yes says yes. Keys meant for the mail do
/// nothing, neither to it nor to the question; Escape is a no.
#[test]
fn a_question_over_the_mail_is_answered_only_on_purpose() {
    let mut ran = open("asks", "start");
    ran.send(Event::CloseOverlay);
    // Not a drawing, and without a service: nothing is sent, and what would be stays written down.
    let mut asked = Phone::default();
    asked.now = Phone::sample("asking").now;
    ran.rt.state.phone = asked;
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert_eq!(words(&ran, "phone-question-head"), "Does your iPhone show 482\u{a0}913?");
    let before = ran.rt.state.mail.list().total();
    for typed in ["e", "#", "y", " "] {
        key(&mut ran, rune::Key::Text(typed.into()));
    }
    key(&mut ran, rune::Key::Enter);
    assert_eq!(ran.rt.state.mail.list().total(), before, "the mail behind stays as it was");
    assert_eq!(ran.rt.state.phone.waiting(), "[]", "and no key answered");
    key(&mut ran, rune::Key::Escape);
    assert!(ran.rt.state.phone.waiting().contains("allow: false"), "{}", ran.rt.state.phone.waiting());
    assert!(!has(&ran, "phone-yes") && words(&ran, "phone-answering").contains("Turning it away"), "answered once");
    let mut again = Phone::default();
    again.now = Phone::sample("asking").now;
    ran.rt.state.phone = again;
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    press(&mut ran, "phone-yes");
    assert!(ran.rt.state.phone.waiting().contains("allow: true"), "{}", ran.rt.state.phone.waiting());
    assert!(!has(&ran, "phone-yes") && !has(&ran, "phone-no") && words(&ran, "phone-answering").contains("Connecting"));
    // It came to nothing: said here, where the yes was given.
    ran.rt.state.phone = Phone::default();
    ran.rt.state.phone.problem = Some(crate::phone::Problem::NotConnected);
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert!(words(&ran, "phone-question").contains("That device isn't connected"));
    press(&mut ran, "phone-unsaid-ok");
    assert!(!has(&ran, "phone-question"));
    // No answer came: neither yes nor no is claimed.
    ran.rt.state.phone = Phone::sample("unsure");
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert_eq!(words(&ran, "phone-question"), "Aplos can't tell whether it's connected See what's connected");
    press(&mut ran, "phone-see");
    assert!(!has(&ran, "phone-question"));
    assert_eq!((ran.rt.state.settings_section, ran.rt.state.phone.screen()), (Section::Phone, Screen::Start), "it leads to the page");
}

/// Two that say nothing but "iPhone" are told apart by when they were connected: one of them may be
/// the one that was lost.
#[test]
fn phones_without_a_real_model_show_since_when() {
    let mut ran = open("same-names", "phones");
    press(&mut ran, "settings-line-phone");
    assert!(!words(&ran, "phone-sample-1").contains("Connected"), "iPhone 17 Pro says enough");
    for d in &mut ran.rt.state.phone.now.phones {
        d.model = Some("iPhone".to_owned());
    }
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    for id in ["phone-sample-1", "phone-sample-2"] {
        assert!(words(&ran, id).contains("Connected"), "{id}: {}", words(&ran, id));
    }
}

/// Which addresses are the person's is asked as an account is added, on its sheet and on the first
/// run's page. A phone that asks meanwhile doesn't cover that, and no key answers the wrong one.
#[test]
fn a_phone_waits_for_the_question_about_addresses() {
    let ask = |name: &str, s: &mut App| {
        let set = crate::scenes::SCENES.iter().chain(crate::onboard::scenes::SCENES).find(|(n, _)| *n == name).map(|(_, set)| *set).expect("a scene");
        set(s);
        // On the first run it's asked once the account is connected; before that Escape skips nothing.
        s.onboard.connected_at = s.onboard.shown.then_some(0.0);
    };
    for name in ["add-own-addresses", "onboard-own-addresses"] {
        let mut ran = Ran::window(&format!("phone-{name}"), (1180.0, 760.0), (4, 0.15));
        ran.rt.on_key = Some(on_key);
        ask(name, &mut ran.rt.state);
        ran.frames();
        ran.rt.state.phone = Phone::sample("asking");
        ran.frames();
        assert!(has(&ran, "own-addresses-add") && !has(&ran, "phone-question"), "{name}");
        ran.rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
        // A key is handled as the next frame is drawn. That one, with nothing polled, has the question.
        ran.rt.frame(0.0);
        assert!(!ran.rt.state.phone.held() && has(&ran, "phone-question"), "{name}: with the press, not with whatever wakes the window next");
        ran.frames();
        assert!(ran.rt.state.accounts.asking.is_none(), "{name}: Escape is the addresses' Skip");
        assert_eq!(ran.rt.state.phone.waiting(), "[]", "{name}: and no answer to the phone");
        assert!(ran.rt.state.phone.answering().is_none() && has(&ran, "phone-yes"), "{name}: now it's the phone's turn");
        // The other way round: the phone was first. The other comes up beneath it, and gets no key.
        ask(name, &mut ran.rt.state);
        ran.frames();
        assert!(has(&ran, "phone-question"), "{name}");
        key(&mut ran, rune::Key::Enter);
        key(&mut ran, rune::Key::Text(" ".into()));
        assert!(ran.rt.state.accounts.asking.as_ref().is_some_and(|a| a.shown) && ran.rt.state.accounts.own.picked.is_empty(), "{name}: nothing is ticked or added behind it");
        assert!(ran.rt.state.phone.answering().is_none(), "{name}");
        key(&mut ran, rune::Key::Escape);
        assert_eq!(ran.rt.state.phone.answering(), Some(false), "{name}: Escape is the phone's No");
        assert!(ran.rt.state.accounts.asking.is_some(), "{name}: and leaves the addresses to be asked");
    }
}

/// On the page: the sentence and one button, nothing of a code or of another problem.
#[test]
fn when_it_cannot_be_told_the_page_says_only_that() {
    let mut ran = open("unsure", "start");
    press(&mut ran, "settings-line-phone");
    ran.rt.state.phone = Phone::sample("unsure");
    ran.rt.state.phone.problem = Some(crate::phone::Problem::Unanswered);
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert_eq!(words(&ran, "phone-head"), "Aplos can't tell whether it's connected");
    assert!(!has(&ran, "phone-problem") && !has(&ran, "phone-connect") && !has(&ran, "phone-yes"));
    press(&mut ran, "phone-see");
    assert_eq!(ran.rt.state.phone.screen(), Screen::Start);
    assert!(!words(&ran, "phone-page").contains("can't tell"));
}

/// With Tab on a button, Space and Return press it, as a screen reader does.
#[test]
fn the_question_can_be_answered_by_the_keys_alone() {
    for (way, tabs, answer) in [(rune::Key::Text(" ".into()), 1, "allow: false"), (rune::Key::Enter, 1, "allow: false"), (rune::Key::Text(" ".into()), 2, "allow: true")] {
        let mut ran = open(&format!("by-keys-{tabs}-{answer}-{}", way == rune::Key::Enter), "start");
        ran.send(Event::CloseOverlay);
        let mut asked = Phone::default();
        asked.now = Phone::sample("asking").now;
        ran.rt.state.phone = asked;
        ran.rt.state.accounts.revision += 1;
        ran.frames();
        for _ in 0..tabs {
            key(&mut ran, rune::Key::Tab);
        }
        assert_eq!(ran.rt.state.phone.waiting(), "[]", "going there answers nothing");
        key(&mut ran, way);
        assert!(ran.rt.state.phone.waiting().contains(answer), "{tabs} tabs: {}", ran.rt.state.phone.waiting());
    }
}

/// The same on its own page: the keys rest on nothing that answers.
#[test]
fn keys_typed_on_the_page_answer_nothing() {
    let mut ran = open("page-keys", "start");
    ran.send(Event::OpenSettingsAt("settings-phone"));
    let mut asked = Phone::default();
    asked.now = Phone::sample("asking").now;
    ran.rt.state.phone = asked;
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert!(has(&ran, "phone-yes") && !has(&ran, "phone-question"));
    for typed in ["y", " ", "e"] {
        key(&mut ran, rune::Key::Text(typed.into()));
    }
    key(&mut ran, rune::Key::Enter);
    assert_eq!(ran.rt.state.phone.waiting(), "[]");
    press(&mut ran, "phone-no");
    assert!(ran.rt.state.phone.waiting().contains("allow: false"));
}

/// On its own page the page asks, not a second sheet over it.
#[test]
fn the_question_is_there_once() {
    let mut ran = open("once", "asking");
    assert!(has(&ran, "phone-question"), "over Settings' first page");
    ran.rt.state.set_settings_section(Section::Phone);
    ran.frames();
    assert!(!has(&ran, "phone-question") && has(&ran, "phone-yes"));
}

/// The first minutes end with the offer, once; taken, it leads to the page.
#[test]
fn the_first_minutes_end_with_the_offer() {
    use crate::coach::{Coach, LESSONS, Offer};
    let mut ran = open("offer", "start");
    ran.send(Event::CloseOverlay);
    ran.rt.state.coach = Some(Coach { lesson: LESSONS.len(), ..Coach::new() });
    ran.wait(crate::coach::END_SECS + 1.0);
    assert_eq!(ran.rt.state.coach.as_ref().and_then(|c| c.offering), Some(Offer::Phone));
    press(&mut ran, "coach-use-phone");
    assert_eq!(ran.rt.state.settings_section, Section::Phone);
    assert!(ran.rt.state.coach.is_none(), "it doesn't come again");
    // With a phone already there, there's nothing to offer.
    ran.send(Event::CloseOverlay);
    ran.rt.state.phone = Phone::sample("phones");
    ran.rt.state.coach = Some(Coach { lesson: LESSONS.len(), ..Coach::new() });
    ran.wait(crate::coach::END_SECS + 1.0);
    assert!(ran.rt.state.coach.is_none());
}

/// A press that came to nothing says so, and the next one clears it.
#[test]
fn a_press_that_failed_says_so() {
    let mut ran = open("failed", "sure");
    press(&mut ran, "settings-line-phone");
    ran.rt.state.phone.problem = Some(crate::phone::Problem::NotDisconnected);
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert!(words(&ran, "phone-problem").contains("still connected"));
    ran.rt.state.phone.act(Act::Keep);
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert!(!has(&ran, "phone-problem"));
}
