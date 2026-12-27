//! What a sign-in problem says, and the way out it offers: in Sent, in the reader, and while an
//! account is added.

use super::questions::Ran;
use super::*;
use crate::onboard::Stage;
use crate::onboard::kit::Field as Page;
use inbox_api::{Trouble, TroubleKind};

fn trouble(ran: &mut Ran, reason: Option<&'static str>) {
    ran.rt.state.mail.show_trouble(Trouble { kind: TroubleKind::SignIn, since_ms: 1, attempts: 1, next_attempt_ms: None, reason });
}
fn first(ran: &Ran) -> (String, String) {
    let a = &ran.rt.state.mail.directory().accounts[0].info;
    (a.id.clone(), a.name.clone())
}
fn shown(ran: &Ran, key: &str) -> bool {
    ran.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with(key)))
}

/// Trying an email again can't help while its account has to be signed in to: that is what is offered.
/// Where the password isn't the trouble, nor is a new one the way out.
#[test]
fn an_email_that_waits_for_a_sign_in_offers_it() {
    let mut ran = Ran::new("waits-sign-in");
    trouble(&mut ran, None);
    crate::scenes::waits(&mut ran.rt.state, "signIn");
    ran.frames();
    assert!(shown(&ran, "sign-in-send-") && !shown(&ran, "try-send-"), "it offers to sign in");
    let (_, name) = first(&ran);
    ran.press("sign-in-send-");
    ran.frames();
    let f = &ran.rt.state.accounts.form;
    assert_eq!((f.reauth.as_deref(), f.step), (Some(name.as_str()), crate::accounts::Step::Password));

    let mut ran = Ran::new("waits-imap-off");
    trouble(&mut ran, Some("imapOff"));
    crate::scenes::waits(&mut ran.rt.state, "signIn");
    ran.frames();
    assert!(!shown(&ran, "sign-in-send-") && shown(&ran, "try-send-"), "a password isn't what it waits for");
    let tree = ran.rt.accessibility_json().to_string();
    assert!(tree.contains("Couldn't send · IMAP is turned off for this account") && !tree.contains("sign in to this account again"), "why it waits");
}

/// The message that can't be opened: the words on its button, and what pressing it does.
#[test]
fn an_email_that_cannot_be_opened_offers_what_helps() {
    for (reason, words) in [(None, "Sign in again"), (Some("imapOff"), "Try again"), (Some("passwordsBlocked"), "Try again")] {
        let mut ran = Ran::new(&format!("not-here-{}", reason.unwrap_or("password")));
        trouble(&mut ran, reason);
        crate::scenes::open_of_first(&mut ran.rt.state);
        ran.frames();
        let key = ran.rt.state.mail.open_key().expect("open").clone();
        assert_eq!(key.account, first(&ran).0);
        ran.rt.update(|s, _| s.mail.show_not_here());
        ran.rt.frame(0.1);
        let tree = ran.rt.accessibility_json().to_string();
        assert!(tree.contains(words), "{reason:?}: no {words}");
        assert_eq!(tree.contains("IMAP is turned off for this account"), reason == Some("imapOff"), "{reason:?}: why");
        assert_eq!(tree.contains("Sign in to this account again"), reason.is_none(), "{reason:?}: a new password helps only then");
        ran.press("sign-in-again");
        assert_eq!(ran.rt.state.accounts.form.reauth.is_some(), reason.is_none(), "{reason:?}");
    }
}

