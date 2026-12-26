//! Buttons that ask before they act, pressed in the whole app on the demo's mail. Rune counts a
//! question as asked before it looks for the button to open it at, and one whose button has gone
//! never shows; so what is checked here is the button, still drawn as the question opens.

use super::*;
use rune::{Env, Runtime};

pub(super) struct Ran {
    pub(super) rt: Runtime<App>,
    now: f64,
    /// How many frames `frames` draws, and how far apart: six tenths of a second either way.
    pace: (u32, f64),
}

impl Ran {
    pub(super) fn new(name: &str) -> Ran {
        // Tall, so every row the tests press is on screen.
        Ran::sized(name, 1600.0, (6, 0.1))
    }

    /// For the tests that press everything there is in one window: a frame is most of what they cost.
    pub(super) fn many(name: &str) -> Ran {
        Ran::sized(name, 760.0, (2, 0.3))
    }

    pub(super) fn sized(name: &str, height: f32, pace: (u32, f64)) -> Ran {
        Ran::window(name, (1180.0, height), pace)
    }

    pub(super) fn window(name: &str, size: (f32, f32), pace: (u32, f64)) -> Ran {
        let path = std::env::temp_dir().join(format!("inbox-headless-{}-{name}", std::process::id()));
        let mut app = App::new(Saved::default(), Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
        app.step(Event::SetPreset(inbox_core::PresetId::Column));
        app.step(Event::DismissNotice);
        let mut ran = Ran { rt: Runtime::new(app, crate::shell::view, size, Env::new(true, 1.0)), now: 0.0, pace };
        ran.frames();
        ran
    }

    /// The engine's answers. One that never comes would hold every press up for the whole limit, so it's
    /// said, with what the window goes on waiting for.
    fn settle(&mut self) {
        const LIMIT: Duration = Duration::from_secs(10);
        let started = Instant::now();
        self.rt.state.settle(LIMIT);
        if started.elapsed() >= LIMIT {
            let s = &self.rt.state;
            eprintln!("the window never came to rest: ready {}, idle {}, {} asked, open {:?}, tab {:?}", s.mail.ready(), s.mail.idle(), s.pending.len(), s.mail.open_key(), s.mail.list().active_tab);
        }
    }

    /// What the window does between two presses: the engine's answers, then a few frames.
    pub(super) fn frames(&mut self) {
        let (frames, apart) = self.pace;
        for _ in 0..frames {
            self.now += apart;
            let now = self.now;
            self.settle();
            self.rt.update(|s, tx| {
                poll(s, now, tx);
            });
            self.rt.frame(apart);
        }
    }

    /// A tenth of a second, and one frame: how close together typed letters come.
    pub(super) fn beat(&mut self) {
        self.now += 0.1;
        let now = self.now;
        self.rt.update(|s, tx| {
            poll(s, now, tx);
        });
        self.rt.frame(0.1);
    }

    /// Time going by with nothing pressed, so a notice comes and goes.
    pub(super) fn wait(&mut self, secs: f64) {
        let until = self.now + secs;
        while self.now < until {
            self.now += 0.1;
            let now = self.now;
            self.rt.update(|s, tx| {
                poll(s, now, tx);
            });
            self.rt.frame(0.1);
        }
        self.frames();
    }

    /// What a press sends, sent.
    pub(super) fn send(&mut self, event: Event) {
        self.rt.update(|s, tx| s.send(event, tx));
        self.frames();
    }

    /// The middle of the element whose key starts with `key`.
    fn at(&self, key: &str) -> Option<(String, f32, f32)> {
        let e = self.rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with(key)))?;
        Some((e.key?, e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0))
    }

    fn hover(&mut self, key: &str) {
        let (_, x, y) = self.at(key).unwrap_or_else(|| panic!("{key} isn't on screen"));
        self.rt.pointer_move(x, y);
        self.frames();
    }

    /// A press where the button is, and the one frame it asks in.
    pub(super) fn press(&mut self, key: &str) -> String {
        let (key, x, y) = self.at(key).unwrap_or_else(|| panic!("no button {key}"));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(0.1);
        key
    }

    /// The question open now, and that the button it opens at is there for it.
    fn asked_at(&self, button: &str) {
        let menu = self.rt.popup_menu().expect("a question");
        assert!(menu.find("yes").is_some() && menu.find("line-0").is_some(), "it says where, and asks");
        assert_eq!(self.rt.state.mail.ai.asking.as_deref(), Some(button));
        assert!(self.at(button).is_some(), "{button} is gone, so the question can't open");
    }

    /// Picks a command from the command menu.
    fn pick(&mut self, which: &dyn Fn(&Event) -> bool) {
        self.rt.state.step(Event::ToggleCommands);
        self.frames();
        let n = self.rt.state.mail.filtered_commands().iter().position(|c| which(&c.event)).expect("it's in the command menu");
        self.rt.update(|s, tx| s.send(Event::CommandPick(n), tx));
        self.rt.frame(0.1);
    }

    fn answer(&mut self, picked: Option<&str>) {
        self.rt.resolve_popup(picked).expect("a question to answer");
        self.frames();
    }
}

