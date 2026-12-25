//! What is said once, where it's needed, in the whole app on the demo's mail: a message left half
//! written is put away with a way back, whichever way it is left; and an account that has stopped is
//! told by the line over the list, or by a notice where that line can't be seen, never by both. And
//! that a reply is one press away in an open mail, and says who it leaves out.

use super::questions::Ran;
use super::*;
use crate::compose::Field;
use crate::mail::Item;

const WORDS: &str = "Half a thought";

fn said(ran: &Ran) -> String {
    match ran.rt.state.mail.notice() {
        Notice::Shown { text, .. } => text.clone(),
        Notice::None => String::new(),
    }
}

fn first(ran: &Ran, at: usize) -> Key {
    ran.rt.state.mail.list().items().iter().filter_map(|i| if let Item::Thread(k) = i { Some(k.clone()) } else { None }).nth(at).expect("mail")
}

fn write(ran: &mut Ran, words: &str) {
    let app = &mut ran.rt.state;
    app.composer.edit(Field::Body).replace_text(words.to_owned());
    app.composer.edited(Field::Body);
    ran.frames();
}

/// A new message left by its Back, by another tab and by a place in the sidebar: kept, said, and one
/// press from being written on.
#[test]
fn a_message_left_half_written_is_said_and_comes_back() {
    let all = inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned()));
    let ways = [("back", Event::Back), ("tab", Event::SetTab(inbox_core::views::HOME_UPDATES)), ("sidebar", Event::SetScope(all))];
    for (name, leave) in ways {
        let mut ran = Ran::new(&format!("left-{name}"));
        ran.send(Event::Compose(Mode::New));
        write(&mut ran, WORDS);
        let id = ran.rt.state.composer.draft.as_ref().expect("being written").id.clone();
        ran.send(leave.clone());
        assert!(ran.rt.state.composer.draft.is_none(), "{name}: put away");
        assert!(said(&ran).starts_with("Draft saved"), "{name}: {:?}", said(&ran));
        assert!(matches!(ran.rt.state.mail.notice(), Notice::Shown { undo: UndoRef::Reopen(back), .. } if *back == id), "{name}: the way back");
        assert!(ran.rt.elements().iter().any(|e| e.key.as_deref() == Some("notice-reopen")), "{name}: its button");
        ran.send(Event::OpenDraft(id));
        assert!(ran.rt.state.mail.composing_new(), "{name}: open again");
        assert_eq!(ran.rt.state.composer.edit(Field::Body).text.trim(), WORDS, "{name}");
    }
}

/// The service died with a save and a message unanswered, and the app opens the mail itself: both are
/// asked about there, and nothing waits for a service that isn't coming back.
#[test]
fn what_went_with_the_service_is_asked_of_the_mail_opened_here() {
    let mut ran = Ran::new("left-service");
    let app = &mut ran.rt.state;
    app.composer.outbox.comes_back = true;
    app.composer.outbox.has_draft("sent");
    app.composer.outbox.take_queue();
    app.composer.outbox.send("sent", 0);
    let (_, sent) = app.composer.outbox.take_queue().into_iter().find(|(c, _)| matches!(c, inbox_api::Command::SendDraft { .. })).expect("asked to send");
    app.parted.push((Some("this-mac".to_owned()), Parted::Compose(sent)));
    app.settle_here(Some("this-mac"));
    assert!(app.parted.is_empty());
    assert!(app.composer.outbox.take_queue().iter().any(|(c, _)| matches!(c, inbox_api::Command::ListOutgoing(_))), "whether it went is asked");
}

/// With nothing written there is nothing to say.
#[test]
fn an_empty_message_goes_without_a_word() {
    let mut ran = Ran::new("left-empty");
    ran.send(Event::Compose(Mode::New));
    ran.send(Event::SetTab(inbox_core::views::HOME_UPDATES));
    assert!(ran.rt.state.composer.draft.is_none());
    assert_eq!(said(&ran), "");
}

/// A reply that goes with its conversation marked done leaves that notice, with its Undo, in place.
#[test]
fn undo_is_not_covered_by_the_draft_it_put_away() {
    let mut ran = Ran::new("left-done");
    let key = first(&ran, 0);
    ran.send(Event::Activate(Item::Thread(key.clone())));
    ran.send(Event::OpenReply);
    write(&mut ran, WORDS);
    ran.send(Event::ArchiveItem(Item::Thread(key.clone())));
    assert!(ran.rt.state.composer.draft.is_none(), "put away");
    assert!(ran.rt.state.composer.outbox.draft_for(&key).is_some(), "and kept");
    assert!(matches!(ran.rt.state.mail.notice(), Notice::Shown { undo: UndoRef::Pending(_) | UndoRef::Ready(_), .. }), "{:?}", ran.rt.state.mail.notice());
}

