//! The empty inbox while a first download ends. The directory and the sync's own notices each say
//! it's over, in either order: whichever comes first, the list says it's syncing until it has been
//! read again, and only an inbox that is really empty then is Inbox zero.

use super::*;
use inbox_api::BackfillState;

fn directory(backfill: BackfillState, sync: SyncState) -> Answer {
    let remote = inbox_api::Authority::Remote;
    let over = backfill == BackfillState::Complete;
    Answer::Directory(inbox_api::DirectoryPage {
        repairing: false,
        needs_you: Vec::new(),
        network: inbox_api::NetworkPath::default(),
        download_anyway: false, leaves_replies: true,
        disk_full: false,
        damaged: false,
        repaired: None,
        failed_sign_in: None,
        revision: 1,
        accounts: vec![inbox_api::Account {
            step_check: None,
            send_limit: None,
            trouble: None,
            google_client: None,
            google_built_in: false,
            microsoft_registration: None,
            server: None,
            client_adoption: None,
            old_grant: None,
            inventory: inbox_api::Inventory::default(),
            repair: inbox_api::RepairStatus::default(),
            identities: Vec::new(),
            identity_facts: Vec::new(),
            write_rights: inbox_api::WriteRights::default(),
            backfill,
            last_checked_ms: Some(1),
            info: inbox_api::AccountInfo { id: "a".into(), name: "a".into(), kind: "imap".into(), owner: "Me".into(), address: Some("me@example.com".into()), hue: 0.0, filing: "folder".into() },
            rights: inbox_api::Capabilities { can_send: true, open: true, mark: remote, star: remote, archive: remote, trash: remote, remote_writes: true, server: Vec::new() },
            sync,
            last_synced_ms: over.then_some(1),
            prefetch: inbox_api::PrefetchStatus::default(),
            pending_changes: 0,
        }],
        boxes: Vec::new(),
        unified: Vec::new(),
        inbox: inbox_api::Count { total: 0, unread: 0 },
        provider_inbox: None,
        provider_starred: None,
        starred: inbox_api::Count { total: 0, unread: 0 },
    })
}

/// An empty inbox read once, its account in its first download.
fn downloading() -> Mail {
    let mut m = Mail::new(Settings::default(), LocalClock::new(1_700_000_000_000, 0), &std::collections::HashMap::new());
    m.engine_ready();
    says(&mut m, BackfillState::Partial, SyncState::Syncing { pages: 1 });
    read(&mut m);
    m.sync("a", SyncState::Syncing { pages: 1 }, &Delta { added: 40, ..Delta::default() });
    assert!(syncing(&m));
    m
}

fn says(m: &mut Mail, backfill: BackfillState, sync: SyncState) {
    let _ = m.answer(Req::Directory, Ok(directory(backfill, sync)), 0.0);
}

/// The list is read again and is still empty.
fn read(m: &mut Mail) {
    lands(m, List::default());
}

fn lands(m: &mut Mail, list: List) {
    m.load = None;
    m.reload_due = None;
    m.land(List { revision: m.latest.max(1), ..list }, true, &mut Effects::new());
}

/// The list read again, still empty, with its mail long filed.
fn read_settled(m: &mut Mail) {
    read(m);
    assert!(syncing(m), "its mail may still be being filed");
    let due = m.reload_due.expect("it's read again once it has been quiet");
    m.last_now = due;
    read(m);
}

/// What the empty list goes by (parts/list.rs): with no line of its own it's Inbox zero.
fn syncing(m: &Mail) -> bool {
    m.first_coming_note().or_else(|| m.directory().empty_note(m.band_scope(), m.clock())).is_some()
}