const ROWS: [(&str, &str); 2] = [("work", "aplos-stratus-invoice"), ("studio", "t0256")];

#[test]
fn a_rows_question_opens_though_its_button_shows_only_under_the_pointer() {
    let mut ran = Ran::new("row");
    // Unread, then read.
    for (n, (account, id)) in ROWS.into_iter().enumerate() {
        if n == 1 {
            ran.rt.state.step(Event::ToggleReadOf(Key::new(account, id)));
            ran.frames();
        }
        let button = format!("row-act-{account}-{id}-");
        ran.hover(&format!("{account}:{id}"));
        let button = ran.press(&button);
        assert_eq!(ran.rt.pointer(), None, "the question takes the pointer from the row");
        ran.asked_at(&button);
        // The list is drawn again under it.
        ran.frames();
        ran.asked_at(&button);
        ran.answer(None);
        assert_eq!(ran.rt.state.mail.ai.asking, None);
    }
}

#[test]
fn an_open_mails_question_opens_at_its_own_button() {
    let mut ran = Ran::new("open");
    let (account, id) = ROWS[0];
    ran.rt.state.step(Event::Activate(crate::mail::Item::Thread(Key::new(account, id))));
    ran.frames();
    let button = ran.press("reply-chip-0");
    ran.asked_at(&button);
    ran.answer(Some("no"));
    // By its key, and as the command menu runs it.
    let (key, items) = crate::parts::chips::visible_items(&ran.rt.state.mail).expect("its buttons");
    ran.rt.update(|s, tx| s.send(Event::RunAiAction { key, action: items[0].action.clone() }, tx));
    ran.rt.frame(0.1);
    ran.asked_at("reply-chip-0");
    ran.answer(None);
}

#[test]
fn unsubscribe_on_a_row_opens_the_mail_and_asks_there() {
    let mut ran = Ran::new("unsubscribe");
    let scope = inbox_api::SidebarBucket::Newsletters.scope_str();
    ran.rt.state.step(Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(scope))));
    ran.frames();
    // Behind its sender's row: opened first.
    let mail = Key::new("studio", "t0097");
    let sender = ran.rt.state.mail.list().held().iter().find_map(|r| if let inbox_api::Row::Sender(s) = r { s.keys().contains(&mail).then(|| s.id.clone()) } else { None });
    if let Some(sender) = sender {
        ran.rt.state.step(Event::Sender(sender, crate::mail::fold::Act::Toggle));
        ran.frames();
    }
    ran.hover("studio:t0097");
    ran.press("row-act-studio-t0097-");
    ran.frames();
    let menu = ran.rt.popup_menu().expect("a question");
    assert!(menu.find("yes").is_some() || menu.find("page").is_some());
    assert!(ran.at("unsubscribe-").is_some(), "its link is gone, so the question can't open");
    ran.answer(None);
}

