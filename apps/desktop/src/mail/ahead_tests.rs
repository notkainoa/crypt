//! Reading ahead, by what the engine is asked for. A conversation that comes back in part, or not
//! at all, gives no page to keep: it must not be asked for again and again while its row is on
//! screen, nor hold up the rows after it.

use super::*;

/// More turns than any plan has rows: what is still asked for by then is asked for without end.
const TURNS: usize = 200;

fn key(i: usize) -> Key {
    Key::new("a", format!("t{i}"))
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

/// The list at rest on these conversations, nothing open.
fn resting(keys: &[Key]) -> Mail {
    let mut m = Mail::new(Settings::default(), LocalClock::new(1_700_000_000_000, 0), &std::collections::HashMap::new());
    m.engine_ready();
    let mut list = List { revision: 1, total: keys.len(), engine_rows: keys.len(), held: keys.iter().map(row).collect(), base: Some(0), ..List::default() };
    list.reindex();
    m.land(list, false, &mut Effects::new());
    assert!(m.open_key().is_none() && m.reader.key.is_none(), "nothing is open or previewed");
    m
}

fn rows(n: usize) -> Vec<Key> {
    (0..n).map(key).collect()
}

fn page(key: &Key, next: Option<&str>, start: Option<&str>) -> Answer {
    let page = ReaderPage {
        earlier: None,
        failure: None,
        failed: 0,
        ready: 0,
        start: start.map(str::to_owned),
        focus: None,
        key: key.clone(),
        title: String::new(),
        revision: 1,
        total: 0,
        messages: Vec::new(),
        next: next.map(str::to_owned),
        triage: None,
    };
    Answer::ReaderWithBodies { page, bodies: Vec::new() }
}

fn whole(key: &Key) -> Result<Answer, Fault> {
    Ok(page(key, None, None))
}

/// Its first 200 messages, with more after them.
fn part(key: &Key) -> Result<Answer, Fault> {
    Ok(page(key, Some("m200"), None))
}

/// The conversation the app asks to read ahead now, if any.
fn asks(m: &mut Mail) -> Option<Key> {
    let mut asked = m.pump().into_iter().filter_map(|r| match r {
        Req::Ahead { key } => Some(key),
        _ => None,
    });
    let first = asked.next();
    assert!(asked.next().is_none(), "one at a time");
    first
}

fn answers(m: &mut Mail, key: &Key, result: Result<Answer, Fault>) {
    let now = m.last_now;
    let _ = m.answer(Req::Ahead { key: key.clone() }, result, now);
}

/// Every conversation asked for until nothing more is, at most `TURNS`. `old`: with the rule there
/// was before, which remembered nothing of an answer it didn't keep.
fn read_by(m: &mut Mail, old: bool, engine: impl Fn(&Key) -> Result<Answer, Fault>) -> Vec<Key> {
    let mut asked = Vec::new();
    while asked.len() < TURNS {
        if old {
            m.ahead.unkept.clear();
        }
        let Some(key) = asks(m) else { break };
        answers(m, &key, engine(&key));
        asked.push(key);
    }
    asked
}

fn read(m: &mut Mail, engine: impl Fn(&Key) -> Result<Answer, Fault>) -> Vec<Key> {
    read_by(m, false, engine)
}

/// The engine's word that these conversations changed (new mail in one, a mail gone from it).
fn change(m: &mut Mail, threads: &[Key]) {
    let accounts = threads.iter().map(|k| k.account.clone()).collect();
    m.changed(Changed { revision: 1, accounts, threads: threads.to_vec(), directory: true, list: true, reader: true, whole_account: false });
}

#[test]
fn a_long_conversation_is_asked_for_once_and_every_other_row_is_read() {
    let long = key(5);
    let engine = |k: &Key| if *k == long { part(k) } else { whole(k) };

    let mut m = resting(&rows(16));
    let asked = read_by(&mut m, true, engine);
    assert_eq!(asked.len(), TURNS, "the old rule never stops asking");
    assert_eq!(asked.iter().filter(|k| **k == long).count(), TURNS - 5);
    assert!(m.ahead.page(&key(6)).is_none(), "and never gets to the rows after it");

    let mut m = resting(&rows(16));
    assert_eq!(read(&mut m, engine), rows(16), "each once, in the order of the rows");
    for k in rows(16) {
        assert_eq!(m.ahead.page(&k).is_some(), k != long, "{k:?}: a part is never kept, it would open as if it were whole");
    }
    m.last_now += 86_400.0;
    assert_eq!(asks(&mut m), None, "nor is it asked for as time goes by");
}

#[test]
fn many_long_conversations_and_ones_that_start_late_are_each_asked_for_once() {
    let mut m = resting(&rows(16));
    assert_eq!(read(&mut m, part), rows(16));
    // A page from the middle: what is before it is missing.
    let mut m = resting(&rows(16));
    assert_eq!(read(&mut m, |k| Ok(page(k, None, Some("m3")))), rows(16));
    assert!(rows(16).iter().all(|k| m.ahead.page(k).is_none()));
}

#[test]
fn whole_conversations_are_read_as_before() {
    let mut before = resting(&rows(16));
    let mut m = resting(&rows(16));
    let asked = read(&mut m, whole);
    assert_eq!(asked, read_by(&mut before, true, whole));
    assert_eq!(asked, rows(16));
    assert!(m.ahead.unkept.is_empty());
    // One of them changed: it, and nothing else, is read again.
    change(&mut m, &[key(3)]);
    assert_eq!(read(&mut m, whole), [key(3)]);
}

#[test]
fn a_change_to_a_long_conversation_has_it_asked_for_once_more() {
    let long = key(5);
    let still_long = |k: &Key| if *k == long { part(k) } else { whole(k) };
    let mut m = resting(&rows(16));
    read(&mut m, still_long);

    change(&mut m, std::slice::from_ref(&long));
    assert_eq!(read(&mut m, still_long), [long.clone()], "new mail in it");
    // The same id in another account is another conversation.
    change(&mut m, &[Key::new("b", "t5")]);
    assert_eq!(asks(&mut m), None);
    // What isn't about messages (a count, a name) changes no page.
    m.changed(Changed { revision: 1, accounts: vec!["a".into()], threads: vec![long.clone()], directory: true, list: true, reader: false, whole_account: false });
    assert_eq!(asks(&mut m), None);

    // It shrank: whole now, and kept.
    change(&mut m, std::slice::from_ref(&long));
    assert_eq!(read(&mut m, whole), [long.clone()]);
    assert!(m.ahead.page(&long).is_some());
    // It grew past a page again: the page kept goes, and it's asked for once.
    change(&mut m, std::slice::from_ref(&long));
    assert_eq!(read(&mut m, still_long), [long.clone()]);
    assert!(m.ahead.page(&long).is_none());

    // Its whole account changed, and notices that were lost.
    m.changed(Changed { revision: 1, accounts: vec!["a".into()], threads: Vec::new(), directory: true, list: true, reader: true, whole_account: true });
    assert_eq!(read(&mut m, still_long), rows(16));
    m.refresh_all();
    assert_eq!(read(&mut m, still_long), rows(16));
}

#[test]
fn a_change_while_it_is_being_read_counts() {
    let long = key(0);
    let mut m = resting(&rows(3));
    assert_eq!(asks(&mut m), Some(long.clone()));
    // It shrank after the engine read the page that is on its way.
    change(&mut m, std::slice::from_ref(&long));
    answers(&mut m, &long, part(&long));
    assert_eq!(read(&mut m, whole), [key(1), key(2), long.clone()], "the answer was from before the change: again, after the others");
    assert!(m.ahead.page(&long).is_some());

    // Once for each change, not from then on.
    let mut m = resting(&rows(3));
    assert_eq!(asks(&mut m), Some(long.clone()));
    change(&mut m, std::slice::from_ref(&long));
    answers(&mut m, &long, part(&long));
    assert_eq!(read(&mut m, part), [key(1), key(2), long]);
}

#[test]
fn a_conversation_that_cant_be_read_is_tried_again_later() {
    let bad = key(5);
    let failing = |k: &Key| if *k == bad { Err(Fault::Full) } else { whole(k) };

    let mut m = resting(&rows(16));
    assert_eq!(read_by(&mut m, true, failing).len(), TURNS, "the old rule asks without end");

    let mut m = resting(&rows(16));
    assert_eq!(read(&mut m, failing), rows(16), "once, and the rows after it are read");
    m.last_now += AHEAD_RETRY - 1.0;
    assert_eq!(asks(&mut m), None);
    m.last_now += 1.5;
    assert_eq!(read(&mut m, failing), [bad.clone()], "once more after a while");
    assert_eq!(asks(&mut m), None);
    // A change is worth a try at once, and now it works.
    change(&mut m, std::slice::from_ref(&bad));
    assert_eq!(read(&mut m, whole), [bad.clone()]);
    assert!(m.ahead.page(&bad).is_some());
    m.last_now += 10.0 * AHEAD_RETRY;
    assert_eq!(asks(&mut m), None);

    // A request that never got to the engine isn't an answer: it goes again.
    let mut m = resting(&rows(3));
    assert_eq!(asks(&mut m), Some(key(0)));
    m.unsent(Req::Ahead { key: key(0) });
    assert_eq!(read(&mut m, whole), rows(3));
}

#[test]
fn a_row_that_comes_back_is_asked_for_again_and_little_is_remembered() {
    let mut m = resting(&rows(300));
    m.set_visible(0..16);
    assert_eq!(read(&mut m, part), rows(16));
    // A row further down: only what's new in sight.
    m.set_visible(1..17);
    assert_eq!(read(&mut m, part), [key(16)]);
    assert_eq!(m.ahead.unkept.len(), 16, "the first row's is forgotten");
    // Back up: the first row again, and no other.
    m.set_visible(0..16);
    assert_eq!(read(&mut m, part), [key(0)]);
    for top in 0..280 {
        m.set_visible(top..top + 16);
        read(&mut m, part);
        assert!(m.ahead.unkept.len() <= 16);
    }
}

#[test]
fn the_reader_reaching_a_long_conversation_reads_it_itself() {
    let long = key(0);
    let mut m = resting(&rows(3));
    assert_eq!(asks(&mut m), Some(long.clone()));
    // Opened while it's being read ahead: the reader asks for it in its own way.
    m.open_reader(long.clone(), true);
    assert!(m.pump().iter().any(|r| matches!(r, Req::Reader { key, .. } if *key == long)));
    answers(&mut m, &long, part(&long));
    assert!(m.reader.page.is_none() && m.reader.held.is_none() && m.reader.from_ahead.is_none(), "a part isn't shown as the conversation");
    assert!(m.ahead.page(&long).is_none());

    // The same when it came in part before it was opened.
    let mut m = resting(&rows(3));
    read(&mut m, part);
    m.open_reader(long.clone(), true);
    assert!(m.pump().iter().any(|r| matches!(r, Req::Reader { key, .. } if *key == long)));
    // Read, it's in no plan of its own; still, the step to the next one doesn't ask for it again.
    m.selection = Selection::Reading { thread: long.clone(), focus: Focus::Reader };
    m.plan_ahead();
    assert!(!m.ahead.order.contains(&long));
    assert!(m.ahead.passed_over(&long, m.last_now));
}

/// What one computer's server gave no page for, another's may.
#[test]
fn another_computers_server_is_asked_again() {
    let bad = key(1);
    let mut m = resting(&rows(3));
    assert_eq!(read(&mut m, |k| if *k == bad { Err(Fault::Full) } else { whole(k) }), rows(3));
    assert_eq!(asks(&mut m), None);
    let _ = m.moved(Some("one"), "Mac", "two", 0.0);
    assert!(read(&mut m, whole).contains(&bad));
    assert!(m.ahead.page(&bad).is_some());
}

/// An answer from before a change says nothing about the conversation as it is now: a failure isn't
/// waited out, and a whole page isn't kept.
#[test]
fn a_change_meanwhile_counts_for_a_failure_and_for_lost_notices_too() {
    let mut m = resting(&rows(3));
    assert_eq!(asks(&mut m), Some(key(0)));
    change(&mut m, &[key(0)]);
    answers(&mut m, &key(0), Err(Fault::Full));
    assert_eq!(read(&mut m, |k| if *k == key(0) { Err(Fault::Full) } else { whole(k) }), [key(1), key(2), key(0)]);
    assert!(m.ahead.passed_over(&key(0), m.last_now), "failed again with no change since: it waits now");

    let mut m = resting(&rows(3));
    assert_eq!(asks(&mut m), Some(key(0)));
    m.refresh_all();
    answers(&mut m, &key(0), whole(&key(0)));
    assert!(m.ahead.page(&key(0)).is_none());
    assert_eq!(read(&mut m, whole), [key(1), key(2), key(0)]);
}

/// A long conversation and one that changed, side by side, and the list scrolled while an answer is
/// on its way.
#[test]
fn a_long_one_and_one_that_changed_dont_disturb_each_other() {
    let (long, changed) = (key(0), key(1));
    let engine = |k: &Key| if *k == long { part(k) } else { whole(k) };
    let mut m = resting(&rows(300));
    m.set_visible(0..16);
    assert_eq!(asks(&mut m), Some(long.clone()));
    answers(&mut m, &long, part(&long));
    assert_eq!(asks(&mut m), Some(changed.clone()));
    change(&mut m, std::slice::from_ref(&changed));
    m.set_visible(1..17);
    answers(&mut m, &changed, whole(&changed));
    assert!(m.ahead.page(&changed).is_none(), "from before the change, also after scrolling");
    let mut asked = read(&mut m, engine);
    assert_eq!(asked.pop(), Some(changed.clone()), "after the others");
    assert_eq!(asked, (2..17).map(key).collect::<Vec<_>>());
    assert!(m.ahead.page(&changed).is_some());
}

/// Some answers come with no time at all (quitting, and running without a window).
#[test]
fn a_failure_without_a_time_is_waited_out_too() {
    let mut m = resting(&rows(1));
    m.last_now = 100.0;
    let bad = asks(&mut m).expect("asked for");
    let _ = m.answer(Req::Ahead { key: bad }, Err(Fault::Full), 0.0);
    assert_eq!(asks(&mut m), None);
    m.last_now += AHEAD_RETRY + 1.0;
    assert_eq!(asks(&mut m), Some(key(0)));
}
