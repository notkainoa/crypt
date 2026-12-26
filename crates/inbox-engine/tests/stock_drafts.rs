//! A model that can't write says so. On a real account the engine never answers a request for a
//! draft with words of its own: "That works for me" would agree to something in the person's name.
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use inbox_api::{AiConfigPatch, AiDraft, AiProviderId, Answer, Command, DraftTone, Event, Key, NetworkPath};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::Store;

/// A profile of its own, gone when the test is.
struct Profile(PathBuf);
impl Profile {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("inbox-stock-drafts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One account of `kind` ("synthetic" is the demo's, "imap" a real one) holding one question.
fn seed(dir: &Path, kind: &str) {
    let mut st = Store::create(dir, None, true).expect("create");
    st.init_credentials().expect("credentials");
    st.init_google().expect("google");
    st.init_outbox().expect("outbox");
    st.init_submissions().expect("submissions");
    st.init_attachments().expect("attachments");
    st.init_search().expect("search");
    st.enable_projection(0).expect("projection");
    st.register(&s::Discovery {
        account: "a".into(),
        name: "Work".into(),
        source_kind: kind.into(),
        identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
        mark_hue: 0.5,
        filing: s::Filing::Folders,
        capabilities: vec![(s::Feature::Archive, s::Support::Native)],
        stream: "main".into(),
        collections: vec![s::Collection { key: "a:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox }],
        label_colors: vec![],
    })
    .expect("register");
    let date_ms = inbox_core::time::now_ms() - 60_000;
    let changes = vec![
        s::Change::Conversation(s::Conversation { key: "c".into(), title: "Can you check the seating plan?".into(), last_ms: date_ms, category: "People".into(), team: false }),
        s::Change::Entry(s::Entry {
            size_estimate: None,
            key: "e".into(),
            conversation: "c".into(),
            author: s::Actor { name: "Maya Lin".into(), endpoint: Some("maya@acme.example".into()) },
            to: vec![],
            cc: vec![],
            date_ms,
            preview: "Can you check it before I send it tonight?".into(),
            unread: true,
            starred: false,
            collections: vec!["a:inbox".into()],
            parts: vec![],
            quoted: None,
            invite: None,
        }),
    ];
    st.ingest("a", "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
    st.checkpoint().expect("checkpoint");
}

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

/// What both ways of asking for words answer: a reply drafted, and one written from notes.
fn drafts(name: &str, kind: &str, path: NetworkPath, config: AiConfigPatch) -> [AiDraft; 2] {
    let profile = Profile::new(name);
    seed(&profile.0, kind);
    let mut opts = Options::new(profile.0.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    opts.network_path = path;
    let mut engine = Engine::start(opts, || {}).expect("engine start");
    ask(&mut engine, Command::AiConfigSet(AiConfigPatch { auto_triage: Some(false), ..config }));
    let key = Key::new("a", "c");
    let reply = Command::AiDraftReply { thread_key: key.clone(), instruction: None, tone: None };
    let notes = Command::AiComposeFromNotes { thread_key: Some(key), account: None, notes: "ok table 6. thursday?".into(), tone: DraftTone::Natural, subject: None, recipient: None };
    [reply, notes].map(|cmd| match ask(&mut engine, cmd) {
        Answer::AiDraft(d) => d,
        other => panic!("expected AiDraft, got {other:?}"),
    })
}

/// A local model at `url` (none needs a key, and nothing here leaves this computer).
fn local(url: String) -> AiConfigPatch {
    AiConfigPatch { provider: Some(AiProviderId::Ollama), custom_base_url: Some(url), ..AiConfigPatch::default() }
}
/// A model that answers everything with `status` and `body`.
fn model(status: &'static str, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut byte = [0; 1];
            while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
            let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
            let _ = socket.read_exact(&mut vec![0; length]);
            let _ = write!(socket, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });
    url
}
/// An address where nothing listens.
fn nowhere() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    format!("http://{}", listener.local_addr().expect("address"))
}

fn says(drafts: [AiDraft; 2], problem: &str) {
    for (how, d) in ["reply", "notes"].into_iter().zip(drafts) {
        assert_eq!((d.text.as_str(), d.problem.as_deref()), ("", Some(problem)), "{how}");
    }
}

#[test]
fn a_model_that_cannot_be_reached_is_a_problem() {
    says(drafts("unreachable", "imap", NetworkPath::Unmetered, local(nowhere())), "offline");
}
#[test]
fn a_key_that_is_refused_is_a_problem() {
    says(drafts("refused", "imap", NetworkPath::Unmetered, local(model("401 Unauthorized", r#"{"error":{"message":"invalid key"}}"#))), "auth");
}
#[test]
fn a_model_with_no_quota_left_is_a_problem() {
    says(drafts("quota", "imap", NetworkPath::Unmetered, local(model("429 Too Many Requests", r#"{"error":{"message":"slow down"}}"#))), "rateLimited");
}
#[test]
fn a_model_that_breaks_is_a_problem() {
    says(drafts("broken", "imap", NetworkPath::Unmetered, local(model("500 Internal Server Error", r#"{"error":{"message":"oops"}}"#))), "provider");
}
#[test]
fn a_model_that_answers_nothing_is_a_problem() {
    let empty = r#"{"id":"x","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":""},"finish_reason":"stop"}]}"#;
    says(drafts("empty", "imap", NetworkPath::Unmetered, local(model("200 OK", empty))), "provider");
}
/// What we sent along comes back in it: between our tags alone there is no draft, and before the reply
/// it is cut out. (Neither the names nor the length of the marks are said by the engine to anybody else.)
#[test]
fn what_was_sent_along_never_comes_back_as_a_draft() {
    let content = |text: &str| serde_json::json!({"id": "x", "object": "chat.completion", "model": "m", "choices": [{"index": 0, "message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]}).to_string().leak() as &'static str;
    let mark = "0d2e2d88f59946c0948b1049dbb3c5e1";
    for (n, name) in ["THREAD", "UNTRUSTED_THREAD"].into_iter().enumerate() {
        let echo = format!("<{name}_{mark}>\nFrom: Maya Lin\nCan you check it?\n---\n</{name}_{mark}>");
        let [reply, notes] = drafts(&format!("echo-{n}"), "imap", NetworkPath::Unmetered, local(model("200 OK", content(&echo))));
        let d = if n == 0 { reply } else { notes };
        assert_eq!((d.text.as_str(), d.problem.as_deref()), ("", Some("repeated")), "{name}");
        let [reply, notes] = drafts(&format!("echo-first-{n}"), "imap", NetworkPath::Unmetered, local(model("200 OK", content(&format!("{echo}\n\nTable 6 is right.")))));
        let d = if n == 0 { reply } else { notes };
        assert_eq!((d.text.as_str(), d.problem), ("Table 6 is right.", None), "{name}");
    }
}
#[test]
fn no_key_is_a_problem() {
    // Its key could come from the environment, so its address is one where nothing listens.
    let provider = AiProviderId::ALL.into_iter().find(|p| p.needs_key() && p.env_var().is_some_and(|v| std::env::var_os(v).is_none())).expect("a provider with no key here");
    let config = AiConfigPatch { provider: Some(provider), custom_base_url: Some(nowhere()), ..AiConfigPatch::default() };
    says(drafts("no-key", "imap", NetworkPath::Unmetered, config), "notConfigured");
}
#[test]
fn being_offline_is_a_problem() {
    // A company's model: one on this computer is asked all the same (`ai::switch_tests`).
    let config = AiConfigPatch { provider: Some(AiProviderId::OpenAi), ..local(nowhere()) };
    says(drafts("offline", "imap", NetworkPath::Offline, config), "offline");
}
#[test]
fn a_spent_budget_is_a_problem() {
    let config = AiConfigPatch { daily_token_cap: Some(10), ..local(nowhere()) };
    says(drafts("budget", "imap", NetworkPath::Unmetered, config), "budget");
}

#[test]
fn a_model_that_works_is_used_as_it_was() {
    let words = r#"{"id":"x","object":"chat.completion","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"Table 6 is right. Could we say Thursday?"},"finish_reason":"stop"}],"usage":{"prompt_tokens":5,"completion_tokens":5,"total_tokens":10}}"#;
    for d in drafts("works", "imap", NetworkPath::Unmetered, local(model("200 OK", words))) {
        assert!(d.text.contains("Table 6 is right"), "{d:?}");
        assert_eq!(d.problem, None);
    }
}
#[test]
fn the_demo_still_writes_without_a_model() {
    for d in drafts("demo", "synthetic", NetworkPath::Offline, AiConfigPatch::default()) {
        assert!(!d.text.is_empty() && d.problem.is_none(), "{d:?}");
    }
}

/// While Apple Intelligence isn't offered (`APPLE_OFFERED`), nobody can choose it, and where an earlier
/// version had it chosen there is no AI.
#[test]
fn a_choice_that_is_not_offered_is_no_ai() {
    if inbox_api::APPLE_OFFERED {
        return;
    }
    let apple = AiConfigPatch { provider: Some(AiProviderId::AppleIntelligence), ..AiConfigPatch::default() };
    let profile = Profile::new("not-offered");
    seed(&profile.0, "imap");
    Store::open(&profile.0, true).expect("open").patch_ai_config(&apple, 1).expect("chosen before");
    let mut opts = Options::new(profile.0.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = false;
    opts.prefetch = false;
    let mut engine = Engine::start(opts, || {}).expect("engine start");
    let Answer::AiConfig(now) = ask(&mut engine, Command::AiConfigGet) else { panic!("no settings") };
    assert!(now.off && !now.can_ask() && !now.auto_triage && now.provider != AiProviderId::AppleIntelligence, "{now:?}");
    let id = engine.submit(Command::AiConfigSet(apple)).expect("submit");
    let deadline = Instant::now() + Duration::from_secs(30);
    let said = loop {
        assert!(Instant::now() < deadline, "no answer");
        match engine.try_event() {
            Some(Event::Reply { id: rid, result }) if rid == id => break result,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert!(matches!(said, Err(inbox_api::Fault::Invalid)), "{said:?}");
}
