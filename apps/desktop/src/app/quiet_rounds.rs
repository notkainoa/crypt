//! What a check for mail costs the window. The engine says when each account's round starts, each
//! folder it has read and when it ends, about once a minute for every account and mostly with no new
//! mail. Counted here: how often that asks for the window to be built again, and how often it writes
//! the settings file. And that nothing it leaves undrawn has other words by then.

use super::*;
use inbox_api::{Account, BackfillState, Delta, SyncState};

const FOLDERS: usize = 20;

struct Ran {
    app: App,
    /// An account of the demo's, to make others from.
    like: serde_json::Value,
    accounts: Vec<Account>,
    now: f64,
    /// The words on screen: as they were when the window was last built.
    drawn: Vec<String>,
    /// Writes of the sync times since this was last called.
    writes: Box<dyn Fn() -> usize>,
}

impl Ran {
    /// The app with these accounts, all their mail here and up to date.
    fn new(name: &str, accounts: &[(&str, &str)]) -> Ran {
        let path = std::env::temp_dir().join(format!("inbox-headless-{}-{name}", std::process::id()));
        let (store, writes) = Store::counting();
        let mut app = App::new(Saved::default(), store, Profile { path, fixture: true, disposable: true }, true, Instant::now());
        // The start waits 30 seconds at most, which a busy computer can need for the demo's mail. With
        // the directory still on its way when the engine goes, every notice after that would be news.
        let until = Instant::now() + Duration::from_secs(300);
        while app.mail.directory().accounts.is_empty() || !app.mail.idle() {
            assert!(Instant::now() < until, "the demo never came");
            app.settle(Duration::from_secs(1));
        }
        let like = serde_json::to_value(app.mail.directory().accounts.first().expect("the demo's account")).expect("an account");
        // From here on only the test says what the engine would.
        app.take_engine().expect("an engine").join();
        let _removed = std::fs::remove_dir_all(&app.profile.path);
        let mut ran = Ran { app, like, accounts: Vec::new(), now: 0.0, drawn: Vec::new(), writes: Box::new(writes) };
        ran.accounts = accounts.iter().map(|(id, kind)| ran.account(id, kind)).collect();
        ran.directory(false);
        ran
    }

    fn account(&self, id: &str, kind: &str) -> Account {
        let mut a: Account = serde_json::from_value(self.like.clone()).expect("an account");
        a.info.id = id.to_owned();
        a.info.name = id.to_owned();
        a.info.kind = kind.to_owned();
        a.trouble = None;
        a.pending_changes = 0;
        a.inventory = inbox_api::Inventory::default();
        a.prefetch = inbox_api::PrefetchStatus::default();
        a.backfill = BackfillState::Complete;
        a.sync = SyncState::Idle;
        a.last_checked_ms = Some(1);
        a.last_synced_ms = Some(1);
        a
    }

    /// The directory is read again, with the accounts as they are in `accounts`.
    fn directory(&mut self, disk_full: bool) {
        let _asked = self.app.mail.pump();
        let none = serde_json::json!({ "total": 0, "unread": 0 });
        let page = serde_json::from_value(serde_json::json!({
            "repairing": false, "network": "Unknown", "download_anyway": false, "disk_full": disk_full, "damaged": false,
            "repaired": null, "failed_sign_in": null, "revision": 1, "accounts": self.accounts, "boxes": [], "unified": [],
            "inbox": none, "provider_inbox": null, "provider_starred": null, "starred": none,
        }))
        .expect("a directory");
        let _fx = self.app.mail.answer(Req::Directory, Ok(Answer::Directory(page)), self.now);
        self.drawn = self.words();
    }

    /// What is said of the accounts anywhere: Settings and the sidebar's foot, and an empty list.
    fn words(&self) -> Vec<String> {
        let mail = &self.app.mail;
        let mut words: Vec<String> = mail.directory().accounts.iter().map(|a| crate::parts::accounts::state_words(mail, a, &self.app.accounts).0).collect();
        words.extend(mail.first_coming_note());
        words.extend(mail.directory().empty_note(&inbox_core::MailScope::Inboxes, mail.clock()));
        words
    }

    /// The engine's notice. Whether the window is built again for it, by any of what `poll` goes by.
    fn hears(&mut self, account: &str, state: SyncState, delta: Delta) -> bool {
        let before = (self.app.mail.revisions(), self.app.accounts.revision);
        let asked = self.app.account_synced(account, state.clone(), &delta, self.now);
        let built = asked || before != (self.app.mail.revisions(), self.app.accounts.revision);
        let words = self.words();
        if built {
            self.drawn = words;
        } else {
            assert_eq!(self.drawn, words, "{state:?} {delta:?} changed the words and drew nothing");
        }
        built
    }

