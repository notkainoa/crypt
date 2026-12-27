//! The mesh, two and three real servers at a time: real engines and stores behind the real
//! service's mesh routes, in this process, on loopback in the tailnet's place (Place::Lab), each
//! fetching through its own counting door to the Gmail stand-in. Every scenario is asserted by what
//! the stores, Gmail and the servers' own APIs say.
//!
//! It needs bun and the gmail-adapter checkout scripts/gmail-fixture.ts imports (tools/gmail-adapter in this repo),
//! and sqlite3 to read the stores; nothing past loopback, no keychain, no real profile. The Gmail
//! poll is 500 ms; everything else is as the app has it.
//!
//! Waits that are the product's own and can't be made shorter from outside: a silent server is
//! taken over after 90 s (scenarios 5 and 6), the joiner is watched past the 30 s in which rank may
//! move an account (scenario 7), a message is held 10 s for its undo before it goes (scenarios 8, 9
//! and 11), and a server started again listens for the others for up to 15 s (scenario 8). The
//! scenarios run at once, so the suite takes about as long as the longest.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::let_underscore_must_use
)]

mod fixture;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use fixture::*;
use inbox_engine::{Answer, Command, Fault, Key, MailAction};
use inbox_engine::mesh::Page;
use inbox_mesh::Identity;
use inbox_server::auth::SessionKind;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const fn s(secs: u64) -> Duration {
    Duration::from_secs(secs)
}
const SEND: &str = "POST messages/send";

fn passed(name: &str, began: Instant) {
    eprintln!("suite: {name} passed in {:.1?}", began.elapsed());
}

/// A signed-in lead with the seeded mail, and a second server that joined it and has caught up.
async fn pair(w: &World, follower_signed_in: bool, mail: usize) -> (Server, Server) {
    let a = w.server("a", true).await;
    assert!(
        until(s(60), || entries(a.dir()) >= mail).await.is_some(),
        "A fetched the mail: {}",
        entries(a.dir())
    );
    let b = w.server("b", follower_signed_in).await;
    if follower_signed_in {
        assert!(
            until(s(60), || entries(b.dir()) >= mail).await.is_some(),
            "B fetched the mail alone"
        );
    }
    join(&a, &b).await;
    let t = until(s(60), || a.leads() && b.follows() && same(&a, &b)).await;
    assert!(
        t.is_some(),
        "B follows A and has its mail: a {:?}, b {:?}; {}",
        a.claim(),
        b.claim(),
        difference(&a, &b)
    );
    (a, b)
}

/// 1. A server with nothing joins one that has the mail, and has the same mail.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s01_a_follower_is_seeded_with_the_same_mail() {
    let began = Instant::now();
    let w = World::new("seed").await;
    w.gmail.seed("seed", 40).await;
    let a = w.server("a", true).await;
    assert!(
        until(s(60), || entries(a.dir()) == 40).await.is_some(),
        "A fetched the mail: {}",
        entries(a.dir())
    );
    let b = w.server("b", false).await;
    join(&a, &b).await;
    let t = until(s(60), || same(&a, &b)).await;
    assert!(t.is_some(), "the same mail: {}", difference(&a, &b));
    assert!(
        a.leads() && b.follows(),
        "a {:?}, b {:?}",
        a.claim(),
        b.claim()
    );
    assert_eq!(entries(b.dir()), 40);
    let kept = bodies(a.dir());
    let copied = until(s(30), || kept.is_subset(&bodies(b.dir()))).await;
    assert!(
        copied.is_some(),
        "the bodies A keeps are on B: A {} B {}",
        kept.len(),
        bodies(b.dir()).len()
    );
    eprintln!(
        "suite: seeded in {t:?}, {} bodies after {copied:?}",
        kept.len()
    );
    finish(vec![b, a]).await;
    passed("1 seed", began);
}

/// 2. New mail and a change made on the lead are on the follower within a second.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s02_a_live_change_on_the_lead_reaches_the_follower() {
    let began = Instant::now();
    let w = World::new("live").await;
    w.gmail.seed("live", 3).await;
    let (a, b) = pair(&w, false, 3).await;
    let mut lags = vec![];
    for n in 0..5 {
        let subject = format!("news {n}");
        w.gmail.deliver(&subject, None).await;
        let asked = Instant::now();
        let mut on_a = None;
        let t = until(s(20), || {
            if on_a.is_none() && has(a.dir(), &subject) {
                on_a = Some(asked.elapsed());
            }
            on_a.is_some() && has(b.dir(), &subject)
        })
        .await;
        lags.push(t.zip(on_a).map(|(b, a)| b.saturating_sub(a)));
    }
    assert!(
        lags.iter().all(|l| l.is_some_and(|l| l < s(1))),
        "after A had it, B had it in {lags:?}"
    );
    let (c, e) = conversation(a.dir(), "live 0").unwrap();
    let op = a.act(&c, MailAction::Star(true)).await;
    let mut on_a = None;
    let asked = Instant::now();
    let t = until(s(20), || {
        if on_a.is_none() && starred(a.dir(), &e) {
            on_a = Some(asked.elapsed());
        }
        on_a.is_some() && starred(b.dir(), &e)
    })
    .await;
    let star = t.zip(on_a).map(|(b, a)| b.saturating_sub(a));
    assert!(
        star.is_some_and(|l| l < s(1)),
        "a star made on A was on B {star:?} after A had it"
    );
    assert!(
        a.settled(op, s(20)).await.is_some(),
        "{:?}",
        a.receipt(op).await
    );
    eprintln!("suite: new mail on B after A {lags:?}; a star {star:?}");
    finish(vec![b, a]).await;
    passed("2 live", began);
}

/// 3. A follower that is signed in hands its change to the lead, and its undo after it: both are
/// made at Gmail by the lead, and the follower asks Gmail for nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s03_a_write_handed_from_the_follower_settles_with_its_undo() {
    let began = Instant::now();
    let w = World::new("hand").await;
    let mail = w.gmail.seed("hand", 6).await;
    let (a, b) = pair(&w, true, 6).await;
    b.provider().clear();
    let (c, e) = conversation(b.dir(), "hand 3").unwrap();
    let id = &mail[3].id;
    let op = b.act(&c, MailAction::Archive).await;
    let t = b.settled(op, s(30)).await;
    assert!(t.is_some(), "archived: {:?}", b.receipt(op).await);
    assert!(
        until(s(10), || !in_inbox(a.dir(), &e) && !in_inbox(b.dir(), &e))
            .await
            .is_some(),
        "out of the Inbox on both"
    );
    assert!(!w.gmail.labels(id).await.contains("INBOX"), "and at Gmail");
    let undo = b.undo(op).await;
    let u = b.settled(undo, s(30)).await;
    assert!(u.is_some(), "undone: {:?}", b.receipt(undo).await);
    assert!(
        until(s(10), || in_inbox(a.dir(), &e) && in_inbox(b.dir(), &e))
            .await
            .is_some(),
        "back in the Inbox on both"
    );
    assert!(w.gmail.labels(id).await.contains("INBOX"), "and at Gmail");
    assert!(
        until(s(10), || same(&a, &b)).await.is_some(),
        "{}",
        difference(&a, &b)
    );
    assert_eq!(
        b.provider().total(),
        0,
        "B asked Gmail: {:?}",
        b.provider().calls()
    );
    eprintln!("suite: handed archive applied in {t:?}, undo in {u:?}");
    finish(vec![b, a]).await;
    passed("3 hand", began);
}

/// 3b. A reminder set on the follower stands while its move out of the Inbox is with the lead, however
/// often the follower looks at its reminders meanwhile, and the mail comes back at its time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s03b_a_reminder_set_on_the_follower_stands_and_comes_back() {
    let began = Instant::now();
    let w = World::new("remind").await;
    w.gmail.seed("remind", 4).await;
    let (a, b) = pair(&w, true, 4).await;
    let (c, e) = conversation(b.dir(), "remind 3").unwrap();
    let key = Key { account: ACCOUNT.into(), id: c.clone() };
    let until_ms = i64::try_from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()).unwrap() + 12_000;
    b.command(Command::Snooze { key, until_ms, seen: vec![] }).await.expect("a reminder");
    let (mut looks, mut gone, asked) = (0, false, Instant::now());
    while !gone && asked.elapsed() < s(9) {
        b.command(Command::LaterNow).await.expect("looked");
        looks += 1;
        let Ok(Answer::Snoozes(z)) = b.command(Command::Snoozes(None)).await else { panic!("reminders") };
        assert!(z.iter().any(|z| z.conversation == c), "forgotten after {looks} looks, before its time");
        gone = !in_inbox(a.dir(), &e) && !in_inbox(b.dir(), &e);
    }
    assert!(gone, "out of the Inbox on both");
    assert!(until(s(25), || in_inbox(b.dir(), &e)).await.is_some(), "never came back");
    eprintln!("suite: the reminder stood through {looks} looks");
    finish(vec![b, a]).await;
    passed("3b remind", began);
}

/// 4. The lead stops as the service stops: the other leads at once, from where the lead was, and
/// downloads nothing again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s04_a_clean_stop_hands_over_with_no_new_download() {
    let began = Instant::now();
    let w = World::new("release").await;
    w.gmail.seed("release", 10).await;
    let (a, b) = pair(&w, true, 10).await;
    tokio::time::sleep(s(1)).await;
    b.provider().clear();
    let stopped = Instant::now();
    let (_, t) = tokio::join!(a.stop(), until(s(10), || b.leads()));
    assert!(
        t.is_some_and(|t| t < s(2)),
        "B leads {t:?} after A began to stop"
    );
    let asked = until(s(10), || b.provider().count("GET history") > 0).await;
    assert!(
        asked.is_some(),
        "B asks Gmail what changed: {:?}",
        b.provider().calls()
    );
    tokio::time::sleep(s(3)).await;
    let calls = b.provider().calls();
    let n = |c: &str| calls.get(c).copied().unwrap_or(0);
    // A list is only the scan for which messages have files, by id (its last run isn't the copy's).
    let lists: Vec<String> = b
        .provider()
        .asked()
        .into_iter()
        .filter(|l| l.contains("/messages?"))
        .collect();
    let scan = |l: &String| {
        l.contains("q=has%3Aattachment") && l.contains("fields=messages%28id%2CthreadId%29")
    };
    assert!(
        n("GET messages/ID") == 0 && n("GET threads/ID") == 0 && lists.iter().all(scan),
        "nothing listed or read again: {:?}",
        b.provider().asked()
    );
    w.gmail.deliver("after the stop", None).await;
    assert!(
        until(s(10), || has(b.dir(), "after the stop"))
            .await
            .is_some(),
        "new mail comes to B"
    );
    eprintln!(
        "suite: B led {t:?} after the stop began ({:?} in all); its calls since {calls:?}",
        stopped.elapsed()
    );
    finish(vec![b]).await;
    passed("4 release", began);
}

