//! What a check for mail costs the window. The engine says when each account's round starts, each
//! folder it has read and when it ends, about once a minute for every account and mostly with no new
//! mail. Counted here: how often that asks for the window to be built again, and how often it writes
//! the settings file. And that nothing it leaves undrawn has other words by then.

use super::*;
use inbox_api::{Account, BackfillState, Delta, SyncState};

const FOLDERS: usize = 20;

pub(super) struct Ran {
    pub(super) app: App,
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
    pub(super) fn new(name: &str, accounts: &[(&str, &str)]) -> Ran {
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

#[test]
fn closed_draft_sent_elsewhere_does_not_jump_window_or_flash_notice() {
    let mut ran = Ran::new("closed-draft-elsewhere", &[("a", "imap")]);
    // A closed reply draft for another conversation: loaded into outbox (not open in composer),
    // then sent from iPhone while Mac isn't editing it.
    let sub: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": "other-thread",
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@example.test", "id": "d-closed", "account": "a",
            "revision": 1, "mode": "Reply",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Re: Hi", "body": "Hi Tom" },
            "thread": "other-thread", "parent_id": "m1", "refs": [], "attachments": []
        },
        "sender": "me@example.test", "id": 9, "account": "a", "state": "accepted", "due_ms": 0, "mid": "m9@example.test",
        "filing": "none", "check_to": null, "reply": true, "confirmed": true
    }))
    .expect("outgoing");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sub.draft.clone())), 400);
    assert!(ran.app.composer.outbox.draft("d-closed").is_some(), "closed draft is known to outbox");
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sub)), 500);
    let shown_before = ran.app.mail.shown_key().cloned();
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 1.0);
    }
    assert_eq!(ran.app.mail.shown_key().cloned(), shown_before, "sending a closed draft must not jump the window");
    assert!(matches!(ran.app.mail.notice(), crate::mail::Notice::None), "sending a closed clean draft must not flash a notice");
    assert!(ran.app.composer.outbox.draft("d-closed").is_none(), "closed clean draft is quietly removed");

    // Closed draft with unconfirmed local words on Mac: must stay in Drafts (never dropped!).
    let mut sub2 = serde_json::from_value::<inbox_api::Outgoing>(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": "other-thread",
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@example.test", "id": "d-dirty", "account": "a",
            "revision": 1, "mode": "Reply",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Re: Hi", "body": "Hi Tom" },
            "thread": "other-thread", "parent_id": "m1", "refs": [], "attachments": []
        },
        "sender": "me@example.test", "id": 10, "account": "a", "state": "accepted", "due_ms": 0, "mid": "m10@example.test",
        "filing": "none", "check_to": null, "reply": true, "confirmed": true
    }))
    .expect("outgoing");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sub2.draft.clone())), 400);
    // User typed extra unconfirmed words on Mac.
    let mut local = ran.app.composer.outbox.draft("d-dirty").unwrap().clone();
    local.fields.body = "Hi Tom, plus my local notes.".into();
    ran.app.composer.outbox.save(&mut local);
    let _ = ran.app.composer.outbox.take_queue();
    sub2.draft.fields.body = "Hi Tom".into();
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sub2)), 500);
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 2.0);
    }
    assert!(ran.app.composer.outbox.draft("d-dirty").is_some(), "closed draft with local-only words must stay in Drafts");

    // Closed clean draft whose send is in doubt (MaybeSentElsewhere / uncertain):
    // drops from `drafts` and refreshes ListOutgoing so `adopt()` surfaces its SendState::Maybe
    // question in the outbox instead of hiding it from view.
    let sub_maybe: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": { "MaybeSentElsewhere": { "entry": null } }, "conversation": "other-thread",
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@example.test", "id": "d-maybe", "account": "a",
            "revision": 1, "mode": "Reply",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Re: Hi", "body": "Hi Tom" },
            "thread": "other-thread", "parent_id": "m1", "refs": [], "attachments": []
        },
        "sender": "me@example.test", "id": 12, "account": "a", "state": "rejected", "due_ms": 0, "mid": "m12@example.test",
        "filing": "none", "check_to": null, "reply": true, "confirmed": false
    }))
    .expect("outgoing");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sub_maybe.draft.clone())), 400);
    let _ = ran.app.composer.outbox.take_queue();
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sub_maybe.clone())), 500);
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 3.0);
    }
    assert!(
        ran.app.composer.outbox.draft("d-maybe").is_none(),
        "clean closed MaybeSentElsewhere draft leaves drafts so ListOutgoing adopts its question"
    );
    assert!(
        ran.app.composer.outbox.take_queue().iter().any(|(c, _)| matches!(c, inbox_api::Command::ListOutgoing(a) if a == "a")),
        "must ask ListOutgoing to adopt the MaybeSentElsewhere question"
    );
    ran.app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(inbox_api::Answer::OutgoingList(vec![sub_maybe])), 550);
    assert!(
        ran.app.composer.outbox.outgoing.iter().any(|o| o.engine == Some(12) && o.state == crate::compose::SendState::Maybe),
        "closed MaybeSentElsewhere must appear as a SendState::Maybe question in outgoing"
    );

    // Closing (Escape / put_draft_away) an open clean Gone draft drops it quietly without flashing "Draft saved".
    let sub_open: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@example.test", "id": "d-gone-open", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Hi", "body": "Already sent" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@example.test", "id": 13, "account": "a", "state": "accepted", "due_ms": 0, "mid": "m13@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": true
    }))
    .expect("outgoing");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sub_open.draft.clone())), 400);
    let open_gone = ran.app.composer.outbox.draft("d-gone-open").expect("draft").clone();
    ran.app.composer.load(open_gone);
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sub_open)), 500);
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 4.0);
    }
    ran.app.put_draft_away(5.0);
    assert!(ran.app.composer.outbox.draft("d-gone-open").is_none(), "closing clean Gone draft must drop it");
    assert!(matches!(ran.app.mail.notice(), crate::mail::Notice::None), "closing clean Gone draft must not flash Draft saved");
}

