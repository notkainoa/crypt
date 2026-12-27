//! What becomes of the emails an account was sending as it is removed: one that hadn't left is in Drafts
//! with those that waited, and one that may have left is named. It went without a word before.

use super::quiet_rounds::Ran;
use super::*;
use crate::compose::{Fields, now_ms};

/// An email the engine has; `claimed`: and says that it is on its way.
fn sending(app: &mut App, subject: &str, op: i64, claimed: bool, sent_ms: i64) -> crate::compose::Draft {
    let outbox = &mut app.composer.outbox;
    let d = outbox.begin("work", false, Mode::New, None, None, Fields { subject: subject.into(), ..Fields::default() });
    outbox.send(&d.id, sent_ms);
    outbox.on_its_way(&d.id, op, claimed);
    d
}
fn said(app: &App) -> &str {
    match app.mail.notice() {
        crate::mail::Notice::Shown { text, .. } => text,
        crate::mail::Notice::None => "",
    }
}
/// The drafts of an account, and whether each says that it may have gone.
fn drafts(app: &App, account: &str) -> Vec<(String, bool)> {
    app.composer.outbox.drafts().iter().filter(|d| d.account == account).map(|d| (d.fields.subject.clone(), d.went)).collect()
}
/// The engine's answer to Undo: the draft, and whether an earlier try of it may have gone.
fn back(went: bool) -> Result<Answer, Fault> {
    let draft = serde_json::json!({ "id": "x", "account": "work", "revision": 1, "mode": "New", "thread": null, "parent_id": null, "refs": [], "went": went.then_some(""),
        "fields": { "to": [], "cc": [], "bcc": [], "subject": "", "body": "" } });
    Ok(Answer::Draft(serde_json::from_value(draft).expect("a draft")))
}
fn answer(app: &mut App, d: crate::compose::Draft, said: Result<Answer, Fault>) {
    app.account_answer(Pending::TakenBack(Box::new(d)), 1, said);
}

