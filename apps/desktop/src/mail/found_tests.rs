//! Acting on what a search found, on an account of the person's own.

use super::*;
use crate::parts::sidebar::tests::{full_directory, mail_with};

fn hit(id: &str, mailboxes: &[&str]) -> inbox_api::SearchHit {
    let row = serde_json::from_value(serde_json::json!({
        "key": { "account": "acct-1", "id": id },
        "facts": { "account": "acct-1", "id": id, "subject": "Walk together", "sender": "Kim", "preview": "", "date": 0, "unread": true, "unread_count": 1, "messages": 1, "starred": false, "attachment": false, "draft": false, "invite": false, "team": false, "category": "People", "basis": "" },
        "participants": "Kim", "people": [], "lead": "Kim", "mailboxes": mailboxes, "fresh": false,
    }))
    .expect("a row");
    inbox_api::SearchHit { row, matches: inbox_api::Matches::default(), server: false }
}

/// A search from the inbox that found "done", with the cursor on it.
fn searching(everywhere: bool, filing: &str, mailboxes: &[&str]) -> Mail {
    let mut page = full_directory();
    page.accounts[0].info.filing = filing.into();
    page.accounts[0].info.kind = if filing == "labels" { "google" } else { "imap" }.into();
    let mut work = page.boxes.iter().find(|b| b.id == "b-archive").expect("a folder").clone();
    (work.id, work.name, work.role) = ("b-work".into(), "Work".into(), String::new().into());
    page.boxes.push(work);
    // Its server may be changed.
    let may = &mut page.accounts[0].write_rights;
    (may.read, may.star, may.archive, may.trash) = (true, true, Some("b-archive".into()), Some("b-trash".into()));
    may.folders = ["b-inbox", "b-archive", "b-work", "b-spam"].map(str::to_owned).to_vec();
    let mut mail = mail_with(page);
    let mut f = Finder::new("walk".into(), Selection::Empty);
    (f.hits, f.total, f.answered, f.in_field, f.everywhere) = (vec![hit("done", mailboxes)], 1, "walk".into(), false, everywhere);
    mail.finder = Some(f);
    mail.set_selection(Selection::Cursor(Item::Thread(Key::new("acct-1", "done"))));
    mail
}

fn scope_of(mail: &Mail) -> Option<String> {
    mail.acts.back().and_then(|a| a.mail.as_ref()).map(|(scope, _)| scope.clone())
}

#[test]
fn what_a_search_of_all_mail_found_is_acted_on_where_it_is() {
    let cases: [(&str, &[&str], Event, &str); 22] = [
        // Marked done, on Gmail.
        ("labels", &["b-all"], Event::Delete, "@live"),
        ("labels", &["b-all"], Event::ToggleStar, "@live"),
        ("labels", &["b-all"], Event::Archive, "@inboxes"),
        // In the inbox, as there: the person's own sent reply isn't deleted with the rest.
        ("labels", &["b-inbox", "b-all"], Event::Delete, "@inboxes"),
        ("labels", &["b-inbox", "b-all"], Event::Archive, "@inboxes"),
        // In folders: that folder's.
        ("folders", &["b-archive", "b-sent"], Event::Delete, "b-archive"),
        ("folders", &["b-archive", "b-trash"], Event::Delete, "b-archive"),
        ("folders", &["b-archive", "b-sent"], Event::ToggleStar, "b-archive"),
        // Filed in two: one at a time.
        ("folders", &["b-archive", "b-work"], Event::Delete, "b-archive"),
        ("folders", &["b-work", "b-archive", "b-sent"], Event::ToggleStar, "b-archive"),
        ("folders", &["b-work", "b-archive"], Event::Archive, "b-archive"),
        // The person's own reply to a mail they deleted, or that is in Spam: that one is left alone.
        ("folders", &["b-sent", "b-trash"], Event::Delete, "b-sent"),
        // Which Done leaves in Sent, and so does Spam.
        ("folders", &["b-sent", "b-trash"], Event::Archive, "@inboxes"),
        ("folders", &["b-sent"], Event::Archive, "@inboxes"),
        ("folders", &["b-sent"], Event::Spam(true), "@inboxes"),
        ("folders", &["b-sent", "b-trash"], Event::Unarchive, "@inboxes"),
        // Out of Spam is for what's there, not for the reply.
        ("folders", &["b-sent", "b-spam"], Event::Spam(false), "b-spam"),
        ("labels", &["b-all", "b-spam"], Event::Spam(false), "b-spam"),
        ("folders", &["b-sent", "b-spam"], Event::Delete, "b-sent"),
        ("folders", &["b-trash", "b-sent"], Event::ToggleStar, "b-sent"),
        ("folders", &["b-inbox", "b-sent"], Event::Archive, "@inboxes"),
        ("folders", &["b-inbox", "b-sent"], Event::ToggleStar, "@inboxes"),
    ];
    for (filing, mailboxes, event, scope) in cases {
        let mut mail = searching(true, filing, mailboxes);
        let _ = mail.step(event.clone(), 1.0);
        assert_eq!(scope_of(&mail).as_deref(), Some(scope), "{filing} {mailboxes:?} {event:?}");
        // Looking in this mailbox alone, it's this mailbox's.
        let mut mail = searching(false, filing, mailboxes);
        let _ = mail.step(event.clone(), 1.0);
        assert_eq!(scope_of(&mail).as_deref(), Some("@inboxes"), "{filing} {mailboxes:?} {event:?}");
    }
}

/// Several picked go as each would alone: at once from one place, and one by one, under one Undo, from
/// more than one.
#[test]
fn several_picked_results_are_each_changed_where_they_are() {
    let key = |id: &str| Key::new("acct-1", id);
    for (second, scopes) in [(&["b-all"][..], &["@live"][..]), (&["b-inbox", "b-all"][..], &["@live", "@inboxes"][..])] {
        let mut mail = searching(true, "labels", &["b-all"]);
        let f = mail.finder.as_mut().expect("a search");
        f.hits.push(hit("second", second));
        f.total = 2;
        mail.bulk_keys(pick::Bulk::Delete, vec![key("done"), key("second")], 1.0, &mut Vec::new());
        let sent: Vec<&str> = mail.all_acts.iter().map(|a| a.1.as_str()).chain(mail.acts.iter().filter_map(|a| a.mail.as_ref()).map(|(scope, _)| scope.as_str())).collect();
        assert_eq!(sent, scopes);
        assert!(mail.finder().is_some_and(|f| f.hits.is_empty()));
        assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == "Deleted 2"), "{:?}", mail.notice());
        let _ = mail.step(Event::Undo, 1.5);
        assert_eq!(mail.finder().map(|f| f.hits.len()), Some(2));
        assert!(!mail.can_undo());
    }
}