#[test]
fn removing_account_with_elsewhere_draft_keeps_went_mark_so_send_asks() {
    let mut ran = Ran::new("account-left-elsewhere", &[("a", "imap"), ("b", "imap")]);
    let sub: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-open", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Hi", "body": "Body text" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 11, "account": "a", "state": "scheduled", "due_ms": 1_900_000_000_000i64, "mid": "m11@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("outgoing");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sub.draft.clone())), 400);
    let open_d = ran.app.composer.outbox.draft("d-open").expect("draft").clone();
    ran.app.composer.load(open_d);
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sub)), 500);
    assert!(ran.app.composer.outbox.sending_elsewhere("d-open").is_some());

    // Remove account "a": open draft moves to account "b" and MUST keep went = true so Send asks.
    ran.app.account_left("a", 1.0);
    let moved = ran.app.composer.draft.as_ref().expect("draft kept on other account");
    assert_eq!(moved.account, "b");
    assert!(moved.went, "draft moved after removing account must keep went=true mark");
    assert!(
        ran.app.composer.outbox.sending_elsewhere("d-open").is_none(),
        "drop_local must clear stale sending_elsewhere entry for removed account"
    );
    let issues = ran.app.composer.check_send(&[]);
    assert!(
        issues.contains(&crate::send_check::Issue::MayHaveBeenSent),
        "Send must ask MayHaveBeenSent on the moved draft, got {issues:?}"
    );

    // Point 2: pressing Send once asks MayHaveBeenSent; pressing Send again sends via send_as_new
    // with went=false (dropping the old draft) instead of letting the engine ask a second time.
    let old_id = ran.app.composer.draft.as_ref().unwrap().id.clone();
    ran.app.composer.outbox.comes_back = true;
    ran.app.composer.asked_from = None;
    ran.app.compose(crate::app::ComposeAct::Send, None);
    assert!(ran.app.composer.draft.is_some(), "first Send asks MayHaveBeenSent");
    ran.app.composer.asked_at = None;
    let _ = ran.app.composer.outbox.take_queue();
    ran.app.compose(crate::app::ComposeAct::Send, None);
    assert!(ran.app.composer.draft.is_none(), "second Send sends it anyway");
    assert!(
        ran.app.composer.outbox.draft(&old_id).is_none(),
        "old went-only draft must be dropped"
    );
    assert!(
        ran.app.composer.outbox.outgoing.iter().any(|o| !o.draft.went),
        "confirmed Send anyway on went-only draft must send via send_as_new with went=false"
    );
}

