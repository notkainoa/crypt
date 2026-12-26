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

/// Two mails of an account in its inbox, as its list has them at `revision`.
fn land_two(mail: &mut Mail, revision: u64) {
    let rows = ["done", "second"].map(|id| inbox_api::Row::Thread(hit(id, &["b-inbox"]).row)).to_vec();
    let page = inbox_api::ListPage { first_ordinal: 0, first_conversation: 0, revision, epoch: 1, clock: mail.clock, title: String::new(), rows_total: 2, count: inbox_api::Count { total: 2, unread: 2 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None };
    mail.land(List::from_page(page), true, &mut Effects::new());
}

/// Done on one of them or on both, not sent yet.
fn done_on(both: bool) -> Mail {
    let mut mail = listed("b-inbox", "folders");
    land_two(&mut mail, 1);
    mail.last_now = 1.0;
    if both {
        mail.bulk_keys(pick::Bulk::Archive, vec![Key::new("acct-1", "done"), Key::new("acct-1", "second")], 1.0, &mut Effects::new());
    } else {
        let _ = mail.step(Event::ArchiveItem(Item::Thread(Key::new("acct-1", "done"))), 1.0);
    }
    mail
}

/// A star, or a Done, of one or both, as if nothing could be said of what the person saw (its row is nowhere): the
/// engine takes it at its newest revision only.
fn untold(both: bool, star: bool) -> Mail {
    let mut mail = done_on(both);
    if star {
        mail.acts.clear();
        mail.all_acts.clear();
        mail.local.clear();
        land_two(&mut mail, 1);
        if both {
            mail.bulk_keys(pick::Bulk::Star(true), vec![Key::new("acct-1", "done"), Key::new("acct-1", "second")], 1.0, &mut Effects::new());
        } else {
            let _ = mail.step(Event::ToggleStarOf(Key::new("acct-1", "done")), 1.0);
        }
    }
    mail.acts.iter_mut().for_each(|a| a.seen.clear());
    mail.all_seen.clear();
    mail
}

fn sends(mail: &mut Mail) -> Option<(Req, u64, Vec<Shown>)> {
    mail.pump().into_iter().find_map(|r| match &r {
        Req::Act { revision, seen, .. } | Req::ActAll { revision, seen, .. } => Some((*revision, seen.clone())).map(|(n, s)| (r, n, s)),
        _ => None,
    })
}

fn news(mail: &mut Mail, revision: u64) {
    mail.changed(Changed { revision, accounts: vec!["acct-1".into()], threads: Vec::new(), directory: false, list: false, reader: false, whole_account: false });
}

fn here(mail: &Mail) -> Vec<&str> {
    ["done", "second"].into_iter().filter(|id| mail.list.position(&Item::Thread(Key::new("acct-1", *id))).is_some()).collect()
}

/// An account's change that the engine refuses for being busy with other mail. The refusal comes before the
/// engine's word of how far it is: the change waits for that, and goes at the new revision, again and again
/// until it's taken. Without such a word it doesn't wait for ever.
#[test]
fn a_change_waits_for_the_busy_engines_word_and_goes_again() {
    for both in [false, true] {
        let mut mail = untold(both, true);
        for n in 0..30 {
            let (req, revision, _) = sends(&mut mail).unwrap_or_else(|| panic!("both {both}: given up after {n}"));
            assert_eq!(revision, 1 + n, "both {both}");
            let _ = mail.answer(req, Err(Fault::Stale), 1.0);
            assert!(sends(&mut mail).is_none(), "both {both}: at the old revision it would only be refused");
            news(&mut mail, 2 + n);
        }
        let (req, ..) = sends(&mut mail).expect("sent");
        let taken = if both { Answer::Bulk { op: 41, conversations: 2, left: Vec::new() } } else { Answer::Action(41) };
        let _ = mail.answer(req, Ok(taken), 1.0);
        assert!(sends(&mut mail).is_none(), "taken");

        // The engine says nothing, then the engine is further on for ever. What takes mail away isn't tried for
        // longer then, where nothing says what the person saw of it: a reply could go along.
        for (star, busy, most) in [(true, false, 5), (true, true, 65), (false, false, 5), (false, true, 5)] {
            let mut mail = untold(both, star);
            let mut n = 0;
            loop {
                let Some((req, ..)) = sends(&mut mail) else { break };
                n += 1;
                assert!(n < 200, "both {both}: for ever");
                let _ = mail.answer(req, Err(Fault::Stale), mail.last_now);
                if busy {
                    news(&mut mail, 1 + n);
                }
                mail.last_now += 0.2;
            }
            assert_eq!(n, most, "both {both}, star {star}, busy {busy}");
            land_two(&mut mail, 1 + n);
            assert_eq!(here(&mail), ["done", "second"], "given up, they're back");
            assert!(matches!(mail.notice(), Notice::Shown { kind: NoticeKind::Failed, .. }), "{:?}", mail.notice());
        }
    }
}

/// A service from before it looked for replies would take one along, however late it takes the change: that one
/// is asked no oftener than it was then.
#[test]
fn an_older_service_is_not_asked_for_longer() {
    for both in [false, true] {
        let mut mail = done_on(both);
        mail.dir.leaves_replies = false;
        let mut n = 0;
        while let Some((req, ..)) = sends(&mut mail) {
            n += 1;
            let _ = mail.answer(req, Err(Fault::Stale), 1.0);
            news(&mut mail, 1 + n);
        }
        assert_eq!(n, 5, "both {both}");
    }
}

/// Two starred, then one of them done. The star is refused by a busy engine and goes again before the Done, which
/// takes that mail out of where it's starred.
#[test]
fn changes_go_in_the_order_they_were_made() {
    let mut mail = listed("b-inbox", "folders");
    land_two(&mut mail, 1);
    mail.last_now = 1.0;
    mail.bulk_keys(pick::Bulk::Star(true), vec![Key::new("acct-1", "done"), Key::new("acct-1", "second")], 1.0, &mut Effects::new());
    let _ = mail.step(Event::ArchiveItem(Item::Thread(Key::new("acct-1", "done"))), 1.0);
    let (star, ..) = sends(&mut mail).expect("the star");
    assert!(matches!(star, Req::ActAll { action: MailAction::Star(true), .. }));
    let _ = mail.answer(star, Err(Fault::Stale), 1.0);
    news(&mut mail, 2);
    let (star, ..) = sends(&mut mail).expect("the star again");
    assert!(matches!(star, Req::ActAll { action: MailAction::Star(true), .. }), "not the Done");
    let _ = mail.answer(star, Ok(Answer::Bulk { op: 41, conversations: 2, left: Vec::new() }), 1.0);
    news(&mut mail, 3);
    assert!(matches!(sends(&mut mail), Some((Req::Act { edit: Edit::Archive, .. }, 3, _))), "then the Done");
}

/// Opening an unread mail marks it read, and Done comes right after. Both say what was seen, so the Done goes the
/// moment the read is taken; and the read says that it leaves the mail where it is.
#[test]
fn a_done_right_after_the_read_of_opening_waits_for_nothing() {
    let key = Key::new("acct-1", "done");
    let mut mail = listed("b-inbox", "folders");
    land_two(&mut mail, 1);
    mail.last_now = 1.0;
    mail.edit(Target::Thread(key.clone()), Edit::Read(true));
    let _ = mail.step(Event::ArchiveItem(Item::Thread(key.clone())), 1.0);
    let (read, _, seen) = sends(&mut mail).expect("the read");
    assert!(matches!(read, Req::Act { edit: Edit::Read(true), .. }));
    assert_eq!(seen.iter().map(|s| (s.key.clone(), s.stays)).collect::<Vec<_>>(), [(key.clone(), true)]);
    let _ = mail.answer(read, Ok(Answer::Action(40)), 1.0);
    let (done, _, seen) = sends(&mut mail).expect("the Done, with no word of the engine's between");
    assert!(matches!(done, Req::Act { edit: Edit::Archive, .. }));
    assert_eq!(seen.iter().map(|s| (s.key.clone(), s.stays)).collect::<Vec<_>>(), [(key, false)]);
}

/// What's on the screen is what they saw. Open, that is the page: not a draft in it, which its count takes in, nor
/// what they sent themselves, which can be newer than a reply; not the row behind it either, or a list that waits
/// for the pointer to leave, which can both have a reply before the page.
#[test]
fn only_what_is_on_the_screen_was_seen() {
    let key = Key::new("acct-1", "done");
    let mut mail = listed("b-inbox", "folders");
    land_two(&mut mail, 1);
    let _ = mail.step(Event::Activate(Item::Thread(key.clone())), 1.0);
    let row = mail.shown(&key).expect("its row").facts.date;
    let message = |id: &str, date: i64, mailbox: &str, from_me: bool| {
        let from = inbox_api::mail::Person { name: "Kim".into(), address: None };
        let header = inbox_api::Header { automated: None, images_allowed: false, unsubscribe: None, problem: None, arrived_at: None, starred: false, size_estimate: None, unread: true, parts: vec![], mailboxes: vec![mailbox.to_owned()], id: id.to_owned(), date, from, preview: String::new(), quoted: None, to: vec![], cc: vec![], attachments: vec![], invite: None, mime: None, fetchable: false, text: None, clipped: false };
        ReaderMessage { text_cut: None, code_to_copy: None, from_raw: String::new(), headers: inbox_api::MessageHeaders::default(), text: inbox_api::TextState::Here, from_me, header, content: ContentState::Loaded, markup: Vec::new(), authenticated_domain: None, impostor: None }
    };
    let messages = vec![message("m1", row - 9_000, "b-inbox", false), message("m2", row - 5_000, "b-inbox", false), message("own", row + 7_000, "b-sent", true), message("d", row + 9_000, "b-drafts", false)];
    mail.reader.key = Some(key.clone());
    mail.reader.page = Some(ReaderPage { earlier: None, failure: None, failed: 0, ready: 4, start: None, focus: None, key: key.clone(), title: String::new(), revision: 1, total: 4, messages, next: None, triage: None });
    let told = |mail: &Mail| mail.saw(&key, false).map(|s| (s.messages, s.date_ms - row));
    let page = |mail: &mut Mail, change: &dyn Fn(&mut ReaderPage)| change(mail.reader.page.as_mut().expect("a page"));
    // Their own newest is unread, as a mailing list sends it back: seen as well, or it would be news for ever.
    assert_eq!(told(&mail), Some((Some(3), 7_000)));
    // Read, it can be newer than a reply that comes in late: what came last is what counts.
    page(&mut mail, &|p| p.messages[2].header.unread = false);
    assert_eq!(told(&mail), Some((Some(3), -5_000)), "the newest that came, on the page");
    // Of a long one the page has only the last, and how many there are isn't known without what's further up.
    page(&mut mail, &|p| p.earlier = Some("more".into()));
    assert_eq!(told(&mail), Some((None, -5_000)));
    // Nothing but their own, read: with all of it there, any unread mail is news. Else there's nothing to tell.
    page(&mut mail, &|p| drop(p.messages.drain(..2)));
    assert_eq!(told(&mail), None);
    page(&mut mail, &|p| p.earlier = None);
    assert_eq!(told(&mail), Some((Some(1), -row)));
    // A page that goes on further down, or isn't there yet, says nothing; and never the row behind it.
    page(&mut mail, &|p| p.next = Some("more".into()));
    assert_eq!(told(&mail), None);
    page(&mut mail, &|p| p.next = None);
    // A new message over it hides it, and the list with it.
    let was = std::mem::replace(&mut mail.reply, Reply::New);
    assert_eq!((told(&mail), mail.saw(&Key::new("acct-1", "second"), false)), (None, None));
    mail.reply = was;
    mail.reader.page = None;
    assert_eq!(told(&mail), None);
    assert_eq!(mail.saw(&Key::new("acct-1", "second"), false), None, "a row of the list behind it");
    // Not open, with a reply in the list that waits: the row on the screen is without it.
    let mut mail = listed("b-inbox", "folders");
    land_two(&mut mail, 1);
    let mut waits = mail.list.clone();
    if let Some(s) = waits.summary_mut(&key) {
        (s.facts.date, s.facts.messages) = (row + 60_000, s.facts.messages + 1);
    }
    mail.waits = Some(waits);
    assert_eq!(mail.saw(&key, false).map(|s| s.date_ms), Some(row));
    // A button on a system notification: the mail in it is what they saw, whether the row here is behind it or, with
    // the window in the back, has a reply since. Only for that press.
    for shown in [row + 60_000, row - 60_000] {
        mail.saw_notification(Some((key.clone(), shown)));
        assert_eq!(mail.saw(&key, false).map(|s| (s.messages, s.date_ms)), Some((None, shown)));
    }
    assert_eq!(mail.saw(&Key::new("acct-1", "second"), false).map(|s| s.date_ms), Some(row), "and of that one alone");
    mail.saw_notification(None);
    assert_eq!(mail.saw(&key, false).map(|s| s.date_ms), Some(row));
    assert_eq!(mail.saw(&Key::new("acct-1", "nowhere"), false), None);
    // Its row out of sight, or behind Cleanup, isn't on the screen.
    mail.visible = 1..2;
    assert_eq!((mail.saw(&key, false), mail.saw(&Key::new("acct-1", "second"), false).map(|s| s.date_ms)), (None, Some(row)));
    mail.visible = 0..2;
    assert_eq!(mail.saw(&key, false).map(|s| s.date_ms), Some(row));
    mail.clean.route = Some(mail.route.clone());
    assert!(mail.cleaning());
    assert_eq!(mail.saw(&key, false), None);
}

/// "done" open with one mail in it, and at 20 s these come in as well: each its id, how much later than the first it's
/// dated, its mailbox, whether it's the person's own, and whether it's unread.
fn came_into_the_open_one(split: bool, more: &[(&str, i64, &str, bool, bool)]) -> Mail {
    let key = Key::new("acct-1", "done");
    let mut mail = listed("b-inbox", "folders");
    if split {
        mail.settings.view_layout = inbox_core::settings::ViewLayout::Split;
        mail.set_split_wide(true);
    }
    land_two(&mut mail, 1);
    let _ = mail.step(Event::Activate(Item::Thread(key.clone())), 10.0);
    let message = |&(id, later, mailbox, from_me, unread): &(&str, i64, &str, bool, bool)| {
        let from = inbox_api::mail::Person { name: "Kim".into(), address: None };
        let header = inbox_api::Header { automated: None, images_allowed: false, unsubscribe: None, problem: None, arrived_at: None, starred: false, size_estimate: None, unread, parts: vec![], mailboxes: vec![mailbox.to_owned()], id: id.to_owned(), date: 1_000 + later, from, preview: String::new(), quoted: None, to: vec![], cc: vec![], attachments: vec![], invite: None, mime: None, fetchable: false, text: None, clipped: false };
        ReaderMessage { text_cut: None, code_to_copy: None, from_raw: String::new(), headers: inbox_api::MessageHeaders::default(), text: inbox_api::TextState::Here, from_me, header, content: ContentState::Loaded, markup: Vec::new(), authenticated_domain: None, impostor: None }
    };
    let page = |messages: Vec<ReaderMessage>| ReaderPage { earlier: None, failure: None, failed: 0, ready: messages.len(), start: None, focus: None, key: key.clone(), title: String::new(), revision: 1, total: messages.len(), messages, next: None, triage: None };
    let first = message(&("m1", 0, "b-inbox", false, true));
    mail.reader.key = Some(key.clone());
    mail.land_reader(page(vec![first.clone()]), true, &mut Effects::new());
    mail.acts.clear();
    let _ = mail.show_waiting(20.0);
    let mut messages: Vec<ReaderMessage> = more.iter().map(message).chain([first]).collect();
    messages.sort_by_key(|m| m.header.date);
    mail.land_reader(page(messages), false, &mut Effects::new());
    mail
}

/// A reply that comes into the open conversation is seen once its beginning has been in sight for a second, and not
/// because the page has it: further down than the window shows, nobody has read a word of it.
#[test]
fn a_reply_in_the_open_one_is_seen_after_a_second_in_sight() {
    let done = Key::new("acct-1", "done");
    let reply = [("reply", 60_000, "b-inbox", false, true)];
    let told = |mail: &Mail| mail.saw(&done, false).map(|s| (s.messages, s.date_ms));
    let mut mail = came_into_the_open_one(false, &reply);
    for at in [20.5, 90.0] {
        let _ = mail.show_waiting(at);
        assert!(mail.unseen_in(&done), "below the edge, at {at}");
        assert_eq!(told(&mail), Some((Some(1), 1_000)), "only the first is told");
    }
    // In sight for a second, all told: not the while it was out of it.
    mail.mail_in_sight("reply", true, 100.0);
    mail.mail_in_sight("reply", false, 100.6);
    mail.mail_in_sight("reply", true, 110.0);
    let _ = mail.show_waiting(110.3);
    assert!(mail.unseen_in(&done));
    let _ = mail.show_waiting(110.5);
    assert!(!mail.unseen_in(&done) && !mail.came_unseen("reply"));
    assert_eq!(told(&mail), Some((Some(2), 61_000)));
    // Under a menu it isn't seen.
    let mut mail = came_into_the_open_one(false, &reply);
    mail.mail_in_sight("reply", true, 20.0);
    mail.set_overlay(Overlay::Switcher { active: 0 });
    let _ = mail.show_waiting(60.0);
    assert!(mail.unseen_in(&done));

    // The pointer rests on a row, so the list waits. Seen in the open page, it's seen; and not before.
    let mut mail = came_into_the_open_one(false, &reply);
    let mut waits = mail.list.clone();
    if let Some(s) = waits.summary_mut(&done) {
        (s.facts.date, s.facts.messages) = (s.facts.date + 60_000, s.facts.messages + 1);
    }
    mail.waits = Some(waits);
    assert!(mail.unseen_in(&done));
    mail.mail_in_sight("reply", true, 20.0);
    mail.looked(21.1);
    assert!(!mail.unseen_in(&done));
}

/// Done in between: nothing goes, and the page goes to the reply. Asked again a second later it goes, wherever the
/// reply stands by then: being told of it over and over would leave no way to be done with it.
#[test]
fn done_before_the_reply_was_seen_shows_it_and_then_goes() {
    for (what, event) in [("done", Event::Archive), ("deleted", Event::Delete)] {
        let mut mail = came_into_the_open_one(false, &[("reply", 60_000, "b-inbox", false, true)]);
        let key = Key::new("acct-1", "done");
        let fx = mail.step(event.clone(), 20.4);
        assert!(fx.iter().any(|e| matches!(e, Effect::RevealMessage(id) if id == "reply")), "{what}: {fx:?}");
        assert!(mail.acts.is_empty() && mail.open_key() == Some(&key), "{what}");
        assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == crate::words::CAME_MEANWHILE), "{what}: {:?}", mail.notice());
        mail.mail_in_sight("reply", false, 20.5);
        let _ = mail.step(event.clone(), 21.0);
        assert!(mail.acts.is_empty(), "{what}: too soon");
        let _ = mail.step(event, 21.6);
        assert_eq!(mail.acts.iter().map(|a| a.seen.iter().map(|s| (s.messages, s.date_ms)).collect::<Vec<_>>()).collect::<Vec<_>>(), [[(Some(2), 61_000)]], "{what}");
    }
}