/// 5. The lead dies without a word: the other takes over once it hasn't been heard for 90 s, and
/// not before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s05_a_silent_death_is_taken_over_after_the_timeout() {
    let began = Instant::now();
    let w = World::new("death").await;
    w.gmail.seed("death", 3).await;
    let (a, b) = pair(&w, true, 3).await;
    // Cut off first (neither listens for the other), so its stop is heard by nobody.
    b.reach(false).await;
    a.reach(false).await;
    let cut = Instant::now();
    let _ = a.die().await;
    b.reach(true).await;
    let t = until(s(130), || b.leads()).await.map(|_| cut.elapsed());
    assert!(
        t.is_some_and(|t| t >= s(85) && t <= s(110)),
        "B led {t:?} after A went silent"
    );
    w.gmail.deliver("after the death", None).await;
    assert!(
        until(s(10), || has(b.dir(), "after the death"))
            .await
            .is_some(),
        "new mail comes to B"
    );
    eprintln!("suite: B led {t:?} after A went silent");
    finish(vec![b]).await;
    passed("5 death", began);
}

/// 6. Parted, both lead after the timeout and each fetches on its own; healed, one lead is left and
/// both stores are the same, the change made while parted included.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s06_a_partition_heals_to_one_lead_and_equal_stores() {
    let began = Instant::now();
    let w = World::new("split").await;
    let mail = w.gmail.seed("split", 6).await;
    let (a, b) = pair(&w, true, 6).await;
    a.reach(false).await;
    b.reach(false).await;
    let cut = Instant::now();
    let (c, e) = conversation(b.dir(), "split 3").unwrap();
    let op = b.act(&c, MailAction::Archive).await;
    let t = until(s(130), || b.leads()).await.map(|_| cut.elapsed());
    assert!(
        t.is_some_and(|t| t >= s(85)) && a.leads(),
        "B led {t:?} after the cut; A {:?}",
        a.claim()
    );
    assert!(
        b.settled(op, s(20)).await.is_some(),
        "B made its change itself: {:?}",
        b.receipt(op).await
    );
    assert!(
        !w.gmail.labels(&mail[3].id).await.contains("INBOX"),
        "at Gmail"
    );
    w.gmail.deliver("during the split", None).await;
    assert!(
        until(s(20), || has(a.dir(), "during the split")
            && has(b.dir(), "during the split"))
        .await
        .is_some(),
        "each fetched it"
    );
    a.reach(true).await;
    b.reach(true).await;
    let one = until(s(30), || {
        (a.leads() && b.follows()) || (b.leads() && a.follows())
    })
    .await;
    assert!(
        one.is_some(),
        "one lead: a {:?}, b {:?}",
        a.claim(),
        b.claim()
    );
    let equal = until(s(30), || same(&a, &b)).await;
    assert!(equal.is_some(), "{}", difference(&a, &b));
    assert!(
        !in_inbox(a.dir(), &e) && !in_inbox(b.dir(), &e),
        "the change stands"
    );
    assert!(
        always(s(5), || a.leads() != b.leads()).await,
        "and one lead stays: a {:?}, b {:?}",
        a.claim(),
        b.claim()
    );
    eprintln!(
        "suite: both led {t:?} after the cut; healed to one lead in {one:?}, the same mail in {equal:?}"
    );
    finish(vec![b, a]).await;
    passed("6 split", began);
}

/// 7. Two signed in, each fetching alone; one invites the other. The inviter keeps the account (rank
/// by id alone would give it to the joiner), past the time rank could move it, and the joiner pulls
/// the inviter's feed within a second and stops asking Gmail.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s07_a_join_leaves_the_account_with_the_inviter_and_the_joiner_pulls_at_once() {
    let began = Instant::now();
    let w = World::new("join").await;
    w.gmail.seed("join", 4).await;
    let x = w.server("x", true).await;
    let y = w.server("y", true).await;
    // Joined as soon as each has the mail: a has:attachment scan may still be under way on the
    // joiner, and stops when it follows (f501870).
    assert!(
        until(s(60), || entries(x.dir()) == 4 && entries(y.dir()) == 4)
            .await
            .is_some(),
        "both fetched alone"
    );
    let (inviter, joiner) = if x.id() > y.id() { (x, y) } else { (y, x) };
    assert!(
        !applied(joiner.dir()) && joiner.claim().is_none(),
        "alone it copies nothing"
    );
    join(&inviter, &joiner).await;
    // It follows, and so asks for the inviter's feed, at once; a lead that hasn't read Gmail since its
    // term began holds the ask until it has (4379a5b).
    let mut follows = None;
    let joined = Instant::now();
    let pulled = until(s(10), || {
        if follows.is_none() && joiner.follows() && inviter.leads() {
            follows = Some(joined.elapsed());
        }
        follows.is_some() && applied(joiner.dir())
    })
    .await;
    // Immediate pull on join must happen well before the 15 s periodic mesh loop (`LOOK_ALONE` / `EVERY`).
    assert!(
        follows.is_some_and(|t| t < s(5)),
        "the joiner follows the inviter {follows:?} after the join: inviter {:?}, joiner {:?}",
        inviter.claim(),
        joiner.claim()
    );
    assert!(
        pulled.is_some_and(|t| t < s(5)),
        "the joiner applied the inviter's feed {pulled:?} after the join"
    );
    joiner.provider().clear();
    let kept = always(s(40), || inviter.leads() && !joiner.leads()).await;
    assert!(
        kept,
        "the inviter led all along: inviter {:?}, joiner {:?}",
        inviter.claim(),
        joiner.claim()
    );
    w.gmail.deliver("after the join", None).await;
    assert!(
        until(s(10), || has(joiner.dir(), "after the join"))
            .await
            .is_some(),
        "new mail comes to the joiner"
    );
    assert_eq!(
        joiner.provider().total(),
        0,
        "the joiner asked Gmail: {:?}",
        joiner.provider().asked()
    );
    eprintln!("suite: the joiner followed {follows:?} and had a page {pulled:?} after the join");
    finish(vec![joiner, inviter]).await;
    passed("7 join", began);
}

/// 8. Contract A1: a send whose answer is lost may have gone, and is never sent again by itself,
/// by the server that froze it or by another, across a takeover and a restart. Gmail gives each
/// send a Message-ID of its own, so the Sent copy can't be found by the one sent: it is known by all
/// the rest of it. With the Message-ID kept, it is found by that. Either way the send is done, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s08_a1_a_send_whose_answer_is_lost_is_never_sent_twice() {
    let began = Instant::now();
    tokio::join!(
        lost_with_message_id_rewritten(),
        lost_with_message_id_kept(),
        sent_again_with_the_copy_there()
    );
    passed("8 A1", began);
}

async fn lost_with_message_id_rewritten() {
    let w = World::new("a1").await;
    w.gmail.seed("a1", 2).await;
    let (a, b) = pair(&w, true, 2).await;
    a.provider().lose_answers(SEND, true);
    let on_a = a.send("lost on the lead").await;
    let t = a.outgoing_until(on_a, "accepted", s(60)).await;
    assert!(t.is_some(), "the lead's: {}", a.outgoing(on_a).await);
    b.provider().lose_answers(SEND, true);
    let on_b = b.send("lost on the follower").await;
    let t = b.outgoing_until(on_b, "accepted", s(60)).await;
    assert!(t.is_some(), "the follower's: {}", b.outgoing(on_b).await);
    let sends = |x: &Server| x.provider().count(SEND);
    assert_eq!((sends(&a), sends(&b)), (1, 1), "each sent its own, once");
    a.provider().lose_answers(SEND, false);
    b.provider().lose_answers(SEND, false);
    let spec = a.stop().await;
    assert!(
        until(s(10), || b.leads()).await.is_some(),
        "B took over: {:?}",
        b.claim()
    );
    tokio::time::sleep(s(10)).await;
    assert_eq!(b.outgoing(on_b).await, "accepted");
    let a = spec.start().await;
    assert!(
        until(s(40), || a.follows()).await.is_some(),
        "A follows when it is back: {:?}",
        a.claim()
    );
    tokio::time::sleep(s(5)).await;
    assert_eq!(
        (a.outgoing(on_a).await, b.outgoing(on_b).await),
        ("accepted".to_owned(), "accepted".to_owned())
    );
    assert_eq!(
        (sends(&a), sends(&b)),
        (1, 1),
        "never again: {:?} {:?}",
        a.provider().calls(),
        b.provider().calls()
    );
    finish(vec![a, b]).await;
}

/// "Send again", pressed until the account has a hand free for it.
async fn send_again(a: &Server, op: i64) -> Result<Answer, Fault> {
    for _ in 0..400 {
        match a.command(Command::RetrySend(op)).await {
            Err(Fault::Full) => tokio::time::sleep(Duration::from_millis(50)).await,
            said => return said,
        }
    }
    Err(Fault::Full)
}

/// The copy is there under Gmail's own Message-ID, and can't be read just then: "Send again" sends
/// nothing, and once it can be read, it was sent.
async fn sent_again_with_the_copy_there() {
    const READ: &str = "GET messages/ID";
    let w = World::new("a1-again").await;
    w.gmail.seed("again", 2).await;
    let a = w.server("a", true).await;
    assert!(until(s(40), || has(a.dir(), "again 1")).await.is_some(), "the first mail");
    a.provider().lose_answers(SEND, true);
    a.provider().lose_answers(READ, true);
    let op = a.send("there all along").await;
    assert!(a.outgoing_until(op, "unconfirmed", s(90)).await.is_some(), "{}", a.outgoing(op).await);
    a.provider().lose_answers(SEND, false);
    let said = send_again(&a, op).await;
    // (What is sent again waits ten seconds.)
    tokio::time::sleep(s(13)).await;
    assert_eq!((a.outgoing(op).await.as_str(), a.provider().count(SEND)), ("unconfirmed", 1), "{said:?}");
    assert!(!matches!(said, Ok(_) | Err(Fault::Full | Fault::Invalid)), "it did look, and says that it couldn't: {said:?}");
    a.provider().lose_answers(READ, false);
    let _said = send_again(&a, op).await;
    assert!(a.outgoing_until(op, "accepted", s(60)).await.is_some(), "{}", a.outgoing(op).await);
    assert_eq!(a.provider().count(SEND), 1, "never again");
    finish(vec![a]).await;
}

