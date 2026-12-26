//! How long an IMAP account's addresses take with 100,000 messages, and how long a Done waits meanwhile.
//! A measurement: inbox-store's (addresses.rs, `upgrade_takes`) makes the mailbox at
//! INBOX_TIME_PROFILE, then `cargo test -p inbox-engine --test own_addresses_time -- --ignored --nocapture`.
use std::time::{Duration, Instant};

use inbox_api::{Answer, Command, Event, Fault, Key, MailAction, NetworkPath, mail::OwnAddress};
use inbox_engine::{Engine, Options};

fn wait(e: &mut Engine, id: u64) -> Result<Answer, Fault> {
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        assert!(Instant::now() < until, "no answer");
        match e.try_event() {
            Some(Event::Reply { id: got, result }) if got == id => return result,
            Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_micros(200)),
        }
    }
}
fn timed(e: &mut Engine, what: &str, c: Command) -> Answer {
    let at = Instant::now();
    let id = e.submit(c).expect("submit");
    let a = wait(e, id).expect("ok");
    eprintln!("{what}: {} ms", at.elapsed().as_millis());
    a
}
/// Dones asked one after another, each as the app does it: again when the list has moved on since.
/// The slowest, the middle one, and how often the unluckiest was asked again (the app does so 4 times).
fn dones(e: &mut Engine, from: usize, n: usize) -> (u128, u128, usize) {
    let mut most = 0;
    let mut took: Vec<u128> = (from..from + n)
        .map(|i| {
            let at = Instant::now();
            let mut again = 0;
            loop {
                let id = e.submit(Command::Directory).expect("submit");
                let Ok(Answer::Directory(d)) = wait(e, id) else { panic!("no directory") };
                let done = Command::SubmitMail { key: Key::new("a", format!("c{}", i * 5)), scope: "inbox".into(), revision: d.revision, action: MailAction::Archive, seen: vec![] };
                let id = e.submit(done).expect("submit");
                match wait(e, id) {
                    Ok(Answer::Action(_)) => return at.elapsed().as_millis(),
                    Err(Fault::Stale) => {
                        again += 1;
                        most = most.max(again);
                    }
                    other => panic!("{other:?}"),
                }
            }
        })
        .collect();
    took.sort_unstable();
    (took[n - 1], took[n / 2], most)
}

#[test]
#[ignore = "a measurement"]
fn with_a_hundred_thousand_messages() {
    let dir = std::path::PathBuf::from(std::env::var_os("INBOX_TIME_PROFILE").expect("INBOX_TIME_PROFILE: the mailbox inbox-store's measurement made"));
    let mut opts = Options::new(dir.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    opts.network_path = NetworkPath::Offline;
    let mut e = Engine::start(opts, || {}).expect("start");
    timed(&mut e, "started, first directory", Command::Directory);
    let Answer::SuggestedAddresses(v) = timed(&mut e, "suggestions", Command::SuggestedAddresses { account: "a".into() }) else { panic!("suggestions") };
    timed(&mut e, "suggestions again", Command::SuggestedAddresses { account: "a".into() });
    eprintln!("suggested: {}", v.len());
    let quiet = dones(&mut e, 1, 30);
    eprintln!("a Done with nothing else to do: slowest {} ms, middle {} ms, one asked again {} times at most", quiet.0, quiet.1, quiet.2);
    // (The start's own sorting is over by then: what is timed next is the addresses' alone.)
    std::thread::sleep(Duration::from_secs(8));
    let quiet = dones(&mut e, 60, 30);
    eprintln!("the same a while after the start: slowest {} ms, middle {} ms, one asked again {} times at most", quiet.0, quiet.1, quiet.2);
    let own = |a: &str| OwnAddress { address: a.into(), name: None };
    let mut at = 100;
    for (what, confirm, drop) in [
        ("confirm one (half the mail)", vec![own("jordan@fieldnote.example")], vec![]),
        ("remove it", vec![], vec!["jordan@fieldnote.example".to_owned()]),
        ("answer six at once", vec![own("jordan@fieldnote.example"), own("alias0@fieldnote.example"), own("alias1@fieldnote.example"), own("alias2@fieldnote.example")], vec!["alias3@fieldnote.example".to_owned(), "alias4@fieldnote.example".to_owned()]),
    ] {
        let started = Instant::now();
        let id = e.submit(Command::ChangeAddresses { account: "a".into(), confirm, drop }).expect("submit");
        // Asked in the same moment, and on while the rest is sorted.
        let first = dones(&mut e, at, 1);
        eprintln!("{what}: a Done asked with it waited {} ms", first.0);
        let _answer = id;
        let while_sorting = dones(&mut e, at + 1, 30);
        eprintln!("{what}: Dones after it: slowest {} ms, middle {} ms, one asked again {} times at most, over {} ms", while_sorting.0, while_sorting.1, while_sorting.2, started.elapsed().as_millis());
        at += 100;
        std::thread::sleep(Duration::from_secs(1));
    }
}
