//! What Ask really sends: a made-up AI server on this computer keeps every word it is sent. Beside one
//! open conversation that one alone goes, unless the question asks for more mail, which the box says
//! first; and mail of an account the AI is switched off for goes nowhere, whatever is asked.
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use inbox_api::{AiChatEvent, AiChatRequest, AiChatScope, AiConfigPatch, AiProviderId, Answer, Command, DraftTone, Event, Key};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::Store;

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Two accounts, "work" and "home", with mail about one lease in both. Each mail has a word of its own.
const MAIL: [(&str, &str, &str); 3] = [
    ("work", "open", "The studio lease: shall we sign on Friday? OPENWORD"),
    ("work", "other", "The studio lease costs more than last year. OTHERWORD"),
    ("home", "private", "About the studio lease, between us only. PRIVATEWORD"),
];

fn seed(name: &str) -> Profile {
    let dir = std::env::temp_dir().join(format!("inbox-ask-sources-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut st = Store::create(&dir, None, true).expect("create");
    st.init_credentials().expect("credentials");
    st.init_google().expect("google");
    st.init_outbox().expect("outbox");
    st.init_submissions().expect("submissions");
    st.init_attachments().expect("attachments");
    st.init_search().expect("search");
    st.enable_projection(0).expect("projection");
    let now = inbox_core::time::now_ms();
    for a in ["work", "home"] {
        st.register(&s::Discovery {
            account: a.into(),
            name: a.into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some(format!("jordan@{a}.example")) },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![s::Collection { key: format!("{a}:inbox"), name: "Inbox".into(), role: s::Role::Inbox }],
            label_colors: vec![],
        })
        .expect("register");
        let changes = MAIL
            .iter()
            .filter(|(of, ..)| *of == a)
            .enumerate()
            .flat_map(|(n, (_, id, words))| {
                let date_ms = now - 60_000 * (n as i64 + 1);
                [
                    s::Change::Conversation(s::Conversation { key: (*id).into(), title: format!("Studio lease {id}"), last_ms: date_ms, category: "People".into(), team: false }),
                    s::Change::Entry(s::Entry {
                        size_estimate: None,
                        key: format!("{id}-1"),
                        conversation: (*id).into(),
                        author: s::Actor { name: "Robin Hale".into(), endpoint: Some("robin@harbor.example".into()) },
                        to: vec![],
                        cc: vec![],
                        date_ms,
                        preview: (*words).into(),
                        unread: true,
                        starred: false,
                        collections: vec![format!("{a}:inbox")],
                        parts: vec![],
                        quoted: None,
                        invite: None,
                    }),
                ]
            })
            .collect();
        st.ingest(a, "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
    }
    while st.search_backlog().unwrap_or(0) > 0 {
        st.index_some().expect("index");
    }
    st.checkpoint().expect("checkpoint");
    Profile(dir)
}

/// An AI server that answers every question alike, and what it was sent.
fn server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let heard = Arc::new(Mutex::new(vec![]));
    let into = heard.clone();
    std::thread::spawn(move || {
        for mut socket in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut byte = [0; 1];
            while !head.ends_with(b"\r\n\r\n") && matches!(socket.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
            let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
            let mut body = vec![0; length];
            let _ = socket.read_exact(&mut body);
            into.lock().expect("heard").push(String::from_utf8_lossy(&body).into_owned());
            let sse = "data: {\"model\":\"gpt-5\",\"choices\":[{\"delta\":{\"content\":\"ANSWERWORD [1] [2] [3].\"}}]}\n\ndata: [DONE]\n\n";
            let _ = write!(socket, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}", sse.len());
        }
    });
    (url, heard)
}

struct App {
    engine: Engine,
    heard: Arc<Mutex<Vec<String>>>,
    _profile: Profile,
}

/// What came of one question: the box's first line, the code it failed with, what was sent, its chat.
struct Asked {
    first: String,
    failed: Option<String>,
    sent: String,
    session: String,
    /// Each source it names: its conversation, and whether it was read in part.
    sources: Vec<(String, bool)>,
}

impl App {
    fn new(name: &str) -> App {
        let profile = seed(name);
        let (url, heard) = server();
        let mut opts = Options::new(profile.0.clone());
        opts.fixture = true;
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        let mut app = App { engine: Engine::start(opts, || {}).expect("engine start"), heard, _profile: profile };
        app.tell(Command::AiKeySet { provider: AiProviderId::OpenAi, key: "a-key-of-no-use".to_owned().into() });
        app.tell(Command::AiConfigSet(AiConfigPatch { provider: Some(AiProviderId::OpenAi), custom_base_url: Some(url), auto_triage: Some(false), ..AiConfigPatch::default() }));
        app
    }

    fn switch(&mut self, account: &str, on: bool) {
        self.tell(Command::AiConfigSet(AiConfigPatch { set_account_enabled: Some((account.into(), on)), ..AiConfigPatch::default() }));
    }

    fn tell(&mut self, cmd: Command) -> Answer {
        let id = self.engine.submit(cmd).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline, "no answer");
            match self.engine.try_event() {
                Some(Event::Reply { id: rid, result }) if rid == id => return result.expect("ok"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    fn ask(&mut self, text: &str, scope: AiChatScope, session: Option<String>) -> Asked {
        self.heard.lock().expect("heard").clear();
        let Answer::AiChatStarted(started) = self.tell(Command::AiChatSend(AiChatRequest { session_id: session, text: text.into(), scope })) else { panic!("not started") };
        let (mut first, mut failed, mut sources) = (None, None, vec![]);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline, "no end to it");
            match self.engine.try_event() {
                Some(Event::AiChat { run_id, event }) if run_id == started.run_id => match event {
                    AiChatEvent::Step { label, .. } => first = first.or(Some(label)),
                    AiChatEvent::Error { code, .. } => {
                        failed = Some(code);
                        break;
                    }
                    AiChatEvent::Citation { citation, .. } => sources.push((citation.thread_key.id, citation.read_in_part)),
                    AiChatEvent::Done { .. } => break,
                    _ => {}
                },
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        // Its answer is kept in the chat a moment after it is told.
        std::thread::sleep(Duration::from_millis(300));
        Asked { first: first.unwrap_or_default(), failed, sent: self.heard.lock().expect("heard").join("\n"), session: started.session_id, sources }
    }
}

fn beside(account: &str, id: &str) -> AiChatScope {
    AiChatScope::FollowOpen(Some(Key::new(account, id)))
}

/// Which of the mails were in what was sent.
fn words(sent: &str) -> Vec<&'static str> {
    ["OPENWORD", "OTHERWORD", "PRIVATEWORD"].into_iter().filter(|w| sent.contains(w)).collect()
}

#[test]
fn beside_one_conversation_it_alone_is_sent() {
    let mut app = App::new("one");
    for scope in [beside("work", "open"), AiChatScope::PinnedThread(Key::new("work", "open"))] {
        let asked = app.ask("What about the studio lease?", scope, None);
        assert_eq!((asked.first.as_str(), words(&asked.sent)), ("Reading this conversation", vec!["OPENWORD"]));
    }
    // Asked for in words, more goes, and the box has said so.
    let asked = app.ask("What about the studio lease in my other emails?", beside("work", "open"), None);
    assert_eq!(asked.first, "Reading this conversation and searching the rest of your mail");
    // (Which others is the search's to say.)
    assert!(asked.sent.contains("OPENWORD") && asked.sent.contains("OTHERWORD"), "{:?}", words(&asked.sent));
    // With none open it is about all mail, as it says.
    let asked = app.ask("What about the studio lease?", AiChatScope::FollowOpen(None), None);
    assert_eq!((asked.first.as_str(), words(&asked.sent).len()), ("Searching your mail", 3));
}

#[test]
fn an_answer_about_other_mail_is_not_sent_again_beside_one() {
    let mut app = App::new("earlier");
    let all = app.ask("What about the studio lease?", AiChatScope::AllMail, None);
    let more = app.ask("And when is it signed?", AiChatScope::AllMail, Some(all.session.clone()));
    assert!(more.sent.contains("ANSWERWORD"), "a chat goes on from what was said");
    let one = app.ask("Who wrote this?", beside("work", "open"), Some(all.session));
    assert!(!one.sent.contains("ANSWERWORD") && words(&one.sent) == ["OPENWORD"], "{}", one.sent);
}

#[test]
fn mail_of_an_account_with_ai_off_is_never_sent() {
    let mut app = App::new("off");
    // Answered while it was on, then switched off: not told again either.
    let before = app.ask("What about the studio lease?", AiChatScope::AllMail, None);
    assert!(words(&before.sent).contains(&"PRIVATEWORD"), "else this can't tell");
    app.switch("home", false);
    for (text, scope) in [("What about the studio lease?", AiChatScope::AllMail), ("What about the studio lease in all my emails?", beside("work", "open")), ("Search my emails for the studio lease", beside("home", "private"))] {
        let asked = app.ask(text, scope.clone(), Some(before.session.clone()));
        assert!(!asked.sent.is_empty(), "{scope:?}: it is asked");
        assert!(!asked.sent.contains("PRIVATEWORD") && !asked.sent.contains("ANSWERWORD [1] [2] [3]"), "{scope:?}: {}", asked.sent);
    }
    // Beside its own mail: nothing goes at all, and it says why.
    let asked = app.ask("Who wrote this?", beside("home", "private"), None);
    assert_eq!((asked.failed.as_deref(), asked.sent.as_str()), (Some("accountOff"), ""));
    // Nor when a reply is to be written.
    let key = Key::new("home", "private");
    for cmd in [Command::AiDraftReply { thread_key: key.clone(), instruction: None, tone: None }, Command::AiComposeFromNotes { thread_key: Some(key), account: None, notes: "ok friday".into(), tone: DraftTone::Natural, subject: None, recipient: None }] {
        let Answer::AiDraft(draft) = app.tell(cmd) else { panic!("expected a draft") };
        assert_eq!(draft.problem.as_deref(), Some("accountOff"));
    }
    // Nor from notes in a new message, which has no conversation: by the account it's from, and where
    // that isn't said, not either.
    let new = |account: Option<&str>| Command::AiComposeFromNotes { thread_key: None, account: account.map(str::to_owned), notes: "ok friday NOTEWORD".into(), tone: DraftTone::Natural, subject: None, recipient: None };
    for account in [Some("home"), None] {
        let Answer::AiDraft(draft) = app.tell(new(account)) else { panic!("expected a draft") };
        assert_eq!(draft.problem.as_deref(), Some("accountOff"), "{account:?}");
    }
    assert!(app.heard.lock().expect("heard").is_empty());
    let _ = app.tell(new(Some("work")));
    assert!(app.heard.lock().expect("heard").join("").contains("NOTEWORD"), "the other account's may");
    // Switched on again, it is as before.
    app.switch("home", true);
    assert_eq!(words(&app.ask("Who wrote this?", beside("home", "private"), None).sent), ["PRIVATEWORD"]);
}

/// None of these mails' texts were downloaded: what goes is the line or two of their previews.
#[test]
fn mail_that_is_not_here_yet_is_read_in_part() {
    let mut app = App::new("not-here");
    let asked = app.ask("Do we sign the studio lease on Friday?", beside("work", "open"), None);
    assert_eq!(asked.sources, [("open".to_owned(), true)]);
}

/// Where nobody can be asked, the box says why. An answer put together here from the person's own mail
/// called itself the demo's, and told them to add the key they had.
#[test]
fn nobody_to_ask_is_said_and_answered_by_nobody() {
    let mut app = App::new("nobody");
    let mut why = |app: &mut App| {
        let asked = app.ask("When is lunch?", AiChatScope::AllMail, None);
        assert_eq!((asked.sent.as_str(), asked.sources.len()), ("", 0));
        let Answer::AiChatMessages(said) = app.tell(Command::AiChatLoad { session_id: asked.session.clone() }) else { panic!("no chat") };
        assert!(said.iter().all(|m| m.role == inbox_api::AiChatRole::User || m.text.is_empty()), "{said:?}");
        asked.failed.expect("said")
    };
    app.tell(Command::NetworkChanged(inbox_api::NetworkPath::Offline));
    assert_eq!(why(&mut app), "offline");
    app.tell(Command::NetworkChanged(inbox_api::NetworkPath::Unmetered));
    app.tell(Command::AiKeyClear { provider: AiProviderId::OpenAi });
    assert_eq!(why(&mut app), "notConfigured");
}