/// Marked done here, a result is in the inbox no more, though it was found there.
#[test]
fn a_result_marked_done_here_is_deleted_where_it_went() {
    for (filing, mailboxes, place) in [("labels", &["b-inbox", "b-all"][..], "@live"), ("folders", &["b-inbox"][..], "b-archive")] {
        let mut mail = searching(true, filing, mailboxes);
        let _ = mail.step(Event::Archive, 1.0);
        assert_eq!(scope_of(&mail).as_deref(), Some("@inboxes"));
        let _ = mail.step(Event::Delete, 1.2);
        assert_eq!(scope_of(&mail).as_deref(), Some(place), "{filing}");
        // Taken back, it's in the inbox again.
        let mut mail = searching(true, filing, mailboxes);
        let _ = mail.step(Event::Archive, 1.0);
        let _ = mail.step(Event::Undo, 1.1);
        let _ = mail.step(Event::Delete, 1.2);
        assert_eq!(scope_of(&mail).as_deref(), Some("@inboxes"), "{filing}, taken back");
    }
}

/// Deleted from one of its folders, a result stays and says where it still is; the next delete takes
/// it from there. Done first, too.
#[test]
fn a_result_in_two_folders_stays_until_it_is_deleted_from_both() {
    for done in [false, true] {
        let mut mail = searching(true, "folders", if done { &["b-inbox", "b-work"] } else { &["b-archive", "b-work", "b-sent"] });
        if done {
            let _ = mail.step(Event::Archive, 0.5);
        }
        let _ = mail.step(Event::Delete, 1.0);
        assert_eq!(scope_of(&mail).as_deref(), Some("b-archive"));
        assert_eq!(mail.finder().map(|f| f.hits.len()), Some(1));
        assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == "Deleted here · still in Work"), "{:?}", mail.notice());
        let _ = mail.step(Event::Delete, 2.0);
        assert_eq!(scope_of(&mail).as_deref(), Some("b-work"));
        assert_eq!(mail.finder().map(|f| f.hits.len()), Some(0));
        assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == "Deleted"), "{:?}", mail.notice());
        // Both taken back, the last first.
        let _ = mail.step(Event::Undo, 3.0);
        let _ = mail.step(Event::Undo, 4.0);
        let _ = mail.step(Event::Delete, 5.0);
        assert_eq!(scope_of(&mail).as_deref(), Some("b-archive"));
    }
}

/// Done moves mail to the folder chosen for it, whatever its role: that's where it's deleted, never
/// the person's own reply beside it.
#[test]
fn a_result_marked_done_is_deleted_from_the_folder_chosen_for_it() {
    let mut mail = searching(true, "folders", &["b-inbox", "b-sent"]);
    mail.dir.accounts[0].write_rights.archive = Some("b-work".into());
    let _ = mail.step(Event::Archive, 1.0);
    let _ = mail.step(Event::Delete, 2.0);
    assert_eq!(scope_of(&mail).as_deref(), Some("b-work"));
}

/// Several that didn't change are back, and nothing says they were deleted.
#[test]
fn several_results_that_did_not_change_are_back_and_said() {
    let key = |id: &str| Key::new("acct-1", id);
    let mut mail = searching(true, "labels", &["b-all"]);
    let f = mail.finder.as_mut().expect("a search");
    f.hits.push(hit("second", &["b-all"]));
    f.total = 2;
    mail.bulk_keys(pick::Bulk::Delete, vec![key("done"), key("second")], 1.0, &mut Vec::new());
    let id = mail.all_acts.front().expect("one action for both").0;
    mail.answer_act_all(id, Ok(Answer::NoChange), 1.2, &mut Vec::new());
    let f = mail.finder().expect("a search");
    assert_eq!(f.hits.iter().map(|h| h.row.key.id.as_str()).collect::<Vec<_>>(), ["done", "second"]);
    assert!(f.stale, "the same words search again");
    assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == crate::words::CHANGED_SINCE), "{:?}", mail.notice());
    assert!(!mail.can_undo());
}

/// A result shows a change only while it's so: not when it failed, when nothing changed or when it
/// was taken back. A failure and a nothing are both said.
#[test]
fn a_change_that_came_to_nothing_is_off_its_result_and_said() {
    let whole = |mail: &Mail| {
        let f = mail.finder().expect("a search");
        f.hits.iter().map(|h| (h.row.facts.starred, h.row.facts.unread)).collect::<Vec<_>>()
    };
    let as_found = vec![(false, true)];
    for event in [Event::Delete, Event::ToggleStar, Event::ToggleRead] {
        for failed in [true, false] {
            let mut mail = searching(true, "labels", &["b-all"]);
            assert_eq!(whole(&mail), as_found);
            let _ = mail.step(event.clone(), 1.0);
            assert_ne!(whole(&mail), as_found, "{event:?} shows at once");
            let act = mail.acts.pop_back().expect("a change on its way");
            let result = if failed { Err(Fault::Offline) } else { Ok(Answer::NoChange) };
            mail.answer_act(act.id, Some(act), result, 1.2, &mut Vec::new());
            assert_eq!(whole(&mail), as_found, "{event:?}, failed: {failed}");
            match (mail.notice(), failed) {
                (Notice::Shown { kind, .. }, true) => assert_eq!(*kind, NoticeKind::Failed, "{event:?}"),
                (Notice::Shown { text, .. }, _) => assert_eq!(text, crate::words::CHANGED_SINCE, "{event:?}"),
                // (Read is also what opening a mail does by itself.)
                (Notice::None, _) => assert!(!failed && event == Event::ToggleRead),
            }
        }
        // Z.
        let mut mail = searching(true, "labels", &["b-all"]);
        let _ = mail.step(event.clone(), 1.0);
        let _ = mail.step(Event::Undo, 1.5);
        assert_eq!(whole(&mail), as_found, "{event:?}, then Z");
    }
}

