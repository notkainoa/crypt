//! An unsent draft stands in its conversation once the server has it. What the person answers or
//! forwards there is the mail, never that draft: it went out as if it were the mail (Dec 24).

use super::questions::Ran;
use super::*;
use crate::mail::Item;

const PRIVATE: &str = "Honestly, Ben's numbers look way off.";

/// The first conversation of the inbox, open, and the id of its newest message.
fn opened(name: &str) -> (Ran, Key, String) {
    let mut ran = Ran::new(name);
    let key = ran.rt.state.mail.list().items().iter().find_map(|i| if let Item::Thread(k) = i { Some(k.clone()) } else { None }).expect("a conversation");
    ran.rt.state.step(Event::Activate(Item::Thread(key.clone())));
    ran.frames();
    let newest = ran.rt.state.mail.reader().page.as_ref().filter(|p| p.key == key).and_then(|p| p.messages.last()).expect("its page").header.id.clone();
    (ran, key, newest)
}

#[test]
fn every_answer_is_about_the_mail_and_never_about_a_draft() {
    let (mut ran, key, newest) = opened("private-draft");
    let app = &mut ran.rt.state;
    let quotes = |app: &mut App| [Mode::Reply, Mode::ReplyAll, Mode::Forward].map(|mode| app.begin_draft(mode, Some(&key)).fields.quote);
    let before = quotes(app);
    assert!(before.iter().all(|q| !q.is_empty()));
    app.mail.with_a_draft(PRIVATE, false);
    assert_eq!(quotes(app), before, "the same as without the draft");
    assert!(!before.concat().contains(PRIVATE));
    // Forward as a file asks the same, also with the keys on the draft itself.
    let messages = &app.mail.reader().page.as_ref().expect("its page").messages;
    assert_eq!(messages.last().map(|m| m.header.id.as_str()), Some("my-draft"));
    for at in [None, Some("my-draft"), Some(newest.as_str())] {
        assert_eq!(app.mail.to_answer(messages, at).map(|m| &m.header.id), Some(&newest), "{at:?}");
    }
}

/// One of the person's own that has gone out is mail like any other.
#[test]
fn a_sent_mail_of_ones_own_can_be_forwarded() {
    let (mut ran, _, _) = opened("own-sent");
    let mail = &mut ran.rt.state.mail;
    mail.with_a_draft("Seven is fine.", false);
    let mut messages = mail.reader().page.as_ref().expect("its page").messages.clone();
    let (sent, inbox, other) = (mail.a_box("sent"), mail.a_box("inbox"), "a-folder-without-a-role".to_owned());
    let mut about = |boxes: Vec<String>, id| {
        let own = messages.last_mut().expect("it");
        assert!(own.from_me);
        own.header.mailboxes = boxes;
        mail.to_answer(&messages, id).is_some_and(|m| m.header.id == "my-draft")
    };
    assert!(about(vec![sent], None));
    assert!(about(vec![inbox], None), "a note to oneself");
    // A server needn't say which folder is for drafts: there it counts only when it's picked.
    assert!(!about(vec![other.clone()], None));
    assert!(about(vec![other], Some("my-draft")));
}

/// Thrown away, it lies in the Trash and still stands in the conversation. It's answered only when
/// it is picked itself, or when everything there is in the Trash.
#[test]
fn what_is_in_the_trash_is_not_what_an_answer_is_about() {
    let (mut ran, _, newest) = opened("private-trash");
    let mail = &mut ran.rt.state.mail;
    mail.with_a_draft(PRIVATE, false);
    let (trash, inbox) = (mail.a_box("trash"), mail.a_box("inbox"));
    let mut messages = mail.reader().page.as_ref().expect("its page").messages.clone();
    messages.last_mut().expect("it").header.mailboxes = vec![trash.clone()];
    let about = |mail: &crate::mail::Mail, messages: &[inbox_api::ReaderMessage], id| mail.to_answer(messages, id).map(|m| m.header.id.clone());
    assert_eq!(about(mail, &messages, None), Some(newest));
    assert_eq!(about(mail, &messages, Some("my-draft")).as_deref(), Some("my-draft"));
    // Also in the inbox: it isn't thrown away.
    messages.last_mut().expect("it").header.mailboxes.push(inbox);
    assert_eq!(about(mail, &messages, None).as_deref(), Some("my-draft"));
    // Everything there is in the Trash: the newest that isn't one's own unsent words.
    for m in &mut messages {
        m.header.mailboxes = vec![trash.clone()];
    }
    let theirs = messages.iter().rev().find(|m| !m.from_me).map(|m| m.header.id.clone());
    assert_eq!(about(mail, &messages, None), theirs);
}

#[test]
fn a_draft_alone_offers_nothing_to_answer() {
    for (n, mode) in [Mode::Reply, Mode::ReplyAll, Mode::Forward].into_iter().enumerate() {
        let (mut ran, _, _) = opened(&format!("only-a-draft-{n}"));
        ran.rt.state.mail.with_a_draft(PRIVATE, true);
        ran.rt.state.step(Event::Compose(mode));
        let app = &ran.rt.state;
        assert!(app.composer.draft.is_none(), "{mode:?} began something");
        assert!(matches!(app.mail.reply(), crate::mail::Reply::Closed), "{mode:?} left a reply open");
        let Notice::Shown { text, .. } = app.mail.notice() else { panic!("{mode:?} said nothing") };
        assert_eq!(text, crate::words::only_a_draft(mode == Mode::Forward));
    }
}

/// As a file: the mail, and nothing at all while no message can be named. The engine wrote out every
/// one of the conversation's then, and the app took the last: the draft.
#[test]
fn as_a_file_it_is_the_mail_or_nothing() {
    use crate::native::forward_attachment::attaches;
    let (mut ran, key, newest) = opened("private-file");
    let mail = &mut ran.rt.state.mail;
    mail.with_a_draft(PRIVATE, false);
    mail.as_if_real(true);
    assert_eq!(attaches(mail), Some(newest));
    // Open, and its messages on their way.
    mail.as_if_real(false);
    assert_eq!(attaches(mail), None);

    // Chosen in the list, not opened.
    let mut ran = Ran::new("private-file-row");
    ran.rt.state.step(Event::Point(Item::Thread(key.clone())));
    let app = &mut ran.rt.state;
    app.mail.as_if_real(false);
    assert_eq!((app.mail.open_key(), app.mail.cursor()), (None, Some(Item::Thread(key))));
    assert_eq!(attaches(&app.mail), None);
    app.step(Event::ForwardAttachment);
    assert!(app.composer.draft.is_none());
    let Notice::Shown { text, .. } = app.mail.notice() else { panic!("said nothing") };
    assert_eq!(text, crate::words::OPEN_TO_ATTACH);
}
