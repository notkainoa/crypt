//! When the rules change, mail this device sorted under the old ones is sorted again at the next
//! start, before the list can be seen, and nothing of it goes to an AI provider.
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use inbox_api::{AiConfigPatch, AiProviderId, Answer, AplosJob, Command, DecidedBy, Event, HomeSection, LocalClock, PresetId, Row, SidebarBucket, TriageState, ViewQuery};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::triage::TriageRecord;
use inbox_store::{ImapAccount, Store};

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

/// Where the list has a conversation.
fn place(e: &mut Engine, id: &str) -> Option<HomeSection> {
    let mut query = ViewQuery::new(PresetId::Column);
    query.route.all = true;
    let Answer::View(page) = ask(e, Command::View(query)) else { panic!("expected View") };
    let row = page.rows.into_iter().find_map(|r| match r {
        Row::Thread(t) if t.key.id == id => Some(t.triage.expect("sorted")),
        _ => None,
    });
    row.and_then(|t| t.section)
}

fn mail(id: &str, at: i64, body: &str) -> [s::Change; 2] {
    [
        s::Change::Conversation(s::Conversation { key: id.into(), title: "Launch checklist".into(), last_ms: at, category: "People".into(), team: false }),
        s::Change::Entry(s::Entry {
            size_estimate: None,
            key: format!("{id}-m0"),
            conversation: id.into(),
            author: s::Actor { name: "Alex".into(), endpoint: Some("alex@work.example".into()) },
            to: vec![],
            cc: vec![],
            date_ms: at,
            preview: body.into(),
            unread: true,
            starred: false,
            collections: vec!["work:inbox".into(), "work:all".into()],
            parts: vec![],
            quoted: None,
            invite: None,
        }),
    ]
}

fn start(dir: &Path) -> Engine {
    let mut opts = Options::new(dir.to_owned());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    Engine::start(opts, || {}).expect("engine start")
}

/// A mailbox sorted by the old rules, in an app with a provider and a key set up. Answers how often
/// the provider was asked at the next start.
fn start_with_new_rules(automatic: bool) -> usize {
    let dir = std::env::temp_dir().join(format!("inbox-rules-change-{automatic}-{}", std::process::id()));
    // A run that died left its folder behind, and Windows gives its number again.
    let _left = std::fs::remove_dir_all(&dir);
    {
        let mut st = Store::create(&dir, None, true).expect("create");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let folder = |key: &str, name: &str, role| s::Collection { key: key.into(), name: name.into(), role };
        let work = s::Discovery {
            account: "work".into(),
            name: "Work".into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![folder("work:inbox", "Inbox", s::Role::Inbox), folder("work:all", "All Mail", s::Role::All)],
            label_colors: vec![],
        };
        // An account the engine knows how to reach, and never does here (it is offline).
        let server = ImapAccount {
            name: "work".into(),
            display: "Work".into(),
            host: "imap.work.example".into(),
            port: 993,
            tls: "implicit".into(),
            user: "jordan@work.example".into(),
            ca: None,
            credential: "none".into(),
            file: true,
            caps: String::new(),
            oauth: None,
            writes: false,
            imap_public: false,
            smtp_public: false,
        };
        st.add_imap(&server, &work).expect("account");
        st.checkpoint().expect("checkpoint");
    }
    let (address, asked) = provider();
    {
        let mut e = start(&dir);
        ask(&mut e, Command::AiKeySet { provider: AiProviderId::OpenAi, key: "a-key-of-no-use".to_owned().into() });
        ask(&mut e, Command::AiConfigSet(AiConfigPatch { provider: Some(AiProviderId::OpenAi), custom_base_url: Some(address), auto_triage: Some(automatic), ..AiConfigPatch::default() }));
    }
    {
        // The app lets go of its mailbox a moment after it is closed.
        let mut opened = None;
        until("the mailbox stayed in use", || {
            opened = Store::open(&dir, true).ok();
            opened.is_some()
        });
        let mut st = opened.expect("open");
        st.enable_projection(0).expect("projection");
        let now = LocalClock::now().now_ms;
        let body = "Could you review the launch checklist before Friday?";
        // "fresh" was never sorted, and "thanks" asks for nothing, though it stands in Needs you.
        let changes = ["ours", "models", "fresh", "thanks"].iter().enumerate().flat_map(|(i, id)| mail(id, now - 5_000 - i as i64, if *id == "thanks" { "The checklist is done. Thanks for all your help with it." } else { body })).collect();
        st.ingest("work", "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
        for (id, model) in [("ours", None), ("models", Some("a-model".to_owned())), ("thanks", None)] {
            let old = TriageRecord {
                account: "work".into(),
                conversation: id.into(),
                job: AplosJob::Update,
                bucket: SidebarBucket::Home,
                section: Some(if id == "thanks" { HomeSection::NeedsYou } else { HomeSection::Updates }),
                state: TriageState::Ready,
                decided_by: if model.is_some() { DecidedBy::Decisions } else { DecidedBy::Heuristic },
                model,
                prompt_version: 1,
                ..TriageRecord::default()
            };
            st.put_thread_triage(&old, None, now).expect("sort");
        }
        st.checkpoint().expect("checkpoint");
    }
    let before = asked.load(Ordering::SeqCst);
    let mut e = start(&dir);
    // The first list there is has it in its new place already: no waiting for it here.
    assert_eq!(place(&mut e, "ours"), Some(HomeSection::NeedsYou), "it would move in sight");
    assert_eq!(place(&mut e, "models"), Some(HomeSection::Updates), "a model's decision isn't the rules' to change");
    // Older mail only comes closer: what the person had in Needs you isn't taken from there.
    assert_eq!(place(&mut e, "thanks"), Some(HomeSection::NeedsYou));
    // Why mail isn't where it was: one came into Needs you.
    let Answer::TriageStatus(status) = ask(&mut e, Command::TriageStatus) else { panic!("expected TriageStatus") };
    let moved = status.sorted_again.expect("mail moved");
    assert_eq!((moved.came, moved.left, moved.done), (1, 0, true));
    if automatic {
        until("the provider was never asked, so this test can't tell", || asked.load(Ordering::SeqCst) > before);
    }
    // Whatever else was queued has had its turn by now.
    std::thread::sleep(Duration::from_secs(2));
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
    asked.load(Ordering::SeqCst) - before
}

#[test]
fn old_mail_is_sorted_again_and_no_provider_is_told() {
    assert_eq!(start_with_new_rules(false), 0, "automatic sorting is off, and a provider was sent mail");
}

/// New mail with automatic sorting on does ask, so the count above could have been otherwise.
#[test]
fn with_automatic_sorting_on_the_provider_is_asked() {
    assert!(start_with_new_rules(true) > 0);
}
