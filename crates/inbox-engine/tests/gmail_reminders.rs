//! Reminders on Gmail added with an app password: reached by IMAP, but filed by labels as Gmail is, so
//! that mail is not in one folder and out of it again: a label comes off or stays on.
#![allow(clippy::expect_used, clippy::panic)]
use std::path::PathBuf;
use std::time::{Duration, Instant};

use inbox_api::mail::{MailAction, SNOOZE_LABEL};
use inbox_api::{Answer, Command, Event, Fault, Key};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::{ImapAccount, Store};

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}
fn ask(e: &mut Engine, cmd: Command) -> Answer {
    try_ask(e, cmd).expect("done")
}
fn try_ask(e: &mut Engine, cmd: Command) -> Result<Answer, Fault> {
    let id = e.submit(cmd).expect("submit");
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < until, "no answer");
        match e.try_event() {
            Some(Event::Reply { id: got, result }) if got == id => return result,
            Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}
const INBOX: &str = "g:box:INBOX";
const ALL: &str = "g:box:ALL";
const TRASH: &str = "g:box:TRASH";
const LATER: &str = "g:box:LATER";
const WORK: &str = "g:box:WORK";
const SPAM: &str = "g:box:SPAM";

/// An app that never reaches the server, with one mail in the inbox: what is asked of it waits, and
/// shows as it will be.
fn gmail(name: &str) -> (Folder, Engine, Key) {
    let folder = Folder(std::env::temp_dir().join(format!("inbox-gmail-reminders-{name}-{}", std::process::id())));
    let _left = std::fs::remove_dir_all(&folder.0);
    {
        let mut st = Store::create(&folder.0, None, true).expect("create");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let place = |key: &str, name: &str, role| s::Collection { key: key.into(), name: name.into(), role };
        let account = s::Discovery {
            account: "g".into(),
            name: "Gmail".into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Bea".into(), endpoint: Some("bea@gmail.example".into()) },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![place(INBOX, "Inbox", s::Role::Inbox), place(ALL, "All Mail", s::Role::All), place(TRASH, "Trash", s::Role::Trash), place(LATER, SNOOZE_LABEL, s::Role::Custom), place(WORK, "Work", s::Role::Custom)],
            label_colors: vec![],
        };
        let server = ImapAccount {
            name: "g".into(),
            display: "Gmail".into(),
            host: "imap.gmail.example".into(),
            port: 993,
            tls: "implicit".into(),
            user: "bea@gmail.example".into(),
            ca: None,
            credential: "none".into(),
            file: true,
            caps: "UIDPLUS MOVE X-GM-EXT-1".into(),
            oauth: None,
            writes: false,
            imap_public: false,
            smtp_public: false,
        };
        st.add_imap(&server, &account).expect("account");
        let may: Vec<s::WritableFolder> = [INBOX, ALL, TRASH, LATER, WORK].iter().map(|id| s::WritableFolder { id: (*id).into(), read: true, star: true }).collect();
        st.set_write_folders("g", Some(ALL), Some(TRASH), &may).expect("changes allowed");
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) - 60_000;
        let changes = vec![
            s::Change::Conversation(s::Conversation { key: "g:gmt:1".into(), title: "The lease".into(), last_ms: at, category: "People".into(), team: false }),
            s::Change::Entry(s::Entry {
                size_estimate: None,
                key: "g:gm:1".into(),
                conversation: "g:gmt:1".into(),
                author: s::Actor { name: "Robin".into(), endpoint: Some("robin@harbor.example".into()) },
                to: vec![],
                cc: vec![],
                date_ms: at,
                preview: "Shall we sign it?".into(),
                unread: false,
                starred: false,
                collections: vec![INBOX.into(), ALL.into()],
                parts: vec![],
                quoted: None,
                invite: None,
            }),
        ];
        st.ingest("g", "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("mail");
        st.checkpoint().expect("checkpoint");
    }
    let mut opts = Options::new(folder.0.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    let engine = Engine::start(opts, || {}).expect("start");
    (folder, engine, Key::new("g", "g:gmt:1"))
}
/// Where the mail is as it is to be: in the inbox, under Later.
fn places(folder: &Folder) -> (bool, bool) {
    let st = Store::open(&folder.0, false).expect("open");
    let there = |place: &str| !st.scoped_targets(place, "g", "g:gmt:1").expect("targets").is_empty();
    (there("@inboxes"), there(LATER))
}
fn reminders(e: &mut Engine) -> usize {
    let Answer::Snoozes(all) = ask(e, Command::Snoozes(None)) else { panic!("no reminders") };
    all.len()
}
fn remind(e: &mut Engine, key: &Key, in_ms: i64) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    ask(e, Command::Snooze { key: key.clone(), until_ms: now + in_ms, seen: vec![] });
}

/// Done on what waits in Later: it is done, and doesn't come back at its time.
#[test]
fn done_ends_a_reminder() {
    let (folder, mut e, key) = gmail("done");
    remind(&mut e, &key, 3_600_000);
    assert_eq!((places(&folder), reminders(&mut e)), ((false, true), 1));
    // (The list may have changed since it was read; then it is read again, as the window does.)
    let mut read = vec![];
    let said = loop {
        let revision = Store::open(&folder.0, false).expect("open").version().expect("version");
        read.push(revision);
        match try_ask(&mut e, Command::SubmitMail { key: key.clone(), scope: LATER.into(), revision, action: MailAction::Archive, seen: vec![] }) {
            Err(Fault::Stale) if read.len() < 100 => std::thread::sleep(Duration::from_millis(20)),
            said => break said,
        }
    };
    assert!(matches!(said, Ok(Answer::Action(_))), "{said:?}, read {read:?}");
    assert_eq!((places(&folder), reminders(&mut e)), ((false, false), 0));
}