/// A server that follows and sends by its own sign-in looks again for what it sent, though it
/// doesn't fetch the account's mail.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s08b_the_follower_looks_for_what_it_sent_itself() {
    const READ: &str = "GET messages/ID";
    let w = World::new("a1-own").await;
    w.gmail.seed("own", 2).await;
    let (a, b) = pair(&w, true, 2).await;
    b.provider().lose_answers(SEND, true);
    b.provider().lose_answers(READ, true);
    let op = b.send("sent by the follower").await;
    assert!(b.outgoing_until(op, "unconfirmed", s(90)).await.is_some(), "{}", b.outgoing(op).await);
    b.provider().lose_answers(READ, false);
    assert!(b.follows());
    assert!(b.outgoing_until(op, "accepted", s(60)).await.is_some(), "it never looked again: {}", b.outgoing(op).await);
    assert_eq!((a.provider().count(SEND), b.provider().count(SEND)), (0, 1));
    finish(vec![a, b]).await;
}

/// The second look reads only what came to Sent since the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s08c_a_second_look_reads_only_what_is_new() {
    const READ: &str = "GET messages/ID";
    let w = World::new("a1-cheap").await;
    w.gmail.seed("cheap", 2).await;
    let a = w.server("a", true).await;
    assert!(until(s(40), || has(a.dir(), "cheap 1")).await.is_some(), "the first mail");
    for n in 0..20 {
        let raw = format!("From: Alpha <{ME}>\r\nTo: Cy <cy@quietmail.example>\r\nSubject: Before {n}\r\nMessage-ID: <before-{n}@example.org>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nHi {n}.\r\n");
        w.gmail.api(Method::POST, "messages", Some(json!({"raw": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw), "labelIds": ["SENT"]}))).await;
    }
    assert!(until(s(40), || has(a.dir(), "Before 19")).await.is_some(), "the sent mail");
    a.provider().lose_answers(SEND, true);
    a.provider().lose_answers(READ, true);
    let op = a.send("not there any more").await;
    assert!(a.outgoing_until(op, "unconfirmed", s(90)).await.is_some(), "{}", a.outgoing(op).await);
    // Its copy goes to the trash in another program, so that no look finds it.
    let sent = w.gmail.api(Method::GET, "messages?labelIds=SENT&maxResults=1", None).await;
    let copy = sent["messages"][0]["id"].as_str().unwrap().to_owned();
    w.gmail.api(Method::POST, &format!("messages/{copy}/trash"), None).await;
    a.provider().lose_answers(READ, false);
    let mut reads = vec![];
    // (Not while Gmail still counts as out of reach: the first look is the first that asks it anything.)
    const LIST: &str = "GET messages";
    let started = Instant::now();
    while reads.len() < 2 {
        assert!(started.elapsed() < s(60), "it never looked: {:?}", a.provider().calls());
        let before = (a.provider().count(LIST), a.provider().count(READ));
        let said = a.command(Command::DriveOutgoing(op)).await;
        if said.is_ok() && a.provider().count(LIST) >= before.0 + 3 {
            reads.push(a.provider().count(READ) - before.1);
        }
        assert_eq!(a.outgoing(op).await, "unconfirmed");
        tokio::time::sleep(s(1)).await;
    }
    eprintln!("suite: two looks among 20 sent mails read {reads:?} of them");
    assert!(reads[1] <= 2, "read again: {reads:?}");
    finish(vec![a]).await;
}

async fn lost_with_message_id_kept() {
    let w = World::with("a1-kept", true).await;
    w.gmail.seed("kept", 2).await;
    let (a, b) = pair(&w, true, 2).await;
    a.provider().lose_answers(SEND, true);
    let op = a.send("lost, then found").await;
    let t = a.outgoing_until(op, "accepted", s(60)).await;
    assert!(t.is_some(), "found in Sent: {}", a.outgoing(op).await);
    tokio::time::sleep(s(5)).await;
    assert_eq!((a.provider().count(SEND), b.provider().count(SEND)), (1, 0));
    finish(vec![b, a]).await;
}

/// 9. A server with no sign-in for the account gives its send to the lead, which sends it once; what
/// became of it (accepted) and the sent copy come back to it by the feed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s09_a_server_with_no_sign_in_relays_its_send() {
    let began = Instant::now();
    let w = World::new("relay").await;
    w.gmail.seed("relay", 2).await;
    let (a, b) = pair(&w, false, 2).await;
    let op = b.send("relayed").await;
    // Relayed, then the lead's word on it by the feed (security review M2).
    let t = b.outgoing_until(op, "accepted", s(60)).await;
    assert!(
        t.is_some(),
        "accepted by the lead: {}",
        b.outgoing(op).await
    );
    assert!(
        until(s(20), || a.provider().count(SEND) == 1)
            .await
            .is_some(),
        "the lead sent it"
    );
    let copy = until(s(20), || has(b.dir(), "relayed")).await;
    assert!(copy.is_some(), "the sent copy is on B by the feed");
    let sent = format!(
        "SELECT count(*) FROM entries e JOIN conversations c ON c.a=e.a AND c.id=e.conversation JOIN memberships m ON m.a=e.a AND m.entry=e.id WHERE e.a='{ACCOUNT}' AND c.title='relayed' AND m.box LIKE '%:SENT' AND e.id NOT LIKE '%:out:%'"
    );
    assert!(
        until(s(10), || sql(b.dir(), &sent) == "1").await.is_some(),
        "in Sent once: {}",
        sql(b.dir(), &sent)
    );
    tokio::time::sleep(s(5)).await;
    assert_eq!(
        a.provider().count(SEND),
        1,
        "once: {:?}",
        a.provider().calls()
    );
    eprintln!("suite: relayed in {t:?}, its copy on B {copy:?} after");
    finish(vec![b, a]).await;
    passed("9 relay", began);
}

/// A pairing link spent as an app spends it, with its key and the proof it holds it (signed over
/// the server's id, the code and the Host as sent): the device's id and its token there.
async fn pair_on(server: &Server, app: &Identity) -> (String, String) {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let (st, code) = server.local(Method::POST, "/api/pair", None).await;
    assert_eq!(st, StatusCode::OK, "{code}");
    let code = code["code"].as_str().unwrap();
    let url = format!("/auth/connect/{code}");
    let host = server.url().trim_start_matches("http://").to_owned();
    let proof = inbox_mesh::pairing_proof(&inbox_mesh::ServerId(server.id()), code, &host);
    let body = json!({"device": "Inbox on a phone", "key": app.public().text(), "signature": b64.encode(app.sign(&proof))});
    // As the app does it: with the service's secret, or its key isn't taken.
    let (status, v) = server.local(Method::POST, &url, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "paired with its key: {v}");
    let id = v["device"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        id,
        inbox_mesh::device_id(&app.public()),
        "the id is the key's"
    );
    (id, format!("Bearer {}", v["token"].as_str().unwrap()))
}

