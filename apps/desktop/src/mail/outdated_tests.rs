//! A conversation that changes while its page is being read ahead: the page on its way may be from
//! before the change (new mail in it missing), and must not be what opening it shows.

use super::*;

fn key(i: usize) -> Key {
    Key::new("a", format!("t{i}"))
}

fn rows(n: usize) -> Vec<Key> {
    (0..n).map(key).collect()
}

fn row(key: &Key) -> Row {
    let summary = serde_json::json!({
        "key": key,
        "facts": {
            "account": key.account, "id": key.id, "subject": "Lunch", "date": 1_700_000_000_000_i64, "category": "", "team": false,
            "unread": false, "starred": false, "attachment": false, "invite": false, "messages": 1, "sender": "Ana", "preview": "",
            "sender_address": null, "unread_count": 0, "draft": false, "basis": "", "arrived_at": null
        },
        "participants": "Ana", "people": [], "lead": "Ana", "mailboxes": [], "fresh": false
    });
    Row::Thread(serde_json::from_value(summary).expect("a row"))
}

/// The list at rest on `n` conversations, nothing open.
fn resting(n: usize) -> Mail {
    let mut m = Mail::new(Settings::default(), LocalClock::new(1_700_000_000_000, 0), &std::collections::HashMap::new());
    m.engine_ready();
    let mut list = List { revision: 1, total: n, engine_rows: n, held: rows(n).iter().map(row).collect(), base: Some(0), ..List::default() };
    list.reindex();
    m.land(list, false, &mut Effects::new());
    m
}

/// The conversation the app asks to read ahead now, if any.
fn asks(m: &mut Mail) -> Option<Key> {
    m.pump().into_iter().find_map(|r| match r {
        Req::Ahead { key } => Some(key),
        _ => None,
    })
}

/// Its whole page lands, titled `title`.
fn lands(m: &mut Mail, key: &Key, title: &str) {
    let page = ReaderPage {
        earlier: None,
        failure: None,
        failed: 0,
        ready: 0,
        start: None,
        focus: None,
        key: key.clone(),
        title: title.to_owned(),
        revision: 1,
        total: 0,
        messages: Vec::new(),
        next: None,
        triage: None,
    };
    let _ = m.answer(Req::Ahead { key: key.clone() }, Ok(Answer::ReaderWithBodies { page, bodies: Vec::new() }), 0.0);
}

fn read(m: &mut Mail, title: &str) -> Vec<Key> {
    let mut asked = Vec::new();
    while asked.len() < 200
        && let Some(key) = asks(m)
    {
        lands(m, &key, title);
        asked.push(key);
    }
    asked
}

/// The engine's word of new mail in a conversation.
fn new_mail(m: &mut Mail, key: &Key) {
    m.changed(Changed { revision: 1, accounts: vec![key.account.clone()], threads: vec![key.clone()], directory: true, list: true, reader: true, whole_account: false });
}

/// What opening it shows at once, if anything; else the reader must ask for it itself.
fn opens(m: &mut Mail, key: &Key) -> Option<String> {
    m.open_reader(key.clone(), true);
    let shown = m.reader.from_ahead.as_ref().or(m.reader.held.as_ref()).map(|p| p.title.clone());
    let asked = m.pump().iter().any(|r| matches!(r, Req::Reader { key: k, .. } if k == key));
    assert_eq!(asked, shown.is_none(), "shown from what's here, or asked for");
    shown
}

#[test]
fn opening_a_conversation_that_changed_while_it_was_read_ahead_reads_it_again() {
    let mut m = resting(3);
    assert_eq!(asks(&mut m), Some(key(0)));
    new_mail(&mut m, &key(0));
    lands(&mut m, &key(0), "before the new mail");
    assert_eq!(opens(&mut m, &key(0)), None);

    // With nothing remembered of the change, as it was: the page without the new mail.
    let mut m = resting(3);
    assert_eq!(asks(&mut m), Some(key(0)));
    new_mail(&mut m, &key(0));
    m.ahead.outdated.clear();
    lands(&mut m, &key(0), "before the new mail");
    assert_eq!(opens(&mut m, &key(0)).as_deref(), Some("before the new mail"));
}

#[test]
fn left_alone_it_is_read_ahead_again_after_the_others() {
    let mut m = resting(3);
    assert_eq!(asks(&mut m), Some(key(0)));
    new_mail(&mut m, &key(0));
    lands(&mut m, &key(0), "before the new mail");
    assert_eq!(read(&mut m, "after it"), [key(1), key(2), key(0)]);
    assert_eq!(opens(&mut m, &key(0)).as_deref(), Some("after it"));
}