/// Back in the inbox, asked for or at its time, it is under Later no more.
#[test]
fn what_comes_back_is_under_later_no_more() {
    let (folder, mut e, key) = gmail("back");
    remind(&mut e, &key, 3_600_000);
    ask(&mut e, Command::Unsnooze(key.clone()));
    assert_eq!((places(&folder), reminders(&mut e)), ((true, false), 0), "asked for");
    remind(&mut e, &key, 1_000);
    assert_eq!((places(&folder), reminders(&mut e)), ((false, true), 1));
    std::thread::sleep(Duration::from_millis(1_200));
    ask(&mut e, Command::LaterNow);
    assert_eq!((places(&folder), reminders(&mut e)), ((true, false), 0), "at its time");
}

/// One mail of a conversation that waits is deleted on the phone. It keeps the reminder's label in the
/// Trash, and stays there: at the reminder's time only the other one comes back.
#[test]
fn a_mail_deleted_meanwhile_does_not_come_back_with_the_others() {
    for (name, gone) in [("half-trashed", TRASH), ("half-spam", SPAM)] {
        let (folder, mut e, key) = gmail(name);
        e.shutdown();
        e.join();
        let second = |collections: Vec<String>| s::ChangePage {
            changes: vec![s::Change::Entry(s::Entry {
                size_estimate: None,
                key: "g:gm:2".into(),
                conversation: "g:gmt:1".into(),
                author: s::Actor { name: "Robin".into(), endpoint: Some("robin@harbor.example".into()) },
                to: vec![],
                cc: vec![],
                date_ms: 1_798_000_000_000,
                preview: "Or shall we not?".into(),
                unread: false,
                starred: false,
                collections,
                parts: vec![],
                quoted: None,
                invite: None,
            })],
            end: s::PageEnd::Complete("2".into()),
        };
        {
            let mut st = Store::open(&folder.0, true).expect("open");
            st.enable_projection(0).expect("projection");
            st.ingest("g", "main", s::ChangePage { changes: vec![s::Change::Collection(s::Collection { key: SPAM.into(), name: "Spam".into(), role: s::Role::Junk })], end: s::PageEnd::Complete("1b".into()) }).expect("spam");
            st.ingest("g", "main", second(vec![gone.into(), LATER.into()])).expect("the second mail");
        }
        let mut opts = Options::new(folder.0.clone());
        opts.fixture = true;
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        e = Engine::start(opts, || {}).expect("start");
        // (Far enough ahead to be still to come on a busy machine: one that has passed isn't set.)
        remind(&mut e, &key, 5_000);
        std::thread::sleep(Duration::from_millis(5_200));
        ask(&mut e, Command::LaterNow);
        let st = Store::open(&folder.0, false).expect("open");
        assert_eq!(st.scoped_targets("@inboxes", "g", "g:gmt:1").expect("targets"), ["g:gm:1"], "what was in {gone} came back");
        e.shutdown();
        e.join();
    }
}

/// A move on labels is two changes: the label, then out of the inbox. Three have the label already and one of them
/// got a reply since the person looked. The first half has nothing to change then, and that's all it says: the
/// second one goes, takes two out and leaves the third with its reply.
#[test]
fn a_move_of_what_has_the_label_already_goes_on() {
    let (folder, mut e, key) = gmail("moved");
    e.shutdown();
    e.join();
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) - 50_000;
    let mail = |id: u32, of: u32, date_ms: i64, unread: bool| {
        s::Change::Entry(s::Entry {
            size_estimate: None,
            key: format!("g:gm:{id}"),
            conversation: format!("g:gmt:{of}"),
            author: s::Actor { name: "Robin".into(), endpoint: Some("robin@harbor.example".into()) },
            to: vec![],
            cc: vec![],
            date_ms,
            preview: "Shall we sign it?".into(),
            unread,
            starred: false,
            collections: vec![INBOX.into(), WORK.into()],
            parts: vec![],
            quoted: None,
            invite: None,
        })
    };
    let talk = |of: u32| s::Change::Conversation(s::Conversation { key: format!("g:gmt:{of}"), title: "The lease".into(), last_ms: at, category: "People".into(), team: false });
    {
        let mut st = Store::open(&folder.0, true).expect("open");
        st.enable_projection(0).expect("projection");
        let changes = vec![mail(1, 1, at, false), talk(2), mail(2, 2, at, false), talk(3), mail(3, 3, at, false), mail(4, 1, at + 9_000, true)];
        st.ingest("g", "main", s::ChangePage { changes, end: s::PageEnd::Complete("2".into()) }).expect("mail");
    }
    let mut opts = Options::new(folder.0.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    e = Engine::start(opts, || {}).expect("start");
    let keys = vec![key.clone(), Key::new("g", "g:gmt:2"), Key::new("g", "g:gmt:3")];
    let seen: Vec<_> = keys.iter().map(|k| inbox_api::Shown { key: k.clone(), messages: Some(1), date_ms: at, stays: false }).collect();
    let mut half = |action| try_ask(&mut e, Command::SubmitMailKeys { scope: "@inboxes".into(), revision: 1, action, keys: keys.clone(), seen: seen.clone() });
    let label = half(MailAction::Label { collection: WORK.into(), apply: true });
    assert!(matches!(label, Ok(Answer::NoChange)), "{label:?}");
    let off = half(MailAction::Archive);
    assert!(matches!(&off, Ok(Answer::Bulk { conversations: 2, left, .. }) if *left == [key]), "{off:?}");
}