/// A session for a device on a server by its key, at that server's mesh listener: the token.
async fn key_session(server: &Server, device: &str, app: &Identity) -> Option<String> {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let at = server.at().unwrap();
    let c = caller(server.key(), None);
    let post = |path: &str, body: Value| {
        c.post(format!("https://{at}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
    };
    let r = post("/auth/key/challenge", json!({"device": device}))
        .await
        .ok()?;
    let v: Value = serde_json::from_slice(&r.bytes().await.ok()?).ok()?;
    let nonce: [u8; 32] = b64.decode(v["nonce"].as_str()?).ok()?.try_into().ok()?;
    let proof =
        inbox_mesh::device_proof(&inbox_mesh::ServerId(server.id()), &at.to_string(), &nonce);
    let r = post(
        "/auth/key/session",
        json!({"device": device, "nonce": v["nonce"], "signature": b64.encode(app.sign(&proof))}),
    )
    .await
    .ok()?;
    let v: Value = serde_json::from_slice(&r.bytes().await.ok()?).ok()?;
    v["token"].as_str().map(|t| format!("Bearer {t}"))
}

/// 10. A removed server's live poll on the lead ends at once, it is fed no more, and it refuses the
/// devices the others brought (paired with a key, vouched by another Mac); what it paired itself
/// stays there, and the others keep what they paired.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s10_a_removal_cuts_a_live_poll_and_the_removed_server_refuses_the_meshs_devices() {
    let began = Instant::now();
    let w = World::new("remove").await;
    w.gmail.seed("remove", 2).await;
    let (a, b) = pair(&w, false, 2).await;
    // A phone paired on A with its key, and another paired on B itself.
    let (app, _) = Identity::generate().unwrap();
    let (device, on_a_token) = pair_on(&a, &app).await;
    let (own, _) = Identity::generate().unwrap();
    let (own_device, own_token) = pair_on(&b, &own).await;
    let a_id = a.id();
    let there = until(s(5), || {
        b.core().view().is_some_and(|v| {
            v.devices
                .iter()
                .any(|d| d.id == device && d.added_by == a_id && d.removed_ms.is_none())
        })
    })
    .await;
    assert!(there.is_some(), "B has the device A paired, as A's");
    // It may sign in on B whenever it likes: B's page names it before it has.
    let (_, v) = b.local(Method::GET, "/api/phone", None).await;
    assert!(v["phones"].as_array().unwrap().iter().any(|p| p["id"] == device.as_str() && p["seen_ms"] == 0), "{v}");
    let token = key_session(&b, &device, &app)
        .await
        .expect("a session on B by its key");
    let on_b = &b;
    let info =
        |bearer: String| async move { on_b.call(Method::GET, "/api/info", &bearer, None).await.0 };
    let on_a = &a;
    let info_a =
        |bearer: String| async move { on_a.call(Method::GET, "/api/info", &bearer, None).await.0 };
    assert_eq!(info(token.clone()).await, StatusCode::OK);
    assert_eq!(info(own_token.clone()).await, StatusCode::OK);
    let events = reqwest::Client::new()
        .get(format!("{}/api/events", b.url()))
        .header("authorization", &token)
        .send()
        .await
        .unwrap();
    let stream = tokio::spawn(async move {
        let mut events = events;
        while let Ok(Some(_)) = events.chunk().await {}
        Instant::now()
    });
    // B's poll on A by B's own key, as B's engine polls: from each page's end, waiting for the next.
    let removed_at: Arc<Mutex<Option<Instant>>> = Arc::default();
    let asking: Arc<Mutex<Option<Instant>>> = Arc::default();
    let poller = {
        let client = caller(a.key(), Some(&b.identity()));
        let base = format!(
            "https://{}/mesh/v1/changes?account={ACCOUNT}&wait=25",
            a.at().unwrap()
        );
        let mut after = a.claim().unwrap().seq;
        let (removed_at, asking) = (removed_at.clone(), asking.clone());
        tokio::spawn(async move {
            let mut fed_after = 0;
            loop {
                let started = Instant::now();
                *asking.lock().unwrap() = Some(started);
                let answer = client
                    .get(format!("{base}&after={after}"))
                    .timeout(s(40))
                    .send()
                    .await;
                let ended = Instant::now();
                *asking.lock().unwrap() = None;
                let late = removed_at.lock().unwrap().is_some_and(|t| ended > t);
                match answer {
                    Ok(r) if r.status().is_success() => {
                        let page = Page::unpack(&r.bytes().await.unwrap(), 128 << 20).unwrap();
                        fed_after += usize::from(late);
                        after = page.to;
                    }
                    other => return (started, ended, other.map(|r| r.status()), fed_after),
                }
            }
        })
    };
    let waiting = until(s(10), || {
        asking
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed() > Duration::from_millis(300))
    })
    .await;
    assert!(waiting.is_some(), "B's poll waits for A's next change");
    let removed = Instant::now();
    *removed_at.lock().unwrap() = Some(removed);
    let (st, v) = a
        .local(
            Method::DELETE,
            &format!("/api/mesh/servers/{}", b.id()),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{v}");
    let (started, ended, answer, fed_after) = poller.await.unwrap();
    let cut = ended.duration_since(removed);
    assert!(
        started < removed && cut < s(1) && fed_after == 0,
        "the poll begun {:?} before the removal ended {cut:?} after it ({answer:?}), with {fed_after} pages after it",
        removed.saturating_duration_since(started)
    );
    assert!(
        until(s(3), || b.sees(&b.id()).as_deref() == Some("Removed"))
            .await
            .is_some(),
        "B knows: {:?}",
        b.sees(&b.id())
    );
    let mut refused = None;
    for _ in 0..200 {
        if info(token.clone()).await == StatusCode::UNAUTHORIZED {
            refused = Some(removed.elapsed());
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        refused.is_some_and(|t| t < s(1)),
        "the device's token on B refused {refused:?} after the removal"
    );
    // What B paired itself stays there; A keeps the phone it paired.
    assert_eq!(info(own_token).await, StatusCode::OK, "B's own phone stays");
    // Its key makes no new session on a removed Mac; that it was signed out is never said: it wasn't.
    let (_, said) = b.call(Method::POST, "/auth/key/challenge", "", Some(json!({"device": own_device}))).await;
    assert_ne!(said["error"], "removed", "{said}");
    assert_eq!(
        info_a(on_a_token).await,
        StatusCode::OK,
        "A's phone is A's still"
    );
    let kept = a
        .core()
        .view()
        .unwrap()
        .devices
        .into_iter()
        .find(|d| d.id == device);
    assert!(
        kept.as_ref().is_some_and(|d| d.removed_ms.is_none()),
        "A lists it: {kept:?}"
    );
    assert!(
        a.core()
            .view()
            .unwrap()
            .devices
            .iter()
            .all(|d| d.id != own_device || d.removed_ms.is_some()),
        "A doesn't keep the one only the removed Mac paired"
    );
    let closed = tokio::time::timeout(s(3), stream).await;
    assert!(closed.is_ok(), "and its open stream on B ended");
    let (st, _) = b.local(Method::GET, "/api/info", None).await;
    assert_eq!(st, StatusCode::OK, "B's own programs still get in");
    w.gmail.deliver("after the removal", None).await;
    assert!(
        until(s(10), || has(a.dir(), "after the removal"))
            .await
            .is_some()
    );
    tokio::time::sleep(s(3)).await;
    assert!(!has(b.dir(), "after the removal"), "B is fed no more");
    eprintln!(
        "suite: the poll ended {cut:?} after the removal, the token was refused {refused:?} after it"
    );
    finish(vec![b, a]).await;
    passed("10 removal", began);
}

/// 11. One server alone: it fetches, sends and changes mail as before, opens no listener for others
/// and writes no marks for a feed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s11_a_lone_server_opens_no_listener_and_writes_no_marks() {
    let began = Instant::now();
    let w = World::new("alone").await;
    w.gmail.seed("alone", 5).await;
    let a = w.server("a", true).await;
    assert!(
        until(s(60), || entries(a.dir()) == 5).await.is_some(),
        "it fetched: {}",
        entries(a.dir())
    );
    w.gmail.deliver("alone later", None).await;
    assert!(until(s(10), || has(a.dir(), "alone later")).await.is_some());
    let (c, _) = conversation(a.dir(), "alone 0").unwrap();
    let op = a.act(&c, MailAction::Star(true)).await;
    assert!(
        a.settled(op, s(20)).await.is_some(),
        "{:?}",
        a.receipt(op).await
    );
    let sent = a.send("alone, sent").await;
    assert!(
        a.outgoing_until(sent, "accepted", s(60)).await.is_some(),
        "{}",
        a.outgoing(sent).await
    );
    tokio::time::sleep(s(2)).await;
    assert!(
        a.core().listening().is_empty(),
        "listening at {:?}",
        a.core().listening()
    );
    let view = a.core().view().unwrap();
    assert!(
        view.servers.len() == 1
            && view.servers[0]
                .addresses
                .iter()
                .all(|x| !x.url.starts_with("wss://")),
        "{:?}",
        view.servers
    );
    assert!(a.claim().is_none(), "no claims: {:?}", a.engine().claims());
    let marks = sql(a.dir(), "SELECT count(*) FROM repl_mark");
    assert!(
        marks == "0" || marks.contains("no such table"),
        "marks: {marks}"
    );
    finish(vec![a]).await;
    passed("11 alone", began);
}

/// A draft begun on another device and open here, which is sent from there meanwhile, or only
/// deleted; then a line is written here, saved and sent. Never does it go twice by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s20_a_draft_sent_from_another_device_is_not_sent_again() {
    let began = Instant::now();
    let w = World::with("drafts", true).await;
    let raw = |n: usize, mid: &str| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("From: Alpha <{ME}>\r\nTo: Cat <cat@example.org>\r\nSubject: The lease {n}\r\nMessage-ID: <{mid}{n}@example.org>\r\nDate: Thu, 24 Dec 2026 12:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHere it is.\r\n"))
    };
    let cases = ["sent", "sent under another id", "sent after it was saved here", "deleted"];
    let mut there = vec![];
    for n in 0..cases.len() {
        let v = w.gmail.api(Method::POST, "drafts", Some(json!({"message": {"raw": raw(n, "begun")}}))).await;
        there.push(v["id"].as_str().unwrap().to_owned());
    }
    let a = w.server("a", true).await;
    let mut ends = vec![];
    for (n, how) in cases.into_iter().enumerate() {
        let title = format!("The lease {n}");
        assert!(until(s(40), || conversation(a.dir(), &title).is_some()).await.is_some(), "{how}: the draft never came");
        let (conversation, entry) = conversation(a.dir(), &title).unwrap();
        let key = Key { account: ACCOUNT.into(), id: conversation };
        let _text = a.command(Command::Hydrate { key, message: entry.clone() }).await;
        let Ok(Answer::Draft(mut d)) = a.command(Command::ContinueDraft { account: ACCOUNT.into(), entry }).await else { panic!("{how}: not opened") };
        let last = how == "sent after it was saved here";
        for elsewhere_first in if last { vec![false, true] } else { vec![true] } {
            if elsewhere_first {
                let sent = |mid: &str| Some(json!({"raw": raw(n, mid), "labelIds": ["SENT"]}));
                match how {
                    "sent" => drop(w.gmail.api(Method::POST, "drafts/send", Some(json!({"id": there[n]}))).await),
                    "sent under another id" => {
                        w.gmail.api(Method::DELETE, &format!("drafts/{}", there[n]), None).await;
                        w.gmail.api(Method::POST, "messages", sent("other")).await;
                    }
                    "deleted" => drop(w.gmail.api(Method::DELETE, &format!("drafts/{}", there[n]), None).await),
                    _ => drop(w.gmail.api(Method::POST, "messages", sent("begun")).await),
                }
                if last {
                    break;
                }
            }
            let mut fields = d.fields.clone();
            fields.body.push_str("\nAnd the keys.");
            let Ok(Answer::Draft(written)) = a.command(Command::SaveDraft { from: None, id: d.id.clone(), revision: d.revision, fields }).await else { panic!("{how}: not kept") };
            d = written;
            a.command(Command::FlushDraft { id: d.id.clone() }).await.unwrap();
            let began = Instant::now();
            loop {
                let said = match a.command(Command::GetDraft(d.id.clone())).await {
                    Ok(Answer::Draft(d)) => format!("{:?}", d.server),
                    _ => "gone".into(),
                };
                if !["Pending", "Saving", "Local"].iter().any(|x| said.starts_with(x)) {
                    eprintln!("suite: {how}: {said}");
                    break;
                }
                assert!(began.elapsed() < s(40), "{how}: never saved: {said}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        let before = a.provider().count(SEND);
        let end = match a.command(Command::SendDraft { id: d.id.clone(), revision: d.revision }).await {
            Ok(Answer::Submission(o)) => {
                let began = Instant::now();
                while matches!(a.outgoing(o.id).await.as_str(), "held" | "submitting") && began.elapsed() < s(60) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                a.outgoing(o.id).await
            }
            _ => "no draft".into(),
        };
        ends.push(format!("{how}: {end}, went {}", a.provider().count(SEND) - before));
    }
    assert_eq!(ends, ["sent: no draft, went 0", "sent under another id: maybe sent, went 0", "sent after it was saved here: maybe sent, went 0", "deleted: accepted, went 1"]);
    finish(vec![a]).await;
    passed("20 drafts", began);
}

/// 21. Changes to Gmail are turned off while an email is on its way out, of which nothing has left: it
/// is a draft with the others that wait, not one that may have been sent. (As at a start with an email
/// that is due: it goes first, and the sign-in before it hangs.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s21_changes_turned_off_in_the_middle_of_a_send_leave_a_draft() {
    const SIGN_IN: &str = "POST /oauth/token";
    let began = Instant::now();
    let w = World::new("off").await;
    w.gmail.seed("off", 2).await;
    let a = w.server("a", true).await;
    assert!(until(s(60), || entries(a.dir()) >= 2).await.is_some(), "it has the mail");
    let door = a.provider().clone();
    let op = a.send("on its way").await;
    let spec = a.stop().await;
    tokio::time::sleep(s(11)).await;
    door.hold(SIGN_IN, true);
    let a = spec.start().await;
    let sent = a.outgoing_until(op, "submitting", s(30)).await;
    assert!(sent.is_some(), "it never went out: {}, {:?}", a.outgoing(op).await, door.calls());
    a.command(Command::DisableGoogleWrites { account: ACCOUNT.into() }).await.expect("turned off");
    assert_eq!(a.outgoing(op).await, "canceled");
    let Ok(Answer::Submission(o)) = a.command(Command::Outgoing(op)).await else { panic!("no such send") };
    let draft = a.command(Command::GetDraft(o.draft.id.clone())).await;
    assert!(matches!(&draft, Ok(Answer::Draft(d)) if d.fields.subject == "on its way"), "{draft:?}");
    door.hold(SIGN_IN, false);
    tokio::time::sleep(s(3)).await;
    assert_eq!(door.count(SEND), 0, "it went all the same");
    finish(vec![a]).await;
    passed("21 turned off", began);
}

/// 22. An IMAP account with one folder the server never opens still catches up for linked Macs:
/// the follower receives the initial mail and new arrivals while that folder stays refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s22_a_refused_folder_does_not_stop_the_linked_mac() {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::process::{Command as Program, Stdio};
    let began = Instant::now();
    let w = World::new("refused-imap").await;
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../inbox-engine/tests/mailserver/chaos.py");
    let state = w.root.join("imap-state");
    let py = if cfg!(windows) { "python" } else { "python3" };
    let mut child = Program::new(py)
        .args(["-B", &script.to_string_lossy(), "--seed", "1", "--state", &state.to_string_lossy()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start chaos.py");
    let mut to = child.stdin.take().unwrap();
    let mut from = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    from.read_line(&mut line).unwrap();
    let ports: Value = serde_json::from_str(&line).expect("chaos ports");
    let mut ask = |cmd: Value| -> Value {
        writeln!(to, "{cmd}").unwrap();
        to.flush().unwrap();
        let mut out = String::new();
        from.read_line(&mut out).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], true, "{v}");
        v
    };
    ask(json!({"do": "folder", "user": "bea@mail.test", "make": "Shared"}));
    ask(json!({"do": "quirk", "refuse": ["Shared"]}));
    ask(json!({"do": "put", "user": "bea@mail.test", "in": "INBOX", "raw":
        "From: Ana <ana@mail.test>\r\nTo: bea@mail.test\r\nSubject: Before join\r\nMessage-ID: <before-join@mail.test>\r\nDate: {now}\r\n\r\nHello.\r\n"
    }));

    let a = w.server("a", false).await;
    a.command(Command::Add(inbox_api::AccountInput::Imap(inbox_api::ImapInput {
        name: ACCOUNT.into(),
        host: "127.0.0.1".into(),
        user: "bea@mail.test".into(),
        port: ports["imap_tls"].as_u64().unwrap() as u16,
        tls: inbox_api::Tls::Implicit,
        password: zeroize::Zeroizing::new("app-pass-1234".into()),
        test_ca: Some(ports["cert"].as_str().unwrap().into()),
        fixture_secret_file: true,
        smtp: None,
        receive_only: true,
    })))
    .await
    .expect("add imap");
    assert!(until(s(30), || has(a.dir(), "Before join")).await.is_some(), "A synced initial mail");

    let b = w.server("b", false).await;
    join(&a, &b).await;
    assert!(
        until(s(40), || has(b.dir(), "Before join")).await.is_some(),
        "linked Mac B did not receive initial mail while Shared was refused"
    );
    assert!(a.leads() && b.follows(), "a {:?}, b {:?}", a.claim(), b.claim());

    ask(json!({"do": "put", "user": "bea@mail.test", "in": "INBOX", "raw":
        "From: Ana <ana@mail.test>\r\nTo: bea@mail.test\r\nSubject: After join with Shared refused\r\nMessage-ID: <after-join@mail.test>\r\nDate: {now}\r\n\r\nStill arriving.\r\n"
    }));
    assert!(
        until(s(40), || has(b.dir(), "After join with Shared refused")).await.is_some(),
        "linked Mac B did not receive new mail while Shared was refused"
    );

    drop(to);
    let _ = child.kill();
    let _ = child.wait();
    finish(vec![b, a]).await;
    passed("22 refused folder mesh", began);
}

