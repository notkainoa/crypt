//! Mail answered from an address the person then says is theirs leaves Needs you, all of it, also when
//! the app is quit in the middle; and the list moves on once for each portion, not for each mail.
use std::time::{Duration, Instant};

use inbox_api::{AplosJob, Answer, Command, DecidedBy, Event, Fault, HomeSection, LocalClock, NetworkPath, PresetId, Row, SidebarBucket, TriageState, ViewQuery, mail::OwnAddress};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::{ImapAccount, Store, triage::TriageRecord};

const MAILS: usize = 230;
const ALIAS: &str = "jordan@fieldnote.example";

fn ask(e: &mut Engine, cmd: Command) -> Result<Answer, Fault> {
    let id = e.submit(cmd).expect("submit");
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "command timed out");
        match e.try_event() {
            Some(Event::Reply { id: rid, result }) if rid == id => return result,
            Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}
/// How many are in Needs you. A list that moves on between two pages is read from its start again.
fn needs_you(e: &mut Engine) -> usize {
    let mut query = ViewQuery::new(PresetId::Column);
    query.route.all = true;
    query.limit = 200;
    let mut n = 0;
    loop {
        let page = match ask(e, Command::View(query.clone())) {
            Ok(Answer::View(page)) => page,
            Err(Fault::Stale) => {
                (n, query.after) = (0, None);
                continue;
            }
            other => panic!("the list: {other:?}"),
        };
        n += page.rows.iter().filter(|r| matches!(r, Row::Thread(t) if t.triage.as_ref().is_some_and(|t| t.section == Some(HomeSection::NeedsYou)))).count();
        match page.next {
            Some(next) => query.after = Some(next),
            None => return n,
        }
    }
}
fn start(dir: &std::path::Path) -> Engine {
    let mut opts = Options::new(dir);
    opts.fixture = true;
    opts.automatic_sync = true;
    opts.demo = false;
    opts.prefetch = false;
    opts.network_path = NetworkPath::Offline;
    Engine::start(opts, || {}).expect("engine start")
}

#[test]
fn what_was_answered_from_it_leaves_needs_you_also_after_a_quit() {
    let dir = std::env::temp_dir().join(format!("inbox-own-sorted-{}", std::process::id()));
    let _left = std::fs::remove_dir_all(&dir);
    let now = LocalClock::now().now_ms;
    {
        let mut st = Store::create(&dir, None, true).expect("create");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let folder = |key: &str, role| s::Collection { key: key.into(), name: key.into(), role };
        let found = s::Discovery {
            account: "a".into(), name: "iCloud".into(), source_kind: "imap".into(), identity: s::Actor { name: "Jordan Reed".into(), endpoint: Some("jordan@icloud.example".into()) },
            mark_hue: 0.5, filing: s::Filing::Folders, capabilities: vec![], stream: "main".into(), collections: vec![folder("inbox", s::Role::Inbox), folder("sent", s::Role::Sent)], label_colors: vec![],
        };
        let server = ImapAccount {
            name: "a".into(), display: "iCloud".into(), host: "imap.icloud.example".into(), port: 993, tls: "implicit".into(), user: "jordan@icloud.example".into(), ca: None,
            credential: "none".into(), file: true, caps: String::new(), oauth: None, writes: false, imap_public: false, smtp_public: false,
        };
        st.add_imap(&server, &found).expect("account");
        let who = |v: &str| s::Actor { name: String::new(), endpoint: Some(v.into()) };
        let entry = |n: usize, id: &str, from: &str, to: &str, at: i64, folder: &str| {
            s::Change::Entry(s::Entry {
                size_estimate: None, key: format!("{id}{n}"), conversation: format!("c{n}"), author: who(from), to: vec![who(to)], cc: vec![], date_ms: at,
                preview: "Could you review the launch checklist before Friday?".into(), unread: false, starred: false, collections: vec![folder.into()], parts: vec![], quoted: None, invite: None,
            })
        };
        let mut changes = vec![];
        for n in 0..MAILS {
            let (at, ana) = (now - 60_000 * (n as i64 + 1), format!("ana{n}@work.example"));
            changes.push(s::Change::Conversation(s::Conversation { key: format!("c{n}"), title: format!("Checklist {n}"), last_ms: at + 30_000, category: "People".into(), team: false }));
            changes.push(entry(n, "asked", &ana, ALIAS, at, "inbox"));
            changes.push(entry(n, "answered", ALIAS, &ana, at + 30_000, "sent"));
        }
        st.ingest("a", "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
        for n in 0..MAILS {
            let first = TriageRecord {
                account: "a".into(), conversation: format!("c{n}"), job: AplosJob::Ask, bucket: SidebarBucket::Home, section: Some(HomeSection::NeedsYou), state: TriageState::Ready,
                prompt_version: inbox_engine::ai::heuristic::TRIAGE_VERSION, decided_by: DecidedBy::Heuristic, why: Some("A first look".into()), ..TriageRecord::default()
            };
            st.put_thread_triage(&first, None, now).expect("sort");
        }
        st.checkpoint().expect("checkpoint");
    }
    let unsorted = dir.join("addresses-to-sort.json");
    let mut e = start(&dir);
    assert_eq!(needs_you(&mut e), MAILS);
    ask(&mut e, Command::ChangeAddresses { account: "a".into(), confirm: vec![OwnAddress { address: ALIAS.into(), name: None }], drop: vec![] }).expect("confirmed");
    // The answer comes before any of the sorting; quit there.
    e.join();
    assert!(unsorted.exists(), "nothing says that it isn't done");

    let mut e = start(&dir);
    let (mut last, mut steps) = (needs_you(&mut e), 0);
    let deadline = Instant::now() + Duration::from_secs(60);
    while unsorted.exists() || last > 0 {
        assert!(Instant::now() < deadline, "{} still in Needs you", last);
        let seen = needs_you(&mut e);
        steps += usize::from(seen != last);
        last = seen;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(steps <= MAILS.div_ceil(100), "the list moved on {steps} times for {MAILS} mails");
    e.join();
    let _gone = std::fs::remove_dir_all(&dir);
}