/// Z takes back what was done before the search too, but the cursor stays on a result: on the mail that
/// came back, which isn't on screen, the next key would act on that.
#[test]
fn z_over_a_search_never_moves_the_cursor_off_its_results() {
    let (shown, hidden) = (Item::Thread(Key::new("acct-1", "done")), Key::new("acct-1", "elsewhere"));
    let mut mail = searching(true, "labels", &["b-all"]);
    // Deleted from another search, then this one.
    let f = mail.finder.as_mut().expect("a search");
    let found = std::mem::replace(&mut f.hits, vec![hit("elsewhere", &["b-all"])]);
    mail.set_selection(Selection::Cursor(Item::Thread(hidden.clone())));
    let _ = mail.step(Event::Delete, 1.0);
    let f = mail.finder.as_mut().expect("a search");
    (f.hits, f.total) = (found, 1);
    f.gone.clear();
    mail.set_selection(Selection::Cursor(shown.clone()));
    let _ = mail.step(Event::Undo, 2.0);
    assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text.starts_with("Undone")), "{:?}", mail.notice());
    assert_eq!(mail.cursor(), Some(shown));
    let _ = mail.step(Event::Delete, 3.0);
    assert!(matches!(mail.acts.back().map(|a| &a.target), Some(Target::Thread(k)) if k.id == "done"), "never {hidden:?}");
}

/// Several taken back are where they were, in their order.
#[test]
fn z_puts_several_results_back_in_their_order() {
    let mut mail = searching(true, "labels", &["b-all"]);
    let f = mail.finder.as_mut().expect("a search");
    f.hits.extend([hit("second", &["b-all"]), hit("third", &["b-all"])]);
    f.total = 3;
    mail.bulk_keys(pick::Bulk::Delete, vec![Key::new("acct-1", "done"), Key::new("acct-1", "second")], 1.0, &mut Vec::new());
    let _ = mail.step(Event::Undo, 1.5);
    assert_eq!(mail.finder().expect("a search").hits.iter().map(|h| h.row.key.id.as_str()).collect::<Vec<_>>(), ["done", "second", "third"]);
}

/// A folder chosen for deleted mail is one, whatever its server calls it: what's in it is left alone,
/// and a delete doesn't say it's still there.
#[test]
fn deleted_mail_is_left_alone_in_a_folder_chosen_for_it() {
    let to = |mailboxes: &[&str]| {
        let mut mail = searching(true, "folders", mailboxes);
        mail.dir.accounts[0].write_rights.trash = Some("b-work".into());
        mail
    };
    for (mailboxes, scope) in [(&["b-work", "b-sent"][..], "b-sent"), (&["b-work", "b-archive"][..], "b-archive"), (&["b-work"][..], "@inboxes")] {
        let mut mail = to(mailboxes);
        let _ = mail.step(Event::ToggleStar, 1.0);
        assert_eq!(scope_of(&mail).as_deref(), Some(scope), "{mailboxes:?}");
    }
    let mut mail = to(&["b-work", "b-archive"]);
    let _ = mail.step(Event::Delete, 1.0);
    assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == "Deleted"), "{:?}", mail.notice());
    assert_eq!(mail.finder().map(|f| f.hits.len()), Some(0));
    // The server's own, beside a draft.
    for mailboxes in [&["b-trash", "b-drafts"][..], &["b-trash", "b-spam", "b-drafts"]] {
        let mut mail = searching(true, "folders", mailboxes);
        // Searched from the Trash itself.
        mail.route.scope = MailScope::Mailbox(m::MailboxId::new("b-trash".to_owned()));
        let _ = mail.step(Event::ToggleStar, 1.0);
        assert_eq!(scope_of(&mail).as_deref(), Some("@inboxes"), "{mailboxes:?}");
    }
    // One folder for both what's done and what's deleted.
    let mut mail = to(&["b-work", "b-sent"]);
    mail.dir.accounts[0].write_rights.archive = Some("b-work".into());
    let _ = mail.step(Event::ToggleStar, 1.0);
    assert_eq!(scope_of(&mail).as_deref(), Some("b-sent"));
}

/// With no words yet, a search shows nothing and covers the list: nothing in it can be reached.
#[test]
fn a_search_with_no_words_reaches_nothing_behind_it() {
    let mut mail = searching(true, "labels", &["b-all"]);
    let f = mail.finder.as_mut().expect("a search");
    f.query.clear();
    for event in [Event::FindToResults, Event::PickAll, Event::Delete, Event::Archive, Event::ToggleStar] {
        let _ = mail.step(event, 1.0);
    }
    assert!(!mail.picking() && mail.acts.is_empty() && mail.all_acts.is_empty(), "{:?}", mail.acts);
}

/// What was picked goes when the results do: a key never takes what they don't show any more.
#[test]
fn picked_results_that_are_gone_are_not_acted_on() {
    let mut mail = searching(true, "labels", &["b-all"]);
    let _ = mail.step(Event::TogglePick, 1.0);
    assert!(mail.picking());
    mail.finder.as_mut().expect("a search").hits = vec![hit("other", &["b-all"])];
    let _ = mail.step(Event::Delete, 2.0);
    assert!(!mail.picking() && mail.acts.is_empty() && mail.all_acts.is_empty(), "neither the one picked nor, unasked, the one shown");
}

/// One mail of a conversation in Spam doesn't put the others there.
#[test]
fn a_result_beside_spam_is_not_in_spam() {
    let key = Key::new("acct-1", "done");
    for (mailboxes, spam) in [(&["b-inbox", "b-all", "b-spam"][..], false), (&["b-archive", "b-spam"], false), (&["b-sent", "b-spam"], true), (&["b-spam"], true)] {
        let mail = searching(true, "folders", mailboxes);
        assert_eq!(mail.in_spam(&key), spam, "{mailboxes:?}");
        // What is there can be taken out, and never the rest put in.
        assert!(mail.has_spam(&key), "{mailboxes:?}");
    }
}

/// In Drafts, whose rows aren't the list's, Delete is for a draft on screen too.
#[test]
fn a_draft_out_of_sight_is_shown_before_it_is_deleted() {
    let mut mail = mail_with(full_directory());
    mail.route.scope = MailScope::Mailbox(m::MailboxId::new("b-drafts".to_owned()));
    mail.draft_rows = (0..30)
        .map(|n| serde_json::from_value(serde_json::json!({ "on_server": false, "account": "acct-1", "id": format!("d{n}"), "local": true, "revision": 1, "conversation": null, "to": [], "subject": format!("Draft {n}"), "preview": "", "date": 0 })).expect("a draft"))
        .collect();
    assert!(mail.in_drafts());
    (0..15).for_each(|n| mail.line_seen(n, true));
    assert_eq!(mail.out_of_sight(&Event::Delete, 1.0), None);
    // Scrolled away from it.
    (0..15).for_each(|n| mail.line_seen(n, false));
    (15..30).for_each(|n| mail.line_seen(n, true));
    assert_eq!(mail.out_of_sight(&Event::Delete, 2.0).as_deref(), Some("draft-row-0"));
    // A step from there is still out of sight, however soon the next key; one from a draft in sight isn't.
    mail.keys_driving = true;
    let _ = mail.step(Event::Move(1), 3.0);
    assert_eq!(mail.out_of_sight(&Event::Delete, 3.1).as_deref(), Some("draft-row-1"));
    mail.draft_at = 29;
    mail.line_seen(28, false);
    let _ = mail.step(Event::Move(-1), 4.0);
    assert_eq!(mail.out_of_sight(&Event::Delete, 4.1), None, "its scroll is on the way");
    assert_eq!(mail.out_of_sight(&Event::Delete, 4.5).as_deref(), Some("draft-row-28"), "or it never came");
}