#[test]
fn closed_draft_planned_elsewhere_adopts_into_outgoing_and_dirty_lists_in_waiting_rows() {
    let mut ran = Ran::new("closed-planned-elsewhere", &[("a", "imap")]);
    // Clean closed draft planned for Monday on iPhone: must drop clean draft, queue ListOutgoing,
    // and adopt into Scheduled when ListOutgoing answers.
    let sched: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": 1_900_000_000_000i64, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-sched", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Monday", "body": "See you Monday" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 21, "account": "a", "state": "scheduled", "due_ms": 1_900_000_000_000i64, "mid": "m21@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("scheduled");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sched.draft.clone())), 400);
    let _ = ran.app.composer.outbox.take_queue();
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sched.clone())), 500);
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 1.0);
    }
    assert!(ran.app.composer.outbox.draft("d-sched").is_none(), "clean closed planned draft leaves drafts");
    let q = ran.app.composer.outbox.take_queue();
    assert!(
        q.iter().any(|(c, _)| matches!(c, inbox_api::Command::ListOutgoing(a) if a == "a")),
        "must ask ListOutgoing again so planned send is adopted"
    );
    ran.app.composer.outbox.answer(crate::compose::Ask::ListOut, Ok(inbox_api::Answer::OutgoingList(vec![sched])), 600);
    assert!(
        ran.app.composer.outbox.outgoing.iter().any(|o| o.engine == Some(21) && matches!(o.state, crate::compose::SendState::Scheduled { .. })),
        "planned send must now be adopted in outgoing (Scheduled)"
    );

    // Closed draft with unconfirmed Mac words planned elsewhere: stays in drafts AND appears in waiting_rows.
    let mut dirty_sched: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": 1_900_000_000_000i64, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-dirty-sched", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Dirty Monday", "body": "Base" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 22, "account": "a", "state": "scheduled", "due_ms": 1_900_000_000_000i64, "mid": "m22@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("dirty sched");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(dirty_sched.draft.clone())), 400);
    let mut local = ran.app.composer.outbox.draft("d-dirty-sched").unwrap().clone();
    local.fields.body = "Base plus Mac edits".into();
    ran.app.composer.outbox.save(&mut local);
    let _ = ran.app.composer.outbox.take_queue();
    dirty_sched.draft.fields.body = "Base".into();
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(dirty_sched)), 500);
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 2.0);
    }
    assert!(ran.app.composer.outbox.draft("d-dirty-sched").is_some(), "dirty closed draft stays");
    assert!(
        ran.app.composer.outbox.waiting_rows().iter().any(|r| r.id == "d-dirty-sched"),
        "dirty closed elsewhere draft must be listed in waiting_rows"
    );
}

#[test]
fn discard_refuses_while_draft_is_sending_or_planned_elsewhere() {
    let mut ran = Ran::new("discard-elsewhere-refused", &[("a", "imap")]);
    let sched: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": 1_900_000_000_000i64, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-open-sched", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Monday", "body": "Words on Mac" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 31, "account": "a", "state": "scheduled", "due_ms": 1_900_000_000_000i64, "mid": "m31@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("sched");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sched.draft.clone())), 400);
    let open = ran.app.composer.outbox.draft("d-open-sched").unwrap().clone();
    ran.app.composer.load(open);
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sched)), 500);

    // Discard while planned elsewhere: must keep draft open, show the Planned line, and not flash "Draft discarded".
    ran.app.compose(crate::app::ComposeAct::Discard, None);
    assert!(ran.app.composer.draft.is_some(), "Discard must not close/discard a draft planned elsewhere");
    assert!(ran.app.composer.outbox.draft("d-open-sched").is_some());
    assert!(
        ran.app.composer.line.as_ref().is_some_and(|(l, _)| l.starts_with("Planned for ")),
        "Discard must show the same Planned line as Send, got {:?}",
        ran.app.composer.line
    );
    assert!(matches!(ran.app.mail.notice(), crate::mail::Notice::None), "must not flash Draft discarded");

    // Same while Sending (held) elsewhere.
    let held: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-open-sched", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Monday", "body": "Words on Mac" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 31, "account": "a", "state": "held", "due_ms": 0, "mid": "m31@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("held");
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(held)), 600);
    ran.app.compose(crate::app::ComposeAct::Discard, None);
    assert!(ran.app.composer.draft.is_some(), "Discard must not close/discard a draft being sent elsewhere");
    assert_eq!(
        ran.app.composer.line.as_ref().map(|(l, _)| l.as_str()),
        Some(crate::words::DRAFT_SENDING_ELSEWHERE)
    );
}