#[test]
fn a_change_to_its_whole_account_counts_and_others_dont() {
    let changed = |accounts: &[&str], threads: Vec<Key>, reader, whole_account| Changed { revision: 1, accounts: accounts.iter().map(|a| (*a).to_owned()).collect(), threads, directory: true, list: true, reader, whole_account };
    for (c, again) in [
        (changed(&["a"], Vec::new(), true, true), true),
        (changed(&[], Vec::new(), true, false), true),
        (changed(&["b"], Vec::new(), true, true), false),
        // The same id in another account, another conversation, and news that isn't of messages.
        (changed(&["b"], vec![Key::new("b", "t0")], true, false), false),
        (changed(&["a"], vec![key(1)], true, false), false),
        (changed(&["a"], vec![key(0)], false, false), false),
    ] {
        let mut m = resting(3);
        assert_eq!(asks(&mut m), Some(key(0)));
        m.changed(c);
        lands(&mut m, &key(0), "");
        let rest = if again { vec![key(1), key(2), key(0)] } else { vec![key(1), key(2)] };
        assert_eq!(read(&mut m, ""), rest);
    }
}

#[test]
fn conversations_that_change_at_every_read_hold_nothing_up() {
    let busy = [key(0), key(5)];
    let mut m = resting(16);
    let (mut asked, mut changes) = (Vec::new(), 0);
    for _ in 0..60 {
        let key = asks(&mut m).expect("one that changed is still to be read");
        if busy.contains(&key) {
            new_mail(&mut m, &key);
            changes += 1;
        }
        lands(&mut m, &key, "");
        asked.push(key);
    }
    assert_eq!(asked[..16], rows(16), "every row had its turn first");
    assert!(rows(16).iter().all(|k| m.ahead.page(k).is_some() != busy.contains(k)));
    let turns = |k: &Key| asked.iter().filter(|a| *a == k).count();
    assert_eq!((turns(&busy[0]), turns(&busy[1])), (23, 23), "then the two take turns");
    assert!(m.ahead.outdated.len() <= 2);
    // Each was asked for once more for each change, no more: quiet again, it ends.
    assert_eq!(turns(&busy[0]) + turns(&busy[1]), changes);
    assert_eq!(read(&mut m, ""), busy);
    assert_eq!(asks(&mut m), None);
    assert!(m.ahead.outdated.is_empty());
}

#[test]
fn what_scrolled_away_isnt_remembered() {
    let mut m = resting(300);
    for top in 0..200 {
        m.set_visible(top..top + 16);
        let Some(key) = asks(&mut m) else { continue };
        new_mail(&mut m, &key);
        lands(&mut m, &key, "");
        assert!(m.ahead.outdated.len() <= 17);
    }
}

/// Notices were lost (RefreshRequired): any page read ahead may be from before a lost one.
#[test]
fn after_lost_notices_a_kept_page_isnt_shown() {
    let mut m = resting(3);
    assert_eq!(read(&mut m, "old").len(), 3);
    m.refresh_all();
    assert_eq!(opens(&mut m, &key(0)), None);

    // One on its way too, and the same after a move to another computer's server.
    let ways: [fn(&mut Mail); 2] = [|m| m.refresh_all(), |m| drop(m.moved(Some("one"), "Mac", "two", 0.0))];
    for lost in ways {
        let mut m = resting(3);
        assert_eq!(asks(&mut m), Some(key(0)));
        lands(&mut m, &key(0), "old");
        assert_eq!(asks(&mut m), Some(key(1)));
        lost(&mut m);
        lands(&mut m, &key(1), "old");
        assert!(rows(3).iter().all(|k| m.ahead.page(k).is_none()));
        assert_eq!(read(&mut m, "new"), [key(0), key(2), key(1)]);
        assert_eq!(opens(&mut m, &key(1)).as_deref(), Some("new"));
    }
}