/// Whatever an action on a row is, its page opens only once a question about it was answered.
#[test]
fn no_kind_of_action_opens_a_page_from_a_row_unasked() {
    let mut ran = Ran::new("row-pages");
    let key = Key::new(ROWS[0].0, ROWS[0].1);
    for (n, kind) in super::triage_actions::tests::KINDS.into_iter().enumerate() {
        let mut action = inbox_api::SuggestedAction::new(format!("a{n}"), kind, inbox_api::ActionSlot::RowPrimary, "Go on");
        action.url = Some("https://account.evil.com/sign".into());
        ran.rt.update(|s, tx| s.send(Event::RunRowAction { key: key.clone(), action }, tx));
        ran.rt.frame(0.1);
        let asks = ran.rt.popup_menu().is_some();
        assert_eq!(ran.rt.state.pages, Vec::<String>::new(), "{kind:?}");
        if asks {
            ran.answer(None);
        }
        assert_eq!(ran.rt.state.pages, Vec::<String>::new(), "{kind:?}, not answered");
    }
}

#[test]
fn the_press_that_asks_never_answers() {
    let mut ran = Ran::new("own-press");
    let (account, id) = ROWS[0];
    let ask = |ran: &mut Ran| {
        ran.hover(&format!("{account}:{id}"));
        let button = ran.press(&format!("row-act-{account}-{id}-"));
        ran.asked_at(&button);
    };
    // Pressed twice, or held.
    super::triage_actions::tests::OWN.set(Some(true));
    ask(&mut ran);
    ran.answer(Some("yes"));
    assert_eq!(ran.rt.state.pages, Vec::<String>::new());
    // By a press of its own.
    ask(&mut ran);
    super::triage_actions::tests::OWN.set(Some(false));
    ran.answer(Some("yes"));
    assert_eq!(ran.rt.state.pages.len(), 1);
}

/// What a press can have changed that the person sees: a page opened, a question, a message, the
/// composer, a menu over the mail, another mail or list on screen, or what an invitation says was
/// answered.
fn seen(ran: &Ran) -> String {
    let s = &ran.rt.state;
    let answered: Vec<_> = s.mail.reader().page.iter().flat_map(|p| &p.messages).filter_map(|m| s.mail.invitation_answer(&m.header.id)).collect();
    let question = ran.rt.popup_menu().map(|m| m.find("yes").is_some());
    format!("{answered:?} {:?} {:?} {question:?} {:?} {:?} {:?} {:?} {:?}", s.pages, s.files_opened, s.mail.notice(), s.mail.overlay(), s.mail.selection(), s.mail.reply(), s.composer.draft.as_ref().map(|d| d.id.clone()))
}

/// Whether anything was seen after a press: in its frame or, for what has to be fetched or answered by
/// the engine first, within a few seconds of the window's time. (`settle` takes the engine's answers at
/// time 0, so what one says is over by the next frame: it's looked for before.)
fn comes(ran: &mut Ran, before: &str) -> bool {
    // A file the person opens is on its way as long as the engine needs, and `settle` never waits for
    // that: on a busy computer the rounds below were over before it came.
    let began = Instant::now();
    let on_its_way = |ran: &Ran| {
        let mail = &ran.rt.state.mail;
        mail.reader().page.iter().flat_map(|p| &p.messages).any(|m| mail.files().busy_any(&m.header.id))
    };
    while on_its_way(ran) && began.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(2));
        ran.frames();
    }
    for _ in 0..8 {
        if seen(ran) != before {
            return true;
        }
        ran.settle();
        if seen(ran) != before {
            return true;
        }
        ran.frames();
    }
    seen(ran) != before
}

fn rows(ran: &Ran) -> Vec<Key> {
    ran.rt.state.mail.list().held().iter().filter_map(|r| if let inbox_api::Row::Thread(t) = r { Some(t.key.clone()) } else { None }).collect()
}

