#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Whether an invitation still waits for an answer: Accept once went to the organiser of an event three
//! weeks past, from its row.

use inbox_source as s;
use inbox_store::{Store, invites::InviteFact};

const A: &str = "alpha";
const INBOX: &str = "alpha:inbox";
const NOW: i64 = 1_798_000_000_000;
const HOUR: i64 = 3_600_000;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn mailbox(dir: &Dir, mails: &[(&str, &str, i64)]) -> Store {
    let mut st = Store::create(&dir.0, None, true).unwrap();
    st.init_credentials().unwrap();
    st.init_google().unwrap();
    st.init_outbox().unwrap();
    st.init_submissions().unwrap();
    st.init_attachments().unwrap();
    st.init_search().unwrap();
    st.enable_projection(0).unwrap();
    st.register(&s::Discovery {
        account: A.into(),
        name: "Alpha".into(),
        source_kind: "synthetic".into(),
        identity: s::Actor { name: "Alpha".into(), endpoint: Some("alpha@example.test".into()) },
        mark_hue: 0.5,
        filing: s::Filing::Labels,
        capabilities: vec![],
        stream: "test".into(),
        collections: vec![s::Collection { key: INBOX.into(), name: "Inbox".into(), role: s::Role::Inbox }],
        label_colors: vec![],
    })
    .unwrap();
    let mut changes = vec![];
    for (key, thread, date_ms) in mails {
        changes.push(s::Change::Conversation(s::Conversation { key: (*thread).into(), title: "Kick-off".into(), last_ms: *date_ms, category: String::new(), team: false }));
        changes.push(s::Change::Entry(s::Entry {
            size_estimate: None,
            key: (*key).into(),
            conversation: (*thread).into(),
            author: s::Actor { name: "Ben".into(), endpoint: Some("ben@example.com".into()) },
            to: vec![],
            cc: vec![],
            date_ms: *date_ms,
            preview: "Hello".into(),
            unread: false,
            starred: false,
            collections: vec![INBOX.into()],
            parts: vec![],
            quoted: None,
            invite: None,
        }));
    }
    st.ingest_page(A, "test", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).unwrap();
    st
}

fn event(sequence: i64) -> InviteFact {
    InviteFact { uid: "kick@x".into(), sequence, organizer: "Ben@example.com".into(), asks: true, end_ms: Some(NOW + HOUR), ..InviteFact::default() }
}

#[test]
fn an_invitation_waits_only_while_there_is_something_to_answer() {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-invites-{}", inbox_mail::new_id())));
    let st = mailbox(&dir, &[("ask", "t1", NOW - 5 * HOUR), ("off", "t2", NOW - HOUR), ("dana", "t3", NOW), ("plain", "t4", NOW)]);
    // Not read yet: nobody knows.
    assert_eq!(st.invitation_open(A, "ask", NOW).unwrap(), None);
    st.remember_invites(A, "ask", &[event(0)]).unwrap();
    assert_eq!(st.invitation_open(A, "ask", NOW).unwrap(), Some(true));
    // Over.
    assert_eq!(st.next_invite_end(NOW).unwrap(), Some(NOW + HOUR));
    assert_eq!(st.invitation_open(A, "ask", NOW + 2 * HOUR).unwrap(), Some(false));
    // For somebody else, and a file that holds no event.
    st.remember_invites(A, "dana", &[InviteFact { uid: "other@x".into(), asks: false, ..event(0) }]).unwrap();
    st.remember_invites(A, "plain", &[]).unwrap();
    assert_eq!(st.invitation_open(A, "dana", NOW).unwrap(), Some(false));
    assert_eq!(st.invitation_open(A, "plain", NOW).unwrap(), Some(false));
    // Called off in a mail and a conversation of its own, by somebody else first.
    st.remember_invites(A, "off", &[InviteFact { asks: false, off: true, organizer: "mallory@example.net".into(), ..event(1) }]).unwrap();
    assert_eq!(st.invitation_open(A, "ask", NOW).unwrap(), Some(true));
    st.remember_invites(A, "off", &[InviteFact { asks: false, off: true, ..event(1) }]).unwrap();
    assert_eq!(st.invitation_open(A, "ask", NOW).unwrap(), Some(false));
    assert!(st.called_off_since(A, "ask", "kick@x", "").unwrap() && st.invitation_replaced(A, "ask", "kick@x", "").unwrap());
    assert_eq!(st.same_event(A, "off").unwrap(), ["t1"]);
    drop(st);
    let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
    // From Spam nothing is called off, whoever it says it is from; nor from Trash, thrown away unread.
    let open_while = |role: &str, unread: bool| {
        db.execute("UPDATE collections SET role=?1 WHERE id='alpha:inbox'", [role]).unwrap();
        db.execute("UPDATE entries SET unread=?1 WHERE id='off'", [unread]).unwrap();
        Store::open(&dir.0, false).unwrap().invitation_open(A, "ask", NOW).unwrap()
    };
    assert_eq!(open_while("junk", false), Some(true));
    assert_eq!(open_while("trash", true), Some(true));
    assert_eq!(open_while("trash", false), Some(false), "read, and then thrown away");
    assert_eq!(open_while("inbox", true), Some(false));
    // The same file from a stranger, who only knows the event: it calls nothing off.
    db.execute("UPDATE entries SET endpoint='mallory@example.net' WHERE id='off'", []).unwrap();
    drop(db);
    let st = Store::open(&dir.0, false).unwrap();
    assert_eq!(st.invitation_open(A, "ask", NOW).unwrap(), Some(true));
    assert!(!st.called_off_since(A, "ask", "kick@x", "").unwrap() && !st.invitation_replaced(A, "ask", "kick@x", "").unwrap());
}

