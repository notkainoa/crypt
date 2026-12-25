//! A conversation opened while the engine can't read (it repairs the mail store and answers every
//! read `Full` at once): it must come as soon as the engine can, without being asked for without
//! end meanwhile.

use super::*;

fn key(id: &str) -> Key {
    Key::new("a", id)
}

fn mail() -> Mail {
    let mut m = Mail::new(Settings::default(), LocalClock::new(1_700_000_000_000, 0), &std::collections::HashMap::new());
    m.engine_ready();
    m.land(List { revision: 1, ..List::default() }, false, &mut Effects::new());
    m
}

/// What the reader asks the engine for now.
fn asks(m: &mut Mail) -> Option<Req> {
    m.pump().into_iter().find(|r| matches!(r, Req::Reader { .. } | Req::Tail { .. }))
}

fn full(m: &mut Mail, req: Req) -> Effects {
    let now = m.last_now;
    m.answer(req, Err(Fault::Full), now)
}

/// Sixty frames a second for `seconds`, each asking as often as answers come, at most 100 times.
/// How often the reader asked. `old`: without the wait, as it was.
fn frames(m: &mut Mail, seconds: f64, old: bool) -> usize {
    let (mut asked, until) = (0, m.last_now + seconds);
    while m.last_now < until {
        for _ in 0..100 {
            if old {
                m.reader_again = None;
            }
            let Some(req) = asks(m) else { break };
            asked += 1;
            full(m, req);
        }
        let now = m.last_now + 1.0 / 60.0;
        m.step(Event::Tick, now);
    }
    asked
}

fn page(key: &Key) -> Result<Answer, Fault> {
    let page = ReaderPage {
        earlier: None,
        failure: None,
        failed: 0,
        ready: 0,
        start: None,
        focus: None,
        key: key.clone(),
        title: String::new(),
        revision: 1,
        total: 0,
        messages: Vec::new(),
        next: None,
        triage: None,
    };
    Ok(Answer::ReaderWithBodies { page, bodies: Vec::new() })
}

#[test]
fn a_conversation_opened_during_a_repair_isnt_asked_for_without_end() {
    let mut m = mail();
    m.open_reader(key("t1"), true);
    assert!(frames(&mut m, 2.0, true) >= 100 * 119, "as it was: as often as answers come");

    let mut m = mail();
    m.open_reader(key("t1"), true);
    let asked = frames(&mut m, 2.0, false);
    assert!((7..=9).contains(&asked), "four times a second, not {asked} in two");
    assert!(m.reader.failed.is_none(), "it's still on its way, not failed");
}

#[test]
fn it_comes_once_the_engine_can_read_again() {
    let t1 = key("t1");
    // By the engine's word that the repair is done, at once.
    let mut m = mail();
    m.open_reader(t1.clone(), true);
    let req = asks(&mut m).expect("asked for");
    let fx = full(&mut m, req);
    assert!(fx.iter().any(|e| matches!(e, Effect::WakeAt(at) if *at == m.last_now + READER_AGAIN)), "a resting window wakes for it");
    assert!(asks(&mut m).is_none());
    m.changed(Changed { revision: 1, accounts: vec!["a".into()], threads: Vec::new(), directory: true, list: true, reader: true, whole_account: true });
    let req = asks(&mut m).expect("asked for again");
    let now = m.last_now;
    let _ = m.answer(req, page(&t1), now);
    assert!(m.reader.page.is_some() || m.reader.held.is_some());
    assert_eq!(frames(&mut m, 1.0, false), 0, "and that's the end of it");

    // Without that word, a moment later.
    let mut m = mail();
    m.open_reader(t1.clone(), true);
    let req = asks(&mut m).expect("asked for");
    full(&mut m, req);
    m.step(Event::Tick, READER_AGAIN - 0.01);
    assert!(asks(&mut m).is_none());
    let fx = m.step(Event::Tick, READER_AGAIN + 0.01);
    assert!(fx.iter().any(|e| matches!(e, Effect::WakeAt(at) if *at <= m.last_now)), "the next frame comes to ask");
    assert!(matches!(asks(&mut m), Some(Req::Reader { key, .. }) if key == t1));
}

#[test]
fn another_conversation_opened_meanwhile_is_asked_for_at_once() {
    let mut m = mail();
    m.open_reader(key("t1"), true);
    let req = asks(&mut m).expect("asked for");
    full(&mut m, req);
    m.open_reader(key("t2"), true);
    assert!(matches!(asks(&mut m), Some(Req::Reader { key: k, .. }) if k == key("t2")));
}

/// Answers land before the frame's own tick, and the last step may be long ago (a resting window) or
/// have come with no time at all (a conversation opened from a notice): the wait is counted from the
/// answer, or that tick would end it at once.
#[test]
fn the_wait_is_counted_from_the_answer() {
    let mut m = mail();
    m.open_reader(key("t1"), true);
    let req = asks(&mut m).expect("asked for");
    assert!(m.last_now < 1.0);
    // A long conversation's end is asked for by itself, and waits the same.
    for (req, now) in [(req, 50.0), (Req::Tail { key: key("t1") }, 60.0)] {
        m.step(Event::Tick, 0.0);
        let fx = m.answer(req, Err(Fault::Full), now);
        assert!(fx.iter().any(|e| matches!(e, Effect::WakeAt(at) if *at == now + READER_AGAIN)));
        m.step(Event::Tick, now);
        assert!(asks(&mut m).is_none(), "not in the frame it was answered in");
        m.step(Event::Tick, now + READER_AGAIN - 0.01);
        assert!(asks(&mut m).is_none(), "nor before its time");
        m.step(Event::Tick, now + READER_AGAIN + 0.01);
        assert!(asks(&mut m).is_some());
    }
}

