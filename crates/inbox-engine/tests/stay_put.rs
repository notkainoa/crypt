//! A conversation sorted elsewhere while its row is on screen stays there until it isn't.
use std::time::{Duration, Instant};

use inbox_api::{AplosJob, Answer, Command, DecidedBy, Event, HomeSection, Key, LocalClock, NetworkPath, PresetId, Row, SidebarBucket, TriageState, ViewQuery};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::{ImapAccount, Store};
use inbox_store::triage::TriageRecord;

fn ask(e: &mut Engine, cmd: Command) -> Answer {
    let id = e.submit(cmd).expect("submit");
    let deadline = Instant::now() + Duration::from_secs(30);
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

/// Where the list has a conversation, and what it says of it.
fn place(e: &mut Engine, id: &str) -> (Option<HomeSection>, Option<String>) {
    let mut query = ViewQuery::new(PresetId::Column);
    query.route.all = true;
    let Answer::View(page) = ask(e, Command::View(query)) else { panic!("expected View") };
    let row = page.rows.into_iter().find_map(|r| match r {
        Row::Thread(t) if t.key.id == id => Some(t.triage.expect("sorted")),
        _ => None,
    });
    row.map_or((None, None), |t| (t.section, t.why))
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

#[test]
fn a_row_on_screen_moves_only_once_it_is_off_it() {
    let dir = std::env::temp_dir().join(format!("inbox-stay-put-{}", std::process::id()));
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
        let now = LocalClock::now().now_ms;
        let body = "Could you review the launch checklist before Friday?";
        let changes = mail("seen", now - 5_000, body).into_iter().chain(mail("unseen", now - 6_000, body)).collect();
        st.ingest("work", "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
        // Both sorted once already, as updates.
        for id in ["seen", "unseen"] {
            let first = TriageRecord {
                account: "work".into(),
                conversation: id.into(),
                job: AplosJob::Update,
                bucket: SidebarBucket::Home,
                section: Some(HomeSection::Updates),
                state: TriageState::Ready,
                // By today's rules: older ones' decisions are made again before the list appears.
                prompt_version: inbox_engine::ai::heuristic::TRIAGE_VERSION,
                decided_by: DecidedBy::Heuristic,
                why: Some("A first look".into()),
                ..TriageRecord::default()
            };
            st.put_thread_triage(&first, None, now).expect("sort");
        }
        st.checkpoint().expect("checkpoint");
    }
    let mut opts = Options::new(dir.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    opts.network_path = NetworkPath::Offline;
    let mut e = Engine::start(opts, || {}).expect("engine start");
    assert_eq!(place(&mut e, "seen").0, Some(HomeSection::Updates));

    // One is on screen when both are sorted again, out of Updates.
    let on_screen = |e: &mut Engine, ids: &[&str]| {
        ask(e, Command::RowsInView { account: "work".into(), conversations: ids.iter().map(|i| (*i).to_owned()).collect() });
    };
    on_screen(&mut e, &["seen"]);
    ask(&mut e, Command::TriageRetriage { thread_keys: vec![Key::new("work", "seen"), Key::new("work", "unseen")], force: true });
    let deadline = Instant::now() + Duration::from_secs(30);
    while place(&mut e, "unseen").0 == Some(HomeSection::Updates) || place(&mut e, "seen").1.as_deref() == Some("A first look") {
        assert!(Instant::now() < deadline, "never sorted again: {:?} {:?}", place(&mut e, "seen"), place(&mut e, "unseen"));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(place(&mut e, "seen").0, Some(HomeSection::Updates), "it moved from under the pointer");
    // More rows come on screen with it: still there.
    on_screen(&mut e, &["unseen", "seen"]);
    assert_eq!(place(&mut e, "seen").0, Some(HomeSection::Updates));
    // The list is left.
    on_screen(&mut e, &[]);
    assert_ne!(place(&mut e, "seen").0, Some(HomeSection::Updates));
    assert_eq!(place(&mut e, "seen").0, place(&mut e, "unseen").0);
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}