/// The server won't open the inbox: a try every little while, and no first download that ends. The
/// list says so, with a way to try again, and goes on saying it while a try runs.
#[test]
fn a_closed_inbox_isnt_syncing() {
    let mut m = downloading();
    assert_eq!(m.stopped_note(), None, "it is on its way");
    let since = m.clock().now_ms;
    for sync in [SyncState::Retry { cause: Fault::Invalid, delay: std::time::Duration::from_secs(60) }, SyncState::Syncing { pages: 3 }] {
        let Answer::Directory(mut page) = directory(BackfillState::Partial, sync.clone()) else { unreachable!() };
        page.boxes = vec![inbox_api::BoxInfo {
            account: "a".into(), id: "a:box:INBOX".into(), name: "INBOX".into(), role: "inbox".into(), count: inbox_api::Count { total: 0, unread: 0 },
            parent: None, leaf: "INBOX".into(), depth: 0, hidden: false, backfill: inbox_api::BoxBackfill::Unknown, refused: true, assigned: false, suggested_role: None,
            color: None, provider: None, provider_unit: None,
        }];
        let failing = matches!(sync, SyncState::Retry { .. });
        page.accounts[0].trouble = failing.then_some(inbox_api::Trouble { kind: inbox_api::TroubleKind::ServerRefusing, since_ms: since, attempts: 1, next_attempt_ms: None, reason: None });
        let _ = m.answer(Req::Directory, Ok(Answer::Directory(page)), 0.0);
        assert_eq!(m.stopped_note(), Some((crate::words::inbox_refused("a"), UndoRef::Retry("a".into()))), "{sync:?}");
    }
    // It opens: on its way again.
    says(&mut m, BackfillState::Partial, SyncState::Syncing { pages: 1 });
    assert_eq!(m.stopped_note(), None);
    assert!(syncing(&m));
}

/// A first download that fails: a try or two says nothing, a lasting failure says what is wrong.
#[test]
fn a_first_download_that_keeps_failing_says_why() {
    let mut m = downloading();
    for (minutes, told) in [(0, false), (1, false), (3, true)] {
        let Answer::Directory(mut page) = directory(BackfillState::Partial, SyncState::Retry { cause: Fault::Offline, delay: std::time::Duration::from_secs(60) }) else { unreachable!() };
        page.accounts[0].trouble = Some(inbox_api::Trouble { kind: inbox_api::TroubleKind::Unavailable, since_ms: m.clock().now_ms - minutes * 60_000, attempts: 1, next_attempt_ms: None, reason: Some("serverUnreachable") });
        let _ = m.answer(Req::Directory, Ok(Answer::Directory(page)), 0.0);
        assert_eq!(m.stopped_note().is_some_and(|(words, act)| words.starts_with("Can't reach ") && act == UndoRef::Retry("a".into())), told, "after {minutes} minutes: {:?}", m.stopped_note());
    }
}

/// The tests' own `as_if_real` and `as_if_filing` hold when a directory comes after them: on a busy
/// computer the demo's came late, and the test went on with made-up mail.
#[test]
fn what_a_test_makes_of_the_accounts_outlasts_a_late_directory() {
    let mut m = downloading();
    let demo = || {
        let Answer::Directory(mut page) = directory(BackfillState::Partial, SyncState::Syncing { pages: 1 }) else { unreachable!() };
        page.accounts[0].info.kind = "synthetic".into();
        page.accounts[0].rights.can_send = false;
        Ok(Answer::Directory(page))
    };
    let _ = m.answer(Req::Directory, demo(), 0.0);
    assert_eq!(m.directory().accounts[0].info.kind, "synthetic");
    for can in [true, false] {
        m.as_if_filing(can);
        let _ = m.answer(Req::Directory, demo(), 1.0);
        let a = &m.directory().accounts[0];
        assert_eq!((a.info.kind.as_str(), a.rights.can_send, a.write_rights.archive.is_some()), ("imap", true, can));
    }
}

#[test]
fn the_directory_says_its_over_before_the_sync_does() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Syncing { pages: 8 });
    assert!(syncing(&m), "its sync still runs");
    read(&mut m);
    assert!(syncing(&m), "a list read while its sync runs isn't the last word");
    // Its last pages were counted before: this notice brings nothing new.
    m.sync("a", SyncState::Idle, &Delta::default());
    assert!(syncing(&m), "the list hasn't been read since");
    assert!(m.reload_due.is_some(), "and it is read now");
    read_settled(&mut m);
    assert!(!syncing(&m), "read, and really empty: Inbox zero");
}

#[test]
fn the_directory_says_the_sync_ended_before_its_notice_comes() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    assert!(syncing(&m), "the list hasn't been read since");
    assert!(m.reload_due.is_some(), "and it is read now");
    read_settled(&mut m);
    assert!(!syncing(&m));
}

