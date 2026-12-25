//! R, A or F on a row whose mail the service hasn't read out yet: what is typed meanwhile stays, and the
//! reply begins once the mail is here (it was refused, and the words were gone, Dec 24).

use inbox_api::Command;

use super::questions::Ran;
use super::*;
use crate::compose::Field;
use crate::mail::Item;

const WORDS: &str = "Friday works.";

/// The first conversation, open and its messages still on their way, on an account that sends.
fn far(name: &str) -> (Ran, inbox_api::ReaderPage) {
    let mut ran = Ran::new(name);
    let key = ran.rt.state.mail.list().items().iter().find_map(|i| if let Item::Thread(k) = i { Some(k.clone()) } else { None }).expect("a conversation");
    ran.rt.state.step(Event::Activate(Item::Thread(key)));
    ran.frames();
    let mail = &mut ran.rt.state.mail;
    let page = mail.take_page().expect("its page");
    mail.as_if_real(true);
    (ran, page)
}

fn asked(app: &mut App) -> Vec<Option<String>> {
    app.composer.outbox.take_queue().into_iter().filter_map(|(c, _)| if let Command::BeginDraft { parent, .. } = c { Some(parent) } else { None }).collect()
}

#[test]
fn what_is_typed_before_the_mail_is_here_stays() {
    for (n, mode) in [Mode::Reply, Mode::ReplyAll, Mode::Forward].into_iter().enumerate() {
        let (mut ran, page) = far(&format!("far-{n}"));
        let app = &mut ran.rt.state;
        app.step(Event::Compose(mode));
        assert!(app.composer.draft.is_some(), "{mode:?} opens at once");
        assert!(asked(app).is_empty(), "the engine isn't asked about no mail");
        assert!(!app.begin_waiting(0.0));
        app.composer.edit(Field::Body).replace_text(WORDS.to_owned());
        app.composer.edited(Field::Body);
        if mode == Mode::Forward {
            app.composer.pick(Field::To, "dan@x.example".into());
        }
        app.composer.save_now();
        // (A step reads the demo's accounts again.)
        app.mail.as_if_real(true);
        app.mail.put_page(page);
        assert!(app.begin_waiting(0.0));
        let parents = asked(app);
        assert!(matches!(parents.as_slice(), [Some(_)]), "{mode:?}: {parents:?}");
        assert_eq!(app.composer.edit(Field::Body).text, WORDS);
        let f = app.composer.draft.as_ref().expect("still open").fields.clone();
        assert_eq!(f.body, WORDS);
        assert!(!f.quote.is_empty() && !f.to.is_empty() && !f.subject.is_empty(), "{mode:?}: {f:?}");
        assert_eq!(mode == Mode::Forward, f.to == ["dan@x.example"]);
        if mode != Mode::Forward {
            let people = crate::to_choice::People::of(&app.mail, app.composer.draft.as_ref().expect("open")).expect("its people");
            assert_eq!(people.kind(app.composer.draft.as_ref().expect("open")), mode, "To names who gets it");
        }
        assert!(!app.begin_waiting(0.0), "once");
    }
}

/// Sent, or closed, before it was here: it goes, or is in Drafts, with its words.
#[test]
fn sent_or_closed_before_the_mail_is_here_it_waits_for_it() {
    for sent in [true, false] {
        let (mut ran, page) = far(if sent { "far-sent" } else { "far-closed" });
        let app = &mut ran.rt.state;
        app.step(Event::Compose(Mode::Forward));
        app.composer.edit(Field::Body).replace_text(WORDS.to_owned());
        app.composer.edited(Field::Body);
        app.composer.pick(Field::To, "dan@x.example".into());
        app.composer.save_now();
        let id = app.composer.draft.as_ref().expect("open").id.clone();
        if sent {
            app.composer.draft = None;
            app.composer.outbox.send(&id, 0);
        } else {
            app.composer.close();
        }
        // (A step reads the demo's accounts again.)
        app.mail.as_if_real(true);
        app.mail.put_page(page);
        assert!(app.begin_waiting(0.0));
        assert!(matches!(asked(app).as_slice(), [Some(_)]));
        let o = &app.composer.outbox;
        let kept: Vec<_> = o.outgoing.iter().map(|x| &x.draft).chain(o.kept()).collect();
        assert_eq!(kept.len(), 1, "one message, not two");
        assert_eq!((kept[0].fields.body.as_str(), kept[0].fields.to.as_slice()), (WORDS, ["dan@x.example".to_owned()].as_slice()));
        assert!(!kept[0].fields.quote.is_empty());
        assert_eq!(o.outgoing.len(), usize::from(sent));
    }
}