fn titled(key: &Key, title: &str) -> ReaderPage {
    let Ok(Answer::ReaderWithBodies { page: mut p, .. }) = page(key) else { unreachable!() };
    p.title = title.to_owned();
    p
}

/// t1 has no room; the person steps to t2, whose page was read ahead. `late`: that answer comes only
/// after the step.
fn stepped_away(late: bool) -> Mail {
    let mut m = mail();
    m.ahead.keep(titled(&key("t2"), "old"));
    m.open_reader(key("t1"), true);
    let req = asks(&mut m).expect("asked for");
    let mut on_its_way = Some(req);
    if !late {
        full(&mut m, on_its_way.take().unwrap());
        assert!(asks(&mut m).is_none(), "it waits");
    }
    m.open_reader(key("t2"), true);
    let shown = m.reader.from_ahead.take().expect("read ahead");
    m.land_reader(shown, true, &mut Effects::new());
    if let Some(req) = on_its_way {
        full(&mut m, req);
    }
    m
}

/// What is asked for in a second when the engine can read again, each answered with a page titled "new".
fn asked_in_a_second(m: &mut Mail) -> Vec<Key> {
    let mut asked = Vec::new();
    for _ in 0..60 {
        while let Some(req) = asks(m) {
            let (Req::Reader { key: k, .. } | Req::Tail { key: k }) = &req else { unreachable!() };
            let (k, now) = (k.clone(), m.last_now);
            let _ = m.answer(req, Ok(Answer::ReaderWithBodies { page: titled(&k, "new"), bodies: Vec::new() }), now);
            asked.push(k);
        }
        let now = m.last_now + 1.0 / 60.0;
        m.step(Event::Tick, now);
    }
    asked
}

/// A conversation that waits holds the reader's one request. Left, it must let go of it, or a change to
/// the one shown now is never read.
#[test]
fn a_wait_for_one_left_behind_never_keeps_the_one_shown_from_being_read_again() {
    let news: [fn(&mut Mail); 4] = [
        |m| m.changed(Changed { revision: 2, accounts: vec!["a".into()], threads: Vec::new(), directory: true, list: true, reader: true, whole_account: true }),
        |m| m.refresh_all(),
        |m| drop(m.moved(Some("one"), "Mac", "two", 0.0)),
        |m| m.triage_updated(1, vec![key("t2")]),
    ];
    for late in [false, true] {
        for (i, said) in news.iter().enumerate() {
            let mut m = stepped_away(late);
            assert!(asks(&mut m).is_none(), "nobody looks at t1 any more");
            said(&mut m);
            assert_eq!(asked_in_a_second(&mut m), [key("t2")], "late: {late}, news {i}");
            assert_eq!(m.reader.page.as_ref().map(|p| p.title.as_str()), Some("new"));
            // Nor does its page from before go back among those read ahead.
            m.open_reader(key("t3"), true);
            assert!(m.ahead.page(&key("t2")).is_none_or(|p| p.title == "new"));
        }
    }
}

/// Going back to it asks at once, and a request that never got to the engine isn't sent for one left.
#[test]
fn back_on_the_one_that_waited_it_is_asked_for_at_once() {
    let mut m = stepped_away(false);
    m.open_reader(key("t1"), true);
    let req = asks(&mut m).expect("asked for");
    assert!(matches!(&req, Req::Reader { key: k, .. } if *k == key("t1")));
    m.open_reader(key("t2"), true);
    m.unsent(req);
    assert!(!matches!(asks(&mut m), Some(Req::Reader { key: k, .. }) if k == key("t1")));
}

/// t1 is shown, changes, and its new read finds no room. The person steps to t2 (read ahead) and back.
#[test]
fn back_on_a_page_that_waited_reads_it_again() {
    let (t1, t2) = (key("t1"), key("t2"));
    let mut m = mail();
    m.ahead.keep(titled(&t2, "t2"));
    m.open_reader(t1.clone(), true);
    let req = asks(&mut m).expect("asked for");
    let _ = m.answer(req, Ok(Answer::ReaderWithBodies { page: titled(&t1, "old"), bodies: Vec::new() }), 0.0);
    assert_eq!(m.reader.page.as_ref().map(|p| p.title.as_str()), Some("old"));

    m.changed(Changed { revision: 2, accounts: vec!["a".into()], threads: vec![t1.clone()], directory: true, list: true, reader: true, whole_account: false });
    let req = asks(&mut m).expect("read again for the change");
    full(&mut m, req);

    m.open_reader(t2, true);
    let shown = m.reader.from_ahead.take().expect("read ahead");
    m.land_reader(shown, true, &mut Effects::new());
    m.open_reader(t1.clone(), true);

    m.step(Event::Tick, 1.0);
    let asked = asks(&mut m);
    assert!(
        matches!(&asked, Some(Req::Reader { key: k, .. }) if *k == t1),
        "the reader shows {:?} and never asks for the change",
        m.reader.page.as_ref().map(|p| p.title.clone())
    );
}

/// Another computer's server may have room, and lost notices may be of the repair's end.
#[test]
fn after_a_move_or_lost_notices_the_wait_is_over() {
    let ways: [fn(&mut Mail); 2] = [|m| m.refresh_all(), |m| drop(m.moved(Some("one"), "Mac", "two", 0.0))];
    for way in ways {
        let mut m = mail();
        m.open_reader(key("t1"), true);
        let req = asks(&mut m).expect("asked for");
        full(&mut m, req);
        assert!(asks(&mut m).is_none(), "it waits");
        way(&mut m);
        assert!(matches!(asks(&mut m), Some(Req::Reader { key: k, .. }) if k == key("t1")));
    }
}
