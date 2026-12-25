//! Which changes on a Gmail account over IMAP may go as one set (Store::next_set).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use super::*;
use inbox_source as s;
use std::{collections::BTreeSet, path::PathBuf};

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}
const GMAIL: &str = "IMAP4rev1 UIDPLUS MOVE X-GM-EXT-1";
const NONE: BTreeSet<i64> = BTreeSet::new();
const NOW: i64 = 1_800_000_000_000;

fn store(name: &str) -> (Profile, Store) {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Profile(std::env::temp_dir().join(format!("inbox-sets-{name}-{}-{stamp}", std::process::id())));
    let mut st = Store::create(&dir.0, None, true).expect("create");
    st.init_credentials().expect("credentials");
    st.init_google().expect("google");
    st.init_outbox().expect("outbox");
    st.init_submissions().expect("submissions");
    st.init_attachments().expect("attachments");
    st.init_search().expect("search");
    st.init_wishlist().expect("wishlist");
    st.init_local_journal().expect("journal");
    st.enable_projection(0).expect("projection");
    (dir, st)
}
fn folder(a: &str, name: &str) -> String {
    format!("{a}:box:{name}")
}
/// An account that may be changed. `n` mails in the inbox, m1 the newest.
fn account(st: &mut Store, a: &str, caps: &str, n: u32) {
    let gmail = caps.contains("X-GM-EXT-1");
    let roles = [("in", s::Role::Inbox), ("all", s::Role::Archive), ("trash", s::Role::Trash), ("spam", s::Role::Junk), ("work", s::Role::Custom)];
    let d = s::Discovery {
        account: a.into(),
        name: a.into(),
        source_kind: "imap".into(),
        identity: s::Actor { name: "Ana".into(), endpoint: Some("ana@mail.test".into()) },
        mark_hue: 180.0,
        filing: if gmail { s::Filing::Labels } else { s::Filing::Folders },
        collections: roles.iter().map(|(n, role)| s::Collection { key: folder(a, n), name: (*n).into(), role: *role }).collect(),
        capabilities: vec![],
        stream: folder(a, "in"),
        label_colors: vec![],
    };
    let c = crate::ImapAccount {
        name: a.into(),
        display: a.into(),
        host: "127.0.0.1".into(),
        port: 993,
        tls: "implicit".into(),
        user: "ana@mail.test".into(),
        ca: None,
        credential: format!("credential-{a}"),
        file: true,
        caps: caps.into(),
        oauth: None,
        writes: true,
        imap_public: false,
        smtp_public: false,
    };
    st.add_imap(&c, &d).expect("account");
    let boxes: Vec<WritableFolder> = roles.iter().map(|(n, _)| WritableFolder { id: folder(a, n), read: true, star: true }).collect();
    st.set_write_folders(a, Some(&folder(a, "all")), Some(&folder(a, "trash")), &boxes).expect("rights");
    for i in 1..=n {
        add(st, a, gmail, i, "in");
    }
}
fn entry(a: &str, gmail: bool, i: u32) -> String {
    if gmail { format!("{a}:gm:{i}") } else { format!("{}:7:{i}", folder(a, "in")) }
}
fn add(st: &mut Store, a: &str, gmail: bool, i: u32, place: &str) {
    let key = entry(a, gmail, i);
    let mut changes = vec![
        s::Change::Conversation(s::Conversation { key: format!("{a}:t{i}"), title: format!("Note {i}"), last_ms: NOW - i64::from(i), category: String::new(), team: false }),
        s::Change::Entry(s::Entry {
            size_estimate: None,
            key: key.clone(),
            conversation: format!("{a}:t{i}"),
            author: s::Actor { name: "Bo".into(), endpoint: Some("bo@people.test".into()) },
            to: vec![],
            cc: vec![],
            date_ms: NOW - i64::from(i),
            preview: String::new(),
            unread: true,
            starred: false,
            collections: vec![folder(a, place)],
            parts: vec![],
            quoted: None,
            invite: None,
        }),
    ];
    if gmail {
        // In the inbox a mail has a number there and one in All Mail; in Trash only one there.
        let homes: &[(&str, u32)] = match place {
            "in" => &[("in", 1000), ("all", 0)],
            "work" => &[("work", 2000), ("all", 0)],
            other => &[(other, 0)],
        };
        for (home, from) in homes {
            changes.push(s::Change::ImapLocation { location: format!("{}:7:{}", folder(a, home), from + i), entry: key.clone(), folder: folder(a, home) });
        }
    }
    st.ingest_target(a, changes).expect("mail");
}
fn queue(st: &mut Store, a: &str, gmail: bool, mails: &[u32], act: &MailAction) -> i64 {
    let targets: Vec<(String, Vec<String>)> = mails.iter().map(|i| (format!("{a}:t{i}"), vec![entry(a, gmail, *i)])).collect();
    st.queue_mail_many(a, &targets, act, NOW).expect("queued").expect("something to do")
}
/// The next set: its messages and where they are.
fn next(st: &Store, a: &str) -> Vec<(String, String)> {
    st.next_set(a, 1000, &NONE).unwrap().expect("a Gmail account").into_iter().map(|(j, at)| (j.entry, at)).collect()
}
fn finish(st: &mut Store, op: i64) {
    let jobs = st.receipt(op).unwrap();
    st.finish_batch(&jobs, "applied", None).unwrap();
}

