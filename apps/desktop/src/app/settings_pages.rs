//! Settings, pressed and typed in as a person would, in the whole app on the demo's mail.

use super::questions::Ran;
use super::*;
use crate::parts::settings::{self, Section};
use inbox_api::{AiConfigView, AiProviderId, KeySource};

fn open(name: &str) -> Ran {
    let mut ran = Ran::new(&format!("settings-{name}"));
    ran.rt.on_key = Some(on_key);
    ran.send(Event::OpenSettings);
    ran
}

fn has(ran: &Ran, key: &str) -> bool {
    ran.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

/// All the words inside the element of this key.
fn words(ran: &Ran, key: &str) -> String {
    let at = format!("/{key}");
    let inside = |p: &str| p.ends_with(&at) || p.contains(&format!("{at}/"));
    ran.rt.elements().iter().filter(|e| !e.exiting && inside(&e.path)).filter_map(|e| e.text.clone()).collect::<Vec<_>>().join(" ")
}

/// What a screen reader has of the element of this key, without what is inside it.
fn spoken(ran: &Ran, key: &str) -> Option<String> {
    fn find(v: &serde_json::Value, key: &str) -> Option<String> {
        if v["key"] == key {
            let mut own = v.clone();
            own.as_object_mut()?.remove("children");
            return Some(own.to_string());
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    find(&ran.rt.accessibility_json(), key)
}

fn key(ran: &mut Ran, key: rune::Key) {
    ran.rt.key(rune::KeyEvent { key, mods: rune::Mods::default() });
    ran.frames();
}

fn press(ran: &mut Ran, key: &str) {
    ran.press(key);
    ran.frames();
}

fn search(ran: &mut Ran, typed: &str) {
    ran.rt.state.settings_search = TextEdit::new(typed);
    ran.frames();
}

fn at(ran: &Ran) -> Section {
    ran.rt.state.settings_section
}

fn open_yet(ran: &Ran) -> bool {
    *ran.rt.state.mail.overlay() == Overlay::Settings
}

/// Each setting is found by its name with its own row in the result, and Return goes to the page it is
/// on, where it is too. What this computer doesn't have isn't offered.
#[test]
fn every_setting_is_found_and_leads_to_its_place() {
    let mut ran = open("found");
    let (mut shown, mut wrong) = (0, Vec::new());
    for (id, name, section, row) in settings::places() {
        search(&mut ran, name);
        if !has(&ran, "settings-found") || !words(&ran, "settings-found").contains(name) {
            assert!(settings::not_everywhere(id), "“{name}” isn't found");
            continue;
        }
        shown += 1;
        ran.rt.update(|_, tx| tx.focus(settings::SEARCH_KEY, true));
        ran.frames();
        key(&mut ran, rune::Key::Enter);
        // (Your other devices, and an account's addresses, are pages over the pages.)
        if id == "devices" || id == "addresses" {
            assert!(open_yet(&ran));
        } else {
            if at(&ran) != section || !(has(&ran, row) || settings::not_everywhere(id)) {
                wrong.push(format!("{name}: on {:?}, no {row} on {section:?}", at(&ran)));
            }
        }
        ran.send(Event::OpenSettingsAt("settings-front"));
        assert_eq!(at(&ran), Section::Front);
    }
    assert!(shown > 30 && wrong.is_empty(), "{shown}, {wrong:#?}");
}

/// Back and Escape go one page back, Escape closes from the first one, and × closes from anywhere.
#[test]
fn escape_goes_back_a_page_and_the_cross_closes() {
    let mut ran = open("back");
    press(&mut ran, "settings-line-look");
    assert_eq!(at(&ran), Section::Look);
    press(&mut ran, "theme");
    assert_eq!(at(&ran), Section::Colors);
    key(&mut ran, rune::Key::Escape);
    assert_eq!(at(&ran), Section::Look);
    press(&mut ran, "settings-back");
    assert_eq!(at(&ran), Section::Front);
    assert!(open_yet(&ran));
    key(&mut ran, rune::Key::Escape);
    assert!(!open_yet(&ran));

    ran.send(Event::OpenSettings);
    press(&mut ran, "settings-line-more");
    press(&mut ran, "keymap-preset");
    assert_eq!(at(&ran), Section::Keys);
    press(&mut ran, "sheet-close");
    assert!(!open_yet(&ran));
    ran.send(Event::OpenSettings);
    assert_eq!(at(&ran), Section::Front, "it opens on its first page again");
}

/// The switch itself is in the result.
#[test]
fn a_result_is_the_setting_itself() {
    let mut ran = open("itself");
    assert!(!ran.rt.state.mail.settings().quiet_hours.enabled);
    search(&mut ran, "stop buzzing me at night");
    press(&mut ran, "quiet-hours-switch");
    assert!(ran.rt.state.mail.settings().quiet_hours.enabled);
    assert!(words(&ran, "settings-found").contains("Notifications"), "with where it lives");
    // On its page there are the hours and the days as well.
    search(&mut ran, "");
    press(&mut ran, "settings-line-notifications");
    assert!(has(&ran, "quiet-hours-start") && has(&ran, "quiet-hours-end"));
    ran.press("quiet-hours-days-menu");
    ran.rt.resolve_popup(Some("1")).expect("the days");
    ran.frames();
    assert_eq!(ran.rt.state.mail.settings().quiet_hours.days, inbox_core::QuietDays::ALL[1]);
}

#[test]
fn it_says_what_aplos_has_no_setting_for() {
    let mut ran = open("missing");
    search(&mut ran, "vacation responder");
    let said = words(&ran, "settings-search-results");
    assert!(said.contains("Aplos has no setting for automatic replies") && has(&ran, "settings-found"), "{said}");
    search(&mut ran, "qwxzv plork");
    assert!(words(&ran, "settings-search-results").contains("Nothing in Settings for that") && !has(&ran, "settings-found"));
    key(&mut ran, rune::Key::Escape);
}

/// Tabs and bundles were two switches, and bundles hide the tabs: with both on, bundles are what is on
/// screen, and so what the one choice says. Nothing changes until another is picked.
#[test]
fn the_inbox_layout_is_one_choice_of_what_was_two() {
    let mut ran = open("layout");
    ran.send(Event::SetBundles(true));
    ran.send(Event::SetAiHomeSorting(true));
    ran.send(Event::OpenSettingsAt("bundles"));
    assert!(words(&ran, "bundles").contains("In bundles"));
    for (picked, words_now, bundles, tabs) in [("2", "As one list", false, false), ("0", "In tabs", false, true), ("1", "In bundles", true, true)] {
        ran.press("bundles-menu");
        ran.rt.resolve_popup(Some(picked)).expect("the layouts");
        ran.frames();
        assert!(words(&ran, "bundles").contains(words_now), "{words_now}");
        assert_eq!((ran.rt.state.mail.bundles(), ran.rt.state.mail.settings().ai_home_sorting), (bundles, tabs));
    }
}

fn with_ai(ran: &mut Ran, config: AiConfigView) {
    ran.rt.state.mail.ai.config = Some(config);
    ran.frames();
}

/// Who sorts the mail is on the first page and at the top of its own, whatever is set up.
#[test]
fn it_is_plain_who_sorts_the_mail() {
    let mut ran = open("who");
    let key_here = AiConfigView { provider: AiProviderId::Anthropic, key_source: KeySource::Keychain, ..AiConfigView::default() };
    for (config, front, page) in [
        (AiConfigView::default(), "No AI is on.", "No AI is on, so none reads your mail."),
        (key_here.clone(), "Claude helps when you ask.", "Claude only helps when you ask. Then your question goes to Anthropic, with several emails that may answer it."),
        (AiConfigView { auto_triage: true, ..key_here.clone() }, "Claude sorts new mail", "New mail, mail from the last 14 days (30 in the inbox) and older mail you scroll to are sent to Anthropic for sorting."),
        (AiConfigView { provider: AiProviderId::AppleIntelligence, ..AiConfigView::default() }, "Apple Intelligence writes drafts.", concat!("Apple Intelligence only writes drafts when you ask for one, on ", mac!(), " alone. It can't answer questions about your mail yet.")),
        // Turned off with everything still set up.
        (AiConfigView { off: true, ..key_here }, "No AI is on.", "No AI is on, so none reads your mail."),
    ] {
        ran.send(Event::OpenSettingsAt("settings-front"));
        with_ai(&mut ran, config.clone());
        let said = words(&ran, "settings-line-sorting");
        assert!(said.contains(front), "{said}");
        // (Opening it asks the engine, whose answer is the demo's.)
        ran.rt.state.settings_section = Section::Sorting;
        with_ai(&mut ran, config);
        let said = words(&ran, "who-sorts");
        assert!(said.contains(page), "{said}");
        // All that sorting sends stands at its switch before that is turned on.
        if front.contains("helps when you ask") {
            let said = words(&ran, "ai-auto-triage");
            assert!(said.contains("On: new mail, mail from the last 14 days (30 in the inbox) and older mail you scroll to are sent to Anthropic for sorting."), "{said}");
        }
        // With none on, there is nothing of an AI's to set.
        assert_eq!(has(&ran, "ai-auto-triage-switch"), !front.starts_with("No AI") && !front.starts_with("Apple"), "{front}");
    }
}

/// "Connect…" in the composer leads to OpenCode's own row, and nothing there asks for another's key.
#[test]
fn the_way_to_opencode_shows_opencode() {
    let mut ran = open("opencode");
    ran.send(Event::OpenSettingsAt("opencode-row"));
    assert_eq!(at(&ran), Section::ChooseAi);
    assert!(has(&ran, "opencode-row") && !has(&ran, "ai-key-input"));
}

/// Choosing an AI asks for its key there, and doesn't start it sorting; No AI turns it off.
#[test]
fn choosing_an_ai_starts_nothing() {
    let mut ran = open("choose");
    press(&mut ran, "settings-line-sorting");
    assert!(!has(&ran, "ai-key-input"), "nothing asks for a key nobody wants to give");
    press(&mut ran, "ai-pick-other");
    assert_eq!(at(&ran), Section::OtherAi);
    press(&mut ran, "ai-pick-anthropic");
    let now = ran.rt.state.mail.ai.config.clone().expect("the settings");
    assert_eq!((now.provider, now.auto_triage, now.off), (AiProviderId::Anthropic, false, false));
    assert!(has(&ran, "ai-key-input"), "its key is asked for under it");
    assert!(words(&ran, "who-sorts").contains("No AI is on"), "and until then there is none");
    // One that needs no key is on at once, and No AI turns it off.
    press(&mut ran, "ai-pick-ollama");
    assert!(words(&ran, "who-sorts").contains("Ollama only helps when you ask"), "{}", words(&ran, "who-sorts"));
    press(&mut ran, "settings-back");
    assert_eq!(at(&ran), Section::ChooseAi);
    press(&mut ran, "ai-pick-none");
    let now = ran.rt.state.mail.ai.config.clone().expect("the settings");
    assert!(now.off && now.provider == AiProviderId::Ollama, "{now:?}");
    assert!(words(&ran, "who-sorts").contains("No AI is on"));
}

/// "No AI" is kept also where nothing could be asked anyway: a key given later must not turn it round.
#[test]
fn no_ai_is_kept_after_a_look_at_one_without_a_key() {
    let mut ran = open("kept");
    press(&mut ran, "settings-line-sorting");
    press(&mut ran, "ai-pick-other");
    press(&mut ran, "ai-pick-anthropic");
    assert!(!ran.rt.state.mail.ai.config.as_ref().expect("the settings").off);
    press(&mut ran, "settings-back");
    press(&mut ran, "ai-pick-none");
    assert!(ran.rt.state.mail.ai.config.as_ref().expect("the settings").off);
}

/// Looking at Settings asks no AI which models it has: not on the first page, nor anywhere under "No AI".
#[test]
fn opening_settings_asks_no_provider() {
    let mut ran = open("quiet");
    let asked = |ran: &Ran| ran.rt.state.mail.ai.models.len() + ran.rt.state.mail.ai.models_loading.len();
    assert_eq!(asked(&ran), 0);
    press(&mut ran, "settings-line-sorting");
    press(&mut ran, "ai-pick-none");
    ran.send(Event::CloseOverlay);
    ran.rt.state.mail.ai.models.clear();
    ran.send(Event::OpenSettings);
    for page in [Section::Sorting, Section::ChooseAi, Section::OtherAi, Section::AiMore] {
        ran.rt.state.set_settings_section(page);
        ran.frames();
        assert_eq!(asked(&ran), 0, "{page:?}");
    }
}

/// How far back an AI catches up is a choice that only keeps: nothing is sorted by making it. The
/// button beside it sorts within it, only the rest or all of it again, and changes it by neither.
#[test]
fn how_far_back_is_chosen_without_sorting() {
    use inbox_api::{TriageCatchupScope as Far, TriageRunMode};
    let mut ran = open("far");
    // (With no AI on, sorting again is by the rules here, and the page is short enough to press it all.)
    ran.rt.state.set_settings_section(Section::AiMore);
    ran.frames();
    let far = |ran: &Ran| ran.rt.state.mail.ai.config.as_ref().expect("the settings").catchup_scope;
    let ran_before = ran.rt.state.mail.ai.last_retriage_notice.clone();
    assert_eq!(far(&ran), Far::ActiveAnd14Days);
    ran.press("ai-catchup-scope-menu");
    let picked = Far::ALL.iter().position(|f| *f == Far::Last90Days).expect("90 days").to_string();
    ran.rt.resolve_popup(Some(&picked)).expect("how far back");
    ran.frames();
    assert_eq!(far(&ran), Far::Last90Days);
    assert!(ran.rt.state.mail.ai.retriage_in_flight.is_none() && ran.rt.state.mail.ai.last_retriage_notice == ran_before, "nothing is sorted by choosing");
    assert!(words(&ran, "ai-catchup-scope").contains("90 days"));
    for (item, mode) in [("rest", TriageRunMode::CatchUp), ("all", TriageRunMode::RetriageAll)] {
        ran.rt.state.mail.ai.retriage_in_flight = None;
        ran.press("ai-catchup-btn");
        ran.rt.resolve_popup(Some(item)).expect("what to sort");
        assert!(ran.rt.state.mail.ai.retriage_in_flight == Some(mode) || ran.rt.state.mail.ai.last_retriage_notice != ran_before, "{item}");
        ran.frames();
        assert_eq!(far(&ran), Far::Last90Days);
    }
}

/// The only account there is, left out: the way to bring it back is there.
#[test]
fn a_single_account_left_out_can_be_brought_back() {
    let mut ran = open("left-out");
    let config = AiConfigView { provider: AiProviderId::Anthropic, key_source: KeySource::Keychain, auto_triage: true, ..AiConfigView::default() };
    ran.rt.state.settings_section = Section::Sorting;
    ran.rt.state.mail.show_one();
    with_ai(&mut ran, config.clone());
    assert_eq!(ran.rt.state.mail.directory().accounts.len(), 1);
    assert!(!has(&ran, "ai-accounts"), "one account that is read needs no choice");
    let only = ran.rt.state.mail.directory().accounts[0].info.id.clone();
    with_ai(&mut ran, AiConfigView { disabled_accounts: [only.clone()].into(), ..config });
    assert!(words(&ran, "ai-accounts").contains("None") && words(&ran, "who-sorts").contains("Aplos sorts your mail on"), "{}", words(&ran, "who-sorts"));
    press(&mut ran, "ai-accounts");
    assert!(has(&ran, &format!("ai-account-row-{only}")));
    // The first page says it as well: nothing helps with that account's mail, asked or not.
    ran.send(Event::OpenSettingsAt("settings-front"));
    with_ai(&mut ran, AiConfigView { provider: AiProviderId::Anthropic, key_source: KeySource::Keychain, auto_triage: true, disabled_accounts: [only].into(), ..AiConfigView::default() });
    let said = words(&ran, "settings-line-sorting");
    assert!(said.contains("Claude may not read your mail") && !said.contains("helps"), "{said}");
}

/// The window doesn't wait for what OpenCode is asked, as that may be the network's: a test does.
fn opencode_answered(ran: &mut Ran) {
    let until = Instant::now() + Duration::from_secs(30);
    while ran.rt.state.pending.values().any(|p| matches!(p, Pending::OpenCode)) {
        assert!(Instant::now() < until, "OpenCode's answer never came");
        ran.frames();
    }
    ran.frames();
}

fn opencode_on(ran: &mut Ran) {
    use inbox_api::{OpenCode, OpenCodeHere};
    ran.rt.state.mail.set_opencode(OpenCode { on: true, model: None, models: vec![], address: None, absent: false, here: OpenCodeHere::Running, problem: None, resumes_at_ms: None, sorting_off: false, writes: true });
}

/// With another Mac's mail in the window, what that Mac keeps to itself isn't shown as if it were empty.
#[test]
fn what_another_mac_keeps_to_itself_is_not_shown_empty() {
    let mut ran = open("another-mac");
    let front = at(&ran);
    let mine = AiConfigView { provider: AiProviderId::Anthropic, key_source: KeySource::Keychain, auto_triage: true, personal_context: "I am a made-up person".into(), ..AiConfigView::default() };
    for (config, here) in [(mine.clone(), true), (AiConfigView { phone_may_change: true, ready: Some(true), ..mine }.for_another_device(), false)] {
        ran.rt.state.settings_section = Section::Sorting;
        with_ai(&mut ran, config);
        assert!(words(&ran, "who-sorts").contains("Claude sorts your mail"));
        // (The search is on the first page.)
        ran.rt.state.settings_section = front;
        ran.frames();
        assert_eq!(words(&ran, "settings-front-lines").contains("expired codes"), here);
        for name in ["What the AI knows about you", "How much the AI may do in a day", "Expired sign-in codes & links"] {
            search(&mut ran, name);
            assert_eq!(has(&ran, "settings-found") && words(&ran, "settings-found").contains(name), here, "{name}");
        }
        search(&mut ran, "");
    }
}

/// Another Mac's AI: what that Mac says of it, a switch that it takes, and one sentence for all the rest.
#[test]
fn another_macs_ai_is_said_as_it_is_and_changed_there() {
    use crate::mail::ai_state::AiReq;
    let mut ran = open("their-ai");
    let sent = "New mail is sent to OpenCode for sorting.";
    let theirs = |auto_triage, ready| AiConfigView { provider: AiProviderId::OpenCode, auto_triage, ready: Some(ready), writes: Some(false), phone_may_change: true, reader: Some(inbox_api::triage::MailReader::Company("OpenCode".into())), what_is_sent: Some(sent.into()), ..AiConfigView::default() }.for_another_device();
    // (This Mac's own OpenCode isn't connected, which says nothing of the other's.)
    ran.rt.state.settings_section = Section::Sorting;
    with_ai(&mut ran, theirs(true, true));
    let said = words(&ran, "who-sorts");
    assert!(said.contains("OpenCode sorts your mail") && said.contains(sent), "{said}");
    assert!(words(&ran, "ai-there").contains("Change this on that Mac.") && !has(&ran, "ai-provider"));
    for page in [Section::ChooseAi, Section::OtherAi, Section::AboutYou, Section::AiMore] {
        ran.rt.state.settings_section = page;
        ran.frames();
        assert!(has(&ran, "ai-there"), "{page:?}");
        for key in ["ai-provider", "ai-choices", "ai-models-grp", "ai-usage-grp", "ai-personal-context", "ai-again-grp"] {
            assert!(!has(&ran, key), "{key} on {page:?}");
        }
    }
    // The switch names who gets the mail, and says nothing the other Mac would refuse.
    ran.rt.state.settings_section = Section::Sorting;
    for on in [true, false] {
        with_ai(&mut ran, theirs(!on, true));
        ran.rt.state.mail.ai.sent.clear();
        press(&mut ran, "ai-auto-triage-switch");
        let asked = ran.rt.state.mail.ai.sent.iter().find_map(|r| if let AiReq::ConfigSet(p) = r { Some(p.clone()) } else { None }).expect("the switch asks");
        assert!(asked.a_phone_may_send(), "{asked:?}");
        assert_eq!((asked.auto_triage, asked.shown_company.as_deref()), (Some(on), on.then_some("OpenCode")));
    }
    // Not ready there: sorting that was left on can still be turned off, and nothing is said to read mail.
    with_ai(&mut ran, theirs(true, false));
    let said = words(&ran, "who-sorts");
    assert!(said.contains("Aplos sorts your mail on that Mac.") && said.contains("No AI is ready there."), "{said}");
    assert!(has(&ran, "ai-auto-triage-switch"));
    with_ai(&mut ran, theirs(false, false));
    assert!(!has(&ran, "ai-auto-triage-switch"));
    // So with every AI: a key that is there says nothing where that Mac says it isn't ready.
    for on in [true, false] {
        with_ai(&mut ran, AiConfigView { provider: AiProviderId::Anthropic, key_source: KeySource::Keychain, ..theirs(on, false) });
        assert!(words(&ran, "who-sorts").contains("No AI is ready there."), "{}", words(&ran, "who-sorts"));
        assert_eq!(has(&ran, "ai-auto-triage-switch"), on);
        // One that only writes helps, and sorts nothing.
        with_ai(&mut ran, AiConfigView { writes: Some(true), ..theirs(on, false) });
        let said = words(&ran, "who-sorts");
        assert!(said.contains("Aplos sorts your mail on that Mac.") && said.contains("OpenCode only helps when you ask"), "{said}");
        assert_eq!(has(&ran, "ai-auto-triage-switch"), on);
    }
}

/// Another Mac's Apple Intelligence, which may not sort yet: an account can be let back in while it answers
/// and writes there, and sorting again is offered neither then nor while it isn't ready.
#[test]
fn another_macs_apple_intelligence_lets_an_account_in_and_offers_no_sorting() {
    use crate::mail::ai_state::AiReq;
    if inbox_api::APPLE_SORTS {
        return;
    }
    let mut ran = open("their-apple");
    let front = at(&ran);
    let account = ran.rt.state.mail.directory().accounts[0].info.id.clone();
    let theirs = |provider, writes| {
        let reader = Some(inbox_api::triage::MailReader::ThisMac);
        AiConfigView { provider, ready: Some(false), writes: Some(writes), phone_may_change: true, reader, disabled_accounts: [account.clone()].into(), ..AiConfigView::default() }.for_another_device()
    };
    let switch = format!("ai-account-{account}-switch");
    for (provider, writes, lets_in) in [(AiProviderId::AppleIntelligence, true, true), (AiProviderId::AppleIntelligence, false, false), (AiProviderId::Ollama, true, false)] {
        ran.rt.state.settings_section = Section::AiAccounts;
        with_ai(&mut ran, theirs(provider, writes));
        assert!(has(&ran, &format!("ai-account-row-{account}")));
        assert_eq!(has(&ran, &switch), lets_in, "{provider:?}, writes: {writes}");
        // (The search is on the first page.)
        ran.rt.state.settings_section = front;
        search(&mut ran, "Sort older mail again");
        let offered = has(&ran, "settings-found") && words(&ran, "settings-found").contains("Sort older mail again");
        assert_eq!(offered, provider.sorts_mail(), "{provider:?}, writes: {writes}");
        search(&mut ran, "");
    }
    // The other Mac takes it with who gets the mail: itself.
    ran.rt.state.settings_section = Section::AiAccounts;
    with_ai(&mut ran, theirs(AiProviderId::AppleIntelligence, true));
    ran.rt.state.mail.ai.sent.clear();
    press(&mut ran, &switch);
    let asked = ran.rt.state.mail.ai.sent.iter().find_map(|r| if let AiReq::ConfigSet(p) = r { Some(p.clone()) } else { None }).expect("the switch asks");
    assert!(asked.a_phone_may_send(), "{asked:?}");
    assert_eq!((asked.set_account_enabled, asked.shown_company.as_deref()), (Some((account.clone(), true)), Some("ThisMac")));
}

/// Another Mac's sign-in clients are named here, and changed there.
#[test]
fn another_macs_clients_are_only_named() {
    let mut ran = open("their-clients");
    let client = crate::clients::GoogleClient { id: "one".into(), name: "Made-up client".into(), hint: String::new(), project: String::new(), accounts: vec![], legacy: false, built_in: false };
    for elsewhere in [false, true] {
        ran.rt.state.settings_section = Section::Clients;
        let clients = &mut ran.rt.state.accounts.clients;
        (clients.list, clients.elsewhere) = (vec![client.clone()], elsewhere);
        ran.rt.state.accounts.revision += 1;
        ran.frames();
        assert!(words(&ran, "client-rows").contains("Made-up client"));
        assert_eq!((has(&ran, "more-client-one"), has(&ran, "clients-there")), (!elsewhere, elsewhere));
    }
}

/// After a connection that broke, who gets the mail is asked again: a notice of it may be among those missed.
#[test]
fn what_was_missed_of_the_ai_is_asked_again() {
    use crate::mail::ai_state::AiReq;
    let mut ran = open("missed");
    ran.rt.state.mail.ai.sent.clear();
    ran.rt.state.refresh_missed();
    ran.frames();
    let sent = &ran.rt.state.mail.ai.sent;
    assert!(sent.iter().any(|r| matches!(r, AiReq::ConfigGet)) && sent.iter().any(|r| matches!(r, AiReq::Status)));
}

/// OpenCode connected beside another AI that has no key: it writes when asked and sorts nothing, whatever
/// the switch says. No switch is shown that would wait for the other one, and choosing it is offered.
#[test]
fn opencode_beside_another_is_not_said_to_sort() {
    let mut ran = open("beside");
    ran.rt.state.settings_section = Section::Sorting;
    opencode_on(&mut ran);
    with_ai(&mut ran, AiConfigView { provider: AiProviderId::Anthropic, auto_triage: true, ..AiConfigView::default() });
    let said = words(&ran, "who-sorts");
    assert!(said.contains("Aplos sorts your mail on") && said.contains("OpenCode only helps when you ask"), "{said}");
    assert!(words(&ran, "ai-provider").contains("for drafts only"));
    assert!(!has(&ran, "ai-auto-triage-switch") && has(&ran, "ai-use-opencode"));
    // On the page of choices nothing looks chosen that isn't.
    ran.rt.state.settings_section = Section::ChooseAi;
    ran.frames();
    for key in ["ai-pick-open_code", "ai-pick-none"] {
        assert!(!spoken(&ran, key).expect("a choice").contains("\"checked\""), "{key}");
    }
    // As the chosen one it does sort.
    ran.rt.state.settings_section = Section::Sorting;
    with_ai(&mut ran, AiConfigView { provider: AiProviderId::OpenCode, auto_triage: true, ..AiConfigView::default() });
    assert!(words(&ran, "who-sorts").contains("OpenCode sorts your mail"));
    assert!(has(&ran, "ai-auto-triage-switch") && !has(&ran, "ai-use-opencode"));
}

/// The switch turned on begins with the mail that comes from then on, as its line says, and not with what
/// came since OpenCode was connected: the first time, and again after it was off for a while.
#[test]
fn the_switch_begins_from_now() {
    use crate::mail::ai_state::AiReq;
    let mut ran = open("from-now");
    ran.rt.state.settings_section = Section::Sorting;
    opencode_on(&mut ran);
    for (provider, own) in [(AiProviderId::OpenCode, true), (AiProviderId::Anthropic, false)] {
        for on in [true, false, true] {
            let now = AiConfigView { provider, key_source: KeySource::Keychain, triage_model: String::new(), auto_triage: !on, ..AiConfigView::default() };
            with_ai(&mut ran, now);
            if own && on {
                // Its first model only sorts, also before its list of models has come.
                let said = words(&ran, "ai-auto-triage");
                assert!(said.contains("On: new mail is sent to OpenCode for sorting."), "{said}");
            }
            ran.rt.state.mail.ai.sent.clear();
            press(&mut ran, "ai-auto-triage-switch");
            let asked = ran.rt.state.mail.ai.sent.iter().find_map(|r| if let AiReq::ConfigSet(p) = r { Some(p.clone()) } else { None }).expect("the switch asks");
            assert_eq!((asked.auto_triage, asked.from_now), (Some(on), on && own), "{provider:?}");
        }
    }
}

/// Another computer's OpenCode that is kept and not connected: it says so, and can be forgotten there.
#[test]
fn a_kept_server_can_be_forgotten() {
    let mut ran = open("forget");
    press(&mut ran, "settings-line-sorting");
    press(&mut ran, "ai-pick-open_code");
    ran.rt.state.set_settings_section(Section::ChooseAi);
    opencode_on(&mut ran);
    let mut kept = ran.rt.state.mail.opencode().status.clone().expect("its state");
    (kept.on, kept.address) = (false, Some("https://box.example.com".into()));
    ran.rt.state.mail.set_opencode(kept);
    ran.rt.state.accounts.revision += 1;
    ran.frames();
    assert!(words(&ran, "opencode-row").contains("address and password are kept"), "{}", words(&ran, "opencode-row"));
    press(&mut ran, "opencode-forget");
    opencode_answered(&mut ran);
    assert!(!has(&ran, "opencode-forget") && !has(&ran, "opencode-address"));
    assert!(ran.rt.state.mail.opencode().address.text.is_empty());
}

/// While Apple Intelligence isn't offered, nothing here speaks of it: no page, whatever is set up, no
/// search and no command.
#[test]
fn what_is_not_offered_is_named_nowhere() {
    if inbox_api::APPLE_OFFERED {
        return;
    }
    let mut ran = open("hidden");
    let named = |ran: &Ran| ran.rt.elements().iter().filter(|e| !e.exiting).filter_map(|e| e.text.clone()).find(|t| t.contains("Apple Intelligence"));
    let key_here = AiConfigView { provider: AiProviderId::Anthropic, key_source: KeySource::Keychain, ..AiConfigView::default() };
    for config in [AiConfigView { off: true, ..AiConfigView::default() }, key_here, AiConfigView { provider: AiProviderId::Ollama, ..AiConfigView::default() }] {
        for page in [Section::Front, Section::Sorting, Section::ChooseAi, Section::OtherAi, Section::AiAccounts, Section::AboutYou, Section::AiMore, Section::Phone, Section::About] {
            ran.rt.state.settings_section = page;
            with_ai(&mut ran, config.clone());
            assert_eq!(named(&ran), None, "{page:?} with {:?}", config.provider);
        }
    }
    ran.rt.state.settings_section = Section::Front;
    for typed in ["apple intelligence", "apple", "local model"] {
        search(&mut ran, typed);
        // (The words typed are the person's.)
        assert!(!has(&ran, "settings-found") || !words(&ran, "settings-found").contains("Apple Intelligence"), "{typed}");
    }
    assert!(!AiProviderId::offered().any(|p| p == AiProviderId::AppleIntelligence));
}

/// That choosing another AI ends the sorting is said before it is chosen, where it is chosen.
#[test]
fn what_choosing_another_ends_is_said_before() {
    let mut ran = open("before");
    let sorts = AiConfigView { provider: AiProviderId::Anthropic, key_source: KeySource::Keychain, auto_triage: true, ..AiConfigView::default() };
    for page in [Section::ChooseAi, Section::OtherAi] {
        ran.rt.state.settings_section = page;
        with_ai(&mut ran, sorts.clone());
        assert!(words(&ran, "ai-choosing-stops").contains("Claude stops sorting"), "{page:?}");
        with_ai(&mut ran, AiConfigView { auto_triage: false, ..sorts.clone() });
        assert!(!has(&ran, "ai-choosing-stops"));
    }
}

/// Under "No AI" the way in from the composer doesn't connect OpenCode behind the person's back: it says
/// that none is on, and choosing it is one press.
#[test]
fn connecting_under_no_ai_asks_to_choose_first() {
    let mut ran = open("first");
    press(&mut ran, "settings-line-sorting");
    press(&mut ran, "ai-pick-none");
    ran.send(Event::OpenSettingsAt("opencode-row"));
    assert!(words(&ran, "ai-connection").contains("No AI is chosen"), "{}", words(&ran, "ai-connection"));
    assert!(!has(&ran, "opencode-connect") && !has(&ran, "opencode-start"));
    press(&mut ran, "ai-use-opencode");
    let now = ran.rt.state.mail.ai.config.clone().expect("the settings");
    assert!(!now.off && now.provider == AiProviderId::OpenCode);
    assert!(has(&ran, "opencode-row"));
}

/// Escape in a text field goes one page back too, and a press outside still closes all of it.
#[test]
fn escape_in_a_field_goes_back_a_page() {
    let mut ran = open("field");
    press(&mut ran, "settings-line-sorting");
    // One that leaves Escape to the page: OpenCode's address on another computer.
    press(&mut ran, "ai-pick-open_code");
    ran.rt.state.set_settings_section(Section::ChooseAi);
    ran.frames();
    press(&mut ran, "opencode-other-button");
    press(&mut ran, "opencode-address");
    key(&mut ran, rune::Key::Escape);
    assert!(open_yet(&ran));
    assert_eq!(at(&ran), Section::Sorting);
    ran.rt.state.set_settings_section(Section::Snippets);
    ran.frames();
    ran.send(Event::Snippet(crate::parts::snippets::Act::New));
    press(&mut ran, "snippet-text");
    key(&mut ran, rune::Key::Escape);
    assert_eq!((open_yet(&ran), at(&ran)), (true, Section::Writing));
    // One that clears itself first: what was typed goes, and then the page.
    ran.rt.state.set_settings_section(Section::OtherAi);
    ran.frames();
    press(&mut ran, "ai-pick-anthropic");
    press(&mut ran, "ai-key-input");
    ran.rt.key(rune::KeyEvent { key: rune::Key::Text("k".into()), mods: rune::Mods::default() });
    ran.frames();
    key(&mut ran, rune::Key::Escape);
    assert_eq!(at(&ran), Section::OtherAi);
    press(&mut ran, "ai-key-input");
    key(&mut ran, rune::Key::Escape);
    assert_eq!(at(&ran), Section::ChooseAi);
    // A press outside closes it from any page, from a field too.
    for field in [false, true] {
        ran.send(Event::OpenSettings);
        ran.rt.state.set_settings_section(Section::OtherAi);
        ran.frames();
        if field {
            // (Closing forgot which one was being set up.)
            press(&mut ran, "ai-pick-anthropic");
            press(&mut ran, "ai-key-input");
        }
        ran.rt.pointer_down(4.0, 300.0);
        ran.rt.pointer_up(4.0, 300.0);
        ran.frames();
        assert!(!open_yet(&ran), "field: {field}");
    }
    // On the first page, the empty search field: it closes.
    ran.send(Event::OpenSettings);
    press(&mut ran, crate::parts::settings::SEARCH_KEY);
    key(&mut ran, rune::Key::Escape);
    assert!(!open_yet(&ran));
}

/// What a row says is said to VoiceOver as well: a button by what it does to what, and the words under
/// a name with its control.
#[test]
fn rows_are_spoken_whole() {
    let mut ran = open("spoken");
    ran.rt.state.mail.show_own();
    ran.send(Event::SetTextSize(inbox_core::TextSize::Larger));
    for (page, key, said) in [
        (Section::Look, "settings-reset-look", "Put the look back: Reset"),
        (Section::About, "report-issue-open", "Report a problem or an idea: Open GitHub"),
        (Section::Pictures, "gravatar-switch", "Asks Gravatar, which then learns whose mail you read."),
        (Section::Inbox, "auto-archive-signin-switch", "Marks them done once they no longer work."),
        (Section::Look, "view-layout-setting-menu", "A narrow window always opens it over the list."),
    ] {
        ran.rt.state.set_settings_section(page);
        ran.frames();
        let now = spoken(&ran, key).unwrap_or_else(|| panic!("{key} isn't spoken"));
        assert!(now.contains(said), "{key}: {now}");
    }
    // A row with nothing to press is read as its words.
    ran.rt.state.set_settings_section(Section::About);
    ran.frames();
    assert!(ran.rt.accessibility_json().to_string().contains("This version"));
}

/// Every control from the previous Settings layout, by its current or updated key, on the page
/// that has it now. Nothing of it may go without a row here being taken out on purpose.
#[test]
fn nothing_of_the_page_before_is_lost() {
    use Section as S;
    let mac = cfg!(target_os = "macos");
    let mut lost = Vec::new();
    let mut look = |ran: &mut Ran, page: S, keys: &[&str]| {
        ran.rt.state.set_settings_section(page);
        ran.frames();
        for key in keys {
            // One that ends in "-" is any of its kind ("keybind-pin").
            let there = if key.ends_with('-') { ran.rt.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with(key))) } else { has(ran, key) };
            if !there {
                lost.push(format!("{key} on {page:?}"));
            }
        }
    };
    let mut ran = open("lost");
    let s = &mut ran.rt.state;
    s.mail.show_own();
    s.remote.available = true;
    s.composer.outbox.image_senders = Some(vec![inbox_api::ImageSender { sender: "@parcelpath.example".into(), account: None, added_ms: 1 }]);
    ran.send(Event::SetQuietHours(inbox_core::QuietHours { enabled: true, ..Default::default() }));
    ran.send(Event::SetTextSize(inbox_core::TextSize::Larger));

    // General.
    look(&mut ran, S::Notifications, &["notify-menu", "quiet-hours-switch", "quiet-hours-start", "quiet-hours-end", "quiet-hours-days-menu"]);
    if !cfg!(target_os = "linux") {
        look(&mut ran, S::Notifications, &["badge-menu"]);
    }
    look(&mut ran, S::Opening, &["keep-running-switch"]);
    look(&mut ran, S::About, &["updates", "report-issue-open"]);
    // Appearance.
    look(&mut ran, S::Look, &["mode", "theme", "text-size", "sidebar-setting-menu", "view-layout-setting-menu", "row-lines-menu", "reduce-motion-switch", "reset-appearance"]);
    look(&mut ran, S::Colors, &["theme-choices", "theme-", "accent-choices", "accent-"]);
    // Accounts, their addresses and signatures.
    look(&mut ran, S::Accounts, &["add-account", "account-row-"]);
    look(&mut ran, S::Signatures, &["signature-row-"]);
    look(&mut ran, S::Writing, &["signatures-page", "signatures", "snippets-heading"]);
    // Inbox, and what stood under AI though it needs none.
    look(&mut ran, S::Inbox, &["bundles-menu", "morning-brief-switch", "fold-senders-switch", "codes-done-switch", "auto-archive-signin-switch", "ai-row-summaries-switch", "ai-row-actions-switch", "ai-read-mode-menu"]);
    look(&mut ran, S::Snippets, &["snippet-new"]);
    look(&mut ran, S::Rules, &["rule-new", "rule-template-cold-sales-toggle"]);
    look(&mut ran, S::Keys, &["keymap-preset", "keybind-pin", "keybind-watch", "keybind-archive", "keybind-remind", "keybind-read", "keybind-mute", "keybind-star", "keybind-delete"]);
    // Privacy and Advanced.
    look(&mut ran, S::Pictures, &["auto-images-switch", "images-exceptions", "trusted-@parcelpath.example-remove", "gravatar-switch"]);
    if mac {
        look(&mut ran, S::Pictures, &["contact-pictures-switch"]);
    }
    look(&mut ran, S::More, &["keymap-preset", "blocked-heading", "remote-open", "agents-heading", "clients-heading"]);
    look(&mut ran, S::Agents, &["agents-setup", "agent-"]);

    // AI: choosing one, and what a key needs.
    look(&mut ran, S::ChooseAi, &["ai-pick-none", "ai-pick-open_code", "ai-pick-other"]);
    look(&mut ran, S::OtherAi, &["ai-pick-gemini", "ai-pick-anthropic", "ai-pick-open_ai", "ai-pick-open_router", "ai-pick-ollama"]);
    press(&mut ran, "ai-pick-anthropic");
    look(&mut ran, S::OtherAi, &["ai-key-input", "ai-key-reveal", "ai-key-test-edit", "ai-key-save"]);
    press(&mut ran, "ai-pick-ollama");
    look(&mut ran, S::OtherAi, &["ai-base-url", "ai-ollama-save", "ai-ollama-test"]);
    look(&mut ran, S::Sorting, &["ai-auto-triage-switch", "ai-accounts", "ai-personal-context-row", "rules"]);
    look(&mut ran, S::AiAccounts, &["ai-account-"]);
    look(&mut ran, S::AboutYou, &["ai-personal-context", "ai-personal-context-save"]);
    look(&mut ran, S::AiMore, &["ai-triage-model-menu", "ai-triage-reasoning", "ai-chat-model-menu", "ai-chat-reasoning", "ai-models-refresh", "ai-usage-meter", "ai-token-cap-menu", "ai-catchup-btn", "ai-triage-headline", "ai-catchup-scope-menu"]);
    // Only the rest, or all of it again, is asked by the one button; what each choice does has a test
    // of its own (`how_far_back_is_chosen_without_sorting`).
    ran.press("ai-catchup-btn");
    let menu = ran.rt.popup_menu().expect("what to sort");
    assert!(menu.find("rest").is_some() && menu.find("all").is_some());
    let _closed = ran.rt.resolve_popup(None);

    // An account's own page.
    ran.rt.state.set_settings_section(S::Accounts);
    ran.frames();
    press(&mut ran, "account-row-");
    for key in ["account-name", "sync-now", "remove", "signatures"] {
        if !has(&ran, key) {
            lost.push(format!("{key} on an account's page"));
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}