fn rows_everywhere(ran: &mut Ran) -> Vec<Key> {
    ran.rt.state.step(Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned()))));
    ran.frames();
    rows(ran)
}

fn open(ran: &mut Ran, key: &Key) {
    ran.rt.state.step(Event::DismissNotice);
    ran.rt.state.step(Event::Activate(crate::mail::Item::Thread(key.clone())));
    ran.frames();
    assert_eq!(ran.rt.state.mail.open_key(), Some(key));
}

/// The mail opened with nothing left over from the one before, and nothing more on its way: what's
/// seen after a press is the press's own.
fn open_at_rest(ran: &mut Ran, key: &Key) -> String {
    if ran.rt.popup_menu().is_some() {
        ran.answer(None);
    }
    for _ in 0..3 {
        if ran.rt.state.mail.open_key().is_none() && *ran.rt.state.mail.overlay() == crate::mail::Overlay::None {
            break;
        }
        ran.rt.state.step(Event::Back);
    }
    open(ran, key);
    let mut rest = seen(ran);
    for _ in 0..8 {
        ran.frames();
        let now = seen(ran);
        if now == rest {
            break;
        }
        rest = now;
    }
    rest
}

/// Every kind of action, each under a mail of its own in one window. One that seems to end in nothing
/// is tried again in a fresh window, so nothing the others did speaks against it.
fn kinds_that_end_in_nothing(name: &str, whole: bool) -> Vec<inbox_api::ActionKind> {
    let press = |ran: &mut Ran, key: &Key, n: usize, kind| {
        let before = open_at_rest(ran, key);
        let mut action = inbox_api::SuggestedAction::new(format!("a{n}"), kind, inbox_api::ActionSlot::ReaderAction, "Go on");
        if whole {
            action.url = Some("https://pay.stratuscloud.example/go".into());
            action.code = Some("705218".into());
            action.detail = Some("Friday at noon".into());
            action.target_section = Some(inbox_api::HomeSection::Updates);
        }
        ran.rt.update(|s, tx| s.send(Event::RunAiAction { key: key.clone(), action }, tx));
        ran.rt.frame(0.1);
        comes(ran, &before)
    };
    let mut ran = Ran::many(name);
    ran.rt.state.step(Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned()))));
    ran.frames();
    let mails = rows(&ran);
    let kinds = super::triage_actions::tests::KINDS;
    assert!(mails.len() >= kinds.len(), "a mail for each: {}", mails.len());
    let lost: Vec<_> = kinds.into_iter().zip(&mails).enumerate().filter(|(n, (kind, key))| !press(&mut ran, key, *n, *kind)).collect();
    let first = Key::new(ROWS[0].0, ROWS[0].1);
    lost.into_iter().filter(|(n, (kind, _))| !press(&mut Ran::many(&format!("{name}-{n}")), &first, *n, *kind)).map(|(_, (kind, _))| kind).collect()
}

/// A press under the open mail always ends in something: a page, a question that can be seen, or a word.
#[test]
fn no_kind_of_action_under_an_open_mail_ends_in_nothing() {
    assert_eq!(kinds_that_end_in_nothing("mail-pages", true), []);
}

/// Also where the action has none of what it needs.
#[test]
fn nor_does_one_with_nothing_behind_it() {
    assert_eq!(kinds_that_end_in_nothing("mail-nothing", false), []);
}