/// A phone let in with the window's code and the person's yes; it hasn't signed in yet.
async fn let_a_phone_in(a: &Server, app: &Identity) {
    let (st, v, _) = yes_to_a_phone(a, app).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}
/// The answer to the yes, and what the phone hears then.
async fn yes_to_a_phone(a: &Server, app: &Identity) -> (StatusCode, Value, Value) {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let (st, v) = a.local(Method::POST, "/api/phone/code", None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let code = v["code"]["link"].as_str().unwrap().split(['?', '&']).find_map(|p| p.strip_prefix("c=")).unwrap().to_owned();
    let at = a.at().unwrap();
    let to = async |path: &str, body: Value| {
        let r = caller(a.key(), None).post(format!("https://{at}{path}")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap()
    };
    let proof = inbox_mesh::pairing_proof(&inbox_mesh::ServerId(a.id()), &code, &at.to_string());
    let promised = b64.encode(inbox_mesh::commitment(&app.public(), &[1; 32]).unwrap());
    let asked = to("/auth/phone/ask", json!({"code": code, "name": "iPhone", "key": app.public().text(), "commitment": promised, "signature": b64.encode(app.sign(&proof))})).await;
    to("/auth/phone/open", json!({"id": asked["id"], "nonce": b64.encode([1u8; 32])})).await;
    let shown = a.local(Method::GET, "/api/phone/asking", None).await.1["asking"]["id"].as_str().unwrap().to_owned();
    let (st, v) = a.local(Method::POST, &format!("/api/phone/asking/{shown}"), Some(json!({"allow": true}))).await;
    (st, v, to("/auth/phone/wait", json!({"id": asked["id"]})).await)
}

/// 35. Eight at once, and why a ninth isn't let in is said on both sides; one that was disconnected
/// takes nobody's place, and never comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s35_a_ninth_phone_hears_why_and_a_disconnected_one_takes_no_place() {
    let began = Instant::now();
    let w = World::new("ninth").await;
    let a = w.server("a", false).await;
    let new = || Identity::generate().unwrap().0;
    let apps: Vec<Identity> = (0..8).map(|_| new()).collect();
    for app in &apps {
        let_a_phone_in(&a, app).await;
    }
    let shown = async || a.local(Method::GET, "/api/phone", None).await.1["phones"].as_array().unwrap().len();
    assert_eq!(shown().await, 8, "all that count are shown");
    // As many sessions as there may be: another would end the oldest one, a connected phone's among them.
    let (served, core) = (a.served().clone(), a.core().clone());
    while served.auth.devices().len() < 100 {
        served.auth.issue("Browser", SessionKind::Token, &served.auth.basis(), false).unwrap().unwrap();
    }
    let all = || served.auth.devices().into_iter().map(|d| (d.id, d.created_ms)).collect::<Vec<_>>();
    let before = all();
    let ninth = new();
    let (st, v, heard) = yes_to_a_phone(&a, &ninth).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::CONFLICT, Some("full")), "{v}");
    assert_eq!(all(), before, "somebody went for one that wasn't let in");
    assert!(apps.iter().all(|app| core.device(&inbox_mesh::device_id(&app.public())).is_some()));
    for (id, _) in before.iter().filter(|(id, _)| core.device(id).is_none()) {
        served.auth.revoke(id).1.unwrap();
    }
    assert_eq!((heard["state"].as_str(), heard["words"].as_str()), (Some("failed"), Some(inbox_api::connect::FULL)), "{heard}");
    let refused = inbox_mesh::device_id(&ninth.public());
    assert!(shown().await == 8 && a.core().device(&refused).is_none() && !a.core().was_removed(&refused), "nothing of it was kept");
    assert!(key_session(&a, &refused, &ninth).await.is_none());
    // One goes, and the same phone comes in.
    let gone = inbox_mesh::device_id(&apps[0].public());
    assert_eq!(a.local(Method::DELETE, &format!("/api/devices/{gone}"), None).await.0, StatusCode::NO_CONTENT);
    let_a_phone_in(&a, &ninth).await;
    assert!(key_session(&a, &refused, &ninth).await.is_some());
    assert!(key_session(&a, &gone, &apps[0]).await.is_none() && a.core().was_removed(&gone));
    assert_eq!(shown().await, 8);
    finish(vec![a]).await;
    passed("35 ninth", began);
}

/// 36. With another Mac linked, only what this one connected counts, and it says so; a phone the other one
/// connected stays as it was when this one has no room for it: no record of it here, and nobody tells it
/// that it was removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s36_a_phone_of_another_mac_leaves_nothing_behind_where_there_is_no_room() {
    let began = Instant::now();
    let w = World::new("others").await;
    let (a, b) = (w.server("a", false).await, w.server("b", false).await);
    join(&a, &b).await;
    let theirs = Identity::generate().unwrap().0;
    let id = inbox_mesh::device_id(&theirs.public());
    b.core().add_device("iPhone", theirs.public()).unwrap();
    assert!(until(s(30), || a.core().device(&id).is_some()).await.is_some(), "A never heard of it");
    for _ in 0..8 {
        let_a_phone_in(&a, &Identity::generate().unwrap().0).await;
    }
    let (st, v, heard) = yes_to_a_phone(&a, &theirs).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::CONFLICT, Some("full_here")), "{v}");
    assert_eq!(heard["words"].as_str(), Some(inbox_api::connect::FULL_HERE), "{heard}");
    assert!(a.served().auth.devices().iter().all(|d| d.id != id), "a record of it stayed");
    assert!(a.core().device(&id).is_some() && !a.core().was_removed(&id) && !b.core().was_removed(&id), "it was cut off");
    assert!(key_session(&a, &id, &theirs).await.is_some(), "it still signs in by its key");
    finish(vec![b, a]).await;
    passed("36 others", began);
}