/// Two replies came, both further down: each is shown before Done takes them.
#[test]
fn done_shows_each_of_two_replies() {
    let mut mail = came_into_the_open_one(false, &[("a", 60_000, "b-inbox", false, true), ("b", 70_000, "b-inbox", false, true)]);
    let shown = |fx: Effects| fx.into_iter().filter_map(|e| if let Effect::RevealMessage(id) = e { Some(id) } else { None }).collect::<Vec<_>>();
    // The first is in sight already: Done goes to the second.
    let mut one = came_into_the_open_one(false, &[("a", 60_000, "b-inbox", false, true), ("b", 70_000, "b-inbox", false, true)]);
    one.mail_in_sight("a", true, 20.0);
    assert_eq!(shown(one.step(Event::Archive, 20.5)), ["b"]);
    assert_eq!(shown(mail.step(Event::Archive, 21.0)), ["a"]);
    assert_eq!(shown(mail.step(Event::Archive, 22.5)), ["b"]);
    assert!(mail.acts.is_empty());
    assert!(shown(mail.step(Event::Archive, 24.0)).is_empty());
    assert_eq!(mail.acts.len(), 1);
}

/// The list has the reply as well: it's one second in all, and not another one for its row.
#[test]
fn a_reply_seen_on_the_page_is_seen_in_its_row() {
    let done = Key::new("acct-1", "done");
    let mut mail = came_into_the_open_one(false, &[("reply", 60_000, "b-inbox", false, true)]);
    mail.landed_in.insert(done.clone(), 0.0);
    mail.mail_in_sight("reply", true, 20.0);
    mail.looked(20.9);
    assert!(mail.unseen_in(&done));
    mail.looked(21.1);
    assert!(!mail.unseen_in(&done));
}