#[test]
fn an_email_on_its_way_is_kept_or_named() {
    let mut ran = Ran::new("removed-sending", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    let now = now_ms();
    for (subject, op) in [("Dinner", 1), ("Keys", 2), ("Lease", 3)] {
        sending(app, subject, op, true, now);
    }
    let (sending, left) = app.composer.outbox.take_sending("work", now);
    assert_eq!((sending.iter().map(|s| (s.op, s.may_have_begun)).collect::<Vec<_>>(), left.len()), (vec![(Some(1), true), (Some(2), true), (Some(3), true)], 0));
    app.accounts.removing.push("work".into());
    let mut of = sending.into_iter().map(|s| s.draft);
    // Nothing of the first was out, the second was too late, and the third was sent a second time.
    answer(app, of.next().expect("Dinner"), back(false));
    answer(app, of.next().expect("Keys"), Err(Fault::Stale));
    answer(app, of.next().expect("Lease"), back(true));
    app.account_left("work", 1.0);
    assert_eq!(said(app), "Removed work. What it hadn't sent is in Drafts. 2 emails may already have been sent.");
    assert_eq!(drafts(app, "home"), [("Dinner".to_owned(), false), ("Lease".to_owned(), true)]);
}

/// Removed by another program: nobody asked the service. One whose time hadn't come wasn't sent; one on
/// its way is kept and says that it may have been.
#[test]
fn an_account_removed_elsewhere_names_what_may_have_gone() {
    let mut ran = Ran::new("removed-elsewhere", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    sending(app, "Keys", 1, true, now_ms());
    sending(app, "Dinner", 2, false, now_ms());
    app.account_left("work", 1.0);
    assert_eq!(said(app), "Removed work. What it hadn't sent is in Drafts. “Keys” may already have been sent.");
    assert_eq!(drafts(app, "home"), [("Keys".to_owned(), true), ("Dinner".to_owned(), false)]);
}

/// The removal is refused: the account is still here, and what was taken back won't go by itself.
#[test]
fn a_removal_that_fails_says_what_was_taken_back() {
    let mut ran = Ran::new("removed-not", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    app.step(Event::OpenSettings);
    app.accounts.detail = Some("work".into());
    for (answered, kept) in [(back(false), true), (Err(Fault::Stale), false)] {
        sending(app, "Dinner", 1, true, now_ms());
        let (mut sending, _) = app.composer.outbox.take_sending("work", now_ms());
        app.accounts.removing.push("work".into());
        answer(app, sending.remove(0).draft, answered);
        app.account_answer(Pending::Remove("work".into()), 2, Err(Fault::Credentials));
        let (_, line) = app.accounts.not_done.take().expect("on its page");
        assert!(line.starts_with(crate::words::NOT_REMOVED), "{line}");
        assert_eq!(line.ends_with(crate::words::TAKEN_BACK_IN_DRAFTS), kept, "{line}");
        assert!(app.unsent.is_empty() && app.may_have_left.is_empty() && app.accounts.removing.is_empty());
        assert_eq!(drafts(app, "work").len(), 1, "back in its drafts, once");
    }
}

/// What the engine couldn't be asked for, or hasn't said yet that it has, still goes: the account stays,
/// and nothing is said to be in Drafts. (It was said, and the email was sent.)
#[test]
fn nothing_is_called_unsent_that_nobody_could_ask_back() {
    for op in [Some(1), None] {
        let mut ran = Ran::new("removed-unasked", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        app.step(Event::OpenSettings);
        app.accounts.detail = Some("work".into());
        let d = sending(app, "Dinner", 1, false, now_ms());
        app.composer.outbox.on_its_way(&d.id, op, false);
        app.composer.outbox.take_queue();
        app.accounts.held_remove = Some(("work".into(), Instant::now()));
        // (Nothing takes requests here, as when too many wait already.)
        app.remove_held();
        let (_, line) = app.accounts.not_done.take().expect("on its page");
        assert!(line.starts_with(crate::words::NOT_REMOVED) && !line.contains("in Drafts"), "{line}");
        assert_eq!(drafts(app, "work"), []);
        assert!(app.accounts.removing.is_empty() && app.unsent.is_empty());
        // Still on its way here, or asked for anew.
        let listed = app.composer.outbox.take_queue().iter().any(|(c, _)| matches!(c, Command::ListOutgoing(a) if a == "work"));
        assert_eq!((app.composer.outbox.sending_id(&d.id).is_some(), listed), (op.is_none(), op.is_some()));
    }
}

/// One is with the engine, and one written after it only here. With no room for requests the account
/// stays, and the second is in its drafts. (It was gone, without a word.)
#[test]
fn an_email_only_the_window_has_is_never_lost() {
    let mut ran = Ran::new("removed-only-here", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    app.step(Event::OpenSettings);
    app.accounts.detail = Some("work".into());
    sending(app, "Dinner", 1, false, now_ms());
    let outbox = &mut app.composer.outbox;
    let d = outbox.begin("work", false, Mode::New, None, None, Fields { subject: "Lease".into(), ..Fields::default() });
    outbox.send(&d.id, now_ms());
    app.accounts.held_remove = Some(("work".into(), Instant::now()));
    app.remove_held();
    let (_, line) = app.accounts.not_done.take().expect("on its page");
    assert!(line.ends_with(crate::words::TAKEN_BACK_IN_DRAFTS), "{line}");
    assert_eq!(drafts(app, "work"), [("Lease".to_owned(), false)]);
}

/// Nobody keeps what waits to be sent where it's the only account: the question says so, and how many.
#[test]
fn the_question_says_what_would_be_deleted_unsent() {
    for (accounts, waiting, said) in [
        (&[("work", "imap")][..], 0, None),
        (&[("work", "imap")][..], 1, Some("1 email that hasn't been sent yet will be deleted with it.")),
        (&[("work", "imap")][..], 2, Some("2 emails that haven't been sent yet will be deleted with it.")),
        (&[("work", "imap"), ("home", "imap")][..], 2, None),
    ] {
        let mut ran = Ran::new("removed-last", accounts);
        for n in 0..waiting {
            sending(&mut ran.app, "Dinner", 1 + n, false, now_ms());
        }
        let app = &mut ran.app;
        app.accounts.confirm_unsent = app.unsent_with("work");
        let question = crate::words::removes(false, app.accounts.confirm_unsent, &[]);
        let plain = "Removes its mail, drafts and sign-in from this Aplos Mail service. Mail at your provider stays there.";
        assert_eq!(question, said.map_or(plain.to_owned(), |s| format!("{plain} {s}")));
    }
}

/// Some were asked back, and then the removal itself couldn't be asked for: it's said once those are
/// answered for, with what became of them.
#[test]
fn a_removal_that_never_began_waits_for_what_was_asked_back() {
    let mut ran = Ran::new("removed-half", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    app.step(Event::OpenSettings);
    app.accounts.detail = Some("work".into());
    for (subject, op) in [("Dinner", 1), ("Lunch", 2)] {
        sending(app, subject, op, false, now_ms());
    }
    let (sending, _) = app.composer.outbox.take_sending("work", now_ms());
    app.accounts.removing.push("work".into());
    (app.asked_back, app.not_begun) = (2, Some(("work".into(), Fault::Closed)));
    let mut of = sending.into_iter().map(|s| s.draft);
    answer(app, of.next().expect("Dinner"), back(false));
    assert!(app.accounts.not_done.is_none() && !app.accounts.removing.is_empty(), "one is still to be answered for");
    // (An answer to an invitation: it's gone, and no draft.)
    answer(app, of.next().expect("Lunch"), Ok(Answer::Undone));
    let (_, line) = app.accounts.not_done.take().expect("on its page");
    assert!(line.ends_with(&format!("{} {}", crate::words::TAKEN_BACK_IN_DRAFTS, crate::words::ANSWER_NOT_SENT)), "{line}");
    assert_eq!(drafts(app, "work"), [("Dinner".to_owned(), false)]);
    assert!(app.accounts.removing.is_empty());
}

/// Undo is asked of the engine for as long as an email is only on its way: its Undo in Sent did nothing.
#[test]
fn undo_is_asked_past_the_ten_seconds() {
    let mut ran = Ran::new("undo-later", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    let long_ago = now_ms() - 15_000;
    let d = sending(app, "Dinner", 7, true, long_ago);
    let out = app.composer.outbox.sending_id(&d.id).expect("on its way");
    app.composer.outbox.take_queue();
    for pressed in 1..=2 {
        assert!(app.composer.outbox.undo_send(out, now_ms()).is_none());
        let asked = app.composer.outbox.take_queue().into_iter().filter(|(c, _)| matches!(c, Command::UndoSend(7))).count();
        assert_eq!(asked, usize::from(pressed == 1), "pressed {pressed} times");
    }
}

#[test]
fn what_is_said_of_a_removed_account() {
    use crate::words::account_removed;
    assert_eq!(account_removed("Work", false, false, &[]), "Removed Work");
    assert_eq!(account_removed("Work", true, false, &[]), "Removed Work. What it hadn't sent is in Drafts.");
    assert_eq!(account_removed("Work", true, true, &[]), "Removed Work. What it hadn't sent is in Drafts. An answer to an invitation wasn't sent.");
    assert_eq!(account_removed("Work", false, false, &["Keys"]), "Removed Work. “Keys” may already have been sent.");
}

/// Exhaustive contract for every `SendState` when its account is removed:
/// - `Held` / `Waiting` / `Scheduled`: counted in `unsent_of`; taken back via `UndoSend` and moved
///   to a remaining account's Drafts (`went: false` unless already sent/begun); warned by count
///   when removing the last account.
/// - `NotFound` (`unconfirmed`) / `Unclear` (`uncertain`) / `Maybe` (`MaybeSentElsewhere`): NOT
///   asked back with `UndoSend`; moved to a remaining account's Drafts with `went: true` (so Send
///   asks first) AND named in the removal notice as "may already have been sent"; when removing
///   the last account, the confirmation question warns and names each one; if removal fails, left
///   to `ListOutgoing` without duplicating into Drafts.
/// - `Relayed`: handed to another Mac; cannot be taken back here, named in "may already have been
///   sent", not duplicated into Drafts.
/// - `Sent`: already confirmed delivered; ignored (neither moved nor named).
/// - `Failed`: already refused and recovering to ordinary Drafts; ignored (neither moved nor named).
#[test]
fn every_send_state_on_account_removal() {
    use crate::compose::SendState;

    let all_states = [
        SendState::Held { due_ms: now_ms() + 60_000 },
        SendState::Waiting,
        SendState::Scheduled { at_ms: now_ms() + 3_600_000 },
        SendState::NotFound,
        SendState::Unclear,
        SendState::Maybe,
        SendState::Relayed { mac: "Mac Studio".into() },
        SendState::Sent,
        SendState::Failed("Mailbox full".into()),
    ];

    let outgoing_json = |id: i64, draft_id: &str, subject: &str, state: &str, due_ms: i64, failure: serde_json::Value| -> inbox_api::Outgoing {
        serde_json::from_value(serde_json::json!({
            "waiting": null, "progress": null,
            "scheduled_ms": (state == "scheduled").then_some(due_ms),
            "released_ms": null, "remote_entry": null,
            "failure": failure, "conversation": null,
            "draft": {
                "server": "Local", "other_version": null, "quote": "", "from": "me@work.test", "id": draft_id, "account": "work",
                "revision": 1, "mode": "New",
                "fields": { "to": ["cat@mail.test"], "cc": [], "bcc": [], "subject": subject, "body": format!("Body for {subject}") },
                "thread": null, "parent_id": null, "refs": [], "attachments": []
            },
            "sender": "me@work.test", "id": id, "account": "work", "state": state, "due_ms": due_ms, "mid": format!("m{id}@work.test"),
            "filing": "none", "check_to": null, "reply": false, "confirmed": false
        }))
        .expect("outgoing")
    };

    // 1. Exhaustive match over every SendState variant so adding a new variant requires deciding
    //    its removal behavior here.
    let now = now_ms();
    for (idx, st) in all_states.iter().enumerate() {
        let mut ran = Ran::new(&format!("remove-state-{idx}"), &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        let subj = format!("State {idx}");
        let op = 100 + idx as i64;
        let (expect_unsent, expect_unsure, expect_draft, expect_named) = match st {
            SendState::Held { due_ms } => {
                app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
                    outgoing_json(op, &format!("d-{idx}"), &subj, "held", *due_ms, serde_json::Value::Null),
                ])), now);
                (1, false, Some(false), false)
            }
            SendState::Waiting => {
                app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
                    outgoing_json(op, &format!("d-{idx}"), &subj, "held", now - 60_000, serde_json::Value::Null),
                ])), now);
                (1, false, Some(true), true)
            }
            SendState::Scheduled { at_ms } => {
                app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
                    outgoing_json(op, &format!("d-{idx}"), &subj, "scheduled", *at_ms, serde_json::Value::Null),
                ])), now);
                (1, false, Some(false), false)
            }
            SendState::NotFound => {
                app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
                    outgoing_json(op, &format!("d-{idx}"), &subj, "unconfirmed", 0, serde_json::Value::Null),
                ])), now);
                (0, true, Some(true), true)
            }
            SendState::Unclear => {
                app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
                    outgoing_json(op, &format!("d-{idx}"), &subj, "uncertain", 0, serde_json::Value::Null),
                ])), now);
                (0, true, Some(true), true)
            }
            SendState::Maybe => {
                app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
                    outgoing_json(op, &format!("d-{idx}"), &subj, "rejected", 0, serde_json::json!({ "MaybeSentElsewhere": { "entry": null } })),
                ])), now);
                (0, true, Some(true), true)
            }
            SendState::Relayed { .. } => {
                app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
                    outgoing_json(op, &format!("d-{idx}"), &subj, "relayed", 0, serde_json::Value::Null),
                ])), now);
                (0, false, None, true)
            }
            SendState::Sent => {
                let d = sending(app, &subj, op, false, now);
                let out = app.composer.outbox.sending_id(&d.id).expect("sending");
                app.composer.outbox.answer(crate::compose::Ask::Poll { out }, Ok(Answer::Submission(
                    outgoing_json(op, &d.id, &subj, "accepted", 0, serde_json::Value::Null),
                )), now);
                (0, false, None, false)
            }
            SendState::Failed(_) => {
                let d = sending(app, &subj, op, false, now);
                let out = app.composer.outbox.sending_id(&d.id).expect("sending");
                app.composer.outbox.answer(crate::compose::Ask::Poll { out }, Ok(Answer::Submission(
                    outgoing_json(op, &d.id, &subj, "rejected", 0, serde_json::json!("MessageTooLarge")),
                )), now);
                (0, false, None, false)
            }
        };
        assert_eq!(app.composer.outbox.unsent_of("work"), expect_unsent, "unsent_of for {st:?}");
        assert_eq!(app.composer.outbox.unsure_of("work").contains(&subj), expect_unsure, "unsure_of for {st:?}");
        app.account_left("work", 1.0);
        let expected_drafts = expect_draft.map(|went| vec![(subj.clone(), went)]).unwrap_or_default();
        assert_eq!(drafts(app, "home"), expected_drafts, "remaining account drafts for {st:?}");
        assert_eq!(
            said(app).contains(&format!("“{subj}” may already have been sent.")),
            expect_named,
            "notice for {st:?}: {}",
            said(app)
        );
    }

    // 2. Full remove_held flow with both NotFound (`unconfirmed`) and Scheduled: NotFound is not
    //    UndoSend'd (stays in unsure_left), Scheduled is taken back, both end up in `home` Drafts
    //    (NotFound with went=true), and the notice names the unconfirmed email.
    {
        let mut ran = Ran::new("remove-held-unconfirmed", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
            outgoing_json(91, "d-unconf", "Ana uncertain contract", "unconfirmed", 0, serde_json::Value::Null),
            outgoing_json(92, "d-sched", "Ana scheduled unsent", "scheduled", now + 3_600_000, serde_json::Value::Null),
        ])), now);
        let (sending, left) = app.composer.outbox.take_sending("work", now);
        assert!(left.is_empty());
        assert_eq!(sending.len(), 2);
        let unconf = sending.iter().find(|s| s.draft.id == "d-unconf").expect("unconfirmed");
        assert!(unconf.in_doubt && unconf.op.is_none() && unconf.draft.went);
        let sched = sending.iter().find(|s| s.draft.id == "d-sched").expect("scheduled");
        assert!(!sched.in_doubt && sched.op == Some(92) && !sched.draft.went);

        app.accounts.removing.push("work".into());
        app.unsure_left.push(unconf.draft.clone());
        answer(app, sched.draft.clone(), back(false));
        app.account_left("work", 2.0);
        let mut got = drafts(app, "home");
        got.sort();
        assert_eq!(
            got,
            vec![
                ("Ana scheduled unsent".to_owned(), false),
                ("Ana uncertain contract".to_owned(), true),
            ]
        );
        assert_eq!(
            said(app),
            "Removed work. What it hadn't sent is in Drafts. “Ana uncertain contract” may already have been sent."
        );
    }

    // 3. When removal fails (`not_removed`), an in-doubt (`NotFound`) email is NOT duplicated into
    //    Drafts (ListOutgoing brings it back as outgoing).
    {
        let mut ran = Ran::new("remove-fail-unconfirmed", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        app.step(Event::OpenSettings);
        app.accounts.detail = Some("work".into());
        app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
            outgoing_json(93, "d-unconf-fail", "Ana uncertain contract", "unconfirmed", 0, serde_json::Value::Null),
        ])), now);
        let (sending, _) = app.composer.outbox.take_sending("work", now);
        app.accounts.removing.push("work".into());
        app.unsure_left.push(sending[0].draft.clone());
        app.account_answer(Pending::Remove("work".into()), 2, Err(Fault::Credentials));
        assert!(app.unsure_left.is_empty());
        assert!(drafts(app, "work").is_empty(), "failed removal must not duplicate unconfirmed send as a draft");
        let (_, line) = app.accounts.not_done.take().expect("on its page");
        assert!(line.starts_with(crate::words::NOT_REMOVED) && !line.contains("in Drafts"), "{line}");
    }

    // 4. When NO other account is left, the question before removing warns and names the
    //    unconfirmed (`NotFound`) email, and the notice after removing names it too.
    {
        let mut ran = Ran::new("remove-last-unconfirmed", &[("work", "imap")]);
        let app = &mut ran.app;
        app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![
            outgoing_json(94, "d-unconf-last", "Ana uncertain contract", "unconfirmed", 0, serde_json::Value::Null),
        ])), now);
        app.accounts.confirm_unsent = app.unsent_with("work");
        app.accounts.confirm_unsure = app.unsure_with("work");
        let unsure: Vec<&str> = app.accounts.confirm_unsure.iter().map(String::as_str).collect();
        let question = crate::words::removes(false, app.accounts.confirm_unsent, &unsure);
        assert_eq!(
            question,
            "Removes its mail, drafts and sign-in from this Aplos Mail service. Mail at your provider stays there. “Ana uncertain contract” may not have been sent and will be deleted with it."
        );
        app.account_left("work", 2.0);
        assert_eq!(
            said(app),
            "Removed work. “Ana uncertain contract” may already have been sent."
        );
    }
}

