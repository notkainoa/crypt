//! Mail sorted from its preview is sorted again once its text is here, and that alone never
//! sends anything to an AI provider.
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use inbox_api::{AiConfigPatch, AiProviderId, Answer, Command, Event, PresetId, Row, Summary, ViewQuery};
use inbox_engine::{Engine, Options};

fn ask(e: &mut Engine, cmd: Command) -> Answer {
    let id = e.submit(cmd).expect("submit");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "command timed out");
        match e.try_event() {
            Some(Event::Reply { id: rid, result }) if rid == id => return result.expect("ok"),
            Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// A conversation's row, as the list has it.
fn row(e: &mut Engine, id: &str) -> Option<Summary> {
    let mut query = ViewQuery::new(PresetId::Column);
    query.route.all = true;
    query.limit = 200;
    loop {
        let Answer::View(page) = ask(e, Command::View(query.clone())) else { panic!("expected View") };
        for row in page.rows {
            if let Row::Thread(t) = row
                && t.key.id == id
            {
                return Some(t);
            }
        }
        query.after = Some(page.next?);
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// An AI provider on this computer that only counts what it is sent.
fn provider() -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = format!("http://{}", listener.local_addr().expect("address"));
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { return };
            count.fetch_add(1, Ordering::SeqCst);
            let _ = sock.read(&mut [0; 4096]);
            let _ = sock.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (address, asked)
}

/// The demo sorted by the app's own rules from its previews, with a provider and a key set up;
/// then the texts of mail a model would be asked about arrive. Answers how often the provider
/// was asked.
fn texts_arrive(automatic: bool) -> usize {
    let dir = std::env::temp_dir().join(format!("inbox-text-arrives-{automatic}-{}", std::process::id()));
    // A run that died left its folder behind, and Windows gives its number again.
    let _left = std::fs::remove_dir_all(&dir);
    let mut opts = Options::new(dir.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = true;
    opts.prefetch = false;
    let mut e = Engine::start(opts, || {}).expect("engine start");
    let invoice = "aplos-stratus-invoice";
    until("never sorted", || row(&mut e, invoice).is_some_and(|t| t.triage.is_some()));
    let before = row(&mut e, invoice).and_then(|t| t.triage).expect("sorted");
    assert!(before.row_actions.is_empty(), "the address to pay at is in its text alone: {:?}", before.row_actions);

    let (address, asked) = provider();
    ask(&mut e, Command::AiKeySet { provider: AiProviderId::OpenAi, key: "a-key-of-no-use".to_owned().into() });
    ask(&mut e, Command::AiConfigSet(AiConfigPatch { provider: Some(AiProviderId::OpenAi), custom_base_url: Some(address), auto_triage: Some(automatic), ..AiConfigPatch::default() }));
    for (id, newest) in [(invoice, "m0"), ("aplos-sow-brandt", "m1"), ("aplos-tokyo-meetup", "m0"), ("aplos-q3-budget", "m2")] {
        let key = row(&mut e, id).unwrap_or_else(|| panic!("{id} isn't in the list")).key;
        ask(&mut e, Command::Hydrate { message: format!("{id}-{newest}"), key });
    }
    if automatic {
        until("the provider was never asked, so this test can't tell", || asked.load(Ordering::SeqCst) > 0);
    } else {
        until("not sorted again", || row(&mut e, invoice).and_then(|t| t.triage).is_some_and(|t| !t.row_actions.is_empty()));
        let after = row(&mut e, invoice).and_then(|t| t.triage).expect("sorted");
        assert_eq!(after.row_actions[0].label, "Pay $3,420.00");
        assert!(after.due_date_ms.is_some());
        // Whatever else was queued has had its turn by now.
        std::thread::sleep(Duration::from_secs(2));
    }
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
    asked.load(Ordering::SeqCst)
}

/// Run by the test below, in a process whose demo is sorted by the app's own rules.
#[test]
#[ignore = "run by mail_is_sorted_again_with_its_text_and_no_provider_is_told"]
fn sorted_again() {
    assert_eq!(texts_arrive(false), 0, "automatic sorting is off, and a provider was sent mail");
    // The same mail with it on does ask: the count above could have been otherwise.
    assert!(texts_arrive(true) > 0);
}

#[test]
fn mail_is_sorted_again_with_its_text_and_no_provider_is_told() {
    let exe = std::env::current_exe().expect("this program");
    let run = std::process::Command::new(exe)
        .args(["sorted_again", "--exact", "--ignored", "--nocapture"])
        .env("INBOX_DEMO_RULES", "1")
        .env_remove("INBOX_DEMO")
        .output()
        .expect("run");
    assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
}