/// Back, and the page isn't there: its second doesn't run on, and opened again the page says anew what's in sight.
#[test]
fn a_reply_is_not_seen_while_its_page_is_gone() {
    let done = Key::new("acct-1", "done");
    let mut mail = came_into_the_open_one(false, &[("reply", 60_000, "b-inbox", false, true)]);
    mail.mail_in_sight("reply", true, 20.0);
    mail.looked(20.1);
    let open = std::mem::replace(&mut mail.selection, Selection::Cursor(Item::Thread(done.clone())));
    mail.looked(30.0);
    mail.selection = open;
    assert!(mail.unseen_in(&done));
    mail.looked(40.0);
    assert!(mail.unseen_in(&done), "not in sight till it says so");
    mail.mail_in_sight("reply", true, 40.0);
    mail.looked(41.0);
    assert!(!mail.unseen_in(&done));
}

/// One folded away with the others isn't drawn: Done opens it.
#[test]
fn done_unfolds_the_reply_it_shows() {
    let mut mail = came_into_the_open_one(false, &[("reply", 60_000, "b-inbox", false, true), ("own", 70_000, "b-sent", true, false)]);
    mail.folded.push("reply".into());
    let at = |mail: &Mail| mail.reader.page.as_ref().is_some_and(|p| mail.shows_in_full(p, 1));
    assert!(!at(&mail));
    let _ = mail.step(Event::Archive, 20.5);
    assert!(at(&mail) && mail.acts.is_empty());
}