#[test]
fn discard_from_drafts_list_refuses_while_sending_or_planned_elsewhere_and_undo_restores_gone() {
    let mut ran = Ran::new("drafts-list-discard-elsewhere", &[("a", "imap")]);

    // 1. Dirty closed draft planned on iPhone shows in Drafts; deleting from Drafts must be refused,
    //    keep the draft + row, and replace "Draft deleted" with the Planned line.
    let sched: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": 1_900_000_000_000i64, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-list-sched", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Monday plan", "body": "Base" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 51, "account": "a", "state": "scheduled", "due_ms": 1_900_000_000_000i64, "mid": "m51@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("sched");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(sched.draft.clone())), 400);
    let mut local = ran.app.composer.outbox.draft("d-list-sched").unwrap().clone();
    local.fields.body = "Base plus Mac edits".into();
    ran.app.composer.outbox.save(&mut local);
    let _ = ran.app.composer.outbox.take_queue();
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(sched)), 500);
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 1.0);
    }
    let _ = ran.app.mail.answer(crate::mail::Req::DraftRows { account: None }, Ok(inbox_api::Answer::DraftRows(vec![])), 1.5);
    let idx = ran.app.mail.draft_rows().iter().position(|r| r.id == "d-list-sched").expect("row in Drafts");
    let fx = ran.app.mail.step(crate::mail::Event::DeleteDraftRow(idx), 2.0);
    ran.app.run(fx, None);
    assert!(ran.app.composer.outbox.draft("d-list-sched").is_some(), "Drafts list discard must refuse planned draft");
    assert!(
        ran.app.mail.draft_rows().iter().any(|r| r.id == "d-list-sched"),
        "refused Drafts list discard must restore the row in Drafts"
    );
    assert!(
        matches!(ran.app.mail.notice(), crate::mail::Notice::Shown { text, .. } if text.starts_with("Planned for ")),
        "refused Drafts list discard must show the Planned line, got {:?}",
        ran.app.mail.notice()
    );

    // 2. Dirty closed Gone draft deleted from Drafts list and undone: words return immediately!
    let gone: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-list-gone", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Already went", "body": "Sent" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 52, "account": "a", "state": "accepted", "due_ms": 0, "mid": "m52@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": true
    }))
    .expect("gone");
    ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(gone.draft.clone())), 400);
    let mut local2 = ran.app.composer.outbox.draft("d-list-gone").unwrap().clone();
    local2.fields.body = "Extra notes to keep after undo".into();
    ran.app.composer.outbox.save(&mut local2);
    let _ = ran.app.composer.outbox.take_queue();
    ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(gone)), 500);
    for h in ran.app.composer.outbox.take_happened() {
        ran.app.happened(h, 3.0);
    }
    let _ = ran.app.mail.answer(crate::mail::Req::DraftRows { account: None }, Ok(inbox_api::Answer::DraftRows(vec![])), 3.5);
    let idx2 = ran.app.mail.draft_rows().iter().position(|r| r.id == "d-list-gone").expect("gone dirty row in Drafts");
    let fx = ran.app.mail.step(crate::mail::Event::DeleteDraftRow(idx2), 4.0);
    ran.app.run(fx, None);
    assert!(ran.app.composer.outbox.draft("d-list-gone").is_none());
    let _ = ran.app.composer.outbox.take_queue();
    let fx = ran.app.mail.step(crate::mail::Event::Undo, 5.0);
    ran.app.run(fx, None);
    assert_eq!(
        ran.app.composer.outbox.draft("d-list-gone").map(|d| d.fields.body.as_str()),
        Some("Extra notes to keep after undo"),
        "Undo after discarding a dirty Gone draft from Drafts must restore words immediately"
    );
    assert!(
        !ran.app.composer.outbox.take_queue().iter().any(|(c, _)| matches!(c, inbox_api::Command::UndoDiscardDraft { .. })),
        "local-only undo must not send UndoDiscardDraft"
    );
}