/// The first button under each mail of a tab, pressed as a person does: something comes of it, and a
/// question has its button to open at. How many were pressed.
fn first_buttons(tab: &'static str) -> usize {
    let (mut pressed, mut dead) = (0, Vec::new());
    let mut ran = Ran::many(&format!("first-button-{tab}"));
    ran.rt.state.step(Event::SetTab(tab));
    ran.frames();
    for key in rows(&ran) {
        if ran.rt.state.mail.list().position(&crate::mail::Item::Thread(key.clone())).is_none() {
            continue;
        }
        let before = open_at_rest(&mut ran, &key);
        let Some(label) = ran.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("reply-chip-0")).map(|e| e.label) else { continue };
        ran.press("reply-chip-0");
        if !comes(&mut ran, &before) {
            dead.push(format!("{key:?}, {label:?}"));
        }
        if ran.rt.popup_menu().is_some() {
            let at = ran.rt.state.mail.ai.asking.clone();
            if at.is_some_and(|at| ran.at(&at).is_none()) {
                dead.push(format!("{key:?}, {label:?} asks at a button that's gone"));
            }
            ran.answer(None);
            if ran.at("reply-chip-0").is_none() {
                dead.push(format!("{key:?}, {label:?} is gone after a no"));
            }
        }
        pressed += 1;
        ran.rt.state.step(Event::Back);
        ran.rt.state.step(Event::Back);
        ran.frames();
    }
    assert!(dead.is_empty(), "{tab}: {dead:#?}");
    pressed
}

#[test]
fn the_first_button_under_every_mail_in_needs_you_does_something() {
    let pressed = first_buttons(inbox_core::views::HOME_NEEDS_YOU);
    assert!(pressed > 7, "{pressed}");
}

#[test]
fn the_first_button_under_every_answered_mail_and_sign_in_does_something() {
    assert!(first_buttons(inbox_core::views::HOME_WAITING_ON) + first_buttons("signins") > 0);
}

/// A sign-in's link opens at once under its own mail, which has been read; from its row it's asked.
#[test]
fn sign_in_opens_under_its_open_mail_and_asks_on_its_row() {
    let mut ran = Ran::new("sign-in");
    let key = Key::new("personal", "t0251");
    let mut link = inbox_api::SuggestedAction::new("act-in", inbox_api::ActionKind::OpenLink, inbox_api::ActionSlot::ReaderAction, "Sign in");
    ran.rt.state.step(Event::SetTab("signins"));
    ran.frames();
    let row = ran.at("row-act-personal-t0251-signin").map(|(key, ..)| key).expect("its row's button");
    ran.press(&row);
    ran.asked_at(&row);
    ran.answer(Some("no"));
    assert_eq!(ran.rt.state.pages, Vec::<String>::new());
    open(&mut ran, &key);
    let sender = ran.rt.state.mail.reader().page.as_ref().and_then(|p| p.messages.last()).and_then(|m| m.header.from.address.clone()).expect("its sender");
    link.url = Some(format!("https://{}/in", sender.rsplit_once('@').expect("an address").1));
    ran.rt.update(|s, tx| s.send(Event::RunAiAction { key, action: link }, tx));
    ran.rt.frame(0.1);
    assert!(ran.rt.popup_menu().is_none(), "nothing is asked");
    assert_eq!(ran.rt.state.pages.len(), 1);
}

/// So is one from the message at the foot of another list, by its key and from the command menu.
#[test]
fn a_sign_in_nobody_has_opened_is_asked_about_wherever_it_is_pressed() {
    let mut ran = Ran::new("sign-in-foot");
    let key = Key::new("personal", "t0251");
    ran.rt.state.mail.trigger_signin_arrival_at(key.clone(), Instant::now());
    ran.frames();
    let button = ran.press("signin-toast-open-link");
    ran.asked_at(&button);
    assert_eq!(ran.rt.state.pages, Vec::<String>::new());
    super::triage_actions::tests::OWN.set(Some(false));
    ran.answer(Some("yes"));
    assert_eq!(ran.rt.state.pages.len(), 1);

    let mut ran = Ran::new("sign-in-menu");
    let link = |e: &Event| matches!(e, Event::Glance(crate::mail::smart::Act::SignIn(k, Some(_))) if *k == key);
    ran.pick(&link);
    let menu = ran.rt.popup_menu().expect("a question");
    assert!(menu.find("yes").is_some() && menu.find("line-0").is_some());
    assert_eq!(ran.rt.state.pages, Vec::<String>::new());
}