/// Opened from the files, a conversation has them under it, and is drawn all the same: Done isn't refused for ever.
#[test]
fn a_reply_is_seen_in_an_email_opened_from_files() {
    let done = Key::new("acct-1", "done");
    let mut mail = came_into_the_open_one(false, &[("reply", 60_000, "b-inbox", false, true)]);
    let open = mail.selection.clone();
    let _ = mail.step(Event::Files(browse::Act::All), 20.0);
    mail.selection = open;
    assert!(mail.browse_place().is_some() && mail.open_key() == Some(&done) && mail.came_unseen("reply"));
    mail.mail_in_sight("reply", true, 21.0);
    mail.looked(22.1);
    assert!(!mail.unseen_in(&done));
    assert_eq!(mail.saw(&done, false).and_then(|s| s.messages), Some(2));
}

/// Done on a system notification, with that conversation open behind it and the reply out of sight there: it's sent,
/// with what the notification showed. A service that doesn't check for more is asked as before.
#[test]
fn done_on_a_notification_does_not_wait_for_the_open_page() {
    let done = Key::new("acct-1", "done");
    for checks in [true, false] {
        let mut mail = came_into_the_open_one(false, &[("reply", 60_000, "b-inbox", false, true)]);
        mail.dir.leaves_replies = checks;
        mail.saw_notification(Some((done.clone(), 61_000)));
        let _ = mail.step(Event::ArchiveItem(Item::Thread(done.clone())), 20.4);
        mail.saw_notification(None);
        assert_eq!(mail.acts.iter().map(|a| a.seen.iter().map(|s| s.date_ms).collect::<Vec<_>>()).collect::<Vec<_>>(), if checks { vec![vec![61_000]] } else { vec![] });
        assert_eq!(mail.unseen_in(&done), mail.open_key() == Some(&done), "only for that press");
    }
}