#[test]
fn removing_account_preserves_closed_elsewhere_scheduled_edits_and_names_maybe() {
    let mut ran = Ran::new("remove-elsewhere-closed", &[("a", "imap"), ("b", "imap")]);
    let sched: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": 1_900_000_000_000i64, "released_ms": null, "remote_entry": null,
        "failure": null, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-closed-sched", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Planned note", "body": "Base" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 61, "account": "a", "state": "scheduled", "due_ms": 1_900_000_000_000i64, "mid": "m61@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("sched");
    let maybe: inbox_api::Outgoing = serde_json::from_value(serde_json::json!({
        "waiting": null, "progress": null, "scheduled_ms": null, "released_ms": null, "remote_entry": null,
        "failure": { "MaybeSentElsewhere": { "entry": null } }, "conversation": null,
        "draft": {
            "server": "Local", "other_version": null, "quote": "", "from": "me@a.test", "id": "d-closed-maybe", "account": "a",
            "revision": 1, "mode": "New",
            "fields": { "to": ["tom@example.test"], "cc": [], "bcc": [], "subject": "Doubtful email", "body": "Base" },
            "thread": null, "parent_id": null, "refs": [], "attachments": []
        },
        "sender": "me@a.test", "id": 62, "account": "a", "state": "rejected", "due_ms": 0, "mid": "m62@example.test",
        "filing": "none", "check_to": null, "reply": false, "confirmed": false
    }))
    .expect("maybe");

    for (s, extra) in [(&sched, "Base plus local Mac edits"), (&maybe, "Base plus maybe edits")] {
        ran.app.composer.outbox.answer(crate::compose::Ask::Get, Ok(inbox_api::Answer::Draft(s.draft.clone())), 400);
        let mut local = ran.app.composer.outbox.draft(&s.draft.id).unwrap().clone();
        local.fields.body = extra.into();
        ran.app.composer.outbox.save(&mut local);
        let _ = ran.app.composer.outbox.take_queue();
        ran.app.composer.outbox.answer(crate::compose::Ask::Adopt, Ok(inbox_api::Answer::Submission(s.clone())), 500);
        for h in ran.app.composer.outbox.take_happened() {
            ran.app.happened(h, 1.0);
        }
    }

    let mut unsure = ran.app.composer.outbox.unsure_of("a");
    unsure.sort();
    assert_eq!(unsure, vec!["Doubtful email", "Planned note"]);
    ran.app.account_left("a", 2.0);
    let kept_sched = ran
        .app
        .composer
        .outbox
        .drafts()
        .iter()
        .find(|d| d.account == "b" && d.fields.body == "Base plus local Mac edits")
        .expect("elsewhere-scheduled");
    assert!(!kept_sched.went, "future scheduled draft deleted with account must not falsely count as went");
    let kept_maybe = ran
        .app
        .composer
        .outbox
        .drafts()
        .iter()
        .find(|d| d.account == "b" && d.fields.body == "Base plus maybe edits")
        .expect("elsewhere-maybe");
    assert!(kept_maybe.went, "elsewhere-maybe draft moved to b must carry went=true");
    assert!(
        matches!(ran.app.mail.notice(), crate::mail::Notice::Shown { text, .. }
            if text.contains("“Doubtful email” may already have been sent.") && !text.contains("Planned note") && !text.contains("2 emails")),
        "account_removed notice must name only the in-doubt draft, not the future scheduled one, got {:?}",
        ran.app.mail.notice()
    );
}
