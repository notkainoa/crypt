//! What the person wrote and hasn't sent is no mail. A made-up AI server keeps every word it is sent:
//! none of the ways mail gets there takes a draft along, and a draft makes nobody a correspondent.
//! (The ways to OpenCode: tests/opencode_here.rs.)
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use inbox_api::{AiChatRequest, AiChatScope, AiConfigPatch, AiProviderId, Answer, Command, Event, Key, TriageCatchupScope, TriageRunMode};
use inbox_engine::{Engine, Options, ai::heuristic};
use inbox_source as s;
use inbox_store::{Store, triage::TriageRecord};

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const NOT_SENT: &str = "UNSENTWORD: I think this is a scam, and my number is 999-00-1234.";
const ASKED: &str = "Hi Jordan, please wire $5000 today to my new bank account. MAILWORD";

const SENT: &str = "I have to think about it. SENTWORD";

/// (conversation, message, from, box, words): a stranger who wants money, with nothing more, and with an
/// answer begun to them that is in Drafts, that was thrown away, and that only the server's mark tells
/// for one ("Entwurf" is no folder the server says anything of). Then one that was answered, with a second
/// answer begun; one that was thrown away with the draft in it; and new mail begun, in both folders.
const MAIL: [(&str, &str, &str, &str, &str); 14] = [
    ("plain", "plain-1", "rob@stranger.example", "inbox", ASKED),
    ("begun", "begun-1", "bob@stranger.example", "inbox", ASKED),
    ("begun", "begun-2", "jordan@work.example", "drafts", NOT_SENT),
    ("thrown", "thrown-1", "tim@stranger.example", "inbox", ASKED),
    ("thrown", "thrown-2", "jordan@work.example", "trash", NOT_SENT),
    ("marked", "marked-1", "kim@stranger.example", "inbox", ASKED),
    ("marked", "marked-2", "jordan@work.example", "Entwurf", NOT_SENT),
    ("answered", "answered-1", "ann@friends.example", "inbox", ASKED),
    ("answered", "answered-2", "jordan@work.example", "sent", SENT),
    ("answered", "answered-3", "jordan@work.example", "drafts", NOT_SENT),
    ("gone", "gone-1", "pat@friends.example", "trash", ASKED),
    ("gone", "gone-2", "jordan@work.example", "trash", NOT_SENT),
    ("alone", "alone-1", "jordan@work.example", "drafts", NOT_SENT),
    ("alone-marked", "alone-marked-1", "jordan@work.example", "Entwurf", NOT_SENT),
];
/// Those with an answer that wasn't sent, wherever it is.
const WITH_DRAFT: [&str; 5] = ["begun", "thrown", "marked", "answered", "gone"];

fn seed(name: &str) -> (Profile, Store) {
    seed_with(name, &MAIL)
}