/// Signing back in while an uncached message is open in the reader clears the stale auth download
/// error and automatically queues its download without requiring Try again. Permanent per-message
/// faults (such as `Fault::Invalid`) are left alone.
#[test]
fn an_open_email_loads_by_itself_after_signing_in_again() {
    let mut ran = Ran::new("reauth-loads-open");
    trouble(&mut ran, None);
    crate::scenes::open_of_first(&mut ran.rt.state);
    ran.frames();
    let (account, _) = first(&ran);
    let key = ran.rt.state.mail.open_key().expect("open").clone();
    ran.rt.update(|s, _| s.mail.show_not_here());
    let msg_id = ran.rt.state.mail.page_for(&key).expect("page").messages.last().expect("msg").header.id.clone();
    let now = ran.rt.state.mail.last_now();

    // Drain any initial hydrate request, then report that downloading failed because sign-in is needed.
    let _ = ran.rt.state.mail.pump();
    let _ = ran.rt.state.mail.answer(
        crate::mail::Req::Hydrate { key: key.clone(), message: msg_id.clone() },
        Err(Fault::AuthRequired),
        now,
    );
    assert_eq!(ran.rt.state.mail.download_failed(&msg_id), Some(Fault::AuthRequired));
    assert!(
        !ran.rt.state.mail.pump().iter().any(|r| matches!(r, crate::mail::Req::Hydrate { message, .. } if *message == msg_id)),
        "failed hydrate must stay paused while account still needs sign-in"
    );

    // User clicks Sign in again from the reader and submits the working password.
    ran.rt.frame(0.1);
    ran.press("sign-in-again");
    ran.rt.state.accounts.form.request = Some(9);
    ran.rt.state.account_answer(Pending::Password, 9, Ok(Answer::Configured));

    assert_eq!(ran.rt.state.mail.download_failed(&msg_id), None, "signing in must clear auth download failure");
    let reqs = ran.rt.state.mail.pump();
    assert!(
        reqs.iter().any(|r| matches!(r, crate::mail::Req::Hydrate { key: k, message } if *k == key && *message == msg_id)),
        "signing in must automatically queue Req::Hydrate for the open message, got {reqs:?}"
    );

    // A per-message permanent error (`Fault::Invalid`) is NOT cleared by re-signing in.
    let _ = ran.rt.state.mail.answer(
        crate::mail::Req::Hydrate { key: key.clone(), message: msg_id.clone() },
        Err(Fault::Invalid),
        now + 1.0,
    );
    let _ = ran.rt.state.mail.trouble_gone(Some(&account), now + 2.0);
    assert_eq!(ran.rt.state.mail.download_failed(&msg_id), Some(Fault::Invalid));
}

/// Only sending is refused: the account's page says so and has the way out, the password it means. The line
/// over the list, which is about mail that doesn't come in, says nothing. A password that is taken for
/// reading and still refused for sending doesn't close the sheet as if all were well.
#[test]
fn an_account_that_only_cant_send_says_so_on_its_page() {
    for (reason, words) in [("sendingRefused", "the server refuses the password"), ("outgoingRefused", "the outgoing server refuses its own password")] {
        let mut ran = Ran::new(reason);
        let mut over_the_list = |reason| {
            trouble(&mut ran, reason);
            let a = &mut ran.rt.state.mail.directory_mut().accounts[0];
            (a.info.kind, a.sync) = ("imap".into(), inbox_api::SyncState::Idle);
            crate::shell::places::troubles(&ran.rt.state.mail).len()
        };
        assert_eq!((over_the_list(None), over_the_list(Some(reason))), (1, 0), "{reason}");
        let (id, _) = first(&ran);
        ran.send(Event::OpenSettings);
        ran.rt.state.settings_section = crate::parts::settings::Section::Accounts;
        ran.rt.state.accounts.detail = Some(id);
        ran.frames();
        let tree = ran.rt.accessibility_json().to_string();
        assert!(tree.contains(&format!("Can't send: {words}")), "{reason}");
        // (By its whole key: the line it stands in has one that begins the same.)
        let at = ran.rt.elements().iter().find(|e| e.key.as_deref() == Some("sign-in-again")).map(|e| (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0));
        let (x, y) = at.expect("the button");
        ran.rt.pointer_move(x, y);
        ran.rt.pointer_down(x, y);
        ran.rt.pointer_up(x, y);
        ran.rt.frame(0.1);
        let f = &mut ran.rt.state.accounts.form;
        assert_eq!((f.reauth.is_some(), f.step), (true, crate::accounts::Step::Password), "{reason}");
        f.request = Some(7);
        let title = crate::parts::accounts::form_title(&ran.rt.state.accounts);
        assert_eq!(title.starts_with("Password for sending from"), reason == "outgoingRefused", "{title}");
        let still = Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::Permission, "sendingStillRefused"));
        ran.rt.state.account_answer(Pending::Password, 7, Err(still));
        ran.frames();
        assert!(ran.rt.state.accounts.form.reauth.is_some() && ran.rt.accessibility_json().to_string().contains("still refuses to send"), "{reason}");
    }
}

/// The email came back since sending was refused: its notice leads to where that is put right.
#[test]
fn an_email_that_came_back_for_a_password_leads_to_it() {
    for (why, leads) in [(crate::words::SIGN_IN_TO_SEND, true), ("The message is larger than the server allows.", false)] {
        let mut ran = Ran::new(&format!("came-back-{leads}"));
        let (id, _) = first(&ran);
        let app = &mut ran.rt.state;
        let d = app.composer.outbox.begin(&id, false, crate::compose::Mode::New, None, None, crate::compose::Fields { subject: "Dinner".into(), ..Default::default() });
        let now = app.mail.last_now();
        app.happened(crate::compose::Happened::Failed(d, why.to_owned()), now);
        let crate::mail::Notice::Shown { text, undo, .. } = app.mail.notice() else { panic!("no notice") };
        assert_eq!(text, &format!("“Dinner”: {why}"));
        assert_eq!(*undo, if leads { UndoRef::SignIn(id) } else { UndoRef::None });
        if leads {
            assert!(why.len() <= 40, "notice text beside Sign in again must stay short enough not to truncate: {why}");
        }
    }
}