#[test]
fn an_event_that_ends_is_told_once() {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-invites-{}", inbox_mail::new_id())));
    let st = mailbox(&dir, &[("ask", "t1", NOW - 5 * HOUR)]);
    assert_eq!(st.invites_ended(NOW).unwrap(), []);
    st.remember_invites(A, "ask", &[event(0)]).unwrap();
    assert_eq!(st.invites_ended(NOW).unwrap(), []);
    assert_eq!(st.invites_ended(NOW + 2 * HOUR).unwrap(), [(A.to_owned(), "t1".to_owned())]);
    assert_eq!(st.invites_ended(NOW + 2 * HOUR).unwrap(), []);
}

/// A whole day ends as the person's own clock says, wherever they are by then.
#[test]
fn a_whole_day_ends_by_the_persons_own_clock() {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-invites-{}", inbox_mail::new_id())));
    let st = mailbox(&dir, &[("ask", "t1", NOW - 5 * HOUR)]);
    let ahead = i64::from(inbox_api::LocalClock::system(NOW).offset_s) * 1000;
    st.remember_invites(A, "ask", &[InviteFact { end_ms: Some(NOW + HOUR + ahead), wall: true, ..event(0) }]).unwrap();
    assert_eq!(st.next_invite_end(NOW).unwrap(), Some(NOW + HOUR));
    assert_eq!(st.invitation_open(A, "ask", NOW + HOUR - 1).unwrap(), Some(true));
    assert_eq!(st.invites_ended(NOW + HOUR - 1).unwrap(), []);
    assert_eq!(st.invitation_open(A, "ask", NOW + HOUR).unwrap(), Some(false));
    assert_eq!(st.invites_ended(NOW + HOUR).unwrap().len(), 1);
}

/// Going back to the version before, which doesn't know this table: it opens the mailbox, and a mail
/// that gets another key there (moved to another folder) or is deleted takes its facts along.
#[test]
fn a_version_that_does_not_know_the_table_changes_and_deletes_mail_as_ever() {
    assert_eq!((inbox_store::SCHEMA, inbox_store::MIN_READER), (31, 24));
    let dir = Dir(std::env::temp_dir().join(format!("inbox-invites-{}", inbox_mail::new_id())));
    let st = mailbox(&dir, &[("ask", "t1", NOW - 5 * HOUR), ("other", "t2", NOW)]);
    st.remember_invites(A, "ask", &[event(0)]).unwrap();
    st.remember_invites(A, "other", &[InviteFact { uid: "other@x".into(), ..event(0) }]).unwrap();
    drop(st);
    let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    let min: i32 = db.query_row("SELECT min_reader FROM schema_compat", [], |r| r.get(0)).unwrap();
    assert!(min <= 29, "older readers (schema 29 and 30) open it");
    let facts = || db.prepare("SELECT entry FROM invite_fact ORDER BY entry").unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect::<Vec<_>>();
    // As they do it (outbox.rs): the links are looked at once every table they know has the new key.
    db.execute_batch("BEGIN; PRAGMA defer_foreign_keys=ON; UPDATE entries SET id='moved' WHERE a='alpha' AND id='ask'; UPDATE memberships SET entry='moved' WHERE a='alpha' AND entry='ask'; COMMIT;").unwrap();
    assert_eq!(facts(), ["moved", "other"]);
    db.execute("DELETE FROM entries WHERE a=?1 AND id='other'", [A]).unwrap();
    assert_eq!(facts(), ["moved"]);
}