/// Whoever is on the mail that comes late, by address.
fn on_it(page: &inbox_api::ReaderPage) -> Vec<String> {
    let h = &page.messages.last().expect("a message").header;
    h.to.iter().chain(&h.cc).filter_map(|p| p.address.clone()).collect()
}

/// Sent to somebody typed, before the mail was here: it goes to them alone, not to everyone on the mail.
#[test]
fn after_send_nobody_is_added() {
    for (n, mode) in [Mode::Reply, Mode::ReplyAll].into_iter().enumerate() {
        let (mut ran, page) = far(&format!("far-to-{n}"));
        let app = &mut ran.rt.state;
        app.step(Event::Compose(mode));
        app.composer.pick(Field::To, "eve@x.example".into());
        app.composer.edit(Field::Body).replace_text(WORDS.to_owned());
        app.composer.save_now();
        let id = app.composer.draft.take().expect("open").id;
        app.composer.outbox.send(&id, 0);
        app.mail.as_if_real(true);
        app.mail.put_page(page);
        assert!(app.begin_waiting(0.0));
        let f = &app.composer.outbox.outgoing[0].draft.fields;
        assert_eq!((f.to.as_slice(), f.cc.len(), f.bcc.len()), (["eve@x.example".to_owned()].as_slice(), 0, 0), "{mode:?}: {:?}", f.cc);
        assert!(f.subject.starts_with("Re:"), "its subject comes: {:?}", f.subject);
    }
}

/// Typed in Bcc, or half typed there, and then the mail comes with them in sight: they stay hidden.
#[test]
fn nobody_leaves_bcc_when_the_mail_comes() {
    for typing in [false, true] {
        let (mut ran, page) = far(&format!("far-bcc-{typing}"));
        let app = &mut ran.rt.state;
        let who = on_it(&page).into_iter().find(|a| !app.mail.is_mine(a) && app.mail.own_account(a).is_none()).expect("somebody else on it");
        app.step(Event::Compose(Mode::ReplyAll));
        if typing {
            app.composer.edit(Field::Bcc).replace_text(who.clone());
            app.composer.edited(Field::Bcc);
        } else {
            app.composer.pick(Field::Bcc, who.clone());
        }
        app.composer.save_now();
        app.mail.as_if_real(true);
        app.mail.put_page(page);
        assert!(app.begin_waiting(0.0));
        app.composer.settle();
        let f = &app.composer.draft.as_ref().expect("open").fields;
        let has = |l: &[String]| l.iter().any(|t| crate::compose::address_of(t).eq_ignore_ascii_case(&who));
        assert!(has(&f.bcc) && !has(&f.to) && !has(&f.cc), "typing {typing}: {f:?}");
        assert!(!f.to.is_empty(), "the others come");
    }
}

/// Its mail is here but not its text, only the line the list shows: that line is never quoted as all of it.
#[test]
fn a_mail_without_its_text_is_not_quoted_by_its_first_line() {
    for (n, mode) in [Mode::Reply, Mode::Forward].into_iter().enumerate() {
        let (mut ran, mut page) = far(&format!("far-text-{n}"));
        for m in &mut page.messages {
            m.content = inbox_api::ContentState::Loading;
            m.header.text = None;
            m.header.preview = "The first line".into();
        }
        let app = &mut ran.rt.state;
        app.mail.put_page(page);
        app.step(Event::Compose(mode));
        let f = &app.composer.draft.as_ref().expect("open").fields;
        assert!(!f.quote.contains("The first line"), "{mode:?}: {}", f.quote);
    }
}