/// When removing an account fails (locked keychain) or succeeds, newer
/// words typed on this Mac in a draft another device holds, scheduled, or has in doubt detach
/// into drafts of their own (new id, `went = true`, no `sending_elsewhere`), keeping `went = true`
/// even before `ListOutgoing` returns (or offline) while the phone's sends stand cleanly in outgoing.
#[test]
fn failed_removal_and_late_undo_keep_words_typed_here_on_elsewhere_draft() {
    let now = now_ms();
    let make_sub = |id: i64, draft_id: &str, subject: &str, state: &str, due_ms: i64, failure: serde_json::Value| -> inbox_api::Outgoing {
        serde_json::from_value(serde_json::json!({
            "waiting": null, "progress": null,
            "scheduled_ms": (state == "scheduled").then_some(due_ms),
            "released_ms": null, "remote_entry": null,
            "failure": failure, "conversation": null,
            "draft": {
                "server": "Local", "other_version": null, "quote": "", "from": "me@work.test", "id": draft_id, "account": "work",
                "revision": 1, "mode": "New",
                "fields": { "to": ["cat@mail.test"], "cc": [], "bcc": [], "subject": subject, "body": "Phone words" },
                "thread": null, "parent_id": null, "refs": [], "attachments": []
            },
            "sender": "me@work.test", "id": id, "account": "work", "state": state, "due_ms": due_ms, "mid": format!("m{id}@work.test"),
            "filing": "none", "check_to": null, "reply": false, "confirmed": false
        }))
        .expect("outgoing")
    };

    // 1. Failed removal (locked keychain / offline) with elsewhere Maybe, Scheduled, and Sending
    //    drafts that all have newer words typed on this Mac: each detaches with a new id,
    //    `went = true` BEFORE ListOutgoing even returns, visible in `waiting_rows`, and never
    //    collides when ListOutgoing brings the phone's sends back into `outgoing`.
    {
        let mut ran = Ran::new("remove-fail-typed-here", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        app.step(Event::OpenSettings);
        app.accounts.detail = Some("work".into());
        let maybe = make_sub(201, "d-typed-maybe", "Typed maybe", "rejected", 0, serde_json::json!({ "MaybeSentElsewhere": { "entry": null } }));
        let sched = make_sub(202, "d-typed-sched", "Typed sched", "scheduled", now + 3_600_000, serde_json::Value::Null);
        let held = make_sub(203, "d-typed-held", "Typed held", "held", now + 5_000, serde_json::Value::Null);
        for (s, body) in [
            (&maybe, "Newer Mac words on maybe"),
            (&sched, "Newer Mac words on sched"),
            (&held, "Newer Mac words on held"),
        ] {
            app.composer.outbox.answer(crate::compose::Ask::Get, Ok(Answer::Draft(s.draft.clone())), now);
            let mut local = app.composer.outbox.draft(&s.draft.id).unwrap().clone();
            local.fields.body = body.into();
            app.composer.outbox.save(&mut local);
            let _ = app.composer.outbox.take_queue();
            app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(Answer::Submission(s.clone())), now);
        }
        app.accounts.held_remove = Some(("work".into(), Instant::now()));
        app.remove_held();
        if !app.accounts.removing.is_empty() {
            app.account_answer(Pending::Remove("work".into()), 2, Err(Fault::Credentials));
        }

        // BEFORE ListOutgoing returns (e.g. offline): all 3 detached drafts already sit in `drafts`
        // with new ids, `went = true`, no `sending_elsewhere`, and show in `waiting_rows`.
        // Nothing was actually taken back from the engine, so the failure text must NOT say
        // "What was taken back before it was sent is in Drafts."
        let not_done_text = app.accounts.not_done.as_ref().map(|(_, s)| s.as_str()).unwrap_or("");
        assert!(
            !not_done_text.contains(crate::words::TAKEN_BACK_IN_DRAFTS),
            "failed removal with only detached drafts must not falsely say anything was taken back: {not_done_text}"
        );
        assert_eq!(app.composer.outbox.waiting_rows().len(), 3);
        for (old_id, body) in [
            ("d-typed-maybe", "Newer Mac words on maybe"),
            ("d-typed-sched", "Newer Mac words on sched"),
            ("d-typed-held", "Newer Mac words on held"),
        ] {
            let kept = app.composer.outbox.drafts().iter().find(|d| d.fields.body == body).expect(body);
            assert_ne!(kept.id, old_id, "detached draft must have a new id");
            assert!(kept.went, "failed removal must keep went=true even before ListOutgoing returns");
            assert!(app.composer.outbox.sending_elsewhere(&kept.id).is_none());
        }

        // Once ListOutgoing returns, the phone's submissions adopt cleanly into `outgoing` with
        // no id collision, and our newer Mac words remain untouched in `drafts`.
        app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![maybe, sched, held])), now);
        assert_eq!(app.composer.outbox.outgoing.len(), 3, "phone's 3 sends stand cleanly in outgoing");
        for body in ["Newer Mac words on maybe", "Newer Mac words on sched", "Newer Mac words on held"] {
            assert!(app.composer.outbox.drafts().iter().any(|d| d.fields.body == body && d.went));
        }
    }

    // 2. Successful removal of an account with a held elsewhere draft that has newer Mac words:
    //    detaches into `home`'s Drafts marked `went=true` and named, without sending UndoSend.
    {
        let mut ran = Ran::new("remove-ok-typed-here", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        let held = make_sub(204, "d-typed-held-ok", "Typed held", "held", now + 5_000, serde_json::Value::Null);
        app.composer.outbox.answer(crate::compose::Ask::Get, Ok(Answer::Draft(held.draft.clone())), now);
        let mut local = app.composer.outbox.draft("d-typed-held-ok").unwrap().clone();
        local.fields.body = "Newer Mac words while held".into();
        app.composer.outbox.save(&mut local);
        let _ = app.composer.outbox.take_queue();
        app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(Answer::Submission(held)), now);

        app.account_left("work", 2.0);
        let kept = app.composer.outbox.drafts().iter().find(|d| d.account == "home" && d.fields.subject == "Typed held").expect("typed-here draft must move to home");
        assert!(kept.went, "detached draft on remaining account must be marked went=true");
        assert_eq!(kept.fields.body, "Newer Mac words while held");
        assert!(said(app).contains("“Typed held” may already have been sent."), "{}", said(app));
    }
}