/// 34. A phone that signs in by its key at the moment it is disconnected has no session afterwards,
/// whichever came first; and one that gives its key twice at once keeps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s34_a_session_never_outlives_a_removal_and_a_key_given_twice_stays() {
    let began = Instant::now();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let w = World::new("late").await;
    let a = w.server("a", false).await;
    let mut late = 0;
    for round in 0..10u64 {
        let app = Identity::generate().unwrap().0;
        let device = inbox_mesh::device_id(&app.public());
        let_a_phone_in(&a, &app).await;
        let path = format!("/api/devices/{device}");
        let out = async {
            tokio::time::sleep(Duration::from_micros(round * 400)).await;
            a.local(Method::DELETE, &path, None).await.0
        };
        let (token, st) = tokio::join!(key_session(&a, &device, &app), out);
        assert_eq!(st, StatusCode::NO_CONTENT);
        assert!(a.core().device(&device).is_none(), "round {round}: its key stayed");
        let now = a.local(Method::GET, "/api/phone", None).await.1;
        assert!(now["phones"].as_array().unwrap().is_empty(), "round {round}: {now}");
        if let Some(token) = token {
            late += 1;
            assert_eq!(a.call(Method::GET, "/api/info", &token, None).await.0, StatusCode::UNAUTHORIZED, "round {round}: its session stayed");
        }
    }
    eprintln!("suite: {late} of 10 had a session before they were out");
    // Now with the order of it forced. Signed out right after its session was made, its key put in the list
    // all the same, and a session made by that key before the last look: all of it goes.
    let (served, core) = (a.served().clone(), a.core().clone());
    let app = Identity::generate().unwrap().0;
    let id = inbox_mesh::device_id(&app.public());
    let made = served.auth.issue_phone(&id, &app.public().text(), "iPhone", String::new(), &served.auth.basis()).unwrap().unwrap();
    assert_eq!(served.auth.revoke(&id).0, [id.clone()]);
    core.add_device("iPhone", app.public()).unwrap();
    assert!(until(s(15), || a.at().is_some()).await.is_some());
    let token = key_session(&a, &id, &app).await.expect("the key signs in, for now");
    assert!(!core.still_there(&served, &id, Some(made.device.created_ms), false));
    assert!(core.device(&id).is_none(), "its key stayed");
    assert_eq!(a.call(Method::GET, "/api/info", &token, None).await.0, StatusCode::UNAUTHORIZED, "its session stayed");
    // One whose key was in the list before stays on the person's Macs when this one's password changes
    // meanwhile: it isn't told that it was removed.
    let known = Identity::generate().unwrap().0;
    let id = inbox_mesh::device_id(&known.public());
    let made = served.auth.issue_phone(&id, &known.public().text(), "iPhone", String::new(), &served.auth.basis()).unwrap().unwrap();
    served.auth.new_password().unwrap();
    core.add_device("iPhone", known.public()).unwrap();
    assert!(!core.still_there(&served, &id, Some(made.device.created_ms), true));
    assert!(core.device(&id).is_some() && !core.was_removed(&id), "another Mac's phone would take its mail off");
    // Twice at once: either answer may come first, and the key stays.
    a.local(Method::PUT, "/api/hosts", Some(json!({"hosts": ["mac.example.test"]}))).await;
    let outside = async |path: &str, auth: &str, body: &Value| {
        let mut r = reqwest::Client::new().post(format!("{}{path}", a.url())).header("x-forwarded-host", "mac.example.test").header("x-forwarded-proto", "https").header("content-type", "application/json");
        if !auth.is_empty() {
            r = r.header("authorization", auth);
        }
        let r = r.body(body.to_string()).send().await.unwrap();
        (r.status(), serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap_or(Value::Null))
    };
    for round in 0..3 {
        let path = path_of(&a).await;
        let body = json!({"device": "twice"});
        let yes = async {
            let id = a.local(Method::GET, "/api/phone/asking", None).await.1["asking"]["id"].as_str().unwrap().to_owned();
            a.local(Method::POST, &format!("/api/phone/asking/{id}"), Some(json!({"allow": true}))).await
        };
        let ((st, v), _) = tokio::join!(outside(&path, "", &body), yes);
        assert_eq!(st, StatusCode::OK, "{v}");
        let bearer = format!("Bearer {}", v["token"].as_str().unwrap());
        let app = Identity::generate().unwrap().0;
        let host = a.url().trim_start_matches("http://").to_owned();
        let proof = inbox_mesh::key_claim_proof(&inbox_mesh::ServerId(a.id()), v["device"]["id"].as_str().unwrap(), &host);
        let body = json!({"key": app.public().text(), "signature": b64.encode(app.sign(&proof))});
        let (one, two) = tokio::join!(outside("/api/devices/key", &bearer, &body), outside("/api/devices/key", &bearer, &body));
        assert!(one.0 == StatusCode::OK || two.0 == StatusCode::OK, "{one:?} {two:?}");
        let derived = inbox_mesh::device_id(&app.public());
        assert!(core.device(&derived).is_some() && !core.was_removed(&derived), "round {round}: the key it was given went again: {one:?} {two:?}");
    }
    finish(vec![a]).await;
    passed("34 late", began);
}