#[test]
fn the_sync_ends_before_the_directory_says_so() {
    let mut m = downloading();
    m.sync("a", SyncState::Idle, &Delta { added: 40, ..Delta::default() });
    assert!(syncing(&m));
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    assert!(syncing(&m), "the list hasn't been read since");
    read_settled(&mut m);
    assert!(!syncing(&m));
}

#[test]
fn a_first_download_that_stops_doesnt_say_syncing_for_good() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Syncing { pages: 8 });
    m.sync("a", SyncState::SignInNeeded, &Delta::default());
    assert!(m.reload_due.is_some());
    read_settled(&mut m);
    assert!(m.first_coming.is_none());
}

#[test]
fn mail_still_being_filed_keeps_the_inbox_syncing_but_not_for_good() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    let mut waited = 0.0;
    // Something is filed elsewhere every half second, for as long as it likes.
    while syncing(&m) {
        m.latest += 1;
        read(&mut m);
        m.last_now += 0.5;
        waited += 0.5;
        assert!(waited < 60.0, "the wait ends");
    }
    assert!((FIRST_SETTLE..FIRST_SETTLE + 1.0).contains(&waited), "waited {waited}");
}

#[test]
fn rows_that_filing_moves_on_dont_end_the_wait() {
    let mut m = downloading();
    lands(&mut m, List { total: 8, ..List::default() });
    says(&mut m, BackfillState::Complete, SyncState::Syncing { pages: 8 });
    m.sync("a", SyncState::Idle, &Delta { added: 40, ..Delta::default() });
    m.latest += 1;
    read(&mut m);
    assert!(syncing(&m), "filed elsewhere, and the rest is still to come");
    read_settled(&mut m);
    assert!(!syncing(&m));
}

#[test]
fn an_inbox_emptied_later_is_inbox_zero_at_once() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    lands(&mut m, List { total: 8, ..List::default() });
    // Nothing lands for a while; then the person clears it.
    m.last_now += 600.0;
    m.list = List::default();
    assert!(!syncing(&m));
}

#[test]
fn mail_a_later_sync_files_elsewhere_leaves_inbox_zero() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    read_settled(&mut m);
    assert!(!syncing(&m));
    m.last_now += 600.0;
    m.sync("a", SyncState::Syncing { pages: 1 }, &Delta::default());
    m.sync("a", SyncState::Idle, &Delta { added: 1, ..Delta::default() });
    read(&mut m);
    assert!(!syncing(&m), "read once: a newsletter came, and Inbox zero still holds");
}

/// The read that ends the wait finds the same empty list as the one before it, and a read that
/// changes nothing isn't drawn (`Mail::sight`): the window would say it's syncing for good.
#[test]
fn the_end_of_the_wait_is_drawn() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    read(&mut m);
    m.last_now = m.reload_due.expect("it's read again once it has been quiet");
    let before = m.sight();
    read(&mut m);
    assert!(!syncing(&m));
    assert!(m.sight() != before, "Inbox zero is on screen");
}

/// So is one that lands late (a busy engine, a Mac that slept), when the clock has already called
/// the wait over but nothing has been drawn since.
#[test]
fn a_last_read_that_lands_late_is_drawn() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    read(&mut m);
    m.last_now += FIRST_SETTLE + FIRST_QUIET + 1.0;
    let before = m.sight();
    read(&mut m);
    assert!(!syncing(&m));
    assert!(m.sight() != before, "Inbox zero is on screen");
}

/// A read that fails says nothing of the inbox: it's read again until one lands, and that one ends
/// the wait, however late.
#[test]
fn a_read_that_fails_is_made_again() {
    let mut m = downloading();
    says(&mut m, BackfillState::Complete, SyncState::Idle);
    read(&mut m);
    for _ in 0..5 {
        m.last_now = m.reload_due.expect("it's read again") + 0.1;
        let ask = m.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("the list is asked for");
        let now = m.last_now;
        let _ = m.answer(ask, Err(Fault::Storage), now);
        assert!(m.reload_wake().is_some_and(|t| t > now), "and not at once, over and over");
    }
    m.last_now = m.reload_due.expect("it's read again");
    let before = m.sight();
    read(&mut m);
    assert!(!syncing(&m));
    assert!(m.sight() != before, "Inbox zero is on screen");
}
