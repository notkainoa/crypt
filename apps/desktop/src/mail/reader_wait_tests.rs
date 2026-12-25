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