/// An account is found by its id as well, which it keeps when it is renamed, and named by its name.
#[test]
fn a_renamed_account_is_signed_in_again_by_its_name() {
    for kind in ["imap", "google"] {
        let mut ran = Ran::new(&format!("renamed-{kind}"));
        let a = &mut ran.rt.state.mail.directory_mut().accounts[0];
        a.info.kind = kind.into();
        a.info.name = "Letters".into();
        a.info.address = Some("nora@fieldnote.example".into());
        let id = a.info.id.clone();
        ran.rt.update(|s, tx| s.account(Action::SignInAgain(id), tx));
        let f = &ran.rt.state.accounts.form;
        assert_eq!((f.reauth.as_deref(), f.reauth_address.as_deref()), (Some("Letters"), Some("nora@fieldnote.example")), "{kind}");
    }
}

/// Two accounts can have one name: a linked Mac's keeps its own. The new password goes to the server of
/// the one it was asked for, whatever button asked.
#[test]
fn of_two_accounts_of_one_name_the_one_meant_is_signed_in() {
    let mut ran = Ran::new("one-name");
    let set_two = |ran: &mut Ran| -> Vec<String> {
        let two = &mut ran.rt.state.mail.directory_mut().accounts[..2];
        for (n, a) in two.iter_mut().enumerate() {
            a.info.kind = "imap".into();
            a.info.name = "Work".into();
            a.info.address = Some(format!("nora@{}.example", ["first", "second"][n]));
            a.server = Some(format!("imap.{}.example", ["first", "second"][n]));
        }
        two.iter().map(|a| a.info.id.clone()).collect()
    };
    let ids = set_two(&mut ran);
    for (id, server) in ids.iter().zip(["imap.first.example", "imap.second.example"]) {
        ran.rt.update(|s, tx| s.account(Action::SignInAgain(id.clone()), tx));
        let s = &ran.rt.state;
        assert_eq!((s.accounts.form.reauth.as_deref(), s.accounts.form.server.text.as_str()), (Some("Work"), server));
        assert_eq!(s.reauth_account().map(|a| &a.info.id), Some(id));
    }
    assert!(ran.rt.state.mail.directory().called("Work").is_none(), "nobody can tell which");
    // Asked for by the name alone: no sheet of Google's, and nothing is signed in.
    // CloseOverlay settles the engine, which may deliver a fresh demo directory; re-apply the
    // two same-named accounts before testing ambiguous lookup by name.
    ran.rt.state.step(Event::CloseOverlay);
    set_two(&mut ran);
    assert!(ran.rt.state.mail.directory().called("Work").is_none(), "nobody can tell which");
    for ask in [Action::SignInAgain("Work".into()), Action::ChooseClientFor("Work".into())] {
        ran.rt.update(|s, tx| s.account(ask, tx));
        let s = &ran.rt.state;
        assert!(s.accounts.form.reauth.is_none() && !s.accounts.form.busy() && *s.mail.overlay() == crate::mail::Overlay::None, "{:?}", s.accounts.form.reauth);
    }
}

/// "Sign in again", closed, and then another account added: nothing of the first is left in the form, or
/// the old account would be signed in again in the new one's place.
#[test]
fn what_is_added_after_a_closed_sign_in_is_an_account_of_its_own() {
    for kind in ["microsoft", "google", "imap"] {
        let mut ran = Ran::new(&format!("closed-{kind}"));
        let a = &mut ran.rt.state.mail.directory_mut().accounts[0];
        a.info.kind = kind.into();
        let id = a.info.id.clone();
        ran.rt.update(|s, tx| s.account(Action::SignInAgain(id.clone()), tx));
        assert_eq!(ran.rt.state.accounts.form.reauth_id, Some(id), "{kind}");
        ran.rt.state.step(Event::CloseOverlay);
        let f = &ran.rt.state.accounts.form;
        assert!(f.reauth.is_none() && f.reauth_id.is_none() && f.reauth_address.is_none(), "{kind}: {:?}", f.reauth_id);
        if kind == "google" {
            let input = f.google_input(&[], Some(std::path::Path::new("client.json")), None).expect("an input");
            assert_eq!(input.name, "Google");
        }
    }
}