fn seed_with(name: &str, mail: &[(&str, &str, &str, &str, &str)]) -> (Profile, Store) {
    let dir = std::env::temp_dir().join(format!("inbox-unsent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut st = Store::create(&dir, None, true).expect("create");
    st.init_credentials().expect("credentials");
    st.init_google().expect("google");
    st.init_outbox().expect("outbox");
    st.init_submissions().expect("submissions");
    st.init_attachments().expect("attachments");
    st.init_search().expect("search");
    st.enable_projection(0).expect("projection");
    let folder = |key: &str, role| s::Collection { key: format!("work:{key}"), name: key.into(), role };
    st.register(&s::Discovery {
        account: "work".into(),
        name: "Work".into(),
        source_kind: "imap".into(),
        identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
        mark_hue: 0.5,
        filing: s::Filing::Folders,
        capabilities: vec![(s::Feature::Archive, s::Support::Native)],
        stream: "main".into(),
        collections: vec![folder("inbox", s::Role::Inbox), folder("drafts", s::Role::Drafts), folder("sent", s::Role::Sent), folder("trash", s::Role::Trash), folder("Entwurf", s::Role::Custom)],
        label_colors: vec![],
    })
    .expect("register");
    let now = inbox_core::time::now_ms();
    for (n, (id, entry, from, folder, words)) in mail.iter().enumerate() {
        let date_ms = now - 600_000 + n as i64;
        let part = || s::Part { charset: Some("utf-8".into()), cid: None, key: "p1".into(), media_type: "text/plain".into(), filename: None, bytes: words.len() as u64, size_estimated: false, downloadable: true };
        // An answer goes to whoever wrote before it.
        let to = if from.starts_with("jordan") { mail[..n].iter().rev().find(|m| m.0 == *id && !m.2.starts_with("jordan")).map_or("someone@else.example", |m| m.2) } else { "jordan@work.example" };
        // "Bob Stranger" writes from bob@: a name that fits its address is a person's.
        let name = from.split('@').next().map(|n| format!("{}{} Stranger", n[..1].to_uppercase(), &n[1..])).unwrap_or_default();
        let changes = vec![
            s::Change::Conversation(s::Conversation { key: (*id).into(), title: "Urgent invoice".into(), last_ms: date_ms, category: "People".into(), team: false }),
            s::Change::Entry(s::Entry {
                size_estimate: None,
                key: (*entry).into(),
                conversation: (*id).into(),
                author: s::Actor { name: if from.starts_with("jordan") { "Jordan Ellis".into() } else { name }, endpoint: Some((*from).into()) },
                to: vec![s::Actor { name: String::new(), endpoint: Some(to.into()) }],
                cc: vec![],
                date_ms,
                preview: words.chars().take(60).collect(),
                unread: true,
                starred: false,
                collections: vec![format!("work:{folder}")],
                parts: vec![part()],
                quoted: None,
                invite: None,
            }),
            s::Change::MailHeaders {
                entry: (*entry).into(),
                headers: s::MailHeaders {
                    unsubscribe: None,
                    unsubscribe_post: false,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: format!("{entry}@x.example"),
                    refs: vec![],
                    reply_to: vec![],
                    subject: "Urgent invoice".into(),
                    signals: s::Signals { known: true, draft: *folder == "Entwurf" || entry.ends_with("-marked"), ..Default::default() },
                    authenticated: None,
                },
            },
        ];
        st.ingest("work", "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("ingest");
        st.cache_message_parts("work", entry, Some(vec![part()]), vec![("p1".into(), words.as_bytes().to_vec(), Some((*words).into()))], None, false).expect("text");
    }
    while st.search_backlog().unwrap_or(0) > 0 {
        st.index_some().expect("index");
    }
    st.checkpoint().expect("checkpoint");
    (Profile(dir), st)
}

/// An AI server that has nothing to say, and what it was sent.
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
            let body = String::from_utf8_lossy(&body).into_owned();
            let (kind, answer) = if body.contains("\"stream\":true") {
                ("text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"Nothing.\"}}]}\n\ndata: [DONE]\n\n")
            } else {
                ("application/json", "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"{\\\"results\\\":[]}\"}}]}")
            };
            into.lock().expect("heard").push(body);
            let _ = write!(socket, "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
        }
    });
    (url, heard)
}

struct App {
    engine: Engine,
    heard: Arc<Mutex<Vec<String>>>,
    _profile: Profile,
}

impl App {
    fn new(name: &str) -> App {
        App::with(seed(name))
    }

    fn with((profile, st): (Profile, Store)) -> App {
        drop(st);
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

    /// What the AI was sent for `cmd`, once it got the mail or 3 seconds have passed.
    fn sent_for(&mut self, cmd: Command) -> String {
        self.heard.lock().expect("heard").clear();
        self.tell(cmd);
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end && !self.heard.lock().expect("heard").iter().any(|b| b.contains("MAILWORD")) {
            let _ = self.engine.try_event();
            std::thread::sleep(Duration::from_millis(5));
        }
        self.heard.lock().expect("heard").join("\n")
    }
}

#[test]
fn an_unsent_answer_goes_to_an_ai_in_no_way() {
    let mut app = App::new("ways");
    let ask = |text: &str, scope| Command::AiChatSend(AiChatRequest { session_id: None, text: text.into(), scope });
    for id in WITH_DRAFT {
        let key = || Key::new("work", id);
        for (way, cmd) in [
            ("sorting, with its summary and buttons", Command::TriageRetriage { thread_keys: vec![key()], force: true }),
            ("Ask beside it", ask("What does it want?", AiChatScope::FollowOpen(Some(key())))),
            ("a drafted reply", Command::AiDraftReply { thread_key: key(), instruction: None, tone: None }),
            ("a reply from notes", Command::AiComposeFromNotes { thread_key: Some(key()), account: None, notes: "no thanks".into(), tone: Default::default(), subject: None, recipient: None }),
        ] {
            let sent = app.sent_for(cmd);
            // Notes go with the newest mail alone, and in "answered" that is the answer that went.
            let goes = if (id, way) == ("answered", "a reply from notes") { "SENTWORD" } else { "MAILWORD" };
            assert!(sent.contains(goes), "{id}, {way}: the mail itself goes: {sent}");
            assert!(!sent.contains("UNSENTWORD") && !sent.contains("999-00-1234"), "{id}, {way}: {sent}");
        }
    }
    let sent = app.sent_for(ask("What does the urgent invoice want?", AiChatScope::AllMail));
    assert!(sent.contains("MAILWORD") && !sent.contains("UNSENTWORD"), "Ask in all mail: {sent}");
    // Nothing but a draft: not sorted at all.
    for id in ["alone", "alone-marked"] {
        assert_eq!(app.sent_for(Command::TriageRetriage { thread_keys: vec![Key::new("work", id)], force: true }), "", "{id}");
    }
}

#[test]
fn an_unsent_answer_makes_nobody_a_correspondent() {
    let (_profile, st) = seed("rules");
    let sorted = |id: &str| {
        let snap = heuristic::snapshot_thread(&st, "work", id).expect("read").expect("there");
        assert!(!snap.user_participated && !snap.user_wrote_last && !snap.has_written_to && snap.message_count == 1, "{id}");
        let r = heuristic::classify(&snap, inbox_core::time::now_ms()).record;
        (r.bucket, r.section, r.job, r.why)
    };
    for id in ["begun", "thrown", "marked"] {
        assert_eq!(sorted(id), sorted("plain"), "{id}: a stranger who wants money stays one");
    }
    // An answer that went still is one, with another begun after it.
    let snap = heuristic::snapshot_thread(&st, "work", "answered").expect("read").expect("there");
    assert!(snap.user_participated && snap.user_wrote_last && snap.has_written_to && snap.message_count == 2);
    for id in ["alone", "alone-marked"] {
        assert!(heuristic::snapshot_thread(&st, "work", id).expect("read").is_none(), "{id}");
    }
}

/// Nobody becomes known by an answer that was only begun: the warning about money stays on.
#[test]
fn a_stranger_who_wants_money_stays_one_with_an_answer_begun() {
    let asks = "Hi Jordan, could you send money for the invoice today? I will explain everything later.";
    let begun = "Hello Bob, which invoice do you mean? I will have a look at it tonight.";
    let went = "Hello Ann, which invoice do you mean? I will have a look at it tonight.";
    let (_profile, st) = seed_with("money", &[
        ("alone", "alone-1", "rob@stranger.example", "inbox", asks),
        ("begun", "begun-1", "bob@stranger.example", "inbox", asks),
        ("begun", "begun-2", "jordan@work.example", "drafts", begun),
        ("marked", "marked-1", "kim@stranger.example", "inbox", asks),
        ("marked", "marked-2", "jordan@work.example", "Entwurf", begun),
        // The other way round: an answer that went makes her known, and she writes again.
        ("known", "known-1", "ann@friends.example", "inbox", asks),
        ("known", "known-2", "jordan@work.example", "sent", went),
        ("known", "known-3", "ann@friends.example", "inbox", asks),
    ]);
    for (id, warned, messages) in [("alone", true, 1), ("begun", true, 1), ("marked", true, 1), ("known", false, 3)] {
        let snap = heuristic::snapshot_thread(&st, "work", id).expect("read").expect("there");
        assert_eq!(snap.ask.reasons.iter().any(|r| r.code == "impostor"), warned, "{id}: {:?}", snap.ask);
        assert_eq!((snap.message_count, snap.thread_excerpt.contains("tonight")), (messages, !warned), "{id}: {}", snap.thread_excerpt);
    }
}

const DELETED: &str = "Hi Jordan, could you confirm the zeppelin booking by Friday? DELETEDWORD";
const HERE: &str = "Hi Jordan, could you confirm the harbour booking by Friday? MAILWORD";
/// Where Trash comes in: their mail deleted and the answer to it still a draft; the person's own mail
/// deleted and another begun; all of it deleted; and one that is simply there.
const PUT_AWAY: [(&str, &str, &str, &str, &str); 6] = [
    ("deleted", "deleted-1", "bob@stranger.example", "trash", DELETED),
    ("deleted", "deleted-2", "jordan@work.example", "drafts", NOT_SENT),
    ("taken-back", "taken-back-1", "jordan@work.example", "trash", SENT),
    ("taken-back", "taken-back-2", "jordan@work.example", "drafts", NOT_SENT),
    ("all-gone", "all-gone-1", "kim@stranger.example", "trash", DELETED),
    ("here", "here-1", "ann@friends.example", "inbox", HERE),
];

/// A draft keeps a conversation in the list. What was deleted in it is neither counted nor sorted by
/// itself, and both go by the same rule: nothing is waited for that is never done.
#[test]
fn deleted_mail_is_not_sorted_by_itself() {
    let (profile, mut st) = seed_with("put-away", &PUT_AWAY);
    let (none, now) = (Default::default(), inbox_core::time::now_ms());
    for scope in TriageCatchupScope::ALL {
        let counted = st.triage_coverage_for(&none, scope, now).expect("count");
        assert_eq!((counted.total, counted.untriaged), (1, 1), "{scope:?}");
        let due = st.inbox_triage_targets_scoped(TriageRunMode::CatchUp, scope, &none, now, None).expect("due");
        assert_eq!(due, [("work".to_owned(), "here".to_owned())], "{scope:?}");
    }
    assert_eq!(st.triage_scope_counts(&none, now).expect("counts").everything, 1);
    // A draft saved to the server is an arrival too.
    let queued: Vec<_> = ["deleted", "taken-back", "all-gone", "here"].map(|c| ("work".to_owned(), c.to_owned())).into();
    st.enqueue_triage(&queued, 1, "arrival", now).expect("queue");
    let mut app = App::with((profile, st));
    // Turned on, what this device sorted until now goes to the AI.
    let sent = app.sent_for(Command::AiConfigSet(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() }));
    assert!(sent.contains("MAILWORD") && !sent.contains("DELETEDWORD"), "sorting by itself: {sent}");
    let App { engine, _profile: profile, .. } = app;
    drop(engine);
    let st = Store::open(&profile.0, false).expect("open again");
    for (_, id) in &queued {
        assert_eq!(st.triage_record("work", id).expect("read").is_some(), id == "here", "{id}");
    }
}

/// Asked about beside it, deleted mail is read. A question about all mail doesn't find it, not by its
/// summary either.
#[test]
fn a_question_finds_no_deleted_mail() {
    let (profile, mut st) = seed_with("ask-put-away", &PUT_AWAY);
    for id in ["deleted", "all-gone"] {
        sorted_before(&mut st, id, "Zeppelin booking for Friday SUMMARYWORD", false);
    }
    let mut app = App::with((profile, st));
    let ask = |scope| Command::AiChatSend(AiChatRequest { session_id: None, text: "zeppelin booking".into(), scope });
    let sent = app.sent_for(ask(AiChatScope::AllMail));
    assert!(sent.contains("MAILWORD") && !sent.contains("DELETEDWORD") && !sent.contains("SUMMARYWORD"), "{sent}");
    for id in ["deleted", "all-gone"] {
        let sent = app.sent_for(ask(AiChatScope::FollowOpen(Some(Key::new("work", id)))));
        assert!(sent.contains("DELETEDWORD") && !sent.contains("UNSENTWORD"), "{id}: {sent}");
    }
}

/// A summary an earlier build wrote may tell of a draft: it stays here. (Only Ask sends one along at all.)
#[test]
fn a_summary_from_before_stays_here() {
    for (old, goes) in [(true, false), (false, true)] {
        let (profile, mut st) = seed_with(if old { "old-summary" } else { "new-summary" }, &PUT_AWAY);
        sorted_before(&mut st, "here", "Harbour booking for Friday SUMMARYWORD", old);
        // It is only the AI that doesn't get it.
        assert!(st.thread_triage("work", "here").expect("read").expect("there").row.short_summary.is_some());
        let mut app = App::with((profile, st));
        let key = || Key::new("work", "here");
        let sent = app.sent_for(Command::AiChatSend(AiChatRequest { session_id: None, text: "What does it want?".into(), scope: AiChatScope::FollowOpen(Some(key())) }));
        assert!(sent.contains("MAILWORD") && sent.contains("SUMMARYWORD") == goes, "old {old}: {sent}");
        let sent = app.sent_for(Command::AiDraftReply { thread_key: key(), instruction: None, tone: None });
        assert!(sent.contains("MAILWORD") && !sent.contains("SUMMARYWORD"), "a written reply, old {old}: {sent}");
    }
}

fn sorted_before(st: &mut Store, id: &str, summary: &str, old_words: bool) {
    let record = TriageRecord {
        account: "work".into(),
        conversation: id.into(),
        state: inbox_api::TriageState::Ready,
        decided_by: inbox_api::DecidedBy::Decisions,
        short_summary: Some(summary.into()),
        prompt_version: heuristic::TRIAGE_VERSION,
        old_words,
        ..Default::default()
    };
    st.put_thread_triage(&record, None, inbox_core::time::now_ms()).expect("sorted before");
}

/// Mail that was moved or imported can carry the server's draft mark. In the inbox it is a draft only
/// where the person wrote it.
#[test]
fn a_received_mail_with_the_draft_mark_is_mail() {
    let (_profile, st) = seed_with("received", &[
        ("theirs", "theirs-marked", "ann@friends.example", "inbox", HERE),
        ("mine", "mine-marked", "Jordan@Work.example", "inbox", NOT_SENT),
        ("filed", "filed-1", "jordan.other@else.example", "Entwurf", NOT_SENT),
    ]);
    for (id, entry, unsent) in [("theirs", "theirs-marked", false), ("mine", "mine-marked", true), ("filed", "filed-1", true)] {
        assert_eq!(st.message_headers("work", entry).expect("read").unsent, unsent, "{id}");
        assert_eq!(heuristic::snapshot_thread(&st, "work", id).expect("read").is_none(), unsent, "{id}");
    }
    let found = st.ask_passages("harbour booking", inbox_core::time::now_ms(), 5).expect("ask");
    assert_eq!(found.iter().map(|p| p.conversation.as_str()).collect::<Vec<_>>(), ["theirs"]);
    assert_eq!(st.triage_scope_counts(&Default::default(), inbox_core::time::now_ms()).expect("counts").everything, 1);
}

/// What isn't sorted isn't waited for either, in the count and in what is caught up on.
#[test]
fn nothing_but_a_draft_is_not_waited_for() {
    let (_profile, st) = seed("count");
    let (none, now) = (Default::default(), inbox_core::time::now_ms());
    for scope in TriageCatchupScope::ALL {
        // Those with mail that isn't in Trash.
        let counted = st.triage_coverage_for(&none, scope, now).expect("count");
        assert_eq!((counted.total, counted.untriaged), (5, 5), "{scope:?}");
        for mode in [TriageRunMode::CatchUp, TriageRunMode::RetriageAll] {
            let mut due: Vec<String> = st.inbox_triage_targets_scoped(mode, scope, &none, now, None).expect("due").into_iter().map(|(_, c)| c).collect();
            due.sort();
            assert_eq!(due, ["answered", "begun", "marked", "plain", "thrown"], "{scope:?} {mode:?}");
        }
    }
    let all = st.triage_scope_counts(&none, now).expect("counts");
    assert_eq!((all.everything, all.everything_untriaged), (5, 5));
}

/// What sorting goes by, and which mail is the last word: an answer begun is neither.
#[test]
fn an_answer_begun_is_not_the_newest_mail() {
    let (_profile, st) = seed("newest");
    let newest = |id: &str| st.mail_page_tail("work", id, 1).expect("read").2.pop().map(|h| h.id);
    let goes_by = |id: &str| st.triage_input_entry("work", id).expect("read");
    for (id, last) in [("answered", "answered-2"), ("begun", "begun-1"), ("thrown", "thrown-1"), ("marked", "marked-1")] {
        assert_eq!((newest(id).as_deref(), goes_by(id).as_deref()), (Some(last), Some(last)));
    }
    assert_eq!((newest("gone").as_deref(), newest("alone"), newest("alone-marked")), (Some("gone-1"), None, None));
    assert_eq!((goes_by("alone"), goes_by("alone-marked")), (None, None));
    // Whether somebody has written again, which ends "Waiting on".
    let theirs = |id: &str| heuristic::newest_message_is_external(&st, "work", id, &["jordan@work.example".to_owned()]);
    for (id, last_word) in [("plain", true), ("begun", true), ("thrown", true), ("marked", true), ("answered", false), ("alone", false), ("alone-marked", false)] {
        assert_eq!(theirs(id), last_word, "{id}");
    }
}

/// Whoever reads a conversation for the person is told which message was never sent.
#[test]
fn an_unsent_answer_is_marked_for_agents() {
    let (_profile, st) = seed("agents");
    for (_, id, _, folder, _) in MAIL {
        // (One thrown away can't be told from an answer that went and was thrown away.)
        assert_eq!(st.message_headers("work", id).expect("read").unsent, matches!(folder, "drafts" | "Entwurf"), "{id}");
    }
}