/// 33. A yes and a removal of everybody at the same moment, again and again: a new password, or all
/// phones off. Whichever comes first, that phone is not let in afterwards, by its key either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s33_a_yes_never_outlives_a_removal_at_the_same_moment() {
    let began = Instant::now();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let w = World::new("race").await;
    let a = w.server("a", false).await;
    let mut let_in = 0;
    // (The service takes sixteen new keys an hour.)
    for round in 0..14u64 {
        let app = Identity::generate().unwrap().0;
        let device = inbox_mesh::device_id(&app.public());
        let (st, v) = a.local(Method::POST, "/api/phone/code", None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let code = v["code"]["link"].as_str().unwrap().split(['?', '&']).find_map(|p| p.strip_prefix("c=")).unwrap().to_owned();
        let at = a.at().unwrap();
        let to = async |path: &str, body: Value| {
            let r = caller(a.key(), None).post(format!("https://{at}{path}")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
            assert_eq!(r.status(), StatusCode::OK, "{path}");
            serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap()
        };
        let proof = inbox_mesh::pairing_proof(&inbox_mesh::ServerId(a.id()), &code, &at.to_string());
        let promised = b64.encode(inbox_mesh::commitment(&app.public(), &[1; 32]).unwrap());
        let asked = to("/auth/phone/ask", json!({"code": code, "name": "iPhone", "key": app.public().text(), "commitment": promised, "signature": b64.encode(app.sign(&proof))})).await;
        to("/auth/phone/open", json!({"id": asked["id"], "nonce": b64.encode([1u8; 32])})).await;
        let shown = a.local(Method::GET, "/api/phone/asking", None).await.1["asking"]["id"].as_str().unwrap().to_owned();
        let answer = format!("/api/phone/asking/{shown}");
        // One a little after the other, now this way round and now that.
        let late = Duration::from_micros(round / 2 * 150);
        let yes = async {
            a.local(Method::POST, &answer, Some(json!({"allow": true}))).await.0
        };
        let out = async {
            tokio::time::sleep(late).await;
            if round % 2 == 0 { a.local(Method::POST, "/api/password", None).await.0 } else { a.local(Method::DELETE, "/api/phone", None).await.0 }
        };
        let (st, gone) = tokio::join!(yes, out);
        assert!(gone.is_success(), "{gone}");
        let_in += usize::from(st == StatusCode::OK);
        let now = a.local(Method::GET, "/api/phone", None).await.1;
        assert!(now["phones"].as_array().unwrap().is_empty(), "round {round}: {now}");
        assert!(a.core().device(&device).is_none(), "round {round}: its key stayed behind");
    }
    eprintln!("suite: {let_in} of 14 were in before they were out");
    finish(vec![a]).await;
    passed("33 race", began);
}

/// A code made on this Mac, as the path that redeems it.
async fn path_of(a: &Server) -> String {
    a.local(Method::POST, "/api/pair", None).await.1["path"].as_str().unwrap().to_owned()
}

/// 32. The old connection goes only when the person says so and a phone has used the new way: with
/// exactly the devices they were shown, the name it was reached by and Tailscale's entry for it, and
/// nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s32_the_old_connection_goes_alone_and_only_after_a_yes() {
    let began = Instant::now();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let w = World::new("old").await;
    let a = w.server("a", false).await;
    let old = async |body: Value| a.local(Method::DELETE, "/api/phone/old_way", Some(body)).await;
    assert_eq!(old(json!({"devices": []})).await.0, StatusCode::NOT_FOUND, "there is none");
    // As the script leaves it: the Mac's name allowed, Tailscale leading to it at a port of its own, beside
    // another program's; and a proxy that has nothing to do with it.
    let name = "mac.example.ts.net";
    a.local(Method::PUT, "/api/hosts", Some(json!({"hosts": [name, "mail.example.test"]}))).await;
    let t3 = (name.to_owned(), 443, 3773);
    *a.serves() = vec![t3.clone(), (name.to_owned(), 8449, a.port())];
    let (_, v) = a.local(Method::POST, "/api/pair", None).await;
    let path = v["path"].as_str().unwrap().to_owned();
    assert_eq!(v["urls"][0].as_str(), Some(format!("https://{name}:8449{path}").as_str()), "the link names the port that leads here");
    let outside = async |method: Method, path: &str, auth: &str, body: Value| {
        let mut r = reqwest::Client::new().request(method, format!("{}{path}", a.url())).header("x-forwarded-host", name).header("x-forwarded-proto", "https").header("content-type", "application/json");
        if !auth.is_empty() {
            r = r.header("authorization", auth);
        }
        let r = r.body(body.to_string()).send().await.unwrap();
        (r.status(), serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap_or(Value::Null))
    };
    let person = async || {
        let (_, v) = a.local(Method::GET, "/api/phone/asking", None).await;
        let id = v["asking"]["id"].as_str().unwrap().to_owned();
        a.local(Method::POST, &format!("/api/phone/asking/{id}"), Some(json!({"allow": true}))).await
    };
    let ((st, before), _) = tokio::join!(outside(Method::POST, &path, "", json!({"device": "iPhone"})), person());
    assert_eq!(st, StatusCode::OK, "{before}");
    let old_id = before["device"]["id"].as_str().unwrap().to_owned();
    let old_token = format!("Bearer {}", before["token"].as_str().unwrap());
    let info = async |token: &str| outside(Method::GET, "/api/info", token, json!({})).await.0;
    assert_eq!(info(&old_token).await, StatusCode::OK);
    let page = async || a.local(Method::GET, "/api/phone", None).await.1;
    assert_eq!(page().await["old_way"], json!({"devices": [old_id], "ready": false}));
    assert_eq!(old(json!({"devices": [old_id]})).await.0, StatusCode::CONFLICT, "no phone has used the new way");
    // The new way: let in, and still not ready until it has signed in by its key.
    let app = Identity::generate().unwrap().0;
    let (_, v) = a.local(Method::POST, "/api/phone/code", None).await;
    let link = v["code"]["link"].as_str().unwrap().to_owned();
    let code = link.split(['?', '&']).find_map(|p| p.strip_prefix("c=")).unwrap().to_owned();
    let at = a.at().unwrap();
    let proof = inbox_mesh::pairing_proof(&inbox_mesh::ServerId(a.id()), &code, &at.to_string());
    let promised = b64.encode(inbox_mesh::commitment(&app.public(), &[1; 32]).unwrap());
    let body = json!({"code": code, "name": "iPhone", "key": app.public().text(), "commitment": promised, "signature": b64.encode(app.sign(&proof))});
    let to = async |path: &str, body: Value| {
        let r = caller(a.key(), None).post(format!("https://{at}{path}")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{path}");
        serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap()
    };
    let asked = to("/auth/phone/ask", body).await;
    to("/auth/phone/open", json!({"id": asked["id"], "nonce": b64.encode([1u8; 32])})).await;
    assert_eq!(person().await.0, StatusCode::OK);
    assert_eq!(page().await["old_way"]["ready"], false, "let in isn't been here");
    let new_token = key_session(&a, &inbox_mesh::device_id(&app.public()), &app).await.unwrap();
    let new_info = async || caller(a.key(), None).get(format!("https://{at}/api/info")).header("authorization", &new_token).send().await.unwrap().status();
    assert_eq!(new_info().await, StatusCode::OK);
    assert_eq!(page().await["old_way"]["ready"], true);
    // Not on a list the person wasn't shown, and then nothing has changed.
    for wrong in [json!([]), json!([old_id, "0123456789abcdef"])] {
        assert_eq!(old(json!({"devices": wrong})).await.0, StatusCode::CONFLICT);
    }
    assert_eq!(info(&old_token).await, StatusCode::OK);
    assert_eq!(a.serves().len(), 2);
    let as_phone = caller(a.key(), None).delete(format!("https://{at}/api/phone/old_way")).header("authorization", &new_token).header("content-type", "application/json").body(json!({"devices": [old_id]}).to_string()).send().await.unwrap().status();
    assert_eq!(as_phone, StatusCode::FORBIDDEN, "only on the Mac");
    // Yes.
    let (st, v) = old(json!({"devices": [old_id]})).await;
    assert_eq!((st, v["address_gone"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    assert_eq!(*a.serves(), [t3], "another program's address stays");
    assert_eq!(a.local(Method::GET, "/api/hosts", None).await.1, json!({"hosts": ["mail.example.test"]}));
    assert_ne!(info(&old_token).await, StatusCode::OK, "the old phone is out");
    assert_eq!(new_info().await, StatusCode::OK, "the new one stays");
    let now = page().await;
    assert!(now["old_way"].is_null() && now["phones"].as_array().unwrap().len() == 1, "{now}");
    finish(vec![a]).await;
    passed("32 old", began);
}

/// 31. Every new device needs the person's yes, the old way too: a device can't make a code, and a link
/// or the password from a proxy's address waits for the answer. This computer's own programs don't.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s31_no_device_comes_in_without_a_yes() {
    let began = Instant::now();
    let w = World::new("yes").await;
    let a = w.server("a", false).await;
    let (st, _) = a.local(Method::PUT, "/api/hosts", Some(json!({"hosts": ["mac.example.test"]}))).await;
    assert_eq!(st, StatusCode::OK);
    let outside = async |method: Method, path: &str, auth: Option<&str>, body: Value| {
        let mut r = reqwest::Client::new().request(method, format!("{}{path}", a.url())).header("x-forwarded-host", "mac.example.test").header("x-forwarded-proto", "https").header("content-type", "application/json");
        if let Some(auth) = auth {
            r = r.header("authorization", auth);
        }
        let r = r.body(body.to_string()).send().await.unwrap();
        (r.status(), serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap_or(Value::Null))
    };
    // The person: waits for the question, and answers it.
    let person = async |allow: bool| {
        for _ in 0..3 {
            // Heard as soon as it asks.
            let (_, v) = a.local(Method::GET, "/api/phone/asking", None).await;
            if let Some(id) = v["asking"]["id"].as_str() {
                assert_eq!((v["asking"]["old_way"].as_bool(), v["asking"]["digits"].as_str()), (Some(true), Some("")));
                return a.local(Method::POST, &format!("/api/phone/asking/{id}"), Some(json!({"allow": allow}))).await;
            }
        }
        panic!("nobody was asked");
    };
    let code = async || {
        let (_, v) = a.local(Method::POST, "/api/pair", None).await;
        v["path"].as_str().unwrap().to_owned()
    };
    // This computer's own: at once, as before.
    let program = Identity::generate().unwrap().0;
    let (program_id, token) = pair_on(&a, &program).await;
    // The page names it as what it is, and doesn't say that a phone was connected.
    let (_, v) = a.local(Method::GET, "/api/phone", None).await;
    assert!(v["just_connected"].is_null(), "{v}");
    assert_eq!((v["phones"][0]["here"].as_bool(), v["phones"][0]["old_way"].as_bool()), (Some(true), Some(false)), "{v}");
    // And it is let in here alone: not by its token from outside, nor by its key at the private address.
    assert_eq!(a.call(Method::GET, "/api/info", &token, None).await.0, StatusCode::OK);
    assert_eq!(outside(Method::GET, "/api/info", Some(&token), json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert!(until(s(15), || a.at().is_some()).await.is_some());
    assert!(key_session(&a, &program_id, &program).await.is_none(), "a program's key makes no session elsewhere");
    // Without the secret (a plain forward to this address, say) the same code gets a session and no key: it
    // can't sign in at the person's other Macs. A wrong secret is refused, and the code is still good.
    let stranger = Identity::generate().unwrap().0;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let at_home = path_of(&a).await;
    let host = a.url().trim_start_matches("http://").to_owned();
    let proof = inbox_mesh::pairing_proof(&inbox_mesh::ServerId(a.id()), at_home.rsplit('/').next().unwrap(), &host);
    let with_key = json!({"device": "forward", "key": stranger.public().text(), "signature": b64.encode(stranger.sign(&proof))});
    let listed = || a.core().device(&inbox_mesh::device_id(&stranger.public())).is_some();
    assert_eq!(a.call(Method::POST, &at_home, "Bearer not-the-secret", Some(with_key.clone())).await.0, StatusCode::UNAUTHORIZED);
    let r = reqwest::Client::new().post(format!("{}{at_home}", a.url())).header("content-type", "application/json").body(with_key.to_string()).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK, "the code was still good");
    let v: Value = serde_json::from_slice(&r.bytes().await.unwrap()).unwrap();
    assert!(!listed(), "nothing of it is in the list all Macs share");
    let forwarded = format!("Bearer {}", v["token"].as_str().unwrap());
    // Nor afterwards.
    let claim = inbox_mesh::key_claim_proof(&inbox_mesh::ServerId(a.id()), v["device"]["id"].as_str().unwrap(), &host);
    let claimed = json!({"key": stranger.public().text(), "signature": b64.encode(stranger.sign(&claim))});
    let (st, v) = a.call(Method::POST, "/api/devices/key", &forwarded, Some(claimed)).await;
    assert_eq!((st, v["error"].as_str(), listed()), (StatusCode::FORBIDDEN, Some("here"), false));
    assert_eq!(a.call(Method::GET, "/api/info", &forwarded, None).await.0, StatusCode::OK, "it reads here");
    assert_eq!(outside(Method::GET, "/api/info", Some(&forwarded), json!({})).await.0, StatusCode::UNAUTHORIZED, "and nowhere else");
    // A device makes no code for another, whichever way it comes.
    assert_eq!(a.call(Method::POST, "/api/pair", &token, None).await.0, StatusCode::FORBIDDEN);
    // A link from outside: no is no, and spends it; yes lets in.
    let path = code().await;
    let next = code().await;
    let meanwhile = async {
        assert!(!a.local(Method::GET, "/api/phone/asking", None).await.1["asking"].is_null());
        let busy = outside(Method::POST, &next, None, json!({"device": "iPhone"})).await;
        assert_eq!((busy.0, busy.1["error"].as_str()), (StatusCode::CONFLICT, Some("busy")));
        person(false).await
    };
    let ((st, v), _) = tokio::join!(outside(Method::POST, &path, None, json!({"device": "Stranger"})), meanwhile);
    assert_eq!((st, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("refused")));
    assert_eq!(outside(Method::POST, &path, None, json!({"device": "Stranger"})).await.0, StatusCode::GONE);
    // The one that was told to wait is still good.
    let ((st, v), _) = tokio::join!(outside(Method::POST, &next, None, json!({"device": "iPhone"})), person(true));
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, now) = a.local(Method::GET, "/api/phone", None).await;
    assert_eq!(now["just_connected"], v["device"]["id"]);
    // It gave no key, and is named all the same: what isn't can't be disconnected.
    let phone = now["phones"].as_array().unwrap().iter().find(|p| p["id"] == v["device"]["id"]).unwrap();
    assert_eq!((phone["old_way"].as_bool(), phone["here"].as_bool()), (Some(true), Some(false)), "{now}");
    let bearer = format!("Bearer {}", v["token"].as_str().unwrap());
    assert_eq!(outside(Method::POST, "/api/pair", Some(&bearer), json!({})).await.0, StatusCode::FORBIDDEN);
    // The password from outside: the same; and with every request it opens nothing.
    let password = a.local(Method::GET, "/api/password", None).await.1["password"].as_str().unwrap().to_owned();
    let login = json!({"username": "inbox", "password": password, "device": "Stranger"});
    let ((st, _), _) = tokio::join!(outside(Method::POST, "/auth/login", None, login.clone()), person(false));
    assert_eq!(st, StatusCode::FORBIDDEN);
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("inbox:{password}")));
    assert_eq!(outside(Method::GET, "/api/info", Some(&basic), json!({})).await.0, StatusCode::UNAUTHORIZED);
    // It still signs a lost device out.
    let lost = v["device"]["id"].as_str().unwrap();
    assert_eq!(outside(Method::DELETE, &format!("/api/devices/{lost}"), Some(&basic), json!({})).await.0, StatusCode::NO_CONTENT);
    // After that no the password asks nobody for a while, and a code made here still does.
    let (st, v) = outside(Method::POST, "/auth/login", None, login).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("later")));
    assert!(a.local(Method::GET, "/api/phone", None).await.1["asking"].is_null());
    // Nobody at the Mac: nothing in time is a no.
    let path = code().await;
    let asked = Instant::now();
    let (st, v) = outside(Method::POST, &path, None, json!({"device": "Stranger"})).await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::FORBIDDEN, Some("unanswered")));
    assert!(asked.elapsed() < s(20), "before the phone's own request gives up");
    finish(vec![a]).await;
    passed("31 yes", began);
}