/// An elsewhere send whose submission id isn't known yet (`sid == 0`, so `op == None`)
/// detaches with `went = true` and a new id, never as plainly unsent.
#[test]
fn elsewhere_send_with_unknown_submission_id_keeps_went_and_is_named() {
    let mut ran = Ran::new("remove-unknown-sid", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    let now = now_ms();
    let held: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@work.test", "id": "d-sid0", "account": "work",
            "revision": 1, "mode": "New",
            "fields": { "to": ["cat@mail.test"], "cc": [], "bcc": [], "subject": "Unknown sid email", "body": "Words" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@work.test", "id": 0, "account": "work", "state": "held", "due_ms": now + 5_000, "mid": "m0@work.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("held");
    app.composer.outbox.answer(crate::compose::Ask::Get, Ok(Answer::Draft(held.draft.clone())), now);
    let mut local = app.composer.outbox.draft("d-sid0").unwrap().clone();
    local.fields.body = "Words with unknown sid".into();
    app.composer.outbox.save(&mut local);
    let _ = app.composer.outbox.take_queue();
    app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(Answer::Submission(held)), now);

    app.accounts.held_remove = Some(("work".into(), Instant::now()));
    app.remove_held();
    let restored = app
        .composer
        .outbox
        .drafts()
        .iter()
        .find(|d| d.fields.body == "Words with unknown sid")
        .expect("detached draft restored after failed remove");
    assert_ne!(restored.id, "d-sid0");
    assert!(restored.went, "remove_held must mark detached draft went=true");
}

/// An invitation answer in doubt (`NotFound`) when the account is removed externally must
/// be named as "may already have been sent", NOT called "An answer to an invitation wasn't sent."
#[test]
fn in_doubt_invitation_answer_on_external_removal_is_named_not_unsent() {
    let mut ran = Ran::new("remove-answer-in-doubt", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    let now = now_ms();
    app.composer.outbox.mark_answer(301, "invite-msg-1".into(), "Accepting");
    let unconf: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@work.test", "id": "d-ans-301", "account": "work",
            "revision": 1, "mode": "New",
            "fields": { "to": ["host@mail.test"], "cc": [], "bcc": [], "subject": "Accepted: Team lunch", "body": "" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@work.test", "id": 301, "account": "work", "state": "unconfirmed", "due_ms": 0, "mid": "m301@work.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("unconfirmed answer");
    app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![unconf])), now);
    app.account_left("work", 2.0);
    assert!(drafts(app, "home").is_empty(), "invitation answer must never become a draft");
    assert_eq!(
        said(app),
        "Removed work. “Accepted: Team lunch” may already have been sent."
    );
}