/// One account to sign in to again: the line over the list says it, so no notice does. In an open
/// mail that line can't be seen, so the notice comes, once.
#[test]
fn a_stopped_account_is_told_in_one_place() {
    let mut ran = Ran::new("stopped-once");
    let now = ran.rt.state.mail.clock().now_ms;
    ran.rt.state.mail.show_trouble(inbox_api::Trouble { kind: inbox_api::TroubleKind::SignIn, since_ms: now - 3 * 3_600_000, attempts: 9, next_attempt_ms: None, reason: None });
    ran.frames();
    let line = ran.rt.state.mail.stopped_line().expect("the line over the list");
    assert!(line.needs, "{line:?}");
    ran.wait(3.0);
    assert_eq!(said(&ran), "", "the line says it");
    let (one, other) = (first(&ran, 0), first(&ran, 1));
    ran.send(Event::Activate(Item::Thread(one)));
    assert!(said(&ran).contains("sign in"), "{:?}", said(&ran));
    ran.send(Event::DismissNotice);
    ran.send(Event::Back);
    ran.send(Event::Activate(Item::Thread(other)));
    assert_eq!(said(&ran), "", "once");
}

/// Reply stands under an open mail whatever else is offered there; on one with several people To says who
/// gets it, and one press there writes to everyone.
#[test]
fn a_reply_says_who_it_goes_to_and_can_go_to_everyone() {
    let mut ran = Ran::new("left-out");
    let key = first(&ran, 0);
    ran.send(Event::Activate(Item::Thread(key)));
    let shows = |ran: &Ran, key: &str| ran.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key));
    let label = |ran: &Ran| ran.rt.elements().iter().find(|e| !e.exiting && e.key.as_deref() == Some("compose-to-pick")).and_then(|e| e.label.clone()).expect("who it goes to");
    assert!(shows(&ran, "reply-first"));
    ran.press("reply-first");
    ran.frames();
    let to = |ran: &Ran| ran.rt.state.composer.draft.as_ref().map(|d| d.fields.to.iter().chain(&d.fields.cc).cloned().collect::<Vec<_>>()).expect("a reply");
    assert_eq!(to(&ran).len(), 1, "{:?}", to(&ran));
    assert!(!label(&ran).contains("David Park"), "{}", label(&ran));
    write(&mut ran, WORDS);
    ran.press("compose-to-pick");
    ran.frames();
    ran.press("compose-to-0");
    ran.frames();
    assert!(!shows(&ran, "compose-to-0"), "the lines are away again");
    assert_eq!(to(&ran).len(), 2, "{:?}", to(&ran));
    assert!(label(&ran).starts_with("To Everyone (2)") && label(&ran).contains("David Park"), "{}", label(&ran));
    assert_eq!(ran.rt.state.composer.edit(Field::Body).text.trim(), WORDS, "what was written stays");
    // Kept, it is what Reply all carries on; Reply begins one to the sender.
    ran.send(Event::CloseReply);
    ran.send(Event::Compose(Mode::Reply));
    assert_eq!(to(&ran).len(), 1, "{:?}", to(&ran));
    ran.send(Event::CloseReply);
    ran.send(Event::Compose(Mode::ReplyAll));
    assert_eq!(ran.rt.state.composer.edit(Field::Body).text.trim(), WORDS);
    assert!(label(&ran).starts_with("To Everyone (2)"));
}

