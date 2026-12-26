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
                if text.contains("/chat/completions") {
                    if good { &yes } else { &no }.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::sleep(takes);
                let (status, body) = if good { ("200 OK", SORTED) } else { (status, body) };
                let _sent = write!(socket, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        Provider { address, sorted, turned_away }
    }
    fn sorted(&self) -> usize {
        self.sorted.load(Ordering::SeqCst)
    }
    fn turned_away(&self) -> usize {
        self.turned_away.load(Ordering::SeqCst)
    }
}

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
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
        let folder = Folder(std::env::temp_dir().join(format!("aplos-ai-switch-{name}-{}", std::process::id())));
        seed(&folder.0, days, trash);
        let mut app = App { engine: App::engine(&folder.0), _folder: folder };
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

    /// The engine, running on this mailbox.
    fn engine(folder: &std::path::Path) -> Engine {
        let start = || {
            let mut options = Options::new(folder.to_owned());
            options.fixture = true;
            options.automatic_sync = false;
            options.demo = false;
            options.prefetch = false;
            options.network_path = inbox_api::NetworkPath::Unmetered;
            Engine::start(options, || {}).expect("the engine")
        };
        let mut engine = start();
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < until, "the engine didn't start");
            match engine.try_event() {
                Some(Event::Ready) => break,
                // One that was just closed may still hold the mailbox.
                Some(Event::StartupFailed(inbox_api::Fault::Busy)) => {
                    std::thread::sleep(Duration::from_millis(100));
                    engine = start();
                }
                Some(Event::StartupFailed(f)) => panic!("start: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        engine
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
    given_up("provider", &provider, |app| app.set(AiConfigPatch { provider: Some(AiProviderId::Ollama), triage_model: Some("llama3.2:latest".into()), custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() }));
    assert_eq!((provider.turned_away(), provider.sorted()), (3, 1));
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
    app.set(AiConfigPatch { provider: Some(AiProviderId::Ollama), triage_model: Some("llama3.2:latest".into()), custom_base_url: Some(provider.address.clone()), ..AiConfigPatch::default() });
    app.settled();
    assert_eq!((provider.turned_away(), provider.sorted()), (1, 1));
}

/// What another client (the phone) goes by: a key where one is needed, macOS's word for Apple
/// Intelligence, and nothing where nobody looks.
#[test]
fn the_settings_say_whether_the_provider_can_be_asked() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("ready", &provider.address);
    let ready = |app: &mut App, provider: AiProviderId| {
        app.set(AiConfigPatch { provider: Some(provider), auto_triage: Some(false), ..AiConfigPatch::default() });
        let Answer::AiConfig(c) = app.ask(Command::AiConfigGet) else { panic!("no settings") };
        assert_eq!(c.provider, provider);
        c.ready
    };
    assert_eq!(ready(&mut app, AiProviderId::OpenAi), Some(true), "its key is here");
    let without = AiProviderId::ALL.into_iter().find(|p| p.needs_key() && *p != AiProviderId::OpenAi && p.env_var().is_some_and(|v| std::env::var_os(v).is_none()));
    if let Some(without) = without {
        assert_eq!(ready(&mut app, without), Some(false), "{without:?} has no key");
    }
    assert_eq!(ready(&mut app, AiProviderId::Ollama), None);
    // The stand-in is still downloading; elsewhere it's never there.
    assert_eq!(ready(&mut app, AiProviderId::AppleIntelligence), Some(false));
}

/// Mail waits for Apple Intelligence while it's away: in the queue, through a restart, with what an AI
/// said before left as it is. It is sorted once it's back. No other provider is asked meanwhile.
#[cfg(target_os = "macos")]
#[test]
fn mail_waits_for_apple_intelligence_and_keeps_the_answer_it_has() {
    let provider = Provider::start("", BUSY);
    let mut app = App::start("apple-away", &provider.address);
    app.settled();
    assert_eq!(provider.sorted(), 1);
    // The stand-in reads this in the question: switched off.
    let context = |words: &str| AiConfigPatch { provider: Some(AiProviderId::AppleIntelligence), personal_context: Some(words.into()), ..AiConfigPatch::default() };
    app.set(context("SAY-OFF"));
    app.ask(Command::TriageRetriage { thread_keys: vec![inbox_api::Key::new("work", "c1")], force: true });
    app.waits_for_apple();
    let App { engine, _folder: folder } = app;
    drop(engine);
    let decided_by = |folder: &Folder| {
        let store = inbox_store::Store::open(&folder.0, false).expect("the mailbox");
        let (record, _) = store.triage_record("work", "c1").expect("read").expect("sorted");
        (record.model.expect("by a model"), store.triage_counts().expect("counts").0)
    };
    assert_eq!(decided_by(&folder), ("made-up".to_owned(), 1), "its answer, and still in the queue");
    // The app is started again, and asks at once, not when the wait from before is over.
    let mut app = App { engine: App::engine(&folder.0), _folder: folder };
    app.waits_for_apple();
    app.set(context(""));
    app.settled();
    let App { engine, _folder: folder } = app;
    drop(engine);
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
