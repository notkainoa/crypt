//! An email whose reading breaks costs only itself. Anybody can send one, and it's read on the threads all
//! mail waits for, again at every start: here one breaks every reading there is, on purpose, and the
//! others come in, are sorted and are shown, also after a restart.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use inbox_api::know::{Know, KnowAnswer};
use inbox_api::{Answer, Command, Event, HomeSection, Key, LocalClock, PresetId, Row, SidebarBucket, Summary, Treatment, ViewQuery};
use inbox_engine::{Engine, Options};
use inbox_source as s;
use inbox_store::triage::SenderRule;
use inbox_store::{ImapAccount, Store};

/// What breaks in each run: every place that reads what an email says; the impostor guard alone, which most
/// of them ask; a conversation that can't even be sorted by who wrote it; and what reads many emails at once
/// for one answer, with the two walls behind: around each question, and around what is read as mail is stored.
const RUNS: &[&str] = &["sort,row,notice,open,expiry", "guard", "who", MANY];
const MANY: &str = "ask,ahead,odd,question,stored";
/// How often each broke since it was last asked.
static BROKE: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());

fn broke() -> BTreeMap<String, usize> {
    std::mem::take(&mut *BROKE.lock().expect("the count"))
}

fn ask(e: &mut Engine, cmd: Command) -> Answer {
    answer(e, cmd).expect("ok")
}