fn wait_for(ran: &mut Ran, done: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(&ran.rt.state) {
        assert!(Instant::now() < end, "it never came");
        std::thread::sleep(Duration::from_millis(40));
        ran.beat();
    }
}
/// The page for Google's code, by way of the address. In the try-out, so nothing typed goes anywhere.
fn code_page(name: &str) -> Ran {
    let mut ran = Ran::new(name);
    ran.rt.state.try_out();
    ran.wait(1.5);
    ran.rt.state.accounts.form.address = rune::TextEdit::new("user@gmail.com");
    ran.rt.update(|s, tx| s.onboard_act(crate::onboard::Act::Continue, tx));
    wait_for(&mut ran, |s| s.onboard.stage == Stage::GmailWhy);
    ran.rt.update(|s, tx| s.onboard_act(crate::onboard::Act::MakeOne, tx));
    assert_eq!(ran.rt.state.onboard.stage, Stage::GmailMake);
    ran
}
fn write(ran: &mut Ran, code: &str) -> bool {
    ran.rt.state.accounts.form.password.replace_text(code.to_owned());
    ran.rt.update(|s, tx| s.onboard_edited(Page::Code, tx));
    ran.rt.state.accounts.form.busy()
}

/// The usual password has a sixteenth letter too, on its way to its end: it isn't cut off there and
/// sent to Google.
#[test]
fn an_app_password_is_checked_at_once_only_when_it_is_pasted() {
    let mut ran = code_page("code-typed");
    let typed = "correcthorsebatterystaple";
    for n in 1..=typed.len() {
        assert!(!write(&mut ran, &typed[..n]), "sent after {n} letters");
    }
    // Taken back to sixteen: still typed.
    assert!(!write(&mut ran, &typed[..17]) && !write(&mut ran, &typed[..16]));

    let mut ran = code_page("code-pasted");
    assert!(write(&mut ran, "abcd efgh ijkl mnop"), "Google's code, pasted");
    // It wasn't taken, and a new one is pasted over it.
    ran.rt.state.accounts.form.status = Status::Failed(Fault::AuthRequired);
    // (A space more is the same code: it isn't sent to Google once again.)
    assert!(!write(&mut ran, "abcd efgh ijkl mnop "), "the same one");
    assert!(write(&mut ran, "qrst uvwx yzab cdef"), "the next one, pasted over it");

    let mut ran = code_page("password-pasted");
    assert!(!write(&mut ran, "Correct-Horse-16"), "not what Google makes");
}

/// The page is still coming in when the first letters are typed: they are the address's.
#[test]
fn the_first_page_takes_what_is_typed_from_the_first_letter() {
    let mut ran = Ran::new("first-letters");
    ran.rt.on_key = Some(on_key);
    ran.rt.state.try_out();
    for c in "nora@fieldnote.example".chars() {
        ran.rt.key(KeyEvent { key: rune::Key::Text(c.to_string()), mods: rune::Mods::default() });
        ran.beat();
    }
    assert_eq!(ran.rt.state.accounts.form.address.text, "nora@fieldnote.example");
}

/// No network to look the address up on: said as that, and no server is guessed at.
#[test]
fn an_address_looked_up_without_a_network_says_so() {
    let mut ran = Ran::new("no-network");
    let s = &mut ran.rt.state;
    s.accounts.form.address = rune::TextEdit::new("nora@fieldnote.example");
    s.accounts.form.request = Some(77);
    s.accounts.form.status = Status::Looking;
    s.account_answer(Pending::Discover, 77, Err(Fault::Offline));
    assert_eq!((s.accounts.form.status, s.accounts.form.step), (Status::Failed(Fault::Offline), crate::accounts::Step::Address));
}

#[test]
fn a_provider_that_does_not_answer_is_called_by_its_name() {
    let own = crate::words::server_problem("noAnswer", "imap.mail.me.com", None).expect("said");
    assert!(own.starts_with("iCloud Mail didn't answer.") && !own.contains("me.com"), "{own}");
    // Cox's mail is Yahoo's: said of the one the form knows, never of whichever comes first.
    let shared = |known| crate::words::server_problem("noAnswer", "imap.mail.yahoo.com", known).expect("said");
    let yahoo = inbox_api::providers::by_domain("yahoo.com").expect("known").id;
    assert!(shared(Some(yahoo)).starts_with("Yahoo"), "{}", shared(Some(yahoo)));
    assert!(shared(None).starts_with("imap.mail.yahoo.com"), "{}", shared(None));
    // Typed by the person: that is what to check.
    let typed = crate::words::server_problem("noAnswer", "mail.fieldnote.example", None).expect("said");
    assert!(typed.contains("mail.fieldnote.example"), "{typed}");
    assert!(crate::words::ms_problem("msOtherAccount").is_some_and(|(w, _)| w.contains("another Microsoft account")));
}