/// With rows picked, a key that picks or opens is still for the cursor's row, on screen.
#[test]
fn a_row_out_of_sight_is_not_picked_beside_others() {
    let mut mail = searching(true, "labels", &["b-all"]);
    let f = mail.finder.as_mut().expect("a search");
    f.hits.extend((0..40).map(|n| hit(&format!("more-{n}"), &["b-all"])));
    let _ = mail.step(Event::TogglePick, 1.0);
    assert!(mail.picking());
    let _ = mail.step(Event::FindSeen(20, 35), 2.0);
    assert!(mail.out_of_sight(&Event::TogglePick, 3.0).is_some() && mail.out_of_sight(&Event::OpenCursor, 3.0).is_some());
    assert_eq!(mail.out_of_sight(&Event::Delete, 3.0), None, "for the picked one, as the bar says");
}

/// "Select all" goes on picking as its pages come. One let go meanwhile isn't picked again, and an
/// action pressed before the last page never takes it.
#[test]
fn one_let_go_while_the_pages_come_stays_let_go() {
    let mut mail = searching(true, "labels", &["b-all"]);
    let f = mail.finder.as_mut().expect("a search");
    f.hits.push(hit("second", &["b-all"]));
    (f.total, f.next) = (3, Some("page-2".into()));
    let _ = mail.step(Event::PickEverything, 1.0);
    let _ = mail.step(Event::TogglePick, 1.1);
    let _ = mail.step(Event::Delete, 1.2);
    let page = inbox_api::SearchPage { revision: 1, top: 0, hits: vec![hit("third", &["b-all"])], total: 3, more: false, next: None, indexing: 0, changed: false, rejected: vec![], entities: vec![], ranked: false };
    let _ = mail.answer(Req::SearchMail { text: "walk".into(), scope: "@live".into(), after: Some("page-2".into()) }, Ok(Answer::SearchPage(page)), 1.5);
    let taken: Vec<&str> = mail.all_acts.iter().filter_map(|a| a.4.as_ref()).flatten().map(|k| k.id.as_str()).collect();
    assert_eq!(taken, ["second", "third"], "never the one let go");
    assert!(mail.finder().is_some_and(|f| f.hits.iter().any(|h| h.row.key.id == "done")));
}

/// A search with a word it can't leave out finds that mail too: all of it is never picked at once.
#[test]
fn everything_is_not_picked_where_a_word_was_to_be_left_out() {
    let mut mail = searching(true, "labels", &["b-all"]);
    mail.finder.as_mut().expect("a search").query = "walk -acme".into();
    let _ = mail.step(Event::PickAll, 1.0);
    assert!(!mail.picking());
    assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text.contains("-acme")), "{:?}", mail.notice());
}

/// Two picked in one of the person's own splits, then Delete: the inbox's messages go, as from the
/// inbox itself, and not the sent replies and the filed ones beside them.
#[test]
fn several_picked_in_a_split_are_acted_on_in_its_place() {
    for (split, scope) in [(true, "@inboxes"), (false, "@live")] {
        for filing in ["labels", "folders"] {
            let mut mail = searching(true, filing, &["b-inbox", "b-all"]);
            let f = mail.finder.as_mut().expect("a search");
            f.hits.push(hit("other", &["b-all"]));
            f.total = 2;
            f.split = split.then(|| "mine".to_owned());
            mail.picked = vec![Key::new("acct-1", "done"), Key::new("acct-1", "other")];
            mail.bulk(crate::mail::pick::Bulk::Delete, 1.0, &mut Vec::new());
            let scopes: Vec<String> = mail.all_acts.iter().map(|a| a.1.clone()).chain(mail.acts.iter().filter_map(|a| a.mail.as_ref()).map(|(s, _)| s.clone())).collect();
            if split {
                assert!(!scopes.is_empty() && scopes.iter().all(|s| s == scope), "{filing}: {scopes:?}");
            } else {
                assert!(filing == "folders" || scopes.iter().any(|s| s == scope), "{filing}: {scopes:?}");
            }
        }
    }
}

fn changed(threads: &[&str]) -> Changed {
    Changed { revision: 9, accounts: vec!["acct-1".into()], threads: threads.iter().map(|id| Key::new("acct-1", *id)).collect(), directory: true, list: true, reader: true, whole_account: false }
}

/// The rows the results ask to read again.
fn asks(mail: &mut Mail) -> Option<Req> {
    mail.pump().into_iter().find(|r| matches!(r, Req::FoundRows { .. }))
}

/// A reply comes in a conversation a search found: its row shows it, and Done or Delete, pressed as it
/// came, leaves it. The results themselves hold still.
#[test]
fn done_never_takes_a_reply_its_result_does_not_show() {
    for event in [Event::Archive, Event::Delete] {
        let mut mail = searching(true, "labels", &["b-inbox", "b-all"]);
        let f = mail.finder.as_mut().expect("a search");
        f.hits[0].row.facts.unread = false;
        f.hits[0].matches.subject = vec![(0, 4)];
        f.hits[0].matches.body = Some(inbox_api::Excerpt { text: "the old mail's words".into(), ranges: vec![(0, 3)] });
        f.hits.push(hit("other", &["b-inbox", "b-all"]));
        let _ = mail.step(Event::DismissNotice, 1.0);
        mail.last_now = 9.0;
        mail.changed(changed(&["done", "elsewhere"]));
        // Before its row was read again: it stays.
        let _ = mail.step(event.clone(), 9.1);
        assert!(mail.acts.is_empty(), "{event:?}: not yet");
        let req = asks(&mut mail).expect("its row is read again");
        assert!(matches!(&req, Req::FoundRows { keys } if *keys == [Key::new("acct-1", "done")]), "{req:?}");
        assert!(asks(&mut mail).is_none(), "once");
        let mut row = hit("done", &["b-inbox", "b-all"]).row;
        (row.facts.messages, row.facts.date, row.facts.preview) = (2, 60, "One more thing".into());
        let _ = mail.answer(req, Ok(Answer::MailBatchPreview { count: 1, rows: vec![row] }), 9.2);
        let h = &mail.finder().expect("a search").hits;
        assert_eq!(h.iter().map(|h| h.row.key.id.as_str()).collect::<Vec<_>>(), ["done", "other"]);
        assert_eq!((h[0].row.facts.messages, h[0].row.facts.unread, h[0].row.facts.preview.as_str()), (2, true, "One more thing"));
        assert_eq!((h[0].matches.subject.as_slice(), h[0].matches.body.is_none()), (&[(0, 4)][..], true), "no marks of the old mail's");
        // Pressed as it changed: meant for the old one.
        let _ = mail.step(event.clone(), 9.5);
        assert!(mail.acts.is_empty(), "{event:?}: it had just come");
        assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == crate::words::CAME_MEANWHILE), "{:?}", mail.notice());
        // Seen by now.
        let _ = mail.step(event.clone(), 12.0);
        assert_eq!(mail.acts.len(), 1, "{event:?}: now it's meant");
    }
}