#[test]
fn done_on_many_mails_is_one_set_where_it_was_one_job_each() {
    let (_dir, mut st) = store("done");
    account(&mut st, "ana", GMAIL, 12);
    // Another account, whose mails have the same numbers.
    account(&mut st, "bob", GMAIL, 12);
    queue(&mut st, "bob", true, &[1, 2, 3], &MailAction::Archive);
    let op = queue(&mut st, "ana", true, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], &MailAction::Archive);
    // By the rule there was, a label change goes by itself.
    assert!(st.next_batch("ana", 1000).unwrap().is_empty());
    let want: Vec<(String, String)> = (1..=10).map(|i| (format!("ana:gm:{i}"), format!("ana:box:all:7:{i}"))).collect();
    assert_eq!(next(&st, "ana"), want);
    assert_eq!(next(&st, "bob").len(), 3);
    // Its undo is a set too, and so is what is left of one that is half done.
    let jobs = st.receipt(op).unwrap();
    st.finish_batch(&jobs[..4], "applied", None).unwrap();
    assert_eq!(next(&st, "ana"), want[4..]);
    let undo = st.undo_mail(op, NOW).unwrap().expect("something to undo");
    let mut back = next(&st, "ana");
    back.sort();
    assert_eq!(back, want[..4]);
    assert!(st.receipt(op).unwrap()[4..].iter().all(|j| j.state == "canceled"));
    finish(&mut st, undo);
    assert!(next(&st, "ana").is_empty());
}
#[test]
fn read_and_star_are_sets_and_one_change_at_a_time_for_a_mail() {
    let (_dir, mut st) = store("two");
    account(&mut st, "ana", GMAIL, 5);
    let read = queue(&mut st, "ana", true, &[1, 2, 3], &MailAction::Read(true));
    let star = queue(&mut st, "ana", true, &[2, 3, 4, 5], &MailAction::Star(true));
    let done = queue(&mut st, "ana", true, &[1, 2, 3, 4, 5], &MailAction::Archive);
    assert_eq!(next(&st, "ana").len(), 3);
    finish(&mut st, read);
    assert_eq!(next(&st, "ana").len(), 4);
    finish(&mut st, star);
    // Two different changes to the same mail: the second only after the first.
    assert_eq!(next(&st, "ana").len(), 5);
    let again = queue(&mut st, "ana", true, &[1, 2, 3], &MailAction::Label { collection: folder("ana", "in"), apply: true });
    assert_eq!(next(&st, "ana").len(), 5);
    let claimed = st.claim_batch(&st.receipt(done).unwrap()).unwrap();
    assert_eq!(claimed.len(), 5);
    assert!(next(&st, "ana").is_empty());
    assert!(st.put_back(&[(claimed[0].id, "queued"), (claimed[1].id, "uncertain")]).unwrap().is_empty());
    assert_eq!(next(&st, "ana").len(), 2);
    st.finish_batch(&claimed, "applied", None).unwrap();
    assert_eq!(next(&st, "ana").len(), 3);
    finish(&mut st, again);
}
/// Undone while it was being sent: never queued again, and back in doubt only as before.
#[test]
fn what_was_undone_meanwhile_is_not_queued_again() {
    let (_dir, mut st) = store("undone");
    account(&mut st, "ana", GMAIL, 3);
    let done = queue(&mut st, "ana", true, &[1, 2, 3], &MailAction::Archive);
    let claimed = st.claim_batch(&st.receipt(done).unwrap()).unwrap();
    let undo = st.undo_mail(done, NOW).unwrap().unwrap();
    let kept = st.put_back(&[(claimed[0].id, "queued"), (claimed[1].id, "queued"), (claimed[2].id, "uncertain")]).unwrap();
    assert_eq!(kept, [claimed[0].id, claimed[1].id].into());
    let states = |st: &Store, op| st.receipt(op).unwrap().into_iter().map(|j| (j.entry, j.state)).collect::<std::collections::BTreeMap<_, _>>();
    let of = |st: &Store, op, j: &Job| states(st, op)[&j.entry].clone();
    assert_eq!(of(&st, done, &claimed[0]), "sending", "until it is settled");
    st.finish_batch(&claimed[..2], "canceled", None).unwrap();
    for j in &claimed[..2] {
        assert_eq!((of(&st, done, j), of(&st, undo, j)), ("canceled".into(), "canceled".into()));
    }
    // This one may have been made: it is looked at first.
    assert_eq!((of(&st, done, &claimed[2]), of(&st, undo, &claimed[2])), ("uncertain".into(), "waiting".into()));
    assert!(st.next_write("ana", 0).unwrap().is_some_and(|j| j.id == claimed[2].id && j.undo_requested));
    // And stays so, whoever still takes it for claimed.
    assert!(st.put_back(&[(claimed[2].id, "queued")]).unwrap().is_empty());
    assert_eq!((of(&st, done, &claimed[2]), of(&st, undo, &claimed[2])), ("uncertain".into(), "waiting".into()));
}
#[test]
fn trash_spam_and_mail_nobody_has_seen_in_all_mail_go_by_themselves() {
    let (_dir, mut st) = store("alone");
    account(&mut st, "ana", GMAIL, 9);
    for (i, act) in [(1, MailAction::Trash), (4, MailAction::Spam(true))] {
        let op = queue(&mut st, "ana", true, &[i, i + 1, i + 2], &act);
        assert!(next(&st, "ana").is_empty(), "{act:?}");
        finish(&mut st, op);
        let undo = st.undo_mail(op, NOW).unwrap().unwrap();
        assert!(next(&st, "ana").is_empty(), "undo of {act:?}");
        finish(&mut st, undo);
    }
    // In Trash: a read mark is the mail's own there too, a label isn't put on in a set.
    for i in 20..=22 {
        add(&mut st, "ana", true, i, "trash");
    }
    let op = queue(&mut st, "ana", true, &[20, 21, 22], &MailAction::Read(true));
    assert_eq!(next(&st, "ana")[0].1, "ana:box:trash:7:20");
    finish(&mut st, op);
    let op = queue(&mut st, "ana", true, &[20, 21, 22], &MailAction::Label { collection: folder("ana", "work"), apply: true });
    assert!(next(&st, "ana").is_empty());
    finish(&mut st, op);
    // Not yet seen in All Mail (the first download isn't there yet).
    st.ingest_target("ana", vec![s::Change::ForgetImapLocation("ana:box:all:7:8".into())]).unwrap();
    queue(&mut st, "ana", true, &[7, 8, 9], &MailAction::Archive);
    let set = st.next_set("ana", 1000, &NONE).unwrap().unwrap();
    assert_eq!(set.iter().map(|(j, _)| j.entry.as_str()).collect::<Vec<_>>(), ["ana:gm:7", "ana:gm:9"]);
    // What was found to need it goes by itself, and holds up nothing but its own turn.
    let first = BTreeSet::from([set[0].0.id]);
    assert!(st.next_set("ana", 1000, &first).unwrap().unwrap().is_empty());
    let second = BTreeSet::from([set[1].0.id]);
    assert_eq!(st.next_set("ana", 1000, &second).unwrap().unwrap().len(), 1);
}
/// From one label to another is two commands, and its undo too. One label put on or taken off is one.
#[test]
fn a_move_between_labels_goes_by_itself() {
    let (_dir, mut st) = store("moves");
    account(&mut st, "ana", GMAIL, 4);
    let work = || folder("ana", "work");
    let op = queue(&mut st, "ana", true, &[1, 2, 3, 4], &MailAction::Move { collection: work() });
    assert!(next(&st, "ana").is_empty());
    finish(&mut st, op);
    let undo = st.undo_mail(op, NOW).unwrap().unwrap();
    assert!(next(&st, "ana").is_empty(), "its undo");
    finish(&mut st, undo);
    // Four more, which have the label.
    for i in 5..=8 {
        add(&mut st, "ana", true, i, "work");
    }
    for (act, mails) in [
        (MailAction::Label { collection: work(), apply: true }, [1, 2, 3, 4]),
        (MailAction::Label { collection: work(), apply: false }, [5, 6, 7, 8]),
        (MailAction::Archive, [1, 2, 3, 4]),
    ] {
        let op = queue(&mut st, "ana", true, &mails, &act);
        assert_eq!(next(&st, "ana").len(), 4, "{act:?}");
        finish(&mut st, op);
        let undo = st.undo_mail(op, NOW).unwrap().unwrap();
        assert_eq!(next(&st, "ana").len(), 4, "undo of {act:?}");
        finish(&mut st, undo);
    }
}
#[test]
fn another_imap_account_is_batched_as_before() {
    let (_dir, mut st) = store("plain");
    account(&mut st, "ana", "IMAP4rev1 UIDPLUS MOVE", 6);
    let done = queue(&mut st, "ana", false, &[1, 2, 3, 4, 5], &MailAction::Archive);
    assert!(st.next_set("ana", 1000, &NONE).unwrap().is_none());
    let batch = st.next_batch("ana", 1000).unwrap();
    assert_eq!(batch.iter().map(|j| (j.verb.as_str(), j.op)).collect::<Vec<_>>(), [("move", done); 5]);
    assert_eq!(st.next_batch("ana", 3).unwrap().len(), 3);
}
