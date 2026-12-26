//! Which account is meant: its id first, its name only where no other has it. Google's page opens on the
//! address of the account being signed in, which says which one was taken. No server is asked for anything.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use inbox_api::{Command, Event, Fault, NetworkPath};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::{GoogleAccount, Store};

struct Folder(std::path::PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}

/// Nothing listens there.
const BASE: &str = "http://127.0.0.1:9";

/// Google accounts by id, name and address, as they are kept.
fn kept(folder: &Folder, accounts: &[(&str, &str, &str)]) {
    let config = folder.0.join("google.env");
    std::fs::write(&config, "GOOGLE_CLIENT_ID=made-up.apps.example\nGOOGLE_CLIENT_SECRET=made-up\nGOOGLE_REDIRECT_URI=http://127.0.0.1:8799/callback\n").unwrap();
    let config = config.canonicalize().unwrap().to_str().unwrap().to_owned();
    let mut st = Store::create(&folder.0.join("profile"), None, true).unwrap();
    st.init_credentials().unwrap();
    st.init_google().unwrap();
    st.init_outbox().unwrap();
    st.init_submissions().unwrap();
    st.init_attachments().unwrap();
    st.init_search().unwrap();
    st.enable_projection(0).unwrap();
    for (id, name, address) in accounts {
        let d = s::Discovery {
            account: (*id).into(),
            name: (*name).into(),
            source_kind: "google".into(),
            identity: s::Actor { name: (*name).into(), endpoint: Some((*address).into()) },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![],
            stream: "main".into(),
            collections: vec![s::Collection { key: format!("{id}:inbox"), name: "Inbox".into(), role: s::Role::Inbox }],
            label_colors: vec![],
        };
        let c = GoogleAccount {
            modify: false,
            writes_enabled: false,
            id: (*id).into(),
            name: (*name).into(),
            email: (*address).into(),
            config: config.clone(),
            base: Some(BASE.into()),
            credential: format!("made-up-{id}"),
            needs_auth: false,
            sign_in_reason: None,
            not_before: 0,
        };
        st.save_google(&c, &d, None, &[], 0).unwrap();
    }
}

/// Which address Google's page is opened on, or why none is.
fn opened_on(engine: &mut Engine, account: &str) -> Result<String, Fault> {
    let id = engine.submit(Command::AuthorizeGoogleModify { account: account.into(), paste: true })?;
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < until, "no answer about {account}");
        match engine.try_event() {
            Some(Event::Authorization(page)) if page.request == id => {
                let hint = page.url.split(['?', '&']).find_map(|p| p.strip_prefix("login_hint=")).expect("an address in Google's page").replace("%40", "@");
                engine.submit(Command::CancelGoogle { request: id })?;
                return Ok(hint);
            }
            Some(Event::Reply { id: got, result: Err(why) }) if got == id => return Err(why),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

#[test]
fn googles_page_opens_for_the_account_that_was_named() {
    let folder = Folder(std::env::temp_dir().join(format!("aplos-which-{}-{}", std::process::id(), inbox_mail::new_id())));
    std::fs::create_dir_all(&folder.0).unwrap();
    kept(&folder, &[("one", "Work", "nora@first.example"), ("two", "Work", "nora@second.example"), ("three", "one", "nora@third.example"), ("four", "Home", "nora@fourth.example")]);
    let mut options = Options::new(folder.0.join("profile"));
    options.fixture = true;
    options.demo = false;
    options.automatic_sync = false;
    options.network_path = NetworkPath::Unmetered;
    let mut engine = Engine::start(options, || {}).expect("start");
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < until, "the engine didn't start");
        match engine.try_event() {
            Some(Event::Ready) => break,
            Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    // Two of one name; and one whose name is another's id.
    for (account, address) in [("one", "first"), ("two", "second"), ("three", "third"), ("four", "fourth"), ("Home", "fourth")] {
        assert_eq!(opened_on(&mut engine, account).as_deref(), Ok(format!("nora@{address}.example").as_str()), "{account}");
    }
    assert_eq!(opened_on(&mut engine, "Work"), Err(Fault::Invalid), "nobody can tell which");
    // Google's right to change mail is turned off with its page still open: that page is off too, though the
    // account's name is another's id.
    let page = engine.submit(Command::AuthorizeGoogleModify { account: "three".into(), paste: true }).unwrap();
    let off = engine.submit(Command::DisableGoogleWrites { account: "three".into() }).unwrap();
    let (mut ended, mut done) = (None, false);
    let until = Instant::now() + Duration::from_secs(20);
    while ended.is_none() || !done {
        assert!(Instant::now() < until, "the page stays open: {ended:?} {done}");
        match engine.try_event() {
            Some(Event::Reply { id, result }) if id == page => ended = Some(result.err()),
            Some(Event::Reply { id, result }) if id == off => done = result.is_ok(),
            _ => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    assert_eq!(ended.flatten(), Some(Fault::Stale));
    engine.join();
}