/// What the person did to a result themself is no news, nor is their own answer: the next press goes.
#[test]
fn a_result_changed_here_does_not_hold_the_next_press() {
    let mut mail = searching(true, "labels", &["b-inbox", "b-all"]);
    let _ = mail.step(Event::ToggleStar, 1.0);
    let star = mail.acts.pop_back().expect("a star on its way");
    mail.changed(changed(&["done"]));
    let _ = mail.step(Event::Archive, 1.1);
    assert_eq!(mail.acts.len(), 1, "after {:?}", star.edit);

    let mut mail = searching(true, "labels", &["b-inbox", "b-all"]);
    mail.changed(changed(&["done"]));
    let req = asks(&mut mail).expect("its row is read again");
    let mut row = hit("done", &["b-inbox", "b-all"]).row;
    (row.facts.messages, row.facts.date, row.facts.unread) = (2, 60, false);
    let _ = mail.answer(req, Ok(Answer::MailBatchPreview { count: 1, rows: vec![row] }), 1.0);
    let _ = mail.step(Event::Archive, 1.1);
    assert_eq!(mail.acts.len(), 1, "their own answer");
}

/// A row that couldn't be read again stays as it was, and doesn't hold the results up for ever.
#[test]
fn a_result_that_cannot_be_read_again_is_let_go() {
    let mut mail = searching(true, "labels", &["b-inbox", "b-all"]);
    mail.changed(changed(&["done"]));
    let req = asks(&mut mail).expect("its row is read again");
    let _ = mail.answer(req, Err(Fault::Storage), 1.0);
    assert!(asks(&mut mail).is_none());
    let _ = mail.step(Event::Archive, 3.0);
    assert_eq!(mail.acts.len(), 1);
}