/// Two picked, one of them open beside the list, and it gets a reply half a second before Done: that one stays.
#[test]
fn a_picked_one_that_is_open_stays_with_a_reply_nobody_has_seen() {
    let [done, second] = ["done", "second"].map(|id| Key::new("acct-1", id));
    for (secs, goes) in [(0.5, vec![&second]), (1.1, vec![&done, &second])] {
        let mut mail = came_into_the_open_one(true, &[("reply", 60_000, "b-inbox", false, true)]);
        assert_eq!(mail.shown_key(), Some(&done));
        mail.mail_in_sight("reply", true, 20.0);
        mail.looked(20.0 + secs);
        mail.last_now = 20.0 + secs;
        mail.bulk_keys(pick::Bulk::Archive, vec![done.clone(), second.clone()], 20.0 + secs, &mut Effects::new());
        let went: Vec<Key> = match sends(&mut mail).expect("sent").0 {
            Req::ActAll { keys: Some(keys), .. } => keys,
            Req::Act { target: Target::Thread(key), .. } => vec![key],
            other => panic!("{other:?}"),
        };
        assert_eq!(went.iter().collect::<Vec<_>>(), goes, "after {secs} s");
    }
}

/// Some of those picked stay for mail that came to them: the notice says so, also with one of two, and counts
/// those in that the service leaves behind after that.
#[test]
fn the_notice_says_what_stayed_of_those_picked() {
    let keys = ["done", "second", "third"].map(|id| Key::new("acct-1", id));
    // (A time that starts with the number of those picked, "20:13" or "2:13 PM": the count isn't put in there.)
    let clock = listed("b-inbox", "folders").clock;
    let at = (1..25).map(|h| clock.now_ms + h * 3_600_000).find(|at| clock.when(*at).starts_with('2')).expect("an evening");
    let reminder = format!("{} \u{b7} 1 has new mail, so it stays", crate::words::reminder_set(&clock.when(at)));
    for (n, what, says) in [
        (2, pick::Bulk::Archive, "Marked done: 1 of 2 \u{b7} 1 has new mail, so it stays"),
        (2, pick::Bulk::Delete, "Deleted 1 of 2 \u{b7} 1 has new mail, so it stays"),
        (2, pick::Bulk::Remind(at), &reminder[..]),
        (3, pick::Bulk::Archive, "Marked done: 2 of 3 \u{b7} 1 has new mail, so it stays"),
    ] {
        let mut mail = listed("b-inbox", "folders");
        let rows = ["done", "second", "third"].map(|id| inbox_api::Row::Thread(hit(id, &["b-inbox"]).row)).to_vec();
        let page = inbox_api::ListPage { first_ordinal: 0, first_conversation: 0, revision: 1, epoch: 1, clock: mail.clock, title: String::new(), rows_total: 3, count: inbox_api::Count { total: 3, unread: 3 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None };
        mail.land(List::from_page(page), true, &mut Effects::new());
        mail.landed_in.insert(keys[0].clone(), 0.0);
        mail.last_now = 1.0;
        mail.bulk_keys(what, keys[..n].to_vec(), 1.0, &mut Effects::new());
        assert!(matches!(mail.notice(), Notice::Shown { text, subject: None, .. } if text == says), "{:?}", mail.notice());
        if n == 3 {
            let (req, ..) = sends(&mut mail).expect("sent");
            let _ = mail.answer(req, Ok(Answer::Bulk { op: 41, conversations: 1, left: vec![keys[2].clone()] }), 1.0);
            assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == "Marked done: 1 of 3 \u{b7} 2 have new mail, so they stay"), "{:?}", mail.notice());
        }
    }
}