/// The mail the command menu was opened on leaves the list: the button it lists now is its
/// neighbour's, and isn't pressed for it.
#[test]
fn the_command_menu_never_presses_a_neighbours_button() {
    let mut ran = Ran::new("menu-gone");
    let button = |ran: &Ran, key: &Key| ran.rt.state.mail.filtered_commands().iter().position(|c| matches!(&c.event, Event::RunRowAction { key: k, .. } if k == key));
    let mut tried = 0;
    for key in rows(&ran) {
        if ran.rt.state.mail.list().position(&crate::mail::Item::Thread(key.clone())).is_none() {
            continue;
        }
        ran.rt.state.step(Event::Point(crate::mail::Item::Thread(key.clone())));
        ran.frames();
        ran.rt.state.step(Event::ToggleCommands);
        ran.frames();
        // Marked done elsewhere, say on the phone.
        ran.rt.state.step(Event::ArchiveItem(crate::mail::Item::Thread(key.clone())));
        let now = match ran.rt.state.mail.cursor() {
            Some(crate::mail::Item::Thread(k)) if k != key => k,
            _ => continue,
        };
        let Some(n) = button(&ran, &now) else {
            ran.rt.state.step(Event::CloseOverlay);
            continue;
        };
        ran.rt.update(|s, tx| s.send(Event::CommandPick(n), tx));
        ran.rt.frame(0.1);
        assert!(ran.rt.popup_menu().is_none() && ran.rt.state.pages.is_empty(), "{now:?} for {key:?}");
        assert!(matches!(ran.rt.state.mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::TARGET_GONE), "{:?}", ran.rt.state.mail.notice());
        tried += 1;
        if tried == 2 {
            break;
        }
    }
    assert!(tried > 0, "no neighbour had a button");
}

/// A reply to somebody who isn't who the mail says shows where it goes, and asks once before it does.
#[test]
fn a_reply_to_a_borrowed_name_shows_its_address_and_asks_once() {
    let mut ran = Ran::new("not-ana");
    let scam = rows_everywhere(&mut ran).into_iter().find(|k| ran.rt.state.mail.summary(k).is_some_and(|s| matches!(s.impostor, Some(inbox_api::Impostor::Name { .. })))).expect("the demo has one");
    open(&mut ran, &scam);
    let address = ran.rt.state.mail.reader().page.as_ref().and_then(|p| p.messages.iter().find(|m| m.impostor.is_some())).and_then(|m| m.header.from.address.clone()).expect("its address").to_lowercase();
    ran.rt.state.step(Event::OpenReply);
    ran.frames();
    assert!(ran.rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.to_lowercase().contains(&address))), "the reply names {address}");
    let input = "I can help. Call me first.";
    ran.rt.state.composer.body.replace_text(input.to_owned());
    let send = |ran: &mut Ran| {
        ran.rt.update(|s, tx| s.send(Event::SendMessage, tx));
        ran.rt.frame(0.1);
    };
    send(&mut ran);
    let c = &ran.rt.state.composer;
    assert!(c.draft.is_some() && c.showing_send_check, "not sent yet");
    assert!(c.line.as_ref().is_some_and(|(said, _)| said.contains(&address)), "{:?}", c.line);
    // The second click of a double click isn't an answer.
    send(&mut ran);
    assert!(ran.rt.state.composer.draft.is_some());
    ran.rt.state.composer.asked_at = None;
    send(&mut ran);
    assert!(ran.rt.state.composer.draft.is_none(), "asked once: {:?}", ran.rt.state.composer.line);
}