/// "walk" as the list on screen in `scope`, with the cursor on it.
fn listed(scope: &str, filing: &str) -> Mail {
    let mut mail = searching(false, filing, &["b-inbox", "b-all"]);
    let rows = mail.finder.take().expect("a search").hits.into_iter().map(|h| inbox_api::Row::Thread(h.row)).collect::<Vec<_>>();
    mail.route.scope = MailScope::Mailbox(m::MailboxId::new(scope.to_owned()));
    if filing == "labels" {
        mail.dir.accounts[0].write_rights.folders.clear();
    }
    let page = inbox_api::ListPage { first_ordinal: 0, first_conversation: 0, revision: 1, epoch: 1, clock: mail.clock, title: String::new(), rows_total: 1, count: inbox_api::Count { total: 1, unread: 0 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None };
    mail.land(List::from_page(page), false, &mut Effects::new());
    mail.set_selection(Selection::Cursor(Item::Thread(Key::new("acct-1", "done"))));
    mail
}

/// Everything picked, then moved, on an account with labels: from a label it goes out of that label,
/// from All mail it only gets the new one, as a move of picked mail does.
#[test]
fn all_of_it_moved_leaves_what_picked_mail_would() {
    for (scope, action, left) in [("b-work", MailAction::Move { collection: "b-archive".into() }, 0), ("@live", MailAction::Label { collection: "b-archive".into(), apply: true }, 1)] {
        let mut mail = listed(scope, "labels");
        mail.pick_everything();
        mail.bulk_all(pick::Bulk::Move("b-archive".into()), 1.0, &mut Effects::new());
        assert_eq!(mail.all_acts.front().map(|a| (a.1.as_str(), &a.2)), Some((scope, &action)));
        assert_eq!(mail.list.items().len(), left, "{scope}");
    }
}

/// Mute and Block aren't done to a conversation with new mail nobody has seen: nothing is, but
/// showing it.
#[test]
fn mute_and_block_wait_for_mail_nobody_has_seen() {
    for block in [false, true] {
        for unseen in [true, false] {
            let mut mail = listed("b-inbox", "folders");
            if let Some(s) = mail.list.summary_mut(&Key::new("acct-1", "done")) {
                s.facts.sender_address = Some("kim@example.com".into());
                s.people = vec![inbox_api::Participant { name: "Kim".into(), address: Some("kim@example.com".into()), me: false, sender: true }];
            }
            mail.landed_at = 5.0;
            (mail.last_now, mail.looked_at) = (5.0, 5.0);
            mail.landed_in.insert(Key::new("acct-1", "done"), 0.0);
            if !unseen {
                let _ = mail.show_waiting(9.0);
            }
            let (mut fx, now) = (Effects::new(), mail.last_now);
            if block { mail.block_step(true, now, &mut fx) } else { mail.mute_step(true, now, &mut fx) }
            assert_eq!(fx.iter().any(|e| matches!(e, Effect::Quiet(_))), !unseen, "block {block}");
            assert_eq!(mail.quiet.muted.len() + mail.quiet.blocked.len(), usize::from(!unseen), "block {block}");
            assert_eq!(mail.list.items().len(), usize::from(unseen), "block {block}");
        }
    }
}

/// All mail is every account's: one that can't be changed there, and it goes row by row.
#[test]
fn all_mail_is_one_action_only_when_every_account_may_change() {
    let mut mail = listed("@live", "labels");
    let live = mail.route.scope.clone();
    assert!(mail.one_action_in(&live));
    let mut other = mail.dir.accounts[0].clone();
    other.info.id = "acct-2".into();
    other.write_rights = Default::default();
    mail.dir.accounts.push(other);
    assert!(!mail.one_action_in(&live));
    assert!(mail.one_action_in(&MailScope::Mailbox(m::MailboxId::new("b-inbox".to_owned()))), "its own mailbox may");
}

/// What is picked in one place isn't picked in the next, where nobody sees it.
#[test]
fn another_place_lets_the_picks_go() {
    for scope in [SCHEDULED_PLACE, "b-drafts", "b-work"] {
        for all in [false, true] {
            let mut mail = listed("b-inbox", "folders");
            if all { mail.pick_everything() } else { let _ = mail.step(Event::TogglePick, 1.0); }
            assert!(mail.picking());
            let _ = mail.step(Event::SetScope(MailScope::Mailbox(m::MailboxId::new(scope.to_owned()))), 2.0);
            assert!(!mail.picking() && mail.picked().is_empty(), "{scope}");
        }
    }
}

#[test]
fn several_moved_say_how_many_of_all() {
    assert_eq!(crate::words::moved_several("Updates", 3, 3), "Moved to Updates: 3");
    assert_eq!(crate::words::moved_several("Updates", 50, 1204), "Moved to Updates: 50 of 1,204. The rest are still here.");
}

/// Several results are changed in the place one alone would be, whatever is done to them: "Not spam" to
/// what is in Spam, never to what is filed beside it.
#[test]
fn several_results_go_from_the_place_one_does() {
    use pick::Bulk;
    let (work, spam, not_spam) = (|| Bulk::Move("b-work".into()), Bulk::Spam(true), Bulk::Spam(false));
    let label = Bulk::Label { collection: "b-work".into(), apply: true };
    let cases: [(&str, &[&str], Bulk, &str); 10] = [
        ("folders", &["b-archive", "b-spam"], not_spam.clone(), "b-spam"),
        ("folders", &["b-inbox", "b-spam"], not_spam.clone(), "b-spam"),
        ("folders", &["b-archive", "b-sent"], spam.clone(), "b-archive"),
        ("folders", &["b-sent"], work(), "b-sent"),
        ("folders", &["b-archive", "b-sent"], work(), "b-archive"),
        ("folders", &["b-archive"], Bulk::Delete, "b-archive"),
        ("labels", &["b-all", "b-spam"], not_spam, "b-spam"),
        ("labels", &["b-all"], spam, "@live"),
        ("labels", &["b-all"], work(), "@live"),
        ("labels", &["b-all"], label, "@live"),
    ];
    for (filing, mailboxes, what, place) in cases {
        let mut mail = searching(true, filing, mailboxes);
        if filing == "labels" {
            let may = &mut mail.dir.accounts[0].write_rights;
            may.folders.clear();
            may.labels = vec!["b-work".into()];
        }
        let f = mail.finder.as_mut().expect("a search");
        f.hits.push(hit("second", mailboxes));
        f.total = 2;
        let keys = ["done", "second"].map(|id| Key::new("acct-1", id)).to_vec();
        mail.bulk_keys(what.clone(), keys, 1.0, &mut Vec::new());
        let sent: Vec<&str> = mail.all_acts.iter().map(|a| a.1.as_str()).collect();
        assert_eq!(sent, [place], "{filing} {mailboxes:?} {what:?}");
    }
}

/// `listed`, with a second conversation; a reply has just come in the first, seen by nobody.
fn a_reply_came(scope: &str) -> Mail {
    let mut mail = listed(scope, "folders");
    let rows = ["done", "second"].map(|id| inbox_api::Row::Thread(hit(id, &["b-inbox"]).row)).to_vec();
    let page = inbox_api::ListPage { first_ordinal: 0, first_conversation: 0, revision: 2, epoch: 1, clock: mail.clock, title: String::new(), rows_total: 2, count: inbox_api::Count { total: 2, unread: 0 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None };
    mail.land(List::from_page(page), false, &mut Effects::new());
    mail.set_selection(Selection::Cursor(Item::Thread(Key::new("acct-1", "done"))));
    (mail.landed_at, mail.last_now, mail.looked_at) = (5.0, 5.0, 5.0);
    mail.landed_in.insert(Key::new("acct-1", "done"), 0.0);
    mail
}

/// Everything that takes a mail out of the list waits for a reply nobody has seen: alone, and where it
/// is one of several, which go without it.
#[test]
fn nothing_takes_a_reply_nobody_has_seen() {
    use pick::Bulk;
    let archive = || "b-archive".to_owned();
    for event in [Event::Archive, Event::Delete, Event::Spam(true), Event::MoveTo(archive()), Event::Remind(9_999_999_999_999), Event::Mute(true)] {
        let mut mail = a_reply_came("b-inbox");
        let _ = mail.step(event.clone(), 5.0);
        assert!(mail.acts.is_empty() && mail.all_acts.is_empty(), "{event:?}: {:?}", mail.acts);
        assert_eq!(mail.list.items().len(), 2, "{event:?}");
        assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == crate::words::CAME_MEANWHILE), "{event:?}: {:?}", mail.notice());
        assert!(!mail.can_undo(), "{event:?}");
    }
    for what in [Bulk::Archive, Bulk::Delete, Bulk::Spam(true), Bulk::Move(archive()), Bulk::Remind(9_999_999_999_999)] {
        let mut mail = a_reply_came("b-inbox");
        mail.bulk_keys(what.clone(), ["done", "second"].map(|id| Key::new("acct-1", id)).to_vec(), 5.0, &mut Vec::new());
        assert_eq!(mail.list.items(), [Item::Thread(Key::new("acct-1", "done"))], "{what:?}");
        assert_eq!(mail.acts.len() + mail.all_acts.len(), 1, "{what:?}");
    }
    // A star takes nothing away.
    let mut mail = a_reply_came("b-inbox");
    let _ = mail.step(Event::ToggleStar, 5.0);
    assert_eq!(mail.acts.len(), 1);
}