/// Reply all, one person typed, and sent or closed before the mail was here; then a restart, or Undo. The
/// mail comes, and it's still for that one person.
#[test]
fn who_was_chosen_stays_chosen_after_a_restart() {
    for way in ["sent", "closed", "undone"] {
        let (mut ran, page) = far(&format!("far-restart-{way}"));
        let app = &mut ran.rt.state;
        app.step(Event::Compose(Mode::ReplyAll));
        app.composer.pick(Field::To, "eve@x.example".into());
        app.composer.edit(Field::Body).replace_text(WORDS.to_owned());
        app.composer.save_now();
        let d = app.composer.draft.clone().expect("open");
        let account = d.account.clone();
        if way == "closed" {
            app.composer.close();
        } else {
            app.composer.draft = None;
            let out = app.composer.outbox.send(&d.id, 0).expect("sent");
            if way == "undone" {
                let back = app.composer.outbox.undo_send(out, 1).expect("back");
                app.composer.load(back);
            }
        }
        let dir = std::env::temp_dir().join(format!("aplos-far-restart-{}-{way}", std::process::id()));
        if way != "undone" {
            let _old = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a profile");
            app.composer.outbox.keep_in(&dir);
            assert!(app.composer.outbox.keep_words(true));
            app.composer.outbox = crate::compose::Outbox::open(Some(&dir));
            app.composer.outbox.lists_none(&account);
            app.composer.outbox.take_up(|a| a == account);
        }
        app.mail.as_if_real(true);
        app.mail.put_page(page);
        assert!(app.begin_waiting(0.0), "{way}");
        let f = app.composer.draft.as_ref().map(|d| d.fields.clone()).or_else(|| app.composer.outbox.kept().next().map(|d| d.fields.clone())).expect("a draft");
        assert_eq!((f.to.as_slice(), f.cc.len(), f.body.as_str()), (["eve@x.example".to_owned()].as_slice(), 0, WORDS), "{way}");
        let _gone = std::fs::remove_dir_all(&dir);
    }
}

/// Send before the mail's people are here, with nobody typed or somebody in Cc or Bcc: it stays open and
/// says why, and once they come it stands there with all of them and nothing in red.
#[test]
fn it_waits_for_the_people_it_would_leave_out() {
    for hidden in [None, Some(Field::Cc), Some(Field::Bcc)] {
        let (mut ran, page) = far(&format!("far-waits-{hidden:?}"));
        let app = &mut ran.rt.state;
        app.step(Event::Compose(Mode::ReplyAll));
        if let Some(f) = hidden {
            app.composer.pick(f, "eve@x.example".into());
        }
        app.composer.edit(Field::Body).replace_text(WORDS.to_owned());
        app.composer.edited(Field::Body);
        app.compose(ComposeAct::Send, None);
        assert!(app.composer.outbox.outgoing.is_empty() && app.composer.draft.is_some(), "{hidden:?}: it stays open");
        assert_eq!(app.composer.note.as_ref().map(|(f, w)| (*f, w.as_str())), Some((Field::To, crate::words::PEOPLE_COMING)));
        app.mail.as_if_real(true);
        app.mail.put_page(page);
        assert!(app.begin_waiting(0.0));
        assert!(app.composer.note.is_none(), "{hidden:?}: {:?}", app.composer.note);
        let f = &app.composer.draft.as_ref().expect("open").fields;
        assert!(!f.to.is_empty() && f.bcc.len() == usize::from(hidden == Some(Field::Bcc)), "{f:?}");
        assert!(app.composer.edit(Field::Body).focused, "the keys are in the message");
    }
}