/// R after a kept Reply all begins a reply to one, and the Reply all stays; the button that carries it
/// on opens that very one.
#[test]
fn a_reply_begins_beside_a_kept_reply_all() {
    let mut ran = Ran::new("left-all");
    let key = first(&ran, 0);
    ran.send(Event::Activate(Item::Thread(key.clone())));
    ran.send(Event::Compose(Mode::ReplyAll));
    write(&mut ran, WORDS);
    let all = ran.rt.state.composer.draft.as_ref().expect("being written").id.clone();
    ran.send(Event::CloseReply);
    ran.send(Event::Compose(Mode::Reply));
    let now = ran.rt.state.composer.draft.as_ref().expect("a reply").clone();
    assert_eq!(now.mode, Mode::Reply);
    assert_ne!(now.id, all);
    assert!(!ran.rt.state.composer.edit(Field::Body).text.contains(WORDS));
    ran.send(Event::CloseReply);
    assert!(ran.rt.state.composer.outbox.draft(&all).is_some(), "the other is kept");
    let button = ran.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("reply-closed")).expect("its button").rect;
    let (x, y) = (button[0] + button[2] / 2.0, button[1] + button[3] / 2.0);
    ran.rt.pointer_move(x, y);
    ran.rt.pointer_down(x, y);
    ran.rt.pointer_up(x, y);
    ran.frames();
    assert_eq!(ran.rt.state.composer.draft.as_ref().map(|d| d.id.as_str()), Some(all.as_str()));
}

/// The conversation about the Q3 budget: David wrote, the person answered, and Priya wrote last.
fn budget(name: &str) -> (Ran, Vec<(String, String)>) {
    let mut ran = Ran::new(name);
    ran.send(Event::Activate(Item::Thread(Key::new("work", "aplos-q3-budget"))));
    ran.frames();
    let from = ran.rt.state.mail.reader().page.as_ref().expect("its page").messages.iter().map(|m| (m.header.id.clone(), m.header.from.address.clone().unwrap_or_default())).collect();
    (ran, from)
}

fn to(ran: &Ran) -> Vec<String> {
    ran.rt.state.composer.draft.as_ref().map(|d| d.fields.to.clone()).expect("a reply")
}

/// Reply under the open mail is named after whoever wrote last, and answers them, though the keys or a
/// click went to an older mail before. R there still answers the mail the keys are on.
#[test]
fn reply_answers_whom_it_names() {
    let (mut ran, from) = budget("reply-names");
    let (oldest, newest) = (from.first().expect("mail").clone(), from.last().expect("mail").clone());
    assert_ne!(oldest.1, newest.1);
    ran.send(Event::KeysIn(oldest.0.clone()));
    let label = ran.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("reply-first")).map(|e| e.label).expect("Reply");
    assert!(format!("{label:?}").contains("Priya"), "{label:?}");
    ran.press("reply-first");
    ran.frames();
    assert!(to(&ran)[0].contains(&newest.1), "{:?}, not {}", to(&ran), newest.1);

    let (mut ran, _) = budget("reply-key");
    ran.send(Event::KeysIn(oldest.0));
    ran.send(Event::OpenReply);
    assert!(to(&ran)[0].contains(&oldest.1), "{:?}", to(&ran));
}

/// R answers the mail the keys are on, so the button shows it only while that's the button's own.
#[test]
fn reply_shows_its_key_only_while_the_key_does_the_same() {
    let (mut ran, from) = budget("reply-cap");
    let shows_r = |ran: &Ran| {
        let all = ran.rt.elements();
        let inside = |mut at: Option<usize>| {
            while let Some(n) = at {
                if all[n].key.as_deref() == Some("reply-first") {
                    return true;
                }
                at = all[n].parent;
            }
            false
        };
        all.iter().any(|e| e.text.as_deref() == Some("R") && inside(e.parent))
    };
    assert!(shows_r(&ran), "as it opens");
    ran.send(Event::KeysIn(from.first().expect("mail").0.clone()));
    ran.frames();
    assert!(ran.rt.elements().iter().any(|e| e.key.as_deref() == Some("reply-first")), "the button stays");
    assert!(!shows_r(&ran), "R answers the oldest now");
    ran.send(Event::KeysIn(from.last().expect("mail").0.clone()));
    ran.frames();
    assert!(shows_r(&ran), "and the newest again");
}

/// So does an answer suggested under it.
#[test]
fn a_suggested_answer_goes_to_whoever_wrote_last() {
    let (mut ran, from) = budget("reply-suggested");
    let (oldest, newest) = (from.first().expect("mail").clone(), from.last().expect("mail").clone());
    ran.send(Event::KeysIn(oldest.0));
    let key = Key::new("work", "aplos-q3-budget");
    let action = inbox_api::SuggestedAction::new("yes", inbox_api::ActionKind::QuickReply, inbox_api::ActionSlot::ReaderAction, "Approve Option B");
    ran.send(Event::RunAiAction { key, action });
    assert!(to(&ran)[0].contains(&newest.1), "{:?}, not {}", to(&ran), newest.1);
}