/// 30. A phone connected with the code the Mac's window shows: it gets nothing before the person's yes,
/// both sides make the same digits, a code is good once, a no and a stranger get nothing, and cut off
/// it is out at once, with the listener gone after the last.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs bun; run with --ignored"]
async fn s30_a_phone_connects_with_a_code_and_a_yes() {
    let began = Instant::now();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let w = World::new("phone").await;
    let a = w.server("a", false).await;
    assert!(a.core().listening().is_empty(), "nothing listens before a code");
    let ask = async |server: &Server, code: &str, app: &Identity, nonce: [u8; 32]| {
        let at = server.at().unwrap();
        let proof = inbox_mesh::pairing_proof(&inbox_mesh::ServerId(server.id()), code, &at.to_string());
        let promised = b64.encode(inbox_mesh::commitment(&app.public(), &nonce).unwrap());
        let body = json!({"code": code, "name": "iPhone", "model": "iPhone 16", "key": app.public().text(), "commitment": promised, "signature": b64.encode(app.sign(&proof))});
        let r = caller(server.key(), None).post(format!("https://{at}/auth/phone/ask")).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
        (r.status(), serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap_or(Value::Null))
    };
    let open = async |server: &Server, id: &str, nonce: [u8; 32]| {
        let at = server.at().unwrap();
        caller(server.key(), None).post(format!("https://{at}/auth/phone/open")).header("content-type", "application/json").body(json!({"id": id, "nonce": b64.encode(nonce)}).to_string()).send().await.unwrap().status()
    };
    let wait = async |server: &Server, id: &str| {
        let at = server.at().unwrap();
        let r = caller(server.key(), None).post(format!("https://{at}/auth/phone/wait")).header("content-type", "application/json").body(json!({"id": id}).to_string()).send().await.unwrap();
        (r.status(), serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap_or(Value::Null))
    };
    let made = async |server: &Server| {
        let (st, v) = server.local(Method::POST, "/api/phone/code", None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let link = v["code"]["link"].as_str().unwrap().to_owned();
        let field = |name: &str| link.split(['?', '&']).find_map(|p| p.strip_prefix(name)).unwrap().to_owned();
        assert_eq!(field("a="), server.at().unwrap().to_string());
        assert_eq!(b64.decode(field("k=")).unwrap(), ring::digest::digest(&ring::digest::SHA256, &server.key().0).as_ref());
        field("c=")
    };
    let app = Identity::generate().unwrap().0;
    // The entrance is there for a phone alone: no mail, no joining, no other sign-in.
    let code = made(&a).await;
    let at = a.at().unwrap();
    for path in ["/api/health", "/api/info", "/api/phone", "/mesh/v1/offer", "/auth/connect/x", "/login"] {
        let st = caller(a.key(), None).get(format!("https://{at}{path}")).send().await.unwrap().status();
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }
    let (st, _) = ask(&a, "0123456789abcdefghijkl", &app, [1; 32]).await;
    assert_eq!(st, StatusCode::GONE, "a made-up code");
    // It asks, and has nothing yet.
    let (st, asked) = ask(&a, &code, &app, [1; 32]).await;
    assert_eq!(st, StatusCode::OK, "{asked}");
    let device = inbox_mesh::device_id(&app.public());
    assert!(key_session(&a, &device, &app).await.is_none(), "no session before the yes");
    // Nobody is asked before the phone has shown its nonce, which it promised without this Mac's.
    assert!(a.local(Method::GET, "/api/phone", None).await.1["asking"].is_null());
    assert_eq!(open(&a, asked["id"].as_str().unwrap(), [1; 32]).await, StatusCode::OK);
    assert_eq!(open(&a, asked["id"].as_str().unwrap(), [1; 32]).await, StatusCode::GONE, "shown once");
    let (st, _) = ask(&a, &code, &Identity::generate().unwrap().0, [2; 32]).await;
    assert_eq!(st, StatusCode::GONE, "a code is good once");
    let theirs: [u8; 32] = b64.decode(asked["nonce"].as_str().unwrap()).unwrap().try_into().unwrap();
    let digits = inbox_mesh::confirm_code((&app.public(), &[1; 32]), (&a.key(), &theirs)).unwrap();
    let (_, v) = a.local(Method::GET, "/api/phone", None).await;
    assert_eq!((v["asking"]["digits"].as_str(), v["asking"]["model"].as_str(), v["code"].is_null()), (Some(digits.as_str()), Some("iPhone 16"), true), "{v}");
    let phone_id = asked["id"].as_str().unwrap();
    assert_ne!(v["asking"]["id"].as_str().unwrap(), phone_id, "what the phone waits with is its own");
    let (st, _) = a.local(Method::POST, "/api/phone/code", None).await;
    assert_eq!(st, StatusCode::CONFLICT, "no new code while one waits");
    // Yes.
    let shown = v["asking"]["id"].as_str().unwrap().to_owned();
    let answer = format!("/api/phone/asking/{shown}");
    let (heard, (st, v)) = tokio::join!(wait(&a, phone_id), a.local(Method::POST, &answer, Some(json!({"allow": true}))));
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((heard.1["state"].as_str(), v["just_connected"].as_str()), (Some("allowed"), Some(device.as_str())), "{v}");
    assert_eq!((v["phones"][0]["model"].as_str(), v["phones"][0]["old_way"].as_bool()), (Some("iPhone 16"), Some(false)), "{v}");
    let token = key_session(&a, &device, &app).await.expect("signed in by its key");
    let info = async |token: &str| caller(a.key(), None).get(format!("https://{at}/api/info")).header("authorization", token).send().await.map(|r| r.status());
    assert_eq!(info(&token).await.unwrap(), StatusCode::OK);
    let health = caller(a.key(), None).get(format!("https://{at}/api/health")).header("authorization", "Bearer x").send().await.unwrap().status();
    assert_eq!(health, StatusCode::NOT_FOUND, "whether Aplos runs here is nobody's business");
    let local_only = caller(a.key(), None).get(format!("https://{at}/api/phone")).header("authorization", &token).send().await.unwrap().status();
    assert_eq!(local_only, StatusCode::FORBIDDEN, "a phone doesn't manage phones");
    // Another asks, and hears no; the first stays.
    let code = made(&a).await;
    let other = Identity::generate().unwrap().0;
    let (_, asked) = ask(&a, &code, &other, [3; 32]).await;
    assert_eq!(open(&a, asked["id"].as_str().unwrap(), [3; 32]).await, StatusCode::OK);
    let (_, v) = a.local(Method::GET, "/api/phone", None).await;
    let shown = v["asking"]["id"].as_str().unwrap().to_owned();
    let (st, _) = a.local(Method::POST, &format!("/api/phone/asking/{shown}"), Some(json!({"allow": false}))).await;
    assert_eq!(st, StatusCode::OK);
    let heard = wait(&a, asked["id"].as_str().unwrap()).await.1;
    assert_eq!((heard["state"].as_str(), heard["words"].as_str()), (Some("refused"), Some("Your Mac didn't let this iPhone in. If that was a mistake, scan a new code.")));
    assert!(key_session(&a, &inbox_mesh::device_id(&other.public()), &other).await.is_none());
    let (st, _) = a.local(Method::POST, &format!("/api/phone/asking/{shown}"), Some(json!({"allow": true}))).await;
    assert_eq!(st, StatusCode::GONE, "a no can't be turned into a yes");
    let challenge = async |id: &str| {
        let r = caller(a.key(), None).post(format!("https://{at}/auth/key/challenge")).header("content-type", "application/json").body(json!({"device": id}).to_string()).send().await.unwrap();
        (r.status(), serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap_or(Value::Null))
    };
    // A device it never knew, and an answer to no question of its own, are never "removed".
    let (st, v) = challenge("0123456789abcdef").await;
    assert_eq!((st, v["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("unauthorized")));
    let r = caller(a.key(), None).post(format!("https://{at}/auth/key/session")).header("content-type", "application/json").body(json!({"device": device, "nonce": b64.encode([0u8; 32]), "signature": b64.encode([0u8; 70])}).to_string()).send().await.unwrap();
    assert_eq!((r.status(), serde_json::from_slice::<Value>(&r.bytes().await.unwrap()).unwrap()["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("unauthorized")));
    // One that shows another nonce than it promised is out, and nobody is asked.
    let code = made(&a).await;
    let (_, asked) = ask(&a, &code, &other, [4; 32]).await;
    assert_eq!(open(&a, asked["id"].as_str().unwrap(), [5; 32]).await, StatusCode::BAD_REQUEST);
    assert!(a.local(Method::GET, "/api/phone", None).await.1["asking"].is_null());
    assert_eq!(wait(&a, asked["id"].as_str().unwrap()).await.1["state"], "failed");
    // Cut off: out at once.
    let (st, _) = a.local(Method::DELETE, &format!("/api/devices/{device}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!info(&token).await.is_ok_and(|st| st == StatusCode::OK));
    a.local(Method::DELETE, "/api/phone/code", None).await;
    // It hears that it is out, as often as it asks, and nothing else is there for anybody.
    for _ in 0..2 {
        let (st, v) = challenge(&device).await;
        assert_eq!((st, v["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("removed")));
        assert!(v["words"].as_str().is_some_and(|w| w.starts_with("This iPhone isn't connected")), "{v}");
    }
    // (The one that was refused may still hear so for half a minute.)
    let st = caller(a.key(), None).get(format!("https://{at}/api/info")).header("authorization", &token).send().await.unwrap().status();
    assert_eq!(st, StatusCode::NOT_FOUND);
    // All off: nothing listens for nobody.
    let (st, _) = a.local(Method::DELETE, "/api/phone", None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(until(s(60), || a.core().listening().is_empty()).await.is_some(), "still listening");
    finish(vec![a]).await;
    passed("30 phone", began);
}