/// A payment page Ask proposes is asked about by the name of its site, and only a yes opens it.
#[test]
fn a_payment_ask_proposes_names_its_site_first() {
    use crate::parts::unified_sidebar::UnifiedHost;
    let mut ran = Ran::new("ask-pays");
    let mut action = inbox_api::SuggestedAction::new("ask-pay", inbox_api::ActionKind::PayInvoice, inbox_api::ActionSlot::ReaderAction, "Pay $64.20");
    action.url = Some("https://pay.stratuscloud.example/go".into());
    let proposal = inbox_api::AiProposedAction { id: action.id.clone(), label: "Pay $64.20".into(), detail: String::new(), affected_count: 1, tainted: false, executed: false, thread_key: Some(Key::new(ROWS[0].0, ROWS[0].1)), action };
    for yes in [false, true] {
        let proposal = proposal.clone();
        ran.rt.update(|s, tx| s.unified_execute_proposal(proposal, tx));
        ran.rt.frame(0.1);
        let menu = ran.rt.popup_menu().expect("a question");
        assert!(format!("{menu:?}").contains("stratuscloud.example"), "{menu:?}");
        assert_eq!(ran.rt.state.pages, Vec::<String>::new());
        super::triage_actions::tests::OWN.set(Some(false));
        ran.answer(Some(if yes { "yes" } else { "no" }));
        assert_eq!(ran.rt.state.pages.len(), usize::from(yes));
    }
}

/// The command menu lists the buttons of the cursor's row: picked there, they do what they do on it.
#[test]
fn a_rows_button_works_from_the_command_menu() {
    let mut ran = Ran::new("row-menu");
    let key = Key::new(ROWS[0].0, ROWS[0].1);
    ran.rt.state.step(Event::Point(crate::mail::Item::Thread(key.clone())));
    ran.frames();
    ran.pick(&|e| matches!(e, Event::RunRowAction { key: k, .. } if *k == key));
    assert!(ran.rt.popup_menu().is_some_and(|m| m.find("yes").is_some()), "a question");
    assert_eq!(ran.rt.state.pages, Vec::<String>::new());
}

/// A file that can't be opened says so.
#[test]
fn a_file_that_cannot_be_opened_is_said() {
    let mut ran = Ran::new("no-file");
    let gone = Effect::OpenFile { path: std::env::temp_dir().join("inbox-no-such-file"), name: "budget.csv".into(), detected: None };
    ran.rt.update(|s, tx| s.run(vec![gone], Some(tx)));
    ran.rt.frame(0.1);
    assert_eq!(ran.rt.state.pages, Vec::<String>::new());
    assert!(matches!(ran.rt.state.mail.notice(), crate::mail::Notice::Shown { text, .. } if text.starts_with("Couldn't open budget.csv")), "{:?}", ran.rt.state.mail.notice());
}

/// The demo has no server to send an answer by: its invitations say so, and offer the answers again.
#[test]
fn an_invitation_the_demo_cannot_answer_says_so() {
    for id in ["t0010", "t0016"] {
        let mut ran = Ran::new(&format!("demo-invitation-{id}"));
        open(&mut ran, &Key::new("work", id));
        ran.press("reply-chip-0");
        let told = |ran: &Ran| matches!(ran.rt.state.mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::DEMO_ANSWER);
        for _ in 0..8 {
            ran.rt.state.settle(Duration::from_secs(10));
            if told(&ran) {
                break;
            }
            ran.frames();
        }
        assert!(told(&ran), "{id}: {:?}", ran.rt.state.mail.notice());
    }
}