/// New mail is seen once its row was in sight for a second, whatever was over it meanwhile, and how
/// often.
#[test]
fn a_second_in_sight_is_counted_without_what_covered_it() {
    let done = Key::new("acct-1", "done");
    let menu = || Overlay::Switcher { active: 0 };
    let after = |steps: &[(f64, Option<Overlay>)], at: f64| {
        let mut mail = a_reply_came("b-inbox");
        for (now, over) in steps {
            let _ = mail.show_waiting(*now);
            mail.set_overlay(over.clone().unwrap_or(Overlay::None));
        }
        let _ = mail.show_waiting(at);
        mail.unseen_in(&done)
    };
    assert!(after(&[], 5.9) && !after(&[], 6.1));
    // Two menus, one after the other: only the time outside them counts.
    let two = [(5.2, Some(menu())), (15.0, None), (15.2, Some(menu())), (25.0, None)];
    assert!(after(&two, 25.5) && !after(&two, 25.7));
    // Another conversation open over the list, or a new message.
    let mut mail = a_reply_came("b-inbox");
    mail.set_selection(Selection::Reading { thread: Key::new("acct-1", "second"), focus: Focus::Reader });
    let _ = mail.show_waiting(60.0);
    assert!(mail.unseen_in(&done));
    mail.set_selection(Selection::Cursor(Item::Thread(done.clone())));
    let _ = mail.show_waiting(60.5);
    assert!(mail.unseen_in(&done));
    let _ = mail.show_waiting(61.1);
    assert!(!mail.unseen_in(&done));
    // Open itself, it shows what came.
    let mut mail = a_reply_came("b-inbox");
    mail.set_selection(Selection::Reading { thread: done.clone(), focus: Focus::Reader });
    let _ = mail.show_waiting(6.1);
    assert!(!mail.unseen_in(&done));
    // Ask over the mail, in a narrow window.
    let mut mail = a_reply_came("b-inbox");
    mail.viewport_width = 640.0;
    mail.unified_chat.open = true;
    let _ = mail.show_waiting(60.0);
    assert!(mail.unseen_in(&done));
    // Closed after a while with nothing happening, that while doesn't count either.
    mail.unified_chat.open = false;
    let _ = mail.on_ask_closed(Some(90.0));
    let _ = mail.show_waiting(90.2);
    assert!(mail.unseen_in(&done));
    let _ = mail.show_waiting(91.1);
    assert!(!mail.unseen_in(&done));
    // And over a search's results.
    let mut mail = searching(true, "labels", &["b-all"]);
    let _ = mail.show_waiting(5.0);
    if let Some(f) = &mut mail.finder {
        f.news.came.insert(done.clone(), 0.0);
    }
    mail.set_overlay(menu());
    let _ = mail.show_waiting(60.0);
    assert!(mail.unseen_in(&done));
    mail.set_overlay(Overlay::None);
    let _ = mail.show_waiting(61.1);
    assert!(!mail.unseen_in(&done));
}

/// What comes while nobody does anything is new from when it came, not from the last key.
#[test]
fn mail_that_comes_while_the_window_rests_is_new_as_it_comes() {
    let mut mail = a_reply_came("b-inbox");
    mail.landed_in.clear();
    let _ = mail.show_waiting(10.0);
    // An answer at 60 brings it; the next key is a tenth of a second later.
    let _ = mail.answer(Req::Months { scope: String::new(), revision: 0 }, Err(Fault::Closed), 60.0);
    mail.landed_in.insert(Key::new("acct-1", "done"), 0.0);
    let _ = mail.step(Event::Archive, 60.1);
    assert!(mail.acts.is_empty() && mail.all_acts.is_empty());
    let _ = mail.step(Event::Archive, 61.2);
    assert_eq!(mail.acts.len(), 1);
}

/// Everything picked and done as one action leaves out what nobody has seen, and says how many went.
#[test]
fn everything_leaves_out_a_reply_nobody_has_seen() {
    let both = ["done", "second"].map(|id| Key::new("acct-1", id));
    for new in [1, 2] {
        let mut mail = a_reply_came("b-inbox");
        mail.landed_in = both.iter().take(new).map(|k| (k.clone(), 0.0)).collect();
        mail.pick_everything();
        mail.bulk_all(pick::Bulk::Delete, 5.1, &mut Vec::new());
        if new == 2 {
            assert!(mail.all_acts.is_empty() && mail.pick_all && mail.list.items().len() == 2);
            assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == crate::words::CAME_MEANWHILE), "{:?}", mail.notice());
        } else {
            assert_eq!(mail.all_acts.back().map(|a| a.3.clone()), Some(vec![both[0].clone()]));
            assert_eq!(mail.list.items(), [Item::Thread(both[0].clone())]);
            assert!(mail.all_done.values().any(|w| w.ends_with('1')), "{:?}", mail.all_done);
        }
    }
    // A star or a read takes nothing away: all of them.
    let mut mail = a_reply_came("b-inbox");
    mail.pick_everything();
    mail.bulk_all(pick::Bulk::Star(true), 5.1, &mut Vec::new());
    assert_eq!(mail.all_acts.back().map(|a| a.3.len()), Some(0));
}

/// Shift-Z takes no reply along that came since, and doesn't say it did.
#[test]
fn redo_waits_for_mail_nobody_has_seen() {
    let done = Key::new("acct-1", "done");
    let says = |m: &Mail| if let Notice::Shown { text, .. } = m.notice() { text.clone() } else { String::new() };
    let mut mail = a_reply_came("b-inbox");
    let _ = mail.step(Event::Archive, 9.0);
    let _ = mail.step(Event::Undo, 10.0);
    mail.landed_in.insert(done.clone(), 0.0);
    let made = mail.last_change();
    let _ = mail.step(Event::Redo, 10.5);
    assert_eq!((mail.last_change(), says(&mail)), (made, crate::words::CAME_MEANWHILE.to_owned()));
    // Seen, it is done again.
    let _ = mail.step(Event::Redo, 12.0);
    assert!(mail.last_change() > made && says(&mail).starts_with("Redone: Marked done"), "{}", says(&mail));
    // Several: all of them with such mail, or one.
    let both = ["done", "second"].map(|id| Key::new("acct-1", id)).to_vec();
    for new in [2, 1] {
        let mut mail = a_reply_came("b-inbox");
        let _ = mail.show_waiting(9.0);
        mail.bulk_keys(pick::Bulk::Archive, both.clone(), 9.0, &mut Vec::new());
        let _ = mail.step(Event::Undo, 10.0);
        mail.landed_in.extend(both.iter().take(new).map(|k| (k.clone(), 0.0)));
        let made = mail.last_change();
        let _ = mail.step(Event::Redo, 10.5);
        if new == 2 {
            assert_eq!((mail.last_change(), says(&mail)), (made, crate::words::CAME_MEANWHILE.to_owned()));
            let _ = mail.step(Event::Redo, 12.0);
        }
        assert!(mail.last_change() > made, "{new}");
        assert_ne!(says(&mail), if new == 2 { "Redone: Marked done" } else { "Redone: Marked done: 2" }, "{new}");
    }
}