    /// A round over `folders` that finds nothing new: which of its notices build the window again.
    fn round(&mut self, account: &str, folders: usize) -> Vec<bool> {
        let mut built = vec![self.hears(account, SyncState::Syncing { pages: 0 }, Delta::default())];
        for pages in 1..=folders {
            built.push(self.hears(account, SyncState::Syncing { pages }, Delta { pages, ..Delta::default() }));
        }
        // Two ends in the same millisecond would be the same time, with nothing to write.
        std::thread::sleep(Duration::from_millis(2));
        built.push(self.hears(account, SyncState::Idle, Delta { pages: folders, complete: true, ..Delta::default() }));
        built
    }

    /// Rounds for an hour, one every `every` seconds: windows built again, and writes.
    fn hour(&mut self, account: &str, folders: usize, every: u32) -> (usize, usize) {
        let _before = (self.writes)();
        let mut built = 0;
        for _ in 0..3600 / every {
            built += self.round(account, folders).into_iter().filter(|b| *b).count();
            self.now += f64::from(every);
        }
        (built, (self.writes)())
    }

    fn asks_directory(&mut self) -> bool {
        self.app.mail.pump().iter().any(|r| matches!(r, Req::Directory))
    }
}

fn offline() -> SyncState {
    SyncState::Retry { cause: Fault::Offline, delay: Duration::from_secs(5) }
}

/// Before: 22 for a round and 1,320 an hour, with 60 writes; Gmail in front 2,160 with 720 writes.
#[test]
fn a_quiet_round_draws_its_start_and_its_end() {
    let mut ran = Ran::new("quiet-count", &[("a", "imap"), ("g", "google")]);
    let round = ran.round("a", FOLDERS).into_iter().filter(|b| *b).count();
    let mut fresh = Ran::new("quiet-hour", &[("a", "imap"), ("g", "google")]);
    let imap = fresh.hour("a", FOLDERS, 60);
    let mut fresh = Ran::new("quiet-gmail", &[("a", "imap"), ("g", "google")]);
    let gmail = fresh.hour("g", 1, 5);
    assert_eq!((round, imap, gmail), (2, (120, 6), (1440, 6)), "(a round of 20 folders, (an hour of them, writes), (an hour of Gmail in front, writes))");
}

#[test]
fn the_start_and_the_end_are_the_ones_drawn() {
    let mut ran = Ran::new("quiet-ends", &[("a", "imap")]);
    for _ in 0..3 {
        let built = ran.round("a", FOLDERS);
        assert!(built[0], "the start");
        assert!(built[FOLDERS + 1], "the end");
        assert!(built[1..=FOLDERS].iter().all(|b| !b), "no folder between them");
        assert!(ran.drawn.iter().any(|w| w.starts_with("Up to date") || w.starts_with("Last synced")), "{:?}", ran.drawn);
    }
}

/// A light look for new mail at an idle account: the first says there has been one, the rest nothing.
#[test]
fn a_look_that_finds_nothing_draws_once() {
    let mut ran = Ran::new("quiet-look", &[("g", "google")]);
    let look = |added| Delta { visible_check: true, complete: true, pages: 1, added, ..Delta::default() };
    assert!(ran.hears("g", SyncState::Idle, look(0)));
    for _ in 0..5 {
        assert!(!ran.hears("g", SyncState::Idle, look(0)));
    }
    assert!(ran.hears("g", SyncState::Idle, look(1)), "one new mail");
}

/// An account the engine gave no time for shows the app's own ("Up to date at 10:14", or "Last synced"
/// and the day): a look that finds nothing draws when that says something else, and only then.
#[test]
fn a_look_draws_the_time_it_changes() {
    const MINUTE: i64 = 60_000;
    let look = Delta { visible_check: true, complete: true, pages: 1, ..Delta::default() };
    for own in [true, false] {
        let mut ran = Ran::new("quiet-time", &[("a", "imap")]);
        if own {
            ran.accounts[0].last_synced_ms = None;
            ran.directory(false);
        }
        for ago in [2 * MINUTE, 24 * 60 * MINUTE] {
            ran.app.mail.directory_mut().set_sync("a", SyncState::Idle, &look, crate::compose::now_ms() - ago);
            ran.drawn = ran.words();
            let was = ran.drawn.clone();
            assert_eq!(ran.hears("a", SyncState::Idle, look.clone()), own, "{ago} ms later: {was:?}");
            assert_eq!(ran.drawn != was, own, "{was:?}");
        }
        // The minute it shows, to the millisecond.
        let dir = ran.app.mail.directory_mut();
        let ten = 29_000_000 * MINUTE;
        dir.set_sync("a", SyncState::Idle, &look, ten);
        for (at, news) in [(ten + MINUTE - 1, false), (ten + MINUTE, own), (ten + MINUTE + 5_000, false), (ten + 24 * 60 * MINUTE, own)] {
            assert_eq!(dir.set_sync("a", SyncState::Idle, &look, at), news, "{} ms on", at - ten);
        }
    }
}

