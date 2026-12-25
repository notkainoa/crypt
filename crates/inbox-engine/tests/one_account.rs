//! One account's inbox against every inbox together, over the demo's own mail: the same decisions,
//! so its tabs hold exactly its share.
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use inbox_api::{Answer, Command, Event, MailScope, MailboxId, NetworkPath, PresetId, Row, ViewQuery};
use inbox_engine::{Engine, Options};

const TABS: [&str; 4] = ["needs_you", "updates", "new_people", "waiting_on"];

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

/// A tab's conversations (account, id), what it says it holds, and how many of it are unread.
fn tab(e: &mut Engine, scope: MailScope, tab: &'static str) -> (BTreeSet<(String, String)>, usize, usize) {
    let mut query = ViewQuery::new(PresetId::Splits);
    query.route.scope = scope;
    query.route.tab = Some(tab);
    query.limit = 200;
    let mut out = BTreeSet::new();
    loop {
        let Answer::View(page) = ask(e, Command::View(query.clone())) else { panic!("expected View") };
        let count = page.sections.iter().find(|s| s.id == tab).map(|s| s.count.clone()).unwrap_or_default();
        for r in page.rows {
            if let Row::Thread(t) | Row::Member { row: t, .. } = r {
                out.insert((t.key.account, t.key.id));
            }
        }
        match page.next {
            Some(next) => query.after = Some(next),
            None => return (out, count.total, count.unread),
        }
    }
}

#[test]
fn an_accounts_tabs_are_its_share_of_every_inboxs() {
    let dir = std::env::temp_dir().join(format!("inbox-one-account-{}", std::process::id()));
    // A run that died left its folder behind, and Windows gives its number again.
    let _left = std::fs::remove_dir_all(&dir);
    let mut opts = Options::new(dir.clone());
    opts.fixture = true;
    opts.automatic_sync = false;
    opts.demo = true;
    opts.prefetch = false;
    opts.network_path = NetworkPath::Offline;
    let mut engine = Engine::start(opts, || {}).expect("engine start");
    let deadline = Instant::now() + Duration::from_secs(120);
    while tab(&mut engine, MailScope::Inboxes, "needs_you").1 == 0 {
        assert!(Instant::now() < deadline, "the demo never arrived");
        std::thread::sleep(Duration::from_millis(50));
    }
    let Answer::Directory(dir_page) = ask(&mut engine, Command::Directory) else { panic!("expected Directory") };
    let inboxes: Vec<(String, String)> = dir_page.boxes.iter().filter(|b| b.role == "inbox").map(|b| (b.account.clone(), b.id.clone())).collect();
    assert!(inboxes.len() > 2, "the demo has several accounts");
    for name in TABS {
        let (all, total, unread) = tab(&mut engine, MailScope::Inboxes, name);
        assert_eq!(all.len(), total, "{name}: every row is listed");
        let (mut seen, mut unread_sum) = (0, 0);
        for (account, inbox) in &inboxes {
            let (own, own_total, own_unread) = tab(&mut engine, MailScope::Mailbox(MailboxId::new(inbox.clone())), name);
            let share: BTreeSet<_> = all.iter().filter(|(a, _)| a == account).cloned().collect();
            assert_eq!(own, share, "{name} of {account}");
            assert_eq!(own.len(), own_total, "{name} of {account}: its count is its rows");
            if name == "needs_you" {
                let told = &dir_page.needs_you.iter().find(|(id, _)| id == inbox).expect("its count").1;
                assert_eq!((told.total, told.unread), (own_total, own_unread), "the number beside {account}'s Inbox");
            }
            (seen, unread_sum) = (seen + own_total, unread_sum + own_unread);
        }
        assert_eq!((seen, unread_sum), (total, unread), "{name}: the accounts add up");
    }
    drop(engine);
    let _ = std::fs::remove_dir_all(&dir);
}