/// A redo that would change nothing doesn't stand in the way of the one before it.
#[test]
fn a_redo_with_nothing_to_do_gives_way() {
    let mut mail = a_reply_came("b-inbox");
    let _ = mail.show_waiting(9.0);
    let _ = mail.step(Event::ToggleStar, 9.0);
    let both = ["done", "second"].map(|id| Key::new("acct-1", id)).to_vec();
    mail.bulk_keys(pick::Bulk::Read(true), both.clone(), 9.1, &mut Vec::new());
    let _ = mail.step(Event::Undo, 10.0);
    let _ = mail.step(Event::Undo, 10.1);
    // Star first, then read: with both read meanwhile, the second does nothing.
    let _ = mail.step(Event::Redo, 11.0);
    let made = mail.last_change();
    for k in &both {
        if let Some(s) = mail.list.summary_mut(k) {
            s.facts.unread = false;
        }
    }
    // (Also with a reply in them that nobody has seen: a read takes nothing away.)
    mail.landed_in.insert(both[0].clone(), 0.0);
    let _ = mail.step(Event::Redo, 12.0);
    assert_eq!((mail.last_change(), mail.redone.len()), (made, 0));
}

/// Mail behind a closed sender's row is counted once.
#[test]
fn everything_counts_what_is_behind_a_sender_once() {
    let both = ["done", "second"].map(|id| Key::new("acct-1", id));
    let mut mail = a_reply_came("b-inbox");
    // Three of them; the first behind the sender's row, a new reply in the second.
    let rows = ["done", "second", "third"].map(|id| inbox_api::Row::Thread(hit(id, &["b-inbox"]).row)).to_vec();
    let page = inbox_api::ListPage { first_ordinal: 0, first_conversation: 0, revision: 3, epoch: 1, clock: mail.clock, title: String::new(), rows_total: 3, count: inbox_api::Count { total: 3, unread: 0 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None };
    mail.land(List::from_page(page), false, &mut Effects::new());
    mail.landed_in = [(both[1].clone(), 0.0)].into();
    mail.landed_behind = [(both[0].clone(), 0.0), (both[1].clone(), 0.0)].into();
    mail.pick_everything();
    mail.bulk_all(pick::Bulk::Delete, 5.1, &mut Vec::new());
    assert_eq!(mail.all_acts.back().map(|a| a.3.clone()), Some(both.to_vec()));
    assert!(mail.all_done.values().any(|w| w.ends_with('1')), "{:?}", mail.all_done);
}

/// A command from the box that moves the mail to another tab waits for its row, as Delete does.
#[test]
fn no_command_acts_on_a_mail_out_of_sight() {
    let mut mail = a_reply_came("b-inbox");
    let to = Event::MoveTriage { key: Key::new("acct-1", "done"), bucket: None, section: None, label: String::new() };
    mail.visible = 0..2;
    assert_eq!(mail.out_of_sight(&to, 9.0), None);
    mail.visible = 1..2;
    assert!(mail.out_of_sight(&to, 9.0).is_some() && mail.out_of_sight(&Event::Delete, 9.0).is_some());
}

/// A reminder that wasn't set isn't said to be, and what was done before it stays as it was, in Z's
/// history and on its way to the engine.
#[test]
fn a_reminder_that_was_not_set_changes_nothing_else() {
    let mut mail = a_reply_came("b-inbox");
    let _ = mail.step(Event::ToggleStar, 4.9);
    let _ = mail.step(Event::Remind(9_999_999_999_999), 5.0);
    assert_eq!(mail.history.iter().map(|u| (u.text.as_str(), u.again.is_some())).collect::<Vec<_>>(), [("Starred", true)]);
    assert!(mail.acts.iter().all(|a| a.until.is_none()));
    assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == crate::words::CAME_MEANWHILE), "{:?}", mail.notice());
    // Seen, it is set, and said with its own Undo.
    mail.landed_in.clear();
    let _ = mail.step(Event::Remind(9_999_999_999_999), 9.0);
    assert!(mail.history.last().is_some_and(|u| u.text.starts_with("Reminder set") && u.again.is_none()), "{:?}", mail.history.last().map(|u| &u.text));
    assert_eq!(mail.acts.iter().filter(|a| a.until.is_some()).count(), 1);
}

/// In All mail and Starred a reminder's notice comes with the engine's answer: until then the one that is up is
/// another action's, and stays that one's.
#[test]
fn a_reminder_where_its_row_stays_leaves_the_notice_before_it() {
    let mut mail = a_reply_came("b-inbox");
    mail.route.scope = MailScope::Starred;
    mail.landed_in.clear();
    let _ = mail.step(Event::ToggleStar, 9.0);
    let up = format!("{:?}", mail.notice());
    let _ = mail.step(Event::Remind(9_999_999_999_999), 9.1);
    assert_eq!(format!("{:?}", mail.notice()), up);
    assert!(mail.deferred.iter().any(|d| d.2.starts_with("Reminder set")), "{:?}", mail.deferred);
}

/// Pinned once is in Z's history once.
#[test]
fn a_pin_is_one_thing_to_take_back() {
    let mut mail = listed("b-inbox", "folders");
    let made = mail.made;
    let _ = mail.step(Event::TogglePinThread, 1.0);
    assert_eq!((mail.history.len(), mail.made - made), (1, 1));
}

/// A draft the engine hasn't made yet stands in Drafts among the others and is counted, there and with the
/// engine's own rows read again; and goes from there once the engine has it.
#[test]
fn a_draft_only_the_app_has_is_in_drafts() {
    let mut mail = mail_with(full_directory());
    mail.route.scope = MailScope::Mailbox(m::MailboxId::new("b-drafts".to_owned()));
    let row = |id: &str, account: &str, date: i64| -> inbox_api::DraftRow { serde_json::from_value(serde_json::json!({ "on_server": false, "account": account, "id": id, "local": true, "revision": 1, "conversation": null, "to": [], "subject": id, "preview": "", "date": date })).expect("a draft") };
    let engines = || vec![row("new", "acct-1", 9_000), row("old", "acct-1", 1_000)];
    let ids = |m: &Mail| m.draft_rows().iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    let counted = |m: &Mail| m.switcher_entries().iter().filter(|e| e.role == Some(dir::Role::Drafts)).map(|e| e.unread).max();
    mail.draft_rows = engines();
    let before = counted(&mail);
    mail.set_waiting_drafts(vec![row("pending-1", "acct-1", 0), row("pending-2", "another", 0)], 5_000);
    assert_eq!(ids(&mail), ["new", "pending-1", "old"]);
    // (The place over every account counts the other account's too.)
    assert_eq!(counted(&mail), before.map(|n| n + 2));
    mail.draft_rows = mail.with_waiting(engines());
    assert_eq!(ids(&mail), ["new", "pending-1", "old"], "read again");
    mail.set_waiting_drafts(vec![], 6_000);
    assert_eq!(ids(&mail), ["new", "old"]);
    assert_eq!(counted(&mail), before);
}
