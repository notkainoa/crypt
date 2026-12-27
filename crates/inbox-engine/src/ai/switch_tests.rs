//! Mail that one provider refused goes to the next: a conversation that is given up on after
//! three failed tries is given up on for that provider, model, address and key alone, what was refused
//! for good is due again, and what the old one still says doesn't count. Through the engine's own
//! commands, with made-up providers and one made-up mail.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use inbox_api::{AiConfigPatch, AiProviderId, Answer, Command, Event, TriageCatchupScope};
use inbox_source::{Actor, Change, ChangePage, Collection, Conversation, Discovery, Entry, Feature, Filing, PageEnd, Role, Support};
use zeroize::Zeroizing;

use crate::{Engine, Options};

/// Too busy, with no wait of its own: three failed tries take a few seconds.
const BUSY: (&str, &str) = ("429 Too Many Requests\r\nRetry-After: 0", r#"{"error":{"message":"Slow down"}}"#);
/// What OpenAI says to `max_tokens` for its newer models.
const REFUSED: (&str, &str) = (
    "400 Bad Request",
    r#"{"error":{"message":"Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.","type":"invalid_request_error","param":"max_tokens","code":"unsupported_parameter"}}"#,
);
/// What OpenAI says of a model it doesn't have.
const GONE: (&str, &str) = (
    "404 Not Found",
    r#"{"error":{"message":"The model `model-one` does not exist or you do not have access to it.","type":"invalid_request_error","param":null,"code":"model_not_found"}}"#,
);
const WRONG_KEY: (&str, &str) = ("401 Unauthorized", r#"{"error":{"message":"Incorrect API key provided."}}"#);
/// Too busy for the next five minutes.
const BUSY_FOR_LONG: (&str, &str) = ("429 Too Many Requests\r\nRetry-After: 300", r#"{"error":{"message":"Slow down"}}"#);
const SORTED: &str = r#"{"model":"made-up","choices":[{"message":{"content":"{\"results\":[{\"id\":\"1\",\"job\":\"ask\",\"alt_job\":null,\"sure\":true,\"confidence\":0.92,\"waiting\":false,\"injection\":false,\"why\":\"Asks for a review\",\"short\":\"Review the checklist\",\"facts\":{},\"open_questions\":[],\"settled\":[],\"action\":null}]}"}}],"usage":{"prompt_tokens":50,"completion_tokens":20}}"#;

/// A provider that sorts a request with `works` somewhere in it, and turns every other one away.
struct Provider {
    address: String,
    sorted: Arc<AtomicUsize>,
    turned_away: Arc<AtomicUsize>,
    /// Requests of any kind, a list of models among them.
    calls: Arc<AtomicUsize>,
}

impl Provider {
    fn start(works: &'static str, refusal: (&'static str, &'static str)) -> Provider {
        Provider::slow(works, refusal, Duration::ZERO)
    }
    /// The same, taking so long over each answer.
    fn slow(works: &'static str, (status, body): (&'static str, &'static str), takes: Duration) -> Provider {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = format!("http://{}", listener.local_addr().expect("an address"));
        let (sorted, turned_away) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (yes, no) = (sorted.clone(), turned_away.clone());
        let calls = Arc::new(AtomicUsize::new(0));
        let any = calls.clone();
        // Ends with the test's process.
        std::thread::spawn(move || {
            while let Ok((mut socket, _)) = listener.accept() {
                let (mut request, mut buffer) = (Vec::new(), vec![0; 32_768]);
                loop {
                    let n = socket.read(&mut buffer).unwrap_or(0);
                    request.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                    let whole = text.split_once("\r\n\r\n").is_some_and(|(head, _)| {
                        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                        request.len() >= head.len() + 4 + length
                    });
                    if n == 0 || whole {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&request);
                let good = text.contains(works);
                any.fetch_add(1, Ordering::SeqCst);
                if text.contains("/chat/completions") {
                    if good { &yes } else { &no }.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::sleep(takes);
                let (status, body) = if good { ("200 OK", SORTED) } else { (status, body) };
                let _sent = write!(socket, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        Provider { address, sorted, turned_away, calls }
    }
    fn sorted(&self) -> usize {
        self.sorted.load(Ordering::SeqCst)
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn turned_away(&self) -> usize {
        self.turned_away.load(Ordering::SeqCst)
    }
}

struct Folder(PathBuf);
impl Drop for Folder {
    /// The engine closes its files a moment after it is told to stop, and Windows removes none that is open.
    fn drop(&mut self) {
        let until = Instant::now() + Duration::from_secs(10);
        while std::fs::remove_dir_all(&self.0).is_err() && self.0.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The app with one mail that needs a model.
struct App {
    engine: Engine,
    _folder: Folder,
}

/// One mail that came so many days ago, in the inbox or in Trash.
fn seed(folder: &std::path::Path, days: i64, trash: bool) {
    let mut store = inbox_store::Store::create(folder, None, true).expect("a mailbox");
    store.init_credentials().expect("credentials");
    store.init_google().expect("google");
    store.init_outbox().expect("outbox");
    store.init_submissions().expect("submissions");
    store.init_attachments().expect("attachments");
    store.init_search().expect("search");
    store.enable_projection(0).expect("lists");
    let inbox = Collection { key: "work:inbox".into(), name: "Inbox".into(), role: Role::Inbox };
    let bin = Collection { key: "work:trash".into(), name: "Trash".into(), role: Role::Trash };
    store
        .register(&Discovery {
            account: "work".into(),
            name: "Work".into(),
            source_kind: "imap".into(),
            identity: Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
            mark_hue: 0.5,
            filing: Filing::Folders,
            capabilities: vec![(Feature::Archive, Support::Native)],
            stream: "main".into(),
            collections: vec![inbox, bin],
            label_colors: vec![],
        })
        .expect("an account");
    let now = inbox_api::LocalClock::now().now_ms - 5_000 - days * 86_400_000;
    let changes = vec![
        Change::Conversation(Conversation { key: "c1".into(), title: "Launch checklist".into(), last_ms: now, category: "People".into(), team: false }),
        Change::Entry(Entry {
            size_estimate: None,
            key: "e1".into(),
            conversation: "c1".into(),
            author: Actor { name: "Alex".into(), endpoint: Some("alex@work.example".into()) },
            to: vec![],
            cc: vec![],
            date_ms: now,
            preview: "Could you review the launch checklist before Friday?".into(),
            unread: true,
            starred: false,
            collections: vec![if trash { "work:trash" } else { "work:inbox" }.into()],
            parts: vec![],
            quoted: None,
            invite: None,
        }),
    ];
    store.ingest("work", "main", ChangePage { changes, end: PageEnd::Complete("1".into()) }).expect("the mail");
}

impl App {
    /// Sorting is on, with OpenAI at this address, "model-one" and the key "sk-one".
    fn start(name: &str, address: &str) -> App {
        App::with(name, address, 0, false, TriageCatchupScope::default())
    }
    fn with(name: &str, address: &str, days: i64, trash: bool, scope: TriageCatchupScope) -> App {
        let folder = Folder(std::env::temp_dir().join(format!("aplos-ai-switch-{name}-{}", uuid::Uuid::new_v4())));
        seed(&folder.0, days, trash);
        let mut app = App::open(folder);
        app.key("sk-one");
        app.set(AiConfigPatch {
            provider: Some(AiProviderId::OpenAi),
            triage_model: Some("model-one".into()),
            custom_base_url: Some(address.to_owned()),
            auto_triage: Some(true),
            catchup_scope: Some(scope),
            ..AiConfigPatch::default()
        });
        app
    }
    /// The app on the mailbox in this folder, as it was left.
    fn open(folder: Folder) -> App {
        let mut options = Options::new(folder.0.clone());
        options.fixture = true;
        options.automatic_sync = false;
        options.demo = false;
        options.prefetch = false;
        options.network_path = inbox_api::NetworkPath::Unmetered;
        let mut engine = Engine::start(options, || {}).expect("the engine");
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < until, "the engine didn't start");
            match engine.try_event() {
                Some(Event::Ready) => break,
                Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        App { engine, _folder: folder }
    }
    /// Quit, and started again on the same mailbox once it is free.
    fn restarted(self) -> App {
        App::open(self.closed())
    }
    /// Quit: the mailbox, once it is free.
    fn closed(self) -> Folder {
        let App { engine, _folder: folder } = self;
        drop(engine);
        let until = Instant::now() + Duration::from_secs(30);
        while inbox_store::Store::open(&folder.0, true).is_err() {
            assert!(Instant::now() < until, "the mailbox stayed in use");
            std::thread::sleep(Duration::from_millis(50));
        }
        folder
    }

    fn ask(&mut self, command: Command) -> Answer {
        let id = self.engine.submit(command).expect("taken");
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < until, "no answer");
            match self.engine.try_event() {
                Some(Event::Reply { id: got, result }) if got == id => return result.expect("an answer"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// The mail's row comes on screen, in whatever list. (The answer is a fault: this account has no
    /// server to read previews from. The row is noted before that.)
    fn on_screen(&mut self) {
        let row = Command::RowsInView { account: "work".into(), conversations: vec!["c1".into()] };
        self.engine.submit(row).expect("taken");
    }

    fn set(&mut self, patch: AiConfigPatch) {
        self.ask(Command::AiConfigSet(patch));
    }

    fn key(&mut self, key: &str) {
        self.ask(Command::AiKeySet { provider: AiProviderId::OpenAi, key: Zeroizing::new(key.to_owned()) });
    }

    /// Until the mail is sorted, by a model or the rules, and nothing waits. Answers how long it took.
    fn settled(&mut self) -> Duration {
        let began = Instant::now();
        loop {
            let Answer::TriageStatus(status) = self.ask(Command::TriageStatus) else { panic!("no status") };
            if !status.active && status.triaged_count == 1 && status.pending_count == 0 {
                return began.elapsed();
            }
            assert!(began.elapsed() < Duration::from_secs(90), "never sorted: {status:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Until Apple Intelligence was asked and is away, with the mail still in the queue.
    #[cfg(target_os = "macos")]
    fn waits_for_apple(&mut self) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let Answer::TriageStatus(status) = self.ask(Command::TriageStatus) else { panic!("no status") };
            if status.reason.as_deref() == Some("notReady") && !status.active {
                assert_eq!(status.pending_count, 1, "it waits");
                return;
            }
            assert!(Instant::now() < until, "never said why: {status:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Sorting off and on again: what the rules sorted is due for a model once more.
    fn off_and_on(&mut self) {
        for on in [false, true] {
            self.set(AiConfigPatch { auto_triage: Some(on), ..AiConfigPatch::default() });
        }
        self.settled();
    }
}

/// An invitation to an event that is still to come: the sorting ends all the same, and says so.
#[test]
fn an_event_to_come_keeps_no_sorting_open() {
    let provider = Provider::start("", BUSY);
    let folder = Folder(std::env::temp_dir().join(format!("aplos-ai-switch-invited-{}", uuid::Uuid::new_v4())));
    seed(&folder.0, 0, false);
    let store = inbox_store::Store::open(&folder.0, true).expect("the mailbox");
    let tomorrow = inbox_api::LocalClock::now().now_ms + 86_400_000;
    store.remember_invites("work", "e1", &[inbox_store::invites::InviteFact { uid: "kick@x".into(), asks: true, end_ms: Some(tomorrow), ..Default::default() }]).expect("kept");
    drop(store);
    let mut app = App::open(folder);
    app.key("sk-one");
    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenAi), triage_model: Some("model-one".into()), custom_base_url: Some(provider.address.clone()), auto_triage: Some(true), ..AiConfigPatch::default() });
    app.ask(Command::TriageRunInbox { mode: inbox_api::TriageRunMode::RetriageAll, scope: None });
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let Answer::TriageStatus(status) = app.ask(Command::TriageStatus) else { panic!("no status") };
        if status.triaged_count == 1 && status.pending_count == 0 && status.in_flight_mode.is_none() && status.last_run_summary.is_some() {
            break;
        }
        assert!(Instant::now() < until, "it never ended: {status:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// OpenAI turns the mail away three times. Nothing asks it again, until `change`.
fn given_up(name: &str, provider: &Provider, change: impl FnOnce(&mut App)) {
    let mut app = App::start(name, &provider.address);
    app.settled();
    assert_eq!(provider.turned_away(), 3);
    app.off_and_on();
    assert_eq!((provider.turned_away(), provider.sorted()), (3, 0), "given up on for now");
    change(&mut app);
    app.settled();
    app.off_and_on();
}

#[test]
fn another_provider_gets_the_mail_the_first_gave_up_on() {
    let provider = Provider::start("llama3.2:latest", BUSY);
    given_up("provider", &provider, |app| app.set(AiConfigPatch { provider: Some(AiProviderId::Ollama), auto_triage: Some(true), triage_model: Some("llama3.2:latest".into()), custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() }));
    assert_eq!((provider.turned_away(), provider.sorted()), (3, 1));
}

/// "No AI": sorting again and Ask leave the provider alone, though its key is still here, and it is the
/// same one as before once it is chosen again, which starts nothing by itself.
#[test]
fn no_ai_asks_nobody_until_one_is_chosen_again() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("none", &provider.address);
    app.settled();
    assert_eq!(provider.sorted(), 1);
    app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
    let Answer::TriageRun(catchup) = app.ask(Command::TriageRunInbox { mode: inbox_api::TriageRunMode::CatchUp, scope: None }) else { panic!("no triage run") };
    assert_eq!(catchup.summary.as_deref(), Some("AI is off"), "catch-up under No AI must say AI is off");
    let again = || Command::TriageRunInbox { mode: inbox_api::TriageRunMode::RetriageAll, scope: None };
    app.ask(again());
    app.settled();
    app.ask(Command::AiChatSend(inbox_api::AiChatRequest { session_id: None, text: "What did Alex ask?".into(), scope: Default::default() }));
    // Long enough for a request that was on its way.
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!((provider.sorted(), provider.turned_away()), (1, 0), "asked while there is no AI");
    let Answer::AiConfig(now) = app.ask(Command::AiConfigGet) else { panic!("no settings") };
    assert!(now.off && !now.auto_triage && !now.can_ask() && now.key_source == inbox_api::KeySource::Keychain, "{now:?}");

    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenAi), ..AiConfigPatch::default() });
    let Answer::AiConfig(now) = app.ask(Command::AiConfigGet) else { panic!("no settings") };
    assert!(now.can_ask() && !now.auto_triage && now.triage_model == "model-one", "{now:?}");
    assert_eq!(provider.sorted(), 1, "choosing it asks nothing");
    app.ask(again());
    // (The mail counts as sorted all along, so its answer is what is waited for.)
    let until = Instant::now() + Duration::from_secs(30);
    while provider.sorted() < 2 {
        assert!(Instant::now() < until, "sorting again asked nobody");
        app.settled();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The model the one mail was last sorted with, read once the engine has let go of the mailbox.
fn sorted_by(app: App) -> Option<String> {
    let App { engine, _folder: folder } = app;
    drop(engine);
    for _ in 0..600 {
        if let Ok(store) = inbox_store::Store::open(&folder.0, true) {
            return store.triage_record("work", "c1").expect("the record").and_then(|(r, _)| r.model);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the mailbox stayed in use")
}

/// Waits until the provider has got request `n`: it is being answered now.
fn asked(provider: &Provider, n: usize) {
    let until = Instant::now() + Duration::from_secs(30);
    while provider.sorted() < n {
        assert!(Instant::now() < until, "request {n} never came");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// "No AI" while a provider is sorting the mail: its answer isn't used and nothing follows it. The
/// first round, left alone, shows that the answer would have counted.
#[test]
fn no_ai_throws_away_a_sorting_that_is_on_its_way() {
    const TAKES: Duration = Duration::from_millis(1500);
    for off in [false, true] {
        let provider = Provider::slow("", BUSY, TAKES);
        let mut app = App::start(&format!("on-its-way-{off}"), &provider.address);
        asked(&provider, 1);
        if off {
            app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
        }
        std::thread::sleep(TAKES + Duration::from_millis(700));
        app.settled();
        assert_eq!((provider.sorted(), provider.turned_away()), (1, 0), "off: {off}");
        assert_eq!(sorted_by(app).is_some(), !off, "off: {off}");
    }
}

/// What was cut off still stands in the queue, as asked for by the person. Quit at once and started
/// again, it goes to nobody, nor once an AI is chosen again. The first round, without "No AI", shows
/// that it stands there: it is asked again.
#[test]
fn what_no_ai_cut_off_is_not_asked_after_a_restart() {
    const TAKES: Duration = Duration::from_millis(1500);
    for off in [false, true] {
        let provider = Provider::slow("", BUSY, TAKES);
        let mut app = App::start(&format!("cut-off-{off}"), &provider.address);
        asked(&provider, 1);
        app.settled();
        let before = provider.sorted();
        app.ask(Command::TriageRunInbox { mode: inbox_api::TriageRunMode::RetriageAll, scope: None });
        asked(&provider, before + 1);
        if off {
            app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
        }
        let mut app = app.restarted();
        app.key("sk-one");
        if !off {
            asked(&provider, before + 2);
            continue;
        }
        std::thread::sleep(TAKES + Duration::from_millis(700));
        assert_eq!(provider.sorted(), before + 1, "after the restart");
        app.set(AiConfigPatch { provider: Some(AiProviderId::OpenAi), ..AiConfigPatch::default() });
        std::thread::sleep(TAKES + Duration::from_millis(700));
        assert_eq!(provider.sorted(), before + 1, "once an AI is chosen again");
    }
}

/// The same while a draft is being written, and an answer in Ask.
#[test]
fn no_ai_throws_away_a_draft_and_an_answer_that_are_on_their_way() {
    let provider = Provider::slow("", BUSY, Duration::from_millis(1500));
    let mut app = App::start("draft-on-its-way", &provider.address);
    asked(&provider, 1);
    app.settled();
    let before = provider.sorted();
    let draft = Command::AiDraftReply { thread_key: inbox_api::Key::new("work", "c1"), instruction: None, tone: None };
    let id = app.engine.submit(draft).expect("taken");
    asked(&provider, before + 1);
    app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
    let until = Instant::now() + Duration::from_secs(30);
    let answer = loop {
        assert!(Instant::now() < until, "no answer");
        match app.engine.try_event() {
            Some(Event::Reply { id: got, result }) if got == id => break result.expect("an answer"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let Answer::AiDraft(draft) = answer else { panic!("no draft") };
    assert_eq!((draft.text.as_str(), draft.problem.as_deref()), ("", Some("notConfigured")));

    app.set(AiConfigPatch { provider: Some(AiProviderId::OpenAi), ..AiConfigPatch::default() });
    let before = provider.sorted();
    let ask = inbox_api::AiChatRequest { session_id: None, text: "What did Alex ask?".into(), scope: Default::default() };
    let Answer::AiChatStarted(chat) = app.ask(Command::AiChatSend(ask)) else { panic!("no chat") };
    asked(&provider, before + 1);
    app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
    std::thread::sleep(Duration::from_millis(2200));
    assert_eq!(provider.sorted(), before + 1, "nothing more is asked for it");
    let Answer::AiChatMessages(said) = app.ask(Command::AiChatLoad { session_id: chat.session_id }) else { panic!("no messages") };
    let last = said.last().expect("the answer's place");
    assert_eq!(last.status, inbox_api::AiChatMessageStatus::Cancelled, "{last:?}");
}

/// Without a connection a model on this computer still writes, as it still answers in Ask. A company's
/// isn't asked, and the draft says why.
#[test]
fn without_a_connection_a_model_on_this_computer_still_writes() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("offline-writes", &provider.address);
    app.settled();
    app.set(AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() });
    app.ask(Command::NetworkChanged(inbox_api::NetworkPath::Offline));
    let written = |app: &mut App, by: AiProviderId| {
        app.set(AiConfigPatch { provider: Some(by), custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() });
        let before = provider.sorted();
        let key = inbox_api::Key::new("work", "c1");
        let reply = Command::AiDraftReply { thread_key: key.clone(), instruction: None, tone: None };
        let notes = Command::AiComposeFromNotes { thread_key: Some(key), account: None, notes: "yes, by thursday".into(), tone: inbox_api::DraftTone::Natural, subject: None, recipient: None };
        let drafts = [reply, notes].map(|how| {
            let Answer::AiDraft(d) = app.ask(how) else { panic!("no draft") };
            (!d.text.is_empty(), d.problem)
        });
        (drafts, provider.sorted() - before)
    };
    let (yes, no) = ((true, None), (false, Some("offline".to_owned())));
    assert_eq!(written(&mut app, AiProviderId::OpenAi), ([no.clone(), no], 0));
    assert_eq!(written(&mut app, AiProviderId::Ollama), ([yes.clone(), yes.clone()], 2));
    #[cfg(target_os = "macos")]
    assert_eq!(written(&mut app, AiProviderId::AppleIntelligence), ([yes.clone(), yes], 0));
}

/// As a paired phone asks.
fn phone(app: &mut App, patch: AiConfigPatch) -> Result<inbox_api::AiConfigView, inbox_api::Fault> {
    from_a_phone(app, Command::AiConfigSet(patch))
}
/// The settings as a phone reads them.
fn seen(app: &mut App) -> inbox_api::AiConfigView {
    from_a_phone(app, Command::AiConfigGet).expect("the settings")
}
fn from_a_phone(app: &mut App, command: Command) -> Result<inbox_api::AiConfigView, inbox_api::Fault> {
    let id = app.engine.submit_from(command, crate::Asker::AnotherDevice).expect("taken");
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < until, "no answer");
        match app.engine.try_event() {
            Some(Event::Reply { id: got, result }) if got == id => {
                return result.map(|a| match a {
                    Answer::AiConfig(c) => c,
                    other => panic!("not the settings: {other:?}"),
                });
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn why(refused: Result<inbox_api::AiConfigView, inbox_api::Fault>) -> String {
    match refused {
        Err(inbox_api::Fault::Provider(p)) => p.reason.to_owned(),
        Err(fault) => format!("{fault:?}"),
        Ok(c) => panic!("taken: {c:?}"),
    }
}

/// A phone turns sorting on and off, and an account in and out: turned on only for whom it showed, only
/// while that one can be asked, and never anything else, alone or beside an allowed field.
#[test]
fn a_phone_changes_two_things_and_nothing_else() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("phone", &provider.address);
    app.settled();
    let (on, one) = (AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() }, |on| AiConfigPatch { set_account_enabled: Some(("work".into(), on)), ..AiConfigPatch::default() });
    let shown = |p: &AiConfigPatch, who: &str| AiConfigPatch { shown_company: Some(who.into()), ..p.clone() };

    // Not what the person wrote about themselves, nor the address and what it costs.
    app.set(AiConfigPatch { personal_context: Some("I am a made-up person".into()), ..AiConfigPatch::default() });
    let c = seen(&mut app);
    assert_eq!((c.personal_context.as_str(), c.custom_base_url, c.daily_token_cap, c.triage_model.as_str()), ("", None, 0, ""));
    assert_eq!(config(&mut app).personal_context, "I am a made-up person");

    // What it reads is all it needs to say, and names the address of the person's own. Nobody looks
    // whether the AI is there for the app itself, which asks often.
    let c = config(&mut app);
    assert_eq!((c.ready, c.phone_may_change, c.reader, c.what_is_sent), (None, false, None, None));
    let c = seen(&mut app);
    assert!(c.phone_may_change && c.ready == Some(true), "{c:?}");
    assert_eq!(c.reader, Some(inbox_api::triage::MailReader::Host("127.0.0.1".into())));
    assert!(c.what_is_sent.as_deref().is_some_and(|w| w.starts_with("New mail, mail from the last 14 days") && w.contains("sent to 127.0.0.1")), "{:?}", c.what_is_sent);

    assert!(!phone(&mut app, AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() }).expect("off needs no name").auto_triage);
    assert_eq!(why(phone(&mut app, on.clone())), "Invalid", "turned on without a name");
    assert_eq!(why(phone(&mut app, shown(&on, "OpenAI"))), "companyChanged");
    assert!(phone(&mut app, shown(&on, "127.0.0.1")).expect("on").auto_triage);

    assert!(phone(&mut app, one(false)).expect("out").disabled_accounts.contains("work"));
    assert_eq!(why(phone(&mut app, one(true))), "Invalid");
    assert_eq!(why(phone(&mut app, shown(&one(true), "OpenAI"))), "companyChanged");
    assert!(phone(&mut app, shown(&one(true), "127.0.0.1")).expect("in").disabled_accounts.is_empty());
    for on in [true, false] {
        let gone = AiConfigPatch { set_account_enabled: Some(("somebody-else".into(), on)), shown_company: Some("127.0.0.1".into()), ..AiConfigPatch::default() };
        assert_eq!(why(phone(&mut app, gone)), "Invalid");
    }

    // Everything else, alone and beside what is allowed.
    let before = seen(&mut app);
    let none = AiConfigPatch::default;
    let others = [
        none(),
        AiConfigPatch { provider: Some(AiProviderId::Gemini), ..none() },
        AiConfigPatch { triage_model: Some("model-two".into()), ..none() },
        AiConfigPatch { chat_model: Some("model-two".into()), ..none() },
        AiConfigPatch { triage_reasoning: Some(inbox_api::triage::ReasoningLevel::High), ..none() },
        AiConfigPatch { chat_reasoning: Some(inbox_api::triage::ReasoningLevel::High), ..none() },
        AiConfigPatch { custom_base_url: Some("https://example.com".into()), ..none() },
        AiConfigPatch { clear_custom_base_url: true, ..none() },
        AiConfigPatch { from_now: true, ..none() },
        AiConfigPatch { daily_token_cap: Some(1), ..none() },
        AiConfigPatch { personal_context: Some("x".into()), ..none() },
        AiConfigPatch { catchup_scope: Some(TriageCatchupScope::Everything), ..none() },
        AiConfigPatch { off: Some(true), ..none() },
        AiConfigPatch { off: Some(false), ..none() },
    ];
    for (n, other) in others.into_iter().enumerate() {
        assert_eq!(why(phone(&mut app, other.clone())), "Invalid", "{n}");
        if n > 0 {
            let beside = AiConfigPatch { auto_triage: Some(true), shown_company: Some("127.0.0.1".into()), ..other };
            assert_eq!(why(phone(&mut app, beside)), "Invalid", "{n} beside an allowed one");
        }
    }
    for forbidden in [Command::AiKeySet { provider: AiProviderId::OpenAi, key: Zeroizing::new("sk-x".into()) }, Command::AiKeyClear { provider: AiProviderId::OpenAi }] {
        let id = app.engine.submit_from(forbidden, crate::Asker::AnotherDevice).expect("taken");
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < until);
            if let Some(Event::Reply { id: got, result }) = app.engine.try_event() && got == id {
                assert!(matches!(result, Err(inbox_api::Fault::Invalid)));
                break;
            }
        }
    }
    let after = seen(&mut app);
    assert_eq!(after, inbox_api::AiConfigView { daily_tokens_used: after.daily_tokens_used, ..before }, "nothing of it was taken");
}

/// The app's window hears of what a phone changed at once: mail must never go to an AI while the Mac says
/// that sorting is off.
#[test]
fn the_app_hears_what_a_phone_turned_on_or_off() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("phone-heard", &provider.address);
    app.settled();
    // Whoever changes them, by the numbers since: none without a change.
    let mut last = None;
    for on in [false, true, false] {
        let patch = AiConfigPatch { auto_triage: Some(on), shown_company: on.then(|| "127.0.0.1".into()), ..AiConfigPatch::default() };
        app.engine.submit_from(Command::AiConfigSet(patch), crate::Asker::AnotherDevice).expect("taken");
        let (until, mut settings, mut told) = (Instant::now() + Duration::from_secs(30), last, false);
        while settings == last || !told {
            assert!(Instant::now() < until, "on: {on}, the number is another: {}, the notice came: {told}", settings != last);
            match app.engine.try_event() {
                Some(Event::TriageProgress(p)) => settings = Some(p.settings),
                Some(Event::Notice(inbox_api::Notice::Changed { directory: true, .. })) => told = true,
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        last = settings;
        assert_eq!(config(&mut app).auto_triage, on);
    }
}

/// With no AI to ask, a phone turns nothing on, and off always works; under "No AI" it is told of nobody
/// who gets the mail.
#[test]
fn a_phone_turns_nothing_on_without_an_ai() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("phone-none", &provider.address);
    app.settled();
    let on = AiConfigPatch { auto_triage: Some(true), shown_company: Some("127.0.0.1".into()), ..AiConfigPatch::default() };
    app.ask(Command::AiKeyClear { provider: AiProviderId::OpenAi });
    assert_eq!(seen(&mut app).ready, Some(false));
    assert_eq!(why(phone(&mut app, on.clone())), "aiNotReady");
    assert!(!phone(&mut app, AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() }).expect("off").auto_triage);
    app.key("sk-two");
    app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
    let c = seen(&mut app);
    assert!(c.off && c.ready == Some(false) && c.reader.is_none() && c.what_is_sent.is_none(), "{c:?}");
    assert_eq!(why(phone(&mut app, on)), "aiNotReady");
    assert!(seen(&mut app).off, "that stays the Mac's to end");
    // Ollama that isn't running: looked at, and not taken to be there.
    app.set(AiConfigPatch { provider: Some(AiProviderId::Ollama), custom_base_url: Some("http://127.0.0.1:1".into()), ..AiConfigPatch::default() });
    assert_eq!(seen(&mut app).ready, Some(false));
    app.set(AiConfigPatch { custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() });
    let c = seen(&mut app);
    assert_eq!((c.ready, c.reader), (Some(true), Some(inbox_api::triage::MailReader::ThisMac)));
}

fn config(app: &mut App) -> inbox_api::AiConfigView {
    let Answer::AiConfig(config) = app.ask(Command::AiConfigGet) else { panic!("no settings") };
    config
}

/// Under "No AI" the provider isn't even asked which models it has: its key would go along.
#[test]
fn no_ai_asks_for_no_list_of_models() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("no-list", &provider.address);
    app.settled();
    let list = |force_refresh| Command::AiFetchModels { provider: AiProviderId::OpenAi, force_refresh };
    let before = provider.calls();
    app.ask(list(true));
    assert_eq!(provider.calls(), before + 1, "with it on, the list is asked for");
    app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
    for force_refresh in [true, false] {
        let Answer::AiModels(_) = app.ask(list(force_refresh)) else { panic!("no list") };
    }
    assert_eq!(provider.calls(), before + 1);
}

/// Choosing another provider never starts it sorting, whoever changes the settings. (With the switch
/// turned on in the same breath it does: that is asked for.)
#[test]
fn another_provider_sorts_only_once_it_is_told_to() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("told-to", &provider.address);
    app.settled();
    let before = provider.calls();
    app.set(AiConfigPatch { provider: Some(AiProviderId::Ollama), triage_model: Some("llama3.2:latest".into()), custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() });
    assert!(!config(&mut app).auto_triage);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(provider.calls(), before);
}

/// A switch that was left on for a provider without a key doesn't go off by itself once there is one:
/// giving a key isn't asking to sort. A new key in place of one it had changes nothing.
#[test]
fn a_first_key_doesnt_start_the_sorting() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("first-key", &provider.address);
    app.settled();
    app.key("sk-two");
    assert!(config(&mut app).auto_triage, "another key for the same work");
    app.ask(Command::AiKeyClear { provider: AiProviderId::OpenAi });
    assert!(!config(&mut app).auto_triage, "with its last key gone it sorts nothing, nor once one turns up");
    app.settled();
    let before = provider.calls();
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    app.key("sk-three");
    assert!(!config(&mut app).auto_triage);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(provider.calls(), before);
}

#[test]
fn another_model_gets_the_mail_the_first_gave_up_on() {
    let provider = Provider::start("model-two", BUSY);
    given_up("model", &provider, |app| app.set(AiConfigPatch { triage_model: Some("model-two".into()), ..AiConfigPatch::default() }));
    assert_eq!((provider.turned_away(), provider.sorted()), (3, 1));
}

#[test]
fn another_address_gets_the_mail_the_first_gave_up_on() {
    let (first, second) = (Provider::start("nothing works here", BUSY), Provider::start("", BUSY));
    given_up("address", &first, |app| app.set(AiConfigPatch { custom_base_url: Some(second.address.clone()), ..AiConfigPatch::default() }));
    assert_eq!((first.turned_away(), second.sorted()), (3, 1));
}

#[test]
fn another_key_gets_the_mail_the_first_gave_up_on() {
    let provider = Provider::start("sk-two", BUSY);
    given_up("key", &provider, |app| app.key("sk-two"));
    assert_eq!((provider.turned_away(), provider.sorted()), (3, 1));
}

/// A change that asks the same provider in the same way doesn't.
#[test]
fn another_daily_limit_changes_nothing() {
    let provider = Provider::start("nothing works here", BUSY);
    given_up("limit", &provider, |app| app.set(AiConfigPatch { daily_token_cap: Some(90_000), triage_model: Some("model-one".into()), ..AiConfigPatch::default() }));
    assert_eq!((provider.turned_away(), provider.sorted()), (3, 0));
}

/// A setting the provider refuses: asked once, the rules' answer at once, and the next provider gets it.
#[test]
fn a_refused_setting_leaves_the_mail_for_the_next_provider() {
    let provider = Provider::start("llama3.2:latest", REFUSED);
    let mut app = App::start("refused", &provider.address);
    let took = app.settled();
    assert_eq!(provider.turned_away(), 1);
    assert!(took < Duration::from_secs(10), "the rules' answer took {took:?}");
    app.set(AiConfigPatch { provider: Some(AiProviderId::Ollama), auto_triage: Some(true), triage_model: Some("llama3.2:latest".into()), custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() });
    app.settled();
    assert_eq!((provider.turned_away(), provider.sorted()), (1, 1));
}

/// What a paired phone hears of Apple Intelligence: what macOS says now, that nobody but this Mac reads,
/// and nothing of sorting. Nor can it turn sorting on.
#[test]
fn a_phone_hears_what_apple_intelligence_can_do() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("apple-phone", &provider.address);
    app.set(AiConfigPatch { provider: Some(AiProviderId::AppleIntelligence), ..AiConfigPatch::default() });
    let c = seen(&mut app);
    // (The stand-in is still downloading. Off a Mac it's never there.)
    assert_eq!((c.ready, c.writes, c.reader.as_ref()), (Some(false), Some(false), Some(&inbox_api::MailReader::ThisMac)), "{c:?}");
    if !inbox_api::APPLE_SORTS {
        assert_eq!((c.phone_may_change, c.what_is_sent.as_ref()), (true, None), "{c:?}");
        let on = AiConfigPatch { auto_triage: Some(true), shown_company: Some("ThisMac".into()), ..AiConfigPatch::default() };
        assert_eq!(why(phone(&mut app, on)), "aiNotReady");
    }
}

/// A question isn't put to Apple Intelligence, nor to anybody else: Ask says why, and a phone hears it.
#[test]
fn apple_intelligence_is_asked_nothing_about_the_mail() {
    if inbox_api::APPLE_ANSWERS {
        return;
    }
    let provider = Provider::start("", BUSY);
    let mut app = App::start("apple-answers-not", &provider.address);
    app.settled();
    assert_eq!(seen(&mut app).answers, None);
    app.set(AiConfigPatch { provider: Some(AiProviderId::AppleIntelligence), ..AiConfigPatch::default() });
    assert_eq!(seen(&mut app).answers, Some(false));
    let before = provider.calls();
    let ask = inbox_api::AiChatRequest { session_id: None, text: "What did Alex ask?".into(), scope: Default::default() };
    let Answer::AiChatStarted(chat) = app.ask(Command::AiChatSend(ask)) else { panic!("no chat") };
    let until = Instant::now() + Duration::from_secs(20);
    let said = loop {
        assert!(Instant::now() < until, "it said nothing");
        match app.engine.try_event() {
            // (The mail is looked through here first.)
            Some(Event::AiChat { run_id, event: inbox_api::AiChatEvent::Step { .. } }) if run_id == chat.run_id => {}
            Some(Event::AiChat { run_id, event }) if run_id == chat.run_id => break event,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    assert!(matches!(&said, inbox_api::AiChatEvent::Error { code, message, .. } if code == "appleDoesNotAnswer" && message == inbox_api::APPLE_ANSWERS_NOT), "{said:?}");
    assert_eq!(provider.calls(), before, "nobody else was asked");
    app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
    assert_eq!(seen(&mut app).answers, None);
}

/// Until it has been judged, Apple Intelligence gets no mail to sort: sorting goes off as it is chosen,
/// can't be put on, and asking for it is refused with the reason. What was sorted stays.
#[test]
fn apple_intelligence_is_given_no_mail_to_sort() {
    if inbox_api::APPLE_SORTS {
        return;
    }
    let provider = Provider::start("", BUSY);
    let mut app = App::start("apple-sorts-not", &provider.address);
    app.settled();
    let on = |app: &mut App, patch: AiConfigPatch| {
        let Answer::AiConfig(c) = app.ask(Command::AiConfigSet(patch)) else { panic!("no settings") };
        (c.provider, c.auto_triage)
    };
    let apple = AiProviderId::AppleIntelligence;
    assert_eq!(on(&mut app, AiConfigPatch { provider: Some(apple), ..AiConfigPatch::default() }), (apple, false));
    assert_eq!(on(&mut app, AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() }), (apple, false));
    let asks = [
        Command::TriageRetriage { thread_keys: vec![inbox_api::Key::new("work", "c1")], force: true },
        Command::TriageRunInbox { mode: inbox_api::TriageRunMode::RetriageAll, scope: None },
    ];
    for ask in asks {
        let id = app.engine.submit(ask).expect("taken");
        let until = Instant::now() + Duration::from_secs(20);
        let said = loop {
            assert!(Instant::now() < until, "no answer");
            match app.engine.try_event() {
                Some(Event::Reply { id: got, result }) if got == id => break result,
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        assert!(matches!(&said, Err(inbox_api::Fault::Provider(p)) if p.reason == "appleDoesNotSort"), "{said:?}");
    }
    app.settled();
    let folder = app.closed();
    let mut store = inbox_store::Store::open(&folder.0, true).expect("the mailbox");
    let (record, _) = store.triage_record("work", "c1").expect("read").expect("sorted");
    assert_eq!(record.model.as_deref(), Some("made-up"), "as the provider before left it");
    // An older build turned sorting on for it, under Ollama's name: off again as this one starts.
    store.patch_ai_config(&AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() }, 1).expect("the settings");
    drop(store);
    let mut app = App::open(folder);
    assert!(!config(&mut app).auto_triage);
    // With no AI chosen the rules sort again, as with any provider that was there before.
    app.set(AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
    app.ask(Command::TriageRetriage { thread_keys: vec![inbox_api::Key::new("work", "c1")], force: true });
    app.settled();
    let folder = app.closed();
    let kept = inbox_store::Store::open(&folder.0, false).expect("the mailbox").ai_config().expect("the settings");
    assert!(kept.off && !kept.auto_triage, "{kept:?}");
}

/// Mail waits for Apple Intelligence while it's away: in the queue, through a restart, with what an AI
/// said before left as it is. It is sorted once it's back. No other provider is asked meanwhile.
#[cfg(target_os = "macos")]
#[test]
fn mail_waits_for_apple_intelligence_and_keeps_the_answer_it_has() {
    // This program once more, where it may sort (`APPLE_SORTS`).
    const SORTS: &str = "INBOX_APPLE_SORTS";
    if std::env::var_os(SORTS).is_none() {
        let name = "ai::switch_tests::mail_waits_for_apple_intelligence_and_keeps_the_answer_it_has";
        let done = std::process::Command::new(std::env::current_exe().expect("this program")).args(["--exact", name, "--nocapture"]).env(SORTS, "1").status().expect("run");
        assert!(done.success());
        return;
    }
    let provider = Provider::start("", BUSY);
    let mut app = App::start("apple-away", &provider.address);
    app.settled();
    assert_eq!(provider.sorted(), 1);
    // The stand-in reads this in the question: switched off.
    let context = |words: &str| AiConfigPatch { provider: Some(AiProviderId::AppleIntelligence), personal_context: Some(words.into()), ..AiConfigPatch::default() };
    app.set(context("SAY-OFF"));
    app.ask(Command::TriageRetriage { thread_keys: vec![inbox_api::Key::new("work", "c1")], force: true });
    app.waits_for_apple();
    let folder = app.closed();
    let decided_by = |folder: &Folder| {
        let store = inbox_store::Store::open(&folder.0, false).expect("the mailbox");
        let (record, _) = store.triage_record("work", "c1").expect("read").expect("sorted");
        (record.model.expect("by a model"), store.triage_counts().expect("counts").0)
    };
    assert_eq!(decided_by(&folder), ("made-up".to_owned(), 1), "its answer, and still in the queue");
    // The app is started again, and asks at once, not when the wait from before is over.
    let mut app = App::open(folder);
    app.waits_for_apple();
    app.set(context(""));
    app.settled();
    let folder = app.closed();
    assert_eq!(decided_by(&folder), (inbox_api::APPLE_MODEL.to_owned(), 0));
    assert_eq!((provider.sorted(), provider.turned_away()), (1, 0), "nobody else was asked");
}

fn model(name: &str) -> AiConfigPatch {
    AiConfigPatch { triage_model: Some(name.to_owned()), ..AiConfigPatch::default() }
}
fn address(provider: &Provider) -> AiConfigPatch {
    AiConfigPatch { custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() }
}

/// A model that is missing, or a setting that is refused: the rules' answer at once, and the mail goes to
/// the next model or address by itself.
#[test]
fn another_model_or_address_gets_the_mail_that_was_refused_for_good() {
    for (at, refusal) in [GONE, REFUSED].into_iter().enumerate() {
        let provider = Provider::start("model-two", refusal);
        let mut app = App::start(&format!("next-model-{at}"), &provider.address);
        app.settled();
        assert_eq!((provider.turned_away(), provider.sorted()), (1, 0), "{refusal:?}");
        app.set(model("model-two"));
        app.settled();
        assert_eq!((provider.turned_away(), provider.sorted()), (1, 1), "{refusal:?}");
        // It has a model's answer now: the next change asks nothing.
        app.set(model("model-two-b"));
        app.settled();
        assert_eq!((provider.turned_away(), provider.sorted()), (1, 1), "{refusal:?}");

        let (first, second) = (Provider::start("nothing works here", refusal), Provider::start("", refusal));
        let mut app = App::start(&format!("next-address-{at}"), &first.address);
        app.settled();
        app.set(address(&second));
        app.settled();
        assert_eq!((first.turned_away(), second.sorted()), (1, 1), "{refusal:?}");
    }
}

/// Only what was refused is due again: mail given up on for other reasons stays as the rules sorted it.
#[test]
fn another_model_is_not_sent_what_was_sorted_for_another_reason() {
    let provider = Provider::start("model-two", BUSY);
    let mut app = App::start("only-refused", &provider.address);
    app.settled();
    assert_eq!(provider.turned_away(), 3);
    app.set(model("model-two"));
    app.settled();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((provider.turned_away(), provider.sorted()), (3, 0));
}

/// With Auto-triage off, a change sends nothing by itself.
#[test]
fn with_auto_triage_off_another_model_is_sent_nothing() {
    let provider = Provider::start("model-two", GONE);
    let mut app = App::start("refused-off", &provider.address);
    app.settled();
    app.set(AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() });
    app.set(model("model-two"));
    app.settled();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((provider.turned_away(), provider.sorted()), (1, 0));
    app.set(AiConfigPatch { auto_triage: Some(true), ..AiConfigPatch::default() });
    app.settled();
    assert_eq!((provider.turned_away(), provider.sorted()), (1, 1));
}

/// The old provider's answer comes after the switch: its refusal, its wait and its word on the key say
/// nothing about the new one, which gets the mail at once.
#[test]
fn what_the_old_provider_says_after_the_switch_does_not_count() {
    const TAKES: Duration = Duration::from_secs(2);
    let asked = |app: &mut App, provider: &Provider| {
        let began = Instant::now();
        while provider.turned_away() + provider.sorted() == 0 {
            assert!(began.elapsed() < Duration::from_secs(30), "never asked");
            app.ask(Command::TriageStatus);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    for (at, refusal) in [GONE, REFUSED, BUSY_FOR_LONG, WRONG_KEY].into_iter().enumerate() {
        let (first, second) = (Provider::slow("nothing works here", refusal, TAKES), Provider::start("", refusal));
        let mut app = App::start(&format!("late-{at}"), &first.address);
        asked(&mut app, &first);
        app.set(address(&second));
        let took = app.settled();
        assert_eq!((first.turned_away(), second.sorted()), (1, 1), "{refusal:?}");
        assert!(took < Duration::from_secs(10), "{refusal:?}: {took:?}");
    }
    // The new key works, whatever is said of the old one.
    let provider = Provider::slow("sk-two", WRONG_KEY, TAKES);
    let mut app = App::start("late-key", &provider.address);
    asked(&mut app, &provider);
    app.key("sk-two");
    app.settled();
    assert_eq!((provider.turned_away(), provider.sorted()), (1, 1));

    // An answer that sorts the mail is kept: it isn't paid for twice.
    let (first, second) = (Provider::slow("", GONE, TAKES), Provider::start("", GONE));
    let mut app = App::start("late-answer", &first.address);
    asked(&mut app, &first);
    app.set(address(&second));
    app.settled();
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!((first.sorted(), second.sorted()), (1, 0));
}

/// Refused, and since then deleted or out of the chosen range: it goes to no other model by itself.
#[test]
fn refused_mail_in_trash_or_out_of_range_goes_to_no_other_model() {
    let refused = |app: &mut App, provider: &Provider| {
        let began = Instant::now();
        while provider.turned_away() == 0 {
            assert!(began.elapsed() < Duration::from_secs(30), "never asked");
            app.ask(Command::TriageStatus);
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_secs(1));
    };

    // In Trash. (A test can't move mail beside the running engine: it is asked about there by hand.)
    let provider = Provider::start("model-two", GONE);
    let mut app = App::with("trash", &provider.address, 0, true, TriageCatchupScope::Everything);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(provider.turned_away(), 0, "nothing in Trash is sent by itself");
    app.ask(Command::TriageRetriage { thread_keys: vec![inbox_api::Key::new("work", "c1")], force: true });
    refused(&mut app, &provider);
    app.set(model("model-two"));
    app.on_screen();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!((provider.turned_away(), provider.sorted()), (1, 0), "from Trash");

    // Two months old, and the range is made smaller after the refusal; with the same range it goes.
    for narrower in [true, false] {
        let provider = Provider::start("model-two", GONE);
        let mut app = App::with(&format!("range-{narrower}"), &provider.address, 60, false, TriageCatchupScope::Everything);
        refused(&mut app, &provider);
        if narrower {
            app.set(AiConfigPatch { catchup_scope: Some(TriageCatchupScope::ActiveAnd14Days), ..AiConfigPatch::default() });
        }
        app.set(model("model-two"));
        app.on_screen();
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!((provider.turned_away(), provider.sorted()), (1, usize::from(!narrower)), "a smaller range: {narrower}");
    }
}

/// A server that takes every question and never answers. How often it was asked.
fn silent() -> (String, Arc<AtomicUsize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = format!("http://{}", listener.local_addr().expect("an address"));
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        let mut open = vec![];
        for socket in listener.incoming().flatten() {
            count.fetch_add(1, Ordering::SeqCst);
            open.push(socket);
        }
    });
    (address, asked)
}

/// The old provider's time-out comes after the switch: the new one still has its own three tries before
/// the AI rests. Another address ends the rest, and gets the mail that had no answer, once.
#[test]
fn an_old_time_out_is_not_the_new_providers_and_a_change_ends_the_rest() {
    // This program once more, with time going faster in it: 2 seconds for a batch, not 90.
    const PACE: &str = "INBOX_TEST_TRIAGE_TIMEOUT_MS";
    if std::env::var_os(PACE).is_none() {
        let name = "ai::switch_tests::an_old_time_out_is_not_the_new_providers_and_a_change_ends_the_rest";
        let done = std::process::Command::new(std::env::current_exe().expect("this program")).args(["--exact", name, "--nocapture"]).env(PACE, "2000").status().expect("run");
        assert!(done.success());
        return;
    }
    let ((first, asked_first), (second, asked_second)) = (silent(), silent());
    let mut app = App::start("rest", &first);
    let began = Instant::now();
    while asked_first.load(Ordering::SeqCst) == 0 {
        assert!(began.elapsed() < Duration::from_secs(30), "never asked");
        app.ask(Command::TriageStatus);
        std::thread::sleep(Duration::from_millis(5));
    }
    app.set(AiConfigPatch { custom_base_url: Some(second), ..AiConfigPatch::default() });
    app.settled();
    assert_eq!((asked_first.load(Ordering::SeqCst), asked_second.load(Ordering::SeqCst)), (1, 3));
    let resting = |app: &mut App| {
        let Answer::TriageStatus(status) = app.ask(Command::TriageStatus) else { panic!("no status") };
        status.reason.as_deref() == Some("timeout")
    };
    assert!(resting(&mut app), "three in a row: it rests");

    let third = Provider::start("", GONE);
    app.set(address(&third));
    app.settled();
    std::thread::sleep(Duration::from_secs(1));
    assert!(!resting(&mut app));
    assert_eq!((asked_second.load(Ordering::SeqCst), third.sorted(), third.turned_away()), (3, 1, 0));
}