/// What isn't news in the open conversation holds nothing up: one's own, a draft, one read elsewhere, and what is
/// further up and only read in late.
#[test]
fn only_a_new_mail_from_somebody_else_waits_to_be_seen() {
    let done = Key::new("acct-1", "done");
    for (id, later, mailbox, from_me, unread, waits) in [("own", 5_000, "b-sent", true, true, false), ("draft", 5_000, "b-drafts", false, true, false), ("read", 5_000, "b-inbox", false, false, false), ("earlier", -500, "b-inbox", false, true, false), ("reply", 5_000, "b-inbox", false, true, true)] {
        let mail = came_into_the_open_one(false, &[(id, later, mailbox, from_me, unread)]);
        assert_eq!((mail.came_unseen(id), mail.unseen_in(&done)), (waits, waits), "{id}");
    }
}

/// What isn't drawn can't be told as seen, whatever has its place and however the change is made. The app has a reply
/// to it all the same, in the newest thirty of the inbox that it looks through for sign-ins.
#[test]
fn nothing_is_told_of_mail_that_is_not_on_the_screen() {
    type Way = (&'static str, fn(&mut Mail));
    let hides: [Way; 11] = [
        ("Cleanup", |m| m.clean.route = Some(m.route.clone())),
        ("the screener", |m| m.screen.route = Some(m.route.clone())),
        ("suggestions", |m| m.suggest.route = Some(m.route.clone())),
        ("the reading place", |m| m.newsletter_reading.route = Some(m.route.clone())),
        ("a new message", |m| m.reply = Reply::New),
        ("the files", |m| drop(m.step(Event::Files(browse::Act::All), 1.0))),
        ("Ask in a narrow window", |m| (m.viewport_width, m.unified_chat.open) = (500.0, true)),
        ("further up", |m| m.visible = 5..9),
        ("another mail", |m| drop(m.step(Event::Activate(Item::Thread(Key::new("acct-1", "other"))), 1.0))),
        ("its page not here yet", |m| drop(m.step(Event::Activate(Item::Thread(Key::new("acct-1", "done"))), 1.0))),
        ("Receipts", |m| m.route.scope = MailScope::Mailbox(m::MailboxId::new(inbox_api::BUCKET_RECORDS.to_owned()))),
    ];
    let done = Key::new("acct-1", "done");
    let hidden = |hide: fn(&mut Mail)| {
        let mut mail = listed("b-inbox", "folders");
        land_two(&mut mail, 1);
        mail.last_now = 1.0;
        let newest = ["done", "second"].map(|id| {
            let mut row = hit(id, &["b-inbox"]).row;
            (row.facts.date, row.facts.messages) = (row.facts.date + 60_000, row.facts.messages + 1);
            inbox_api::Row::Thread(row)
        });
        let page = inbox_api::ListPage { first_ordinal: 0, first_conversation: 0, revision: 1, epoch: 1, clock: mail.clock, title: String::new(), rows_total: 2, count: inbox_api::Count { total: 2, unread: 2 }, rows: newest.to_vec(), next: None, sections: vec![], tabs: vec![], active_tab: None };
        let _ = mail.answer(Req::SignIns, Ok(Answer::View(page)), 1.0);
        assert!(mail.saw(&done, false).is_some_and(|s| s.date_ms < 60_000), "on the screen it's the row");
        hide(&mut mail);
        mail
    };
    for (what, hide) in hides {
        for stays in [false, true] {
            assert_eq!(hidden(hide).saw(&done, stays), None, "{what}");
        }
        for edit in [Edit::Archive, Edit::Trash, Edit::Star(true), Edit::Read(true)] {
            let mut mail = hidden(hide);
            mail.edit(Target::Thread(done.clone()), edit);
            assert_eq!(mail.acts.back().map(|a| a.seen.len()), Some(0), "{what}, {edit:?}");
        }
        for bulk in [pick::Bulk::Archive, pick::Bulk::Delete, pick::Bulk::Spam(true), pick::Bulk::Move("b-work".into()), pick::Bulk::Star(true), pick::Bulk::Read(true), pick::Bulk::Remind(9_000_000_000_000)] {
            for keys in [vec![done.clone()], vec![done.clone(), Key::new("acct-1", "second")]] {
                let (mut mail, n) = (hidden(hide), keys.len());
                mail.bulk_keys(bulk.clone(), keys, 1.0, &mut Effects::new());
                assert!(!mail.acts.is_empty() || !mail.all_acts.is_empty(), "{what}, {bulk:?} of {n}: it's sent");
                assert!(mail.acts.iter().all(|a| a.seen.is_empty()) && mail.all_seen.values().all(Vec::is_empty), "{what}, {bulk:?} of {n}");
            }
        }
        // But for a press on a notification, or on the notice of a sign-in: the mail in that, for that press.
        let mut mail = hidden(hide);
        mail.saw_notification(Some((done.clone(), 5_000)));
        assert_eq!(mail.saw(&done, false).map(|s| (s.messages, s.date_ms)), Some((None, 5_000)), "{what}");
        let _ = mail.glance_step(smart::Act::CopyNotice(done.clone(), "705218".into(), 7_000), 1.0);
        assert_eq!(mail.saw(&done, false), None, "{what}, after it");
        // And on a login code's card, however much has come in its conversation since: Done, or Copy where that
        // marks it Done.
        let card = super::login_card::Card::new(Some(done.clone()), "Harbor".into(), None, None, "705218".into(), i64::MAX).dated(61_000);
        let mut told = 0;
        for did in [super::login_card::Do::Done(card.clone()), super::login_card::Do::Copy(card)] {
            let mut mail = hidden(hide);
            let _ = mail.glance_step(smart::Act::CardDid(did.clone()), 1.0);
            for s in mail.acts.iter().flat_map(|a| &a.seen) {
                assert_eq!((&s.key, s.messages, s.date_ms), (&done, None, 61_000), "{what}, {did:?}");
                told += 1;
            }
            assert_eq!(mail.saw(&done, false), None, "{what}, after the card");
        }
        assert!(told > 0, "{what}: neither put it away, or this tests nothing");
    }
}

/// One of the person's own splits has the days' headings between its rows, and they count for what is in sight.
#[test]
fn headings_count_for_the_rows_in_sight() {
    let mut mail = searching(true, "labels", &["b-all"]);
    let year = 400 * 86_400_000;
    if let Some(f) = mail.finder.as_mut() {
        f.split = Some("mine".into());
        f.hits = (0..4).map(|n| hit(&format!("m{n}"), &["b-all"])).collect();
        for (h, n) in f.hits.iter_mut().zip(0_i64..) {
            h.row.facts.date = -n * year;
        }
    }
    assert_eq!(mail.found_rows().len(), 8, "a heading over each");
    let _ = mail.step(Event::FindSeen(0, 4), 1.0);
    let told = |mail: &Mail| (0..4).map(|n| mail.saw(&Key::new("acct-1", &format!("m{n}")), false).is_some()).collect::<Vec<_>>();
    assert_eq!(told(&mail), [true, true, false, false]);
    // One picked in sight, then below the edge: what it showed as it was picked, not what came since.
    let last = Key::new("acct-1", "m3");
    let _ = mail.step(Event::FindSeen(4, 8), 2.0);
    mail.toggle_pick(last.clone());
    let _ = mail.step(Event::FindSeen(0, 4), 3.0);
    if let Some(h) = mail.finder.as_mut().and_then(|f| f.hits.last_mut()) {
        h.row.facts.date += 60_000;
    }
    assert_eq!(mail.saw_picked(&last, false).map(|s| s.date_ms), Some(-3 * year));
}

/// The first half of a move on labels is done and its notice says so, when the second is refused: that takes the
/// notice's place at once, and doesn't wait behind it.
#[test]
fn a_refused_second_half_takes_the_notices_place() {
    let refused = |reason: &'static str| Fault::Provider(inbox_api::ProviderFailure::local(FailureKind::InvalidRequest, reason));
    for (reason, kind) in [("cameMeanwhile", NoticeKind::Info), ("other", NoticeKind::Failed)] {
        let mut mail = listed("b-inbox", "labels");
        mail.dir.accounts[0].write_rights.labels = vec!["b-work".into()];
        land_two(&mut mail, 1);
        mail.last_now = 1.0;
        mail.bulk_keys(pick::Bulk::Move("b-work".into()), vec![Key::new("acct-1", "done"), Key::new("acct-1", "second")], 1.0, &mut Effects::new());
        let (label, ..) = sends(&mut mail).expect("the label");
        let _ = mail.answer(label, Ok(Answer::Bulk { op: 41, conversations: 2, left: Vec::new() }), 1.0);
        let (off, ..) = sends(&mut mail).expect("out of the inbox");
        let _ = mail.answer(off, Err(refused(reason)), 1.1);
        let Notice::Shown { kind: up, text, .. } = &mail.notice else { panic!("a notice") };
        assert_eq!((up, text.starts_with("Moved")), (&kind, false), "{reason}: {text}");
        land_two(&mut mail, 1);
        assert_eq!(here(&mail), ["done", "second"]);
    }
}

/// Picked, then scrolled out of view, where it got a reply: what counts is what it showed as it was picked. In
/// view, the reply is on the screen.
#[test]
fn a_picked_row_out_of_view_is_as_it_was_picked() {
    let key = Key::new("acct-1", "done");
    for (visible, both, seen) in [(0..2, true, 60_000), (9..12, true, 0), (9..12, false, 0)] {
        let mut mail = listed("b-inbox", "folders");
        land_two(&mut mail, 1);
        mail.last_now = 1.0;
        let row = mail.shown(&key).expect("its row").facts.date;
        mail.toggle_pick(key.clone());
        if both {
            mail.toggle_pick(Key::new("acct-1", "second"));
        }
        if let Some(s) = mail.list.summary_mut(&key) {
            (s.facts.date, s.facts.messages) = (row + 60_000, s.facts.messages + 1);
        }
        mail.visible = visible;
        let picked = std::mem::take(&mut mail.picked);
        mail.bulk_keys(pick::Bulk::Archive, picked, 5.0, &mut Effects::new());
        let (_, _, told) = sends(&mut mail).expect("sent");
        assert_eq!(told.iter().find(|s| s.key == key).map(|s| s.date_ms - row), Some(seen), "both {both}");
    }
}

/// A move on labels is two changes. What got a reply before the second one is back too, though its row went with the
/// first; and one on its own says what was seen in both halves.
#[test]
fn a_reply_between_the_halves_of_a_move_brings_its_row_back() {
    let second = Key::new("acct-1", "second");
    let mut mail = listed("b-inbox", "labels");
    mail.dir.accounts[0].write_rights.labels = vec!["b-work".into()];
    land_two(&mut mail, 1);
    mail.last_now = 1.0;
    mail.bulk_keys(pick::Bulk::Move("b-work".into()), vec![Key::new("acct-1", "done"), second.clone()], 1.0, &mut Effects::new());
    assert!(here(&mail).is_empty());
    let (label, _, seen) = sends(&mut mail).expect("the label");
    assert_eq!(seen.iter().map(|s| s.stays).collect::<Vec<_>>(), [false, false]);
    let _ = mail.answer(label, Ok(Answer::Bulk { op: 41, conversations: 2, left: Vec::new() }), 1.0);
    let (off, ..) = sends(&mut mail).expect("out of the inbox");
    let _ = mail.answer(off, Ok(Answer::Bulk { op: 42, conversations: 1, left: vec![second] }), 1.0);
    land_two(&mut mail, 1);
    assert_eq!(here(&mail), ["second"]);

    // They have the label already, so the first half changes nothing: the second goes all the same.
    let mut mail = listed("b-inbox", "labels");
    mail.dir.accounts[0].write_rights.labels = vec!["b-work".into()];
    land_two(&mut mail, 1);
    mail.last_now = 1.0;
    mail.bulk_keys(pick::Bulk::Move("b-work".into()), vec![Key::new("acct-1", "done"), Key::new("acct-1", "second")], 1.0, &mut Effects::new());
    let (label, ..) = sends(&mut mail).expect("the label");
    let _ = mail.answer(label, Ok(Answer::NoChange), 1.0);
    let (off, ..) = sends(&mut mail).expect("out of the inbox");
    assert!(matches!(off, Req::ActAll { action: MailAction::Archive, .. }));
    let _ = mail.answer(off, Ok(Answer::Bulk { op: 42, conversations: 1, left: vec![Key::new("acct-1", "second")] }), 1.0);
    land_two(&mut mail, 1);
    assert_eq!(here(&mail), ["second"]);

    let mut mail = listed("b-inbox", "labels");
    mail.dir.accounts[0].write_rights.labels = vec!["b-work".into()];
    mail.bulk_keys(pick::Bulk::Move("b-work".into()), vec![Key::new("acct-1", "done")], 1.0, &mut Effects::new());
    assert_eq!(mail.acts.iter().map(|a| a.seen.iter().map(|s| s.stays).collect::<Vec<_>>()).collect::<Vec<_>>(), [[false], [false]]);
}

/// The count stays right where words follow it, too, and written with its comma or without.
#[test]
fn what_stayed_is_counted_right_before_other_words() {
    for said in ["Marked done: 1,200", "Marked done: 1200"] {
        assert_eq!(crate::words::some_came(said, 1_200, 1_100), "Marked done: 1,100 of 1,200 \u{b7} 100 have new mail, so they stay");
    }
    let second = Key::new("acct-1", "second");
    for (said, then) in [
        ("Marked done: 2 \u{b7} they stay here", "Marked done: 1 of 2 \u{b7} they stay here \u{b7} 1 has new mail, so it stays"),
        ("Marked done: 2. Kept: \u{201c}Tickets\u{201d}.", "Marked done: 1 of 2. Kept: \u{201c}Tickets\u{201d}. 1 has new mail, so it stays."),
        ("Deleted 2", "Deleted 1 of 2 \u{b7} 1 has new mail, so it stays"),
    ] {
        let mut mail = done_on(true);
        if let Notice::Shown { text, .. } = &mut mail.notice {
            said.clone_into(text);
        }
        if let Some(u) = mail.history.last_mut() {
            said.clone_into(&mut u.text);
        }
        let (req, ..) = sends(&mut mail).expect("sent");
        let _ = mail.answer(req, Ok(Answer::Bulk { op: 41, conversations: 1, left: vec![second.clone()] }), 1.0);
        assert!(matches!(mail.notice(), Notice::Shown { text, .. } if text == then), "{:?}", mail.notice());
        assert_eq!(mail.history.last().map(|u| u.text.as_str()), Some(then));
    }
}

/// A reply came while the change was tried: with every try goes what the person saw, the engine leaves that one
/// alone, its row is back, and what is said counts right.
#[test]
fn what_got_a_reply_while_it_was_tried_is_back_and_said() {
    let refused = || Fault::Provider(inbox_api::ProviderFailure::local(FailureKind::InvalidRequest, "cameMeanwhile"));
    let second = Key::new("acct-1", "second");
    let text = |mail: &Mail| if let Notice::Shown { text, .. } = mail.notice() { text.clone() } else { String::new() };
    let named = crate::words::came_in(&hit("done", &[]).row.facts.subject);
    for (both, answer, back, said) in [
        // (They are on the next one by now, so it's named.)
        (false, Err(refused()), vec!["done", "second"], named.as_str()),
        (true, Err(refused()), vec!["done", "second"], crate::words::CAME_IN_ALL),
        (true, Ok(Answer::Bulk { op: 41, conversations: 1, left: vec![second] }), vec!["second"], "Marked done: 1 of 2 \u{b7} 1 has new mail, so it stays"),
    ] {
        let mut mail = done_on(both);
        let (req, _, seen) = sends(&mut mail).expect("sent");
        let saw: Vec<(&str, Option<usize>)> = seen.iter().map(|s| (s.key.id.as_str(), s.messages)).collect();
        let one = Some(hit("done", &[]).row.facts.messages);
        assert_eq!(saw, if both { vec![("done", one), ("second", one)] } else { vec![("done", one)] });
        let _ = mail.answer(req, Err(Fault::Stale), 1.0);
        news(&mut mail, 2);
        let (req, _, again) = sends(&mut mail).expect("sent again");
        assert_eq!(again, seen, "what they saw then");
        let some = answer.is_ok();
        let _ = mail.answer(req, answer, 1.0);
        land_two(&mut mail, 2);
        assert_eq!((here(&mail), text(&mail).as_str(), mail.can_undo()), (back, said, some));
    }
}

/// Nothing changed for several picked in the list itself: they're back, though the engine hasn't moved on.
#[test]
fn several_that_did_not_change_are_back_in_the_list() {
    let mut mail = done_on(true);
    let (req, revision, _) = sends(&mut mail).expect("sent");
    assert!(here(&mail).is_empty());
    let _ = mail.answer(req, Ok(Answer::NoChange), 1.0);
    land_two(&mut mail, revision);
    assert_eq!(here(&mail), ["done", "second"]);
}