#[test]
fn anything_new_draws() {
    let mut ran = Ran::new("quiet-news", &[("a", "imap"), ("b", "imap")]);
    ran.round("a", 1);
    let news = [
        Delta { added: 1, ..Delta::default() },
        Delta { removed: 1, ..Delta::default() },
        Delta { flags: 1, ..Delta::default() },
        Delta { labels: 1, ..Delta::default() },
    ];
    for delta in news {
        ran.hears("a", SyncState::Syncing { pages: 0 }, Delta::default());
        assert!(!ran.hears("a", SyncState::Syncing { pages: 1 }, Delta::default()));
        assert!(ran.hears("a", SyncState::Syncing { pages: 2 }, delta.clone()), "{delta:?}");
        assert!(ran.hears("a", SyncState::Idle, delta));
    }
    // The other account's round is its own: it draws its start and end whatever this one does.
    ran.hears("a", SyncState::Syncing { pages: 0 }, Delta::default());
    assert_eq!(ran.round("b", FOLDERS).into_iter().filter(|b| *b).count(), 2);
}

#[test]
fn trying_again_then_syncing_then_idle_each_draw() {
    let mut ran = Ran::new("quiet-retry", &[("a", "imap")]);
    ran.round("a", 1);
    assert!(ran.hears("a", offline(), Delta::default()));
    assert_eq!(ran.drawn, ["Offline"]);
    assert!(ran.hears("a", offline(), Delta::default()), "still failing: it may be for another reason");
    assert!(ran.hears("a", SyncState::Syncing { pages: 0 }, Delta::default()));
    assert_ne!(ran.drawn, ["Offline"]);
    assert!(ran.hears("a", SyncState::Idle, Delta::default()));
    assert!(ran.drawn[0].starts_with("Up to date") || ran.drawn[0].starts_with("Last synced"), "{:?}", ran.drawn);
    assert!(ran.hears("a", SyncState::Removed, Delta::default()));
    assert!(ran.asks_directory(), "removed: it's read again without it");
}

#[test]
fn a_first_download_draws_every_page() {
    for (backfill, checked) in [(BackfillState::NotStarted, None), (BackfillState::Partial, Some(1)), (BackfillState::Complete, Some(1))] {
        let mut ran = Ran::new("quiet-first", &[("a", "imap")]);
        let a = &mut ran.accounts[0];
        (a.backfill, a.last_checked_ms, a.last_synced_ms) = (backfill, checked, None);
        ran.directory(false);
        assert!(ran.round("a", FOLDERS).iter().all(|b| *b), "{backfill:?}");
    }
    // Synced once, and older mail still coming: its count and time left move with every page.
    let mut ran = Ran::new("quiet-older", &[("a", "imap")]);
    ran.accounts[0].backfill = BackfillState::Partial;
    ran.directory(false);
    ran.round("a", 1);
    assert!(ran.round("a", FOLDERS).iter().all(|b| *b));
}

#[test]
fn what_the_person_must_do_shows_at_once_and_goes_again() {
    // The first line is the account's own; an empty list may say more below it.
    let mut ran = Ran::new("quiet-needs", &[("a", "imap")]);
    ran.round("a", 1);
    ran.hears("a", SyncState::Syncing { pages: 0 }, Delta::default());
    assert!(ran.hears("a", SyncState::SignInNeeded, Delta::default()));
    assert_eq!(ran.drawn[0], "Needs to be signed in again");
    assert!(ran.hears("a", SyncState::Syncing { pages: 0 }, Delta::default()));
    assert_ne!(ran.drawn[0], "Needs to be signed in again");
    assert!(ran.hears("a", SyncState::Idle, Delta::default()));

    // The disk fills up: drawn, and the directory is asked, which says it.
    let full = SyncState::Retry { cause: Fault::Storage, delay: Duration::from_secs(60) };
    assert!(ran.hears("a", full.clone(), Delta::default()));
    assert!(ran.asks_directory(), "asked why");
    ran.accounts[0].sync = full;
    ran.directory(true);
    assert_eq!(ran.drawn[0], "Paused: the disk is full");
    // Room again: the next clean round draws and asks again, which takes it back.
    assert!(ran.hears("a", SyncState::Syncing { pages: 0 }, Delta::default()));
    assert!(ran.hears("a", SyncState::Idle, Delta::default()));
    assert!(ran.asks_directory(), "asked whether it's over");
    ran.accounts[0].sync = SyncState::Idle;
    ran.directory(false);
    assert_ne!(ran.drawn[0], "Paused: the disk is full");
    // Said by a look alone, with no round: asked just the same.
    ran.directory(true);
    assert!(ran.hears("a", SyncState::Idle, Delta::default()));
    assert!(ran.asks_directory());
}

#[test]
fn an_accounts_first_time_is_written_at_once() {
    let mut ran = Ran::new("quiet-writes", &[("a", "imap"), ("b", "imap")]);
    let _before = (ran.writes)();
    ran.round("a", 1);
    assert_eq!((ran.writes)(), 1, "its first");
    ran.now += 60.0;
    ran.round("a", 1);
    assert_eq!((ran.writes)(), 0, "a minute later");
    ran.round("b", 1);
    assert_eq!((ran.writes)(), 1, "the other's first");
    ran.now += SYNCED_EVERY;
    ran.round("a", 1);
    assert_eq!((ran.writes)(), 1, "ten minutes later");
}