/// New mail in the open conversation; the person steps away before its page is read again.
#[test]
fn a_page_left_before_it_was_read_again_isnt_shown() {
    let mut m = resting(3);
    assert_eq!(read(&mut m, "old").len(), 3);
    assert_eq!(opens(&mut m, &key(0)).as_deref(), Some("old"));
    let page = m.reader.from_ahead.take().expect("read ahead");
    m.land_reader(page, true, &mut Effects::new());

    new_mail(&mut m, &key(0));
    assert!(m.ahead.page(&key(0)).is_none(), "the page read ahead was let go");
    assert!(m.pump().iter().any(|r| matches!(r, Req::Reader { key: k, .. } if *k == key(0))), "and it's being read again");

    // Away before the answer: the old page goes back among those read ahead.
    m.open_reader(key(1), true);
    let fresh = ReaderPage {
        earlier: None,
        failure: None,
        failed: 0,
        ready: 0,
        start: None,
        focus: None,
        key: key(0),
        title: "new".to_owned(),
        revision: 2,
        total: 0,
        messages: Vec::new(),
        next: None,
        triage: None,
    };
    let _ = m.answer(Req::Reader { key: key(0), after: None }, Ok(Answer::ReaderWithBodies { page: fresh, bodies: Vec::new() }), 0.0);
    assert_eq!(opens(&mut m, &key(0)), None);
}

/// Its page with one formatted message, m1, downloaded or not yet, and that message's text.
fn formatted(key: &Key, title: &str, here: bool) -> Answer {
    let content = if here { ContentState::Loaded } else { ContentState::NotLoaded };
    let message = serde_json::json!({
        "text_cut": null, "from_raw": "Ana <ana@x.example>", "text": inbox_api::TextState::Here, "from_me": false, "content": content, "markup": [], "authenticated_domain": null,
        "header": {
            "automated": null, "images_allowed": false, "unsubscribe": null, "problem": null, "arrived_at": null, "starred": false, "size_estimate": null,
            "unread": false, "mailboxes": [], "id": "m1", "date": 1_700_000_000_000_i64, "from": {"name": "Ana", "address": "ana@x.example"}, "to": [], "cc": [],
            "preview": "Hello", "quoted": null, "invite": null, "attachments": [], "mime": null, "fetchable": true, "text": "Hello", "clipped": false,
            "parts": [{"id": "1", "mime": "text/html", "bytes": 12, "attachment": false, "cached": here}]
        }
    });
    let page = ReaderPage {
        earlier: None,
        failure: None,
        failed: 0,
        ready: 0,
        start: None,
        focus: None,
        key: key.clone(),
        title: title.to_owned(),
        revision: 1,
        total: 1,
        messages: vec![serde_json::from_value(message).expect("a message")],
        next: None,
        triage: None,
    };
    let body = here.then(|| inbox_api::HtmlBody { html: "<p>Hello</p>".into(), inline_images: Vec::new(), legacy_metadata: false });
    Answer::ReaderWithBodies { page, bodies: vec![("m1".to_owned(), body)] }
}

/// Read by hand while it was still being read ahead: that answer, from before its text was
/// downloaded, must take neither the page nor the text that came since.
#[test]
fn a_late_answer_doesnt_take_a_text_away() {
    let mut m = resting(3);
    assert_eq!(asks(&mut m), Some(key(0)));
    // Opened meanwhile; its text comes, and the engine says so.
    m.open_reader(key(0), true);
    new_mail(&mut m, &key(0));
    assert!(m.pump().iter().any(|r| matches!(r, Req::Reader { key: k, .. } if *k == key(0))));
    let _ = m.answer(Req::Reader { key: key(0), after: None }, Ok(formatted(&key(0), "with its text", true)), 0.0);
    assert!(m.html_body("m1").is_some());
    m.open_reader(key(1), true);
    assert!(m.ahead.page(&key(0)).is_some_and(|p| p.title == "with its text") && m.ahead.bodies["m1"].is_some());

    let _ = m.answer(Req::Ahead { key: key(0) }, Ok(formatted(&key(0), "before it", false)), 0.0);
    assert_eq!(opens(&mut m, &key(0)).as_deref(), Some("with its text"));
    assert!(m.html_body("m1").is_some(), "the text is still here");
}

/// The same where that second read failed: what it was for is still missing.
#[test]
fn a_page_whose_second_read_failed_isnt_shown() {
    let mut m = resting(3);
    assert_eq!(read(&mut m, "old").len(), 3);
    assert_eq!(opens(&mut m, &key(0)).as_deref(), Some("old"));
    let page = m.reader.from_ahead.take().expect("read ahead");
    m.land_reader(page, true, &mut Effects::new());

    new_mail(&mut m, &key(0));
    assert!(m.pump().iter().any(|r| matches!(r, Req::Reader { key: k, .. } if *k == key(0))));
    let _ = m.answer(Req::Reader { key: key(0), after: None }, Err(Fault::Storage), 0.0);
    assert!(m.reader.failed.is_some() && m.reader.page.is_some());
    m.open_reader(key(1), true);
    assert_eq!(opens(&mut m, &key(0)), None);
}