fn answer(e: &mut Engine, cmd: Command) -> Result<Answer, inbox_api::Fault> {
    let id = e.submit(cmd).expect("the engine is there");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "the engine answers no more");
        match e.try_event() {
            Some(Event::Reply { id: rid, result }) if rid == id => return result,
            Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn text(body: &str) -> s::Part {
    s::Part { charset: Some("utf-8".into()), cid: None, key: "p1".into(), media_type: "text/plain".into(), filename: None, bytes: body.len() as u64, size_estimated: false, downloadable: true }
}

/// One email: its conversation, how long ago it came (ms), its sender, its subject and its words.
struct Mail(&'static str, i64, (&'static str, &'static str), &'static str, &'static str);

/// The first message of a conversation has its name; one that came a moment ago is its second.
fn entry(id: &str, ago: i64) -> String {
    if ago < 5_000 { format!("{id}-m1") } else { format!("{id}-m0") }
}

fn mail(m: &Mail, now: i64) -> [s::Change; 2] {
    let Mail(id, ago, from, title, body) = *m;
    let at = now - ago;
    [
        s::Change::Conversation(s::Conversation { key: id.into(), title: title.into(), last_ms: at, category: "People".into(), team: false }),
        s::Change::Entry(s::Entry {
            size_estimate: None,
            key: entry(id, ago),
            conversation: id.into(),
            author: s::Actor { name: from.0.into(), endpoint: Some(from.1.into()) },
            to: vec![],
            cc: vec![],
            date_ms: at,
            preview: body.into(),
            unread: true,
            starred: false,
            collections: vec!["work:inbox".into(), "work:all".into()],
            parts: vec![text(body)],
            quoted: None,
            invite: None,
        }),
    ]
}

fn made(dir: &Path) {
    let mut st = Store::create(dir, None, true).expect("create");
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
    // Nobody answers there, on this computer: what comes in here is put in by the test.
    let server = ImapAccount {
        name: "work".into(),
        display: "Work".into(),
        host: "127.0.0.1".into(),
        port: 1,
        tls: "implicit".into(),
        user: "jordan@work.example".into(),
        ca: None,
        credential: "none".into(),
        file: true,
        caps: String::new(),
        oauth: None,
        writes: true,
        imap_public: false,
        smtp_public: false,
    };
    st.add_imap(&server, &work).expect("account");
    // Caught up long ago: what comes from here on is new mail.
    st.arrivals_from("work", 1).expect("arrivals");
    st.checkpoint().expect("checkpoint");
}

fn opened(dir: &Path) -> Store {
    let deadline = Instant::now() + Duration::from_secs(20);
    // The engine lets go of its mailbox a moment after it is closed.
    let mut st = loop {
        match Store::open(dir, true) {
            Ok(st) => break st,
            Err(e) => assert!(Instant::now() < deadline, "the mailbox stayed in use: {e:?}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    st.enable_projection(0).expect("projection");
    st
}

/// The person's own rule: everything of this sender is out of sight.
fn hide(dir: &Path, sender: &str) {
    let mut st = opened(dir);
    st.put_sender_rule(&SenderRule {
        account: "work".into(),
        sender: sender.into(),
        bucket: Some(SidebarBucket::EverythingElse),
        treatment: Some(Treatment::Hidden),
        source: "user".into(),
        hits: 1,
        at_ms: LocalClock::now().now_ms,
        ..SenderRule::default()
    })
    .expect("a rule");
    st.checkpoint().expect("checkpoint");
}

/// Emails, each with its text here.
fn comes_in(dir: &Path, cursor: &str, mails: &[Mail]) {
    let now = LocalClock::now().now_ms;
    let changes = mails.iter().flat_map(|m| mail(m, now)).collect();
    let mut st = opened(dir);
    st.ingest("work", "main", s::ChangePage { changes, end: s::PageEnd::Complete(cursor.into()) }).expect("ingest");
    for Mail(id, ago, _, _, body) in mails {
        st.cache_message_parts("work", &entry(id, *ago), Some(vec![text(body)]), vec![("p1".into(), body.as_bytes().to_vec(), Some((*body).to_owned()))], None, false).expect("its text");
    }
    st.checkpoint().expect("checkpoint");
}

fn start(dir: &Path) -> Engine {
    drop(opened(dir));
    let mut opts = Options::new(dir.to_owned());
    opts.fixture = true;
    // Its own clock looks for expired codes, too.
    opts.automatic_sync = true;
    opts.demo = false;
    opts.prefetch = false;
    Engine::start(opts, || {}).expect("engine start")
}

/// The list, once every row in it is sorted.
fn list(e: &mut Engine, n: usize) -> BTreeMap<String, Summary> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let mut query = ViewQuery::new(PresetId::Column);
        query.route.all = true;
        let Answer::View(page) = ask(e, Command::View(query)) else { panic!("expected View") };
        let rows: Vec<Summary> = page.rows.into_iter().filter_map(|r| if let Row::Thread(t) = r { Some(t) } else { None }).collect();
        if rows.len() == n && rows.iter().all(|r| r.triage.is_some()) {
            return rows.into_iter().map(|r| (r.key.id.clone(), r)).collect();
        }
        let left: Vec<_> = rows.iter().filter(|r| r.triage.is_none()).map(|r| r.key.id.clone()).collect();
        assert!(Instant::now() < deadline, "{} of {n} came in, not sorted: {left:?}", rows.len());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Where a row stands, and why.
fn stands(r: &Summary) -> (SidebarBucket, Option<HomeSection>, Treatment, Option<&str>) {
    let t = r.triage.as_ref().expect("sorted");
    (t.bucket, t.section, t.treatment, t.why.as_deref())
}

/// Looked at as an app does it: the list again and again, what's new, and the email opened.
fn looked_at(e: &mut Engine, n: usize) -> (BTreeMap<String, Summary>, BTreeMap<String, usize>) {
    for _ in 0..4 {
        let rows = list(e, n);
        let r = &rows["broken"];
        assert_eq!(r.facts.subject, "Your Harbor login code", "it's shown like any other");
        assert!(r.facts.preview.contains("panic-test"), "{}", r.facts.preview);
        // A rule hides what this sender writes, and nobody read whether this is the one that matters.
        assert_eq!(stands(r), (SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Full, Some("Couldn't be read")));
        assert!(!format!("{:?}", r.triage).contains("482913"), "a fact of an email that couldn't be read: {:?}", r.triage);
        let held = |s: &inbox_api::SignInFacts| s.offers_none() && s.code_to_copy.is_none() && s.link.is_none();
        let Answer::Arrivals(new) = ask(e, Command::NewMail { after: 0, limit: 50, for_notification: false }) else { panic!("expected Arrivals") };
        assert!(new.items.len() >= n, "each is told of");
        let told = new.items.iter().find(|a| a.message == "broken-m0").expect("told of");
        let Answer::Reader(page) = ask(e, Command::ReaderTail { key: Key::new("work", "broken") }) else { panic!("expected Reader") };
        assert_eq!(page.messages.len(), 1);
        assert!(page.messages[0].header.preview.contains("panic-test"));
        if std::env::var("INBOX_TEST_PANIC").is_ok_and(|p| p != "who") {
            assert!(r.signin.as_ref().is_some_and(held), "{:?}", r.signin);
            assert!(told.held_back && told.code_to_copy.is_none(), "{told:?}");
            assert_eq!(page.messages[0].code_to_copy, None);
        }
        // The others have what they say.
        let good = new.items.iter().find(|a| a.message == "good-m0").expect("told of");
        assert_eq!((good.held_back, good.code_to_copy.as_deref()), (false, Some("705218")));
        assert_eq!(rows["good"].signin.as_ref().and_then(|s| s.code_to_copy.as_deref()), Some("705218"));
    }
    let rows = list(e, n);
    let counted = broke();
    // (The guard alone is asked by some of these too.)
    every_question(e);
    let _ = broke();
    (rows, counted)
}

/// What is asked of the whole mailbox at once: one bad email in it, and each answers with the others.
fn every_question(e: &mut Engine) {
    let breaks = |place: &str| std::env::var("INBOX_TEST_PANIC").is_ok_and(|run| run.split(',').any(|p| p == place));
    let know = |e: &mut Engine, k| match ask(e, Command::Know(k)) {
        Answer::Know(k) => k,
        _ => panic!("expected Know"),
    };
    // (The search's index is made once the engine has nothing else to do.)
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let KnowAnswer::Asked(asked) = know(e, Know::Ask { question: "What about the launch checklist?".into() }) else { panic!("expected Asked") };
        if asked.sources.iter().any(|s| s.message == "first-m0") {
            break;
        }
        assert!(Instant::now() < deadline, "{asked:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let KnowAnswer::Asked(asked) = know(e, Know::Ask { question: "What is my Harbor login code?".into() }) else { panic!("expected Asked") };
    let said = asked.sources.iter().any(|s| s.message == "broken-m0");
    assert!(!said || !breaks("ask") && !breaks("guard"), "nothing is said of what can't be read: {asked:?}");
    let KnowAnswer::Morning(morning) = know(e, Know::Morning { since_ms: 0 }) else { panic!("expected Morning") };
    assert!(!breaks("guard") || morning.overnight.iter().all(|n| n.key.id != "broken"), "{morning:?}");
    let KnowAnswer::Promises(_) = know(e, Know::Promises) else { panic!("expected Promises") };
    let mut query = ViewQuery::new(PresetId::Splits);
    (query.route.tab, query.fold) = (Some(inbox_core::views::HOME_UPDATES), Some(inbox_api::Fold::default()));
    let Answer::View(page) = ask(e, Command::View(query)) else { panic!("expected View") };
    assert!(!page.rows.is_empty());
    let Answer::SenderGroups(_) = ask(e, Command::SenderGroups) else { panic!("expected SenderGroups") };
}

/// The preview breaks it and the whole text doesn't: it's read once that is here. And what stands in Needs
/// you isn't taken from there by a second message that nobody could read.
fn sorted_as_more_of_it_comes(dir: &Path) {
    let _left = std::fs::remove_dir_all(dir);
    made(dir);
    let mut st = Store::open(dir, true).expect("open");
    st.enable_projection(0).expect("projection");
    let now = LocalClock::now().now_ms;
    let m = Mail("late", 60_000, ALEX, "Launch checklist", "panic-test");
    st.ingest("work", "main", s::ChangePage { changes: mail(&m, now).into(), end: s::PageEnd::Complete("1".into()) }).expect("ingest");
    let place = |st: &Store| inbox_engine::ai::heuristic::sorted(st, "work", "late", now).expect("sorted").expect("there").1.record;
    for _ in 0..3 {
        assert_eq!(place(&st).why.as_deref(), Some("Couldn't be read"));
    }
    assert_eq!(broke().into_values().sum::<usize>(), 1, "once");
    let body = "Could you review the launch checklist before Friday?";
    st.cache_message_parts("work", "late-m0", Some(vec![text(body)]), vec![("p1".into(), body.as_bytes().to_vec(), Some(body.to_owned()))], None, false).expect("its text");
    let read = place(&st);
    assert_eq!(read.section, Some(HomeSection::NeedsYou), "all of it is here, and reads well");
    assert_ne!(read.why.as_deref(), Some("Couldn't be read"));
    st.put_thread_triage(&read, None, now).expect("sort");
    let m = Mail("late", 1_000, ALEX, "Launch checklist", "One more thing for it. panic-test");
    st.ingest("work", "main", s::ChangePage { changes: mail(&m, now).into(), end: s::PageEnd::Complete("2".into()) }).expect("ingest");
    let kept = place(&st);
    assert_eq!((kept.bucket, kept.section, kept.why.as_deref()), (SidebarBucket::Home, Some(HomeSection::NeedsYou), Some("Couldn't be read")));
    let _ = broke();
    drop(st);
    let _gone = std::fs::remove_dir_all(dir);
}

/// What an email carries in its data block is read as it is stored, on the thread the mailbox belongs to. One
/// that breaks there is kept with its words, only without those facts, and isn't tried again.
fn stored_without_its_facts(dir: &Path) {
    let _left = std::fs::remove_dir_all(dir);
    made(dir);
    let mut st = Store::open(dir, true).expect("open");
    let now = LocalClock::now().now_ms;
    let html = |words: &str| format!(r#"<p>{words}</p><script type="application/ld+json">{{"@context":"https://schema.org","@type":"EmailMessage","potentialAction":{{"@type":"ViewAction","target":"https://harbor.example/order"}}}}</script>"#);
    for (id, words) in [("block", "Your order panic-test"), ("whole", "Your order")] {
        let m = Mail(id, 60_000, HARBOR, "Your order", "Your order");
        let mut changes = mail(&m, now);
        let part = || s::Part { media_type: "text/html".into(), ..text(&html(words)) };
        if let s::Change::Entry(e) = &mut changes[1] {
            e.parts = vec![part()];
        }
        st.ingest("work", "main", s::ChangePage { changes: changes.into(), end: s::PageEnd::Complete(id.into()) }).expect("ingest");
        // (Fetched twice, as mail is whose text was let go of meanwhile.)
        for _ in 0..2 {
            st.cache_message_parts("work", &entry(id, 60_000), Some(vec![part()]), vec![("p1".into(), html(words).into_bytes(), Some(words.to_owned()))], None, false).expect("stored");
        }
    }
    assert_eq!(broke(), [("stored".to_owned(), 1)].into(), "once");
    assert_eq!((st.markup("work", "block-m0").expect("facts").len(), st.markup("work", "whole-m0").expect("facts").len()), (0, 1));
    assert!(st.html_bundle("work", "block", "block-m0", true).expect("its text").is_some_and(|b| format!("{b:?}").contains("panic-test")), "it is here");
    assert_eq!(st.markup_pass(10).expect("the pass"), (0, 0), "nor is it tried by the pass that comes after");
    drop(st);
    let _gone = std::fs::remove_dir_all(dir);
}

/// A fault that no email's own net holds ends that question, on either thread that answers, and not the next.
fn a_question_that_breaks(e: &mut Engine) {
    let search = |text: &str| Command::SearchMail { text: text.into(), scope: "@live".into(), limit: 10, after: None };
    let live = |text: &str| Command::AiUnifiedSearch { query: text.into(), limit: 10 };
    for _ in 0..2 {
        for (breaks, works) in [(search("panic-test"), search("checklist")), (live("panic-test"), live("checklist"))] {
            let heard = answer(e, breaks);
            assert!(matches!(&heard, Err(inbox_api::Fault::Provider(p)) if p.reason == "questionBroke"), "it says so");
            let Answer::SearchPage(found) = ask(e, works) else { panic!("expected SearchPage") };
            assert!(!found.hits.is_empty(), "and the next one is answered");
        }
    }
    assert_eq!(broke(), [("question".to_owned(), 4)].into());
}

const ALEX: (&str, &str) = ("Alex", "alex@work.example");
const HARBOR: (&str, &str) = ("Harbor", "login@harbor.example");

fn count_what_breaks() {
    std::panic::set_hook(Box::new(|info| {
        let said = info.payload().downcast_ref::<String>().cloned().unwrap_or_default();
        match said.strip_prefix("broken on purpose: ") {
            Some(place) => *BROKE.lock().expect("the count").entry(place.to_owned()).or_default() += 1,
            None => eprintln!("{info}"),
        }
    }));
}

fn a_mailbox_with_one_that_breaks(run: &str) {
    count_what_breaks();
    let dir = std::env::temp_dir().join(format!("inbox-unread-mail-{}", std::process::id()));
    if run == RUNS[0] {
        sorted_as_more_of_it_comes(&dir);
    }
    if run == MANY {
        stored_without_its_facts(&dir);
    }
    let _left = std::fs::remove_dir_all(&dir);
    made(&dir);
    // Its name breaks the sorting by who wrote it, where that is broken.
    let who = if run == "who" || run == MANY { ("Harbor panic-test", HARBOR.1) } else { HARBOR };
    comes_in(&dir, "1", &[
        Mail("first", 9_000, ALEX, "Launch checklist", "Could you review the launch checklist before Friday?"),
        Mail("broken", 60_000, who, "Your Harbor login code", "Your login code (panic-test) is 482913. It expires in 10 minutes."),
        Mail("good", 90_000, ("Kestrel", "login@kestrel.example"), "Your Kestrel login code", "Your login code is 705218. It expires in 10 minutes."),
        Mail("last", 120_000, ALEX, "Lunch", "The new menu is on the shared drive."),
        Mail("hidden", 150_000, HARBOR, "New opening hours", "We open at nine from Monday."),
    ]);
    if run == MANY {
        // A second one of that sender, beside it in the list that folds by sender, or this tests nothing.
        // (Sent by a program: what a person may have written never folds.)
        comes_in(&dir, "2", &[Mail("second", 180_000, (who.0, "no-reply@harbor.example"), "Your order has shipped", "Your package is on its way and arrives tomorrow.")]);
        let mut e = start(&dir);
        let rows = list(&mut e, 6);
        for id in ["broken", "second"] {
            assert_eq!(stands(&rows[id]).1, Some(HomeSection::Updates), "{id}");
        }
        every_question(&mut e);
        let counted = broke();
        assert!(run.split(',').filter(|place| !["question", "stored"].contains(place)).all(|place| counted.contains_key(place)), "each net was needed: {counted:?}");
        every_question(&mut e);
        assert_eq!(broke(), BTreeMap::new(), "and none reads it again");
        a_question_that_breaks(&mut e);
        drop(e);
        let _gone = std::fs::remove_dir_all(&dir);
        return;
    }
    hide(&dir, HARBOR.1);

    let mut e = start(&dir);
    let (rows, counted) = looked_at(&mut e, 5);
    assert_eq!(stands(&rows["first"]).1, Some(HomeSection::NeedsYou), "or the next one tests nothing");
    assert_eq!(stands(&rows["hidden"]).0, SidebarBucket::EverythingElse, "the rule counts, or this tests nothing");
    // Each net was needed, and none reads it again and again.
    if run == "who" {
        assert_eq!(counted, [("who".to_owned(), 2)].into(), "with its words, and by who wrote it");
    } else if run == "guard" {
        assert!((3..=5).contains(&counted["guard"]) && counted.len() == 1, "{counted:?}");
    } else {
        assert_eq!(counted, run.split(',').map(|p| (p.to_owned(), 1)).collect(), "how often each reading broke");
    }
    drop(e);

    comes_in(&dir, "2", &[Mail("later", 6_000, ALEX, "Friday", "Could you review the agenda before Friday?")]);
    // It was decided, and isn't sorted again at each start.
    started_again(run, &dir, 0);
    // Another version of the app may read it: tried once, and not at each start of that one.
    std::fs::write(dir.join("unread-tried-by"), "another").expect("another version");
    started_again(run, &dir, 1);
    started_again(run, &dir, 0);
    let _gone = std::fs::remove_dir_all(&dir);
}

/// The next start is another process, which remembers nothing of what broke in this one: `tries` is how often
/// it tries to sort what couldn't be read.
fn started_again(run: &str, dir: &Path, tries: usize) {
    let me = std::env::current_exe().expect("this test");
    let out = std::process::Command::new(me)
        .args(["--exact", "an_email_that_cannot_be_read_costs_only_itself", "--nocapture"])
        .env("INBOX_TEST_PANIC", run)
        .env("UNREAD_AGAIN_IN", dir)
        .env("UNREAD_TRIES", tries.to_string())
        .output()
        .expect("run");
    assert!(out.status.success(), "{tries}: {}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

fn the_next_start(run: &str, dir: &Path) {
    count_what_breaks();
    let tries: usize = std::env::var("UNREAD_TRIES").expect("how often").parse().expect("a number");
    let mut e = start(dir);
    let (rows, counted) = looked_at(&mut e, 6);
    assert_eq!(stands(&rows["later"]).1, Some(HomeSection::NeedsYou));
    if run != "guard" {
        // (Its sender's name breaks both: with its words, and by who wrote it.)
        let (place, each) = if run == "who" { ("who", 2) } else { ("sort", 1) };
        assert_eq!(counted.get(place).copied().unwrap_or(0), tries * each, "{counted:?}");
        assert!(counted.iter().all(|(p, n)| p == place || *n == 1), "{counted:?}");
    }
}

/// In a process of its own: what breaks on purpose is asked for by its environment.
#[test]
fn an_email_that_cannot_be_read_costs_only_itself() {
    if let Ok(run) = std::env::var("INBOX_TEST_PANIC") {
        return match std::env::var_os("UNREAD_AGAIN_IN") {
            Some(dir) => the_next_start(&run, Path::new(&dir)),
            None => a_mailbox_with_one_that_breaks(&run),
        };
    }
    let me = std::env::current_exe().expect("this test");
    let runs: Vec<_> = RUNS
        .iter()
        .map(|run| {
            let mut c = std::process::Command::new(&me);
            c.args(["--exact", "an_email_that_cannot_be_read_costs_only_itself", "--nocapture"]).env("INBOX_TEST_PANIC", run);
            (run, c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().expect("run"))
        })
        .collect();
    for (run, child) in runs {
        let out = child.wait_with_output().expect("run");
        assert!(out.status.success(), "{run}: {}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
}
