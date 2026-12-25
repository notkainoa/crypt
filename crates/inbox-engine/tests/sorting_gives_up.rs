//! An AI server that never answers is asked a few times, each wait longer than the last, and then left
//! alone: the mail is sorted without it, and it's said. (It was asked every 30 seconds for ever, each
//! time at the person's cost.) Everything here goes 300 times as fast as in the app.
use std::{
    net::TcpListener,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use inbox_api::{AiConfigPatch, AiProviderId, Answer, Command, Event};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::{ImapAccount, Store};

#[test]
fn a_server_that_never_answers_is_given_up() {
    // This program once more, with time going faster in it.
    const PACE: &str = "INBOX_TEST_TRIAGE_TIMEOUT_MS";
    if std::env::var_os(PACE).is_none() {
        let done = std::process::Command::new(std::env::current_exe().expect("this program")).args(["--exact", "a_server_that_never_answers_is_given_up", "--nocapture"]).env(PACE, "300").status().expect("run");
        assert!(done.success());
        return;
    }
    let dir = std::env::temp_dir().join(format!("inbox-gives-up-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut st = Store::create(&dir, None, true).expect("create");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let work = s::Discovery {
            account: "a".into(),
            name: "Work".into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![s::Collection { key: "a:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox }, s::Collection { key: "a:all".into(), name: "All Mail".into(), role: s::Role::All }],
            label_colors: vec![],
        };
        // An account the engine knows how to reach, and never does here.
        let server = ImapAccount {
            name: "a".into(),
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
        let now = inbox_core::time::now_ms();
        // More than one batch of them.
        let changes = (0..40)
            .flat_map(|n| {
                let (id, date_ms) = (format!("c{n}"), now - 60_000 * (n + 1));
                [
                    s::Change::Conversation(s::Conversation { key: id.clone(), title: format!("Checklist {n}"), last_ms: date_ms, category: "People".into(), team: false }),
                    s::Change::Entry(s::Entry {
                        size_estimate: None,
                        key: format!("e{n}"),
                        conversation: id,
                        author: s::Actor { name: "Alex".into(), endpoint: Some("alex@work.example".into()) },
                        to: vec![],
                        cc: vec![],
                        date_ms,
                        preview: "Could you review the launch checklist before Friday?".into(),
                        unread: true,
                        starred: false,
                        collections: vec!["a:inbox".into(), "a:all".into()],
                        parts: vec![],
                        quoted: None,
                        invite: None,
                    }),
                ]
            })
            .collect();
        st.ingest("a", "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
        st.checkpoint().expect("checkpoint");
    }
    // It takes every question and says nothing.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let asked: Arc<Mutex<Vec<Instant>>> = Arc::default();
    let into = asked.clone();
    std::thread::spawn(move || {
        let mut open = vec![];
        for socket in listener.incoming().flatten() {
            into.lock().expect("asked").push(Instant::now());
            open.push(socket);
        }
    });
    let mut opts = Options::new(dir.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    let mut e = Engine::start(opts, || {}).expect("engine start");
    let mut reasons: Vec<String> = vec![];
    let mut tell = |e: &mut Engine, cmd: Option<Command>, wait: Duration| -> Option<Answer> {
        let id = cmd.map(|c| e.submit(c).expect("submit"));
        let until = Instant::now() + wait;
        while Instant::now() < until {
            match e.try_event() {
                Some(Event::Reply { id: rid, result }) if Some(rid) == id => return Some(result.expect("ok")),
                Some(Event::TriageProgress(p)) => {
                    let why = p.reason.unwrap_or_default();
                    if reasons.last() != Some(&why) {
                        reasons.push(why);
                    }
                }
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(id.is_none(), "no answer");
        None
    };
    let long = Duration::from_secs(30);
    tell(&mut e, Some(Command::AiKeySet { provider: AiProviderId::OpenAi, key: "a-key-of-no-use".to_owned().into() }), long);
    tell(&mut e, Some(Command::AiConfigSet(AiConfigPatch { provider: Some(AiProviderId::OpenAi), custom_base_url: Some(url), auto_triage: Some(true), ..AiConfigPatch::default() })), long);
    // Three tries take 0.3 + 0.1 + 0.3 + 0.4 + 0.3 seconds; asked every time as before, there would be
    // twenty by now.
    tell(&mut e, None, Duration::from_secs(8));
    let Some(Answer::TriageStatus(status)) = tell(&mut e, Some(Command::TriageStatus), long) else { panic!("expected TriageStatus") };
    let times = asked.lock().expect("asked").clone();
    assert_eq!(times.len(), 3, "asked a few times, then left alone");
    assert!(times[2] - times[1] > times[1] - times[0], "each wait is longer");
    assert_eq!(reasons.iter().filter(|r| *r == "timeout").count(), 1, "said once: {reasons:?}");
    // None of it waits for the AI: it is sorted as well as this computer can.
    assert_eq!((status.pending_count, status.reason.as_deref()), (0, Some("timeout")));
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}