/// Settings › an account › Remove scrolls the confirmation box into sight so both Cancel and Remove
/// are visible without manual scrolling, including at the smallest window size (520×520).
#[test]
fn account_remove_confirmation_scrolls_into_view_in_small_window() {
    for (w, h) in [(520.0_f32, 520.0_f32), (1180.0_f32, 760.0_f32)] {
        let ran = super::quiet_rounds::Ran::new(&format!("remove-scroll-{w}x{h}"), &[("work", "imap"), ("home", "imap")]);
        let mut rt = Runtime::new(ran.app, crate::shell::view, (w, h), Env::new(true, 1.0));
        rt.update(|s, tx| {
            s.send(Event::OpenSettings, tx);
            s.account(crate::accounts::Action::OpenDetail("work".into()), tx);
        });
        for _ in 0..4 {
            rt.frame(0.1);
        }
        rt.update(|s, tx| s.account(crate::accounts::Action::AskRemove("work".into()), tx));
        for _ in 0..4 {
            rt.frame(0.1);
        }
        let all = rt.elements();
        let rect = |key: &str| all.iter().find(|e| !e.exiting && e.key.as_deref() == Some(key)).map(|e| e.rect);
        let scroll = rect("settings-scroll").unwrap_or_else(|| panic!("no settings-scroll at {w}x{h}"));
        let confirm = rect("confirm").unwrap_or_else(|| panic!("no confirm box at {w}x{h}"));
        let cancel = rect("cancel-remove").unwrap_or_else(|| panic!("no cancel-remove button at {w}x{h}"));
        let remove = rect("confirm-remove").unwrap_or_else(|| panic!("no confirm-remove button at {w}x{h}"));
        for (name, r) in [("cancel-remove", cancel), ("confirm-remove", remove)] {
            assert!(
                r[1] >= scroll[1] - 0.5 && r[1] + r[3] <= scroll[1] + scroll[3] + 0.5,
                "{name} ({r:?}) clipped outside settings-scroll ({scroll:?}) at {w}x{h} (confirm={confirm:?})"
            );
        }
    }
}

/// A newsletter just marked Keep keeps Unsubscribe reachable in the bottom ••• menu and in ⌘K,
/// both in Full reader and in Summary view.
#[test]
fn kept_newsletter_offers_unsubscribe_in_more_menu_and_commands_in_full_and_summary() {
    let mut ran = Ran::new("kept-newsletter-unsub");
    ran.send(Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::Newsletters)));
    let all_rows = rows(&ran);
    let mut found = None;
    for key in all_rows {
        open_at_rest(&mut ran, &key);
        if let Some((n, _, msg_id)) = ran.rt.state.mail.reading_open(&key).filter(|(_, r, id)| r.unsubscribe.is_some() && ran.rt.state.mail.unsubscribe_of(id).is_some()) {
            found = Some((key, n, msg_id));
            break;
        }
    }
    let (key, n, msg_id) = found.expect("demo has an openable newsletter with List-Unsubscribe");
    // Mark the newsletter as Keep (prized).
    ran.send(Event::Reading(crate::mail::reading::Act::Keep(n)));
    let menu_item_id = format!("unsubscribe:{msg_id}");

    for want_summary in [false, true] {
        if want_summary {
            if !crate::parts::thread::summary::is_summary(&ran.rt.state.mail, &key, false)
                && crate::parts::thread::summary::can_toggle(&ran.rt.state.mail, &key)
            {
                crate::parts::thread::summary::toggle_mode(&ran.rt.state.mail, &key, false);
                ran.frames();
            }
        } else {
            crate::parts::thread::summary::ensure_full(&key);
            ran.frames();
        }
        // 1. ⌘K command palette has Unsubscribe for this message.
        assert!(
            ran.rt.state.mail.commands().iter().any(|c| matches!(&c.event, Event::Unsubscribe(id) if id == &msg_id)),
            "⌘K must include Unsubscribe (want_summary={want_summary})"
        );
        // 2. Bottom bar ••• menu (`conversation_menu` + `reply-more` popup) has Unsubscribe.
        let menu = crate::parts::list::conversation_menu(&ran.rt.state.mail, &key);
        assert!(
            menu.find(&menu_item_id).is_some(),
            "bottom ••• conversation_menu must include {menu_item_id} (want_summary={want_summary})"
        );
        assert_eq!(
            crate::parts::list::menu_event(&menu_item_id),
            Some(Event::Unsubscribe(msg_id.clone()))
        );
        ran.press("reply-more");
        assert!(
            ran.rt.popup_menu().is_some_and(|m| m.find(&menu_item_id).is_some()),
            "pressing reply-more must open popup with {menu_item_id} (want_summary={want_summary})"
        );
        ran.answer(None);
    }
}
