//! The scam warning on a list's row, from the engine to the list data a client reads, over the
//! demo's own mail.
use std::time::{Duration, Instant};

use inbox_api::{Answer, Command, Event, NetworkPath, PresetId, Row, Summary, ViewQuery};
use inbox_engine::{Engine, Options};

fn ask(e: &mut Engine, cmd: Command) -> Answer {
    let id = e.submit(cmd).expect("submit");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "command timed out");
        match e.try_event() {
            Some(Event::Reply { id: rid, result }) if rid == id => return result.expect("ok"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// A profile of its own, gone when the test is.
struct Profile(std::path::PathBuf);
impl Profile {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("inbox-row-warning-{}", std::process::id()));
        // A run that died left its folder behind, and Windows gives its number again.
        let _left = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every conversation in every inbox, as the list has it.
fn rows(e: &mut Engine) -> Vec<Summary> {
    let mut query = ViewQuery::new(PresetId::Column);
    query.route.all = true;
    query.limit = 200;
    let mut out = Vec::new();
    loop {
        let Answer::View(page) = ask(e, Command::View(query.clone())) else { panic!("expected View") };
        out.extend(page.rows.into_iter().filter_map(|r| match r {
            Row::Thread(t) | Row::Member { row: t, .. } => Some(t),
            _ => None,
        }));
        match page.next {
            Some(next) => query.after = Some(next),
            None => return out,
        }
    }
}

#[test]
fn a_gift_card_scam_warns_in_the_list_and_honest_mail_does_not() {
    let profile = Profile::new();
    let mut opts = Options::new(profile.0.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = true;
    opts.prefetch = false;
    opts.network_path = NetworkPath::Offline;
    let mut engine = Engine::start(opts, || {}).expect("engine start");
    let deadline = Instant::now() + Duration::from_secs(120);
    let all = loop {
        assert!(Instant::now() < deadline, "the demo never arrived");
        match engine.try_event() {
            Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
            Some(_) => continue,
            None => {}
        }
        let all = rows(&mut engine);
        if all.iter().any(|t| t.facts.subject == "Quick favour") {
            break all;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // The mail that asks for two gift cards, under a name the person knows. Nothing in it says
    // code, and it warns before it is opened.
    let scam = all.iter().find(|t| t.facts.subject == "Quick favour").expect("the scam");
    assert_eq!(scam.warning.as_deref(), Some("Not Ana's usual address, asks for money"));
    // In the data itself, so a client in any language has only to show it.
    let sent = serde_json::to_value(scam).expect("json");
    assert_eq!(sent["warning"], "Not Ana's usual address, asks for money");
    let look = all.iter().find(|t| t.facts.subject.contains("password expires today")).expect("the look-alike");
    assert_eq!(look.warning.as_deref(), Some("Pretends to be postbox.example"));
    // And only those: the real Ana, the bills, the codes and the newsletters say nothing.
    let warned: Vec<&str> = all.iter().filter(|t| t.warning.is_some()).map(|t| t.facts.subject.as_str()).collect();
    assert_eq!(warned.len(), 2, "{warned:?} of {}", all.len());
    assert!(all.iter().any(|t| t.facts.sender_address.as_deref() == Some("ana.ruiz@postbox.example")));
}