/// Removing an account while Settings stays open shows the summary right inside
/// Settings › Accounts AND keeps the waiting notice alive past closing Settings (via `CloseOverlay`
/// / `Event::Back`) instead of setting `due = 0.0 + secs` and losing it on the next Tick.
#[test]
fn account_removed_while_settings_open_shows_in_settings_and_survives_closing_settings() {
    let now = now_ms();
    let unconf: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@work.test", "id": "d-settings-unconf", "account": "work",
            "revision": 1, "mode": "New",
            "fields": { "to": ["cat@mail.test"], "cc": [], "bcc": [], "subject": "Ana uncertain contract", "body": "Terms" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@work.test", "id": 401, "account": "work", "state": "unconfirmed", "due_ms": 0, "mid": "m401@work.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("unconfirmed");

    for close_event in [Event::CloseOverlay, Event::Back] {
        let mut ran = Ran::new("remove-settings-open", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![unconf.clone()])), now);

        // Open Settings and advance the real clock past NOTICE_SECS * 2 (simulating the 8s hold).
        let _ = app.mail.step(Event::OpenSettings, 20.0);
        app.accounts.detail = Some("work".into());
        app.account_left("work", 20.0);

        let expected = "Removed work. What it hadn't sent is in Drafts. “Ana uncertain contract” may already have been sent.";
        assert_eq!(
            app.accounts.removed_note.as_deref(),
            Some(expected),
            "while Settings stays open, the removal summary must appear in Settings"
        );
        assert!(app.accounts.detail.is_none(), "removed account's detail page must close back to Accounts");

        // Close Settings (using App::step -> send_quiet path, which used to pass now = 0.0!)
        // and tick at 20.1s: the waiting notice must appear and NOT be expired immediately.
        app.step(close_event);
        let _ = app.mail.step(Event::Tick, 20.1);
        assert_eq!(
            said(app),
            expected,
            "closing Settings must show the waiting removal notice at real `now` instead of expiring it at 0.0"
        );
    }
}

/// "Sign in again" for an email that came back goes when its reason does: with the account, up or waiting
/// under Settings, or as it is signed in. Another account's gives way to what became of the removed one's
/// emails. (It held that sentence back, behind a button for an account that was gone.)
#[test]
fn sign_in_again_goes_with_its_reason() {
    let came_back = |app: &mut App, account: &str| {
        let d = app.composer.outbox.begin(account, false, Mode::New, None, None, Fields { subject: "Dinner".into(), ..Fields::default() });
        app.happened(crate::compose::Happened::Failed(d, crate::words::SIGN_IN_TO_SEND.to_owned()), app.mail.last_now());
    };
    let asks = |app: &App, account: &str| matches!(app.mail.notice(), crate::mail::Notice::Shown { undo: UndoRef::SignIn(a), .. } if a == account);

    for (whose, before_settings) in [("work", true), ("work", false), ("home", true)] {
        let mut ran = Ran::new("sign-in-notice", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        if before_settings {
            came_back(app, whose);
            assert!(asks(app, whose), "it's offered");
        }
        app.step(Event::OpenSettings);
        if !before_settings {
            came_back(app, whose);
        }
        app.account_left("work", app.mail.last_now());
        assert!(!asks(app, "work"), "the account is gone");
        app.step(Event::CloseOverlay);
        let now = app.mail.last_now() + 0.1;
        let _ = app.mail.step(Event::Tick, now);
        assert!(said(app).starts_with("Removed work"), "{whose}, {before_settings}: {}", said(app));
    }

    let mut ran = Ran::new("signed-in-notice", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;
    came_back(app, "work");
    (app.accounts.form.reauth_id, app.accounts.form.request) = (Some("work".into()), Some(7));
    app.account_answer(Pending::Password, 7, Ok(Answer::Configured));
    assert!(!asks(app, "work"), "it's signed in");
}

/// On `detach`, a future scheduled send on another device with newer Mac words is
/// still taken back by the engine (`op: Some(sid)`).
/// - If UndoSend succeeds and Remove then FAILS: the failure text DOES say "What was taken back
///   before it was sent is in Drafts.", the newer Mac words are in Drafts, and `went` stays false.
/// - If UndoSend succeeds and Remove SUCCEEDS: moved to the other account with `went = false`,
///   without falsely saying "may already have been sent".
/// - If UndoSend is too late (`Err(Stale)`): newer Mac words stay in `unsent` with `went = true`
///   (never dropped into `may_have_left`), never trigger "What was taken back..." on failed
///   removal, and are named as "may already have been sent" on successful removal.
#[test]
fn scheduled_elsewhere_taken_back_then_failed_or_succeeded_removal() {
    let now = now_ms();
    let make_sched = |sid: i64, id: &str, subject: &str| -> inbox_api::Outgoing {
        serde_json::from_value(serde_json::json!({
            "waiting": null, "progress": null, "scheduled_ms": now + 3_600_000, "released_ms": null, "remote_entry": null,
            "failure": null, "conversation": null,
            "draft": {
                "server": "Local", "other_version": null, "quote": "", "from": "me@work.test", "id": id, "account": "work",
                "revision": 1, "mode": "New",
                "fields": { "to": ["bob@mail.test"], "cc": [], "bcc": [], "subject": subject, "body": "Phone body" },
                "thread": null, "parent_id": null, "refs": [], "attachments": []
            },
            "sender": "me@work.test", "id": sid, "account": "work", "state": "scheduled", "due_ms": now + 3_600_000,
            "mid": format!("m{sid}@work.test"), "filing": "none", "check_to": null, "reply": false, "confirmed": false
        }))
        .expect("scheduled outgoing")
    };

    // 1. Taken back in time, then removal FAILS: says "What was taken back...", newer words in Drafts, !went.
    {
        let mut ran = Ran::new("sched-taken-back-fail", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        app.step(Event::OpenSettings);
        app.accounts.detail = Some("work".into());
        let sched = make_sched(301, "d-sched-tb-fail", "Planned fail");
        app.composer.outbox.answer(crate::compose::Ask::Get, Ok(Answer::Draft(sched.draft.clone())), now);
        let mut local = app.composer.outbox.draft("d-sched-tb-fail").unwrap().clone();
        local.fields.body = "Newer Mac words on planned mail".into();
        app.composer.outbox.save(&mut local);
        let _ = app.composer.outbox.take_queue();
        app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(Answer::Submission(sched)), now);

        let (sending, left) = app.composer.outbox.take_sending("work", now);
        assert!(left.is_empty() && sending.len() == 1);
        assert_eq!(sending[0].op, Some(301));
        assert!(!sending[0].may_have_begun && !sending[0].draft.went && sending[0].draft.pending());
        app.accounts.removing.push("work".into());
        answer(app, sending[0].draft.clone(), back(false));
        app.account_answer(Pending::Remove("work".into()), 2, Err(Fault::Credentials));

        let not_done = app.accounts.not_done.as_ref().map(|(_, s)| s.as_str()).unwrap_or("");
        assert!(
            not_done.contains(crate::words::TAKEN_BACK_IN_DRAFTS),
            "taken-back scheduled send on failed removal must say it was taken back: {not_done}"
        );
        let kept = app
            .composer
            .outbox
            .drafts()
            .iter()
            .find(|d| d.fields.body == "Newer Mac words on planned mail")
            .expect("newer Mac words must stay in Drafts")
            .clone();
        assert!(!kept.went, "taken-back scheduled draft must not count as sent");
        // Both halves of the pair (our newer detached draft and the other device's taken-back draft
        // "x") say which version they are in Drafts and when opened, even after BeginDraft renames
        // ours to an engine id; removing one clears the mark on both.
        assert_eq!(app.composer.outbox.twin_mark(&kept.id), Some(crate::words::DRAFT_ROW_TWIN_HERE));
        assert_eq!(app.composer.outbox.twin_mark("x"), Some(crate::words::DRAFT_ROW_TWIN_OTHER));
        let begin_ask = app
            .composer
            .outbox
            .take_queue()
            .into_iter()
            .find_map(|(c, a)| matches!(c, Command::BeginDraft { .. }).then_some(a))
            .expect("BeginDraft for detached draft");
        let new_engine: inbox_api::Draft = serde_json::from_value(serde_json::json!({
            "server": "Local", "other_version": null, "quote": "", "from": "me@work.test", "id": "d-new-here", "account": "work",
            "revision": 1, "mode": "New",
            "fields": { "to": [], "cc": [], "bcc": [], "subject": "", "body": "" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        }))
        .expect("new engine draft");
        app.composer.outbox.answer(begin_ask, Ok(Answer::Draft(new_engine)), now);
        assert_eq!(app.composer.outbox.twin_mark("d-new-here"), Some(crate::words::DRAFT_ROW_TWIN_HERE));
        assert_eq!(app.composer.outbox.twin_mark("x"), Some(crate::words::DRAFT_ROW_TWIN_OTHER));
        assert_eq!(app.composer.outbox.tell("d-new-here").as_deref(), Some(crate::words::DRAFT_TWIN_HERE));
        assert_eq!(app.composer.outbox.tell("x").as_deref(), Some(crate::words::DRAFT_TWIN_OTHER));
        app.composer.outbox.drop_draft("d-new-here");
        assert_eq!(app.composer.outbox.twin_mark("d-new-here"), None);
        assert_eq!(app.composer.outbox.twin_mark("x"), None);
    }

    // 2. Taken back in time, then removal SUCCEEDS: in home's Drafts, !went, true notice (no "may already have been sent").
    {
        let mut ran = Ran::new("sched-taken-back-ok", &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        let sched = make_sched(302, "d-sched-tb-ok", "Planned ok");
        app.composer.outbox.answer(crate::compose::Ask::Get, Ok(Answer::Draft(sched.draft.clone())), now);
        let mut local = app.composer.outbox.draft("d-sched-tb-ok").unwrap().clone();
        local.fields.body = "Newer Mac words on planned ok".into();
        app.composer.outbox.save(&mut local);
        let _ = app.composer.outbox.take_queue();
        app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(Answer::Submission(sched)), now);

        let (sending, _) = app.composer.outbox.take_sending("work", now);
        assert_eq!(sending[0].op, Some(302));
        app.accounts.removing.push("work".into());
        answer(app, sending[0].draft.clone(), back(false));
        app.account_left("work", 2.0);

        let kept = app
            .composer
            .outbox
            .drafts()
            .iter()
            .find(|d| d.account == "home" && d.fields.body == "Newer Mac words on planned ok")
            .expect("taken-back draft must move to home");
        assert!(!kept.went, "taken-back scheduled draft must not count as sent");
        assert!(said(app).contains(crate::words::UNSENT_IN_DRAFTS), "{}", said(app));
        assert!(!said(app).contains("may already have been sent"), "{}", said(app));
    }

    // 3. UndoSend is too late (Err(Stale)): newer words are kept with went=true (never dropped
    //    into may_have_left), failed removal does NOT claim taken back, and successful removal names it.
    for fail_remove in [true, false] {
        let mut ran = Ran::new(if fail_remove { "sched-late-fail" } else { "sched-late-ok" }, &[("work", "imap"), ("home", "imap")]);
        let app = &mut ran.app;
        if fail_remove {
            app.step(Event::OpenSettings);
            app.accounts.detail = Some("work".into());
        }
        let sched = make_sched(303, "d-sched-late", "Planned late");
        app.composer.outbox.answer(crate::compose::Ask::Get, Ok(Answer::Draft(sched.draft.clone())), now);
        let mut local = app.composer.outbox.draft("d-sched-late").unwrap().clone();
        local.fields.body = "Newer Mac words late undo".into();
        app.composer.outbox.save(&mut local);
        let _ = app.composer.outbox.take_queue();
        app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(Answer::Submission(sched)), now);

        let (sending, _) = app.composer.outbox.take_sending("work", now);
        assert_eq!(sending[0].op, Some(303));
        app.accounts.removing.push("work".into());
        answer(app, sending[0].draft.clone(), Err(Fault::Stale));

        if fail_remove {
            app.account_answer(Pending::Remove("work".into()), 2, Err(Fault::Credentials));
            let not_done = app.accounts.not_done.as_ref().map(|(_, s)| s.as_str()).unwrap_or("");
            assert!(
                !not_done.contains(crate::words::TAKEN_BACK_IN_DRAFTS),
                "late-undo failed removal must not claim anything was taken back: {not_done}"
            );
            let kept = app
                .composer
                .outbox
                .drafts()
                .iter()
                .find(|d| d.fields.body == "Newer Mac words late undo")
                .expect("late-undo newer words must survive failed removal");
            assert!(kept.went, "late-undo draft must carry went=true");
        } else {
            app.account_left("work", 2.0);
            let kept = app
                .composer
                .outbox
                .drafts()
                .iter()
                .find(|d| d.account == "home" && d.fields.body == "Newer Mac words late undo")
                .expect("late-undo newer words must move to home instead of being dropped");
            assert!(kept.went, "late-undo draft must carry went=true");
            assert!(said(app).contains("“Planned late” may already have been sent."), "{}", said(app));
        }
    }
}

/// Removing `work` must drop pending `Happened` events belonging to `work` (so an unconfirmed or
/// refused send of the removed account never shadows the removal summary) while keeping another
/// account's pending `Happened::Failed` intact in order.
#[test]
fn removing_account_drops_its_pending_events_but_keeps_other_accounts_failed() {
    let now = now_ms();
    let mut ran = Ran::new("remove-keep-other-failed", &[("work", "imap"), ("home", "imap")]);
    let app = &mut ran.app;

    let draft_json = |id: &str, account: &str, subject: &str| {
        serde_json::json!({
            "server": "Local", "other_version": null, "quote": "", "from": format!("me@{account}.test"),
            "id": id, "account": account, "revision": 1, "mode": "New",
            "fields": { "to": ["cat@mail.test"], "cc": [], "bcc": [], "subject": subject, "body": "Body" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        })
    };
    let work_failed: inbox_api::Draft = serde_json::from_value(draft_json("d-work-fail", "work", "Work bounce")).expect("work draft");
    let home_failed: inbox_api::Draft = serde_json::from_value(draft_json("d-home-fail", "home", "Home bounce")).expect("home draft");
    let work_unconf: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": draft_json("d-work-unconf", "work", "Work uncertain"),
        "sender": "me@work.test", "id": 501, "account": "work", "state": "unconfirmed", "due_ms": 0,
        "mid": "m501@work.test", "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("work unconfirmed");

    // Queue pending events before removal: work's Unclear, work's Failed, and home's Failed.
    app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(Answer::OutgoingList(vec![work_unconf])), now);
    app.composer.outbox.answer(
        crate::compose::Ask::Refused { why: "Work refused.".into(), fields: Box::new(work_failed.fields.clone()), news: Some("k-work".into()) },
        Ok(Answer::Draft(work_failed)),
        now,
    );
    app.composer.outbox.answer(
        crate::compose::Ask::Refused { why: "Home refused.".into(), fields: Box::new(home_failed.fields.clone()), news: Some("k-home".into()) },
        Ok(Answer::Draft(home_failed)),
        now,
    );

    let _ = app.mail.step(Event::OpenSettings, 20.0);
    app.accounts.detail = Some("work".into());
    app.account_left("work", 20.0);

    // Work's pending events were dropped (did not shadow the removal summary); home's Failed stays.
    let left_events = app.composer.outbox.take_happened();
    assert_eq!(left_events.len(), 1, "only home's Failed should survive work's removal: {left_events:?}");
    assert!(
        matches!(&left_events[0], crate::compose::Happened::Failed(d, why) if d.account == "home" && d.fields.subject == "Home bounce" && why == "Home refused."),
        "home's Failed must survive intact: {:?}",
        left_events[0]
    );

    app.step(Event::CloseOverlay);
    let _ = app.mail.step(Event::Tick, 20.1);
    assert_eq!(
        said(app),
        "Removed work. What it hadn't sent is in Drafts. “Work uncertain” may already have been sent."
    );
}
