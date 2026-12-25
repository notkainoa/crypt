#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Undoing "Remind me" ends the reminder with the move it began with, but only once the move back
//! has landed: where the server refuses it, the reminder is what still brings the mail back.

use inbox_source as s;
use inbox_store::Store;
use rusqlite::{Connection, params};

const AT: i64 = 1_798_000_000_000;
const OP: i64 = 41;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

/// A conversation reminded of at `AT` by action `OP`, waiting in the reminder's label.
fn reminded(label: &str) -> (Dir, Store, Connection) {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-reminder-{label}-{}", inbox_mail::new_id())));
    {
        let mut st = Store::create(&dir.0, None, true).unwrap();
        st.init_credentials().unwrap();
        st.init_google().unwrap();
        st.init_outbox().unwrap();
        st.init_submissions().unwrap();
        st.init_attachments().unwrap();
        st.init_search().unwrap();
        st.enable_projection(0).unwrap();
    }
    let mut st = Store::open(&dir.0, true).unwrap();
    st.enable_projection(0).unwrap();
    let place = |key: &str, role| s::Collection { key: key.into(), name: key.into(), role };
    st.register(&s::Discovery {
        account: "a".into(),
        name: "Personal".into(),
        source_kind: "synthetic".into(),
        identity: s::Actor { name: "Test Owner".into(), endpoint: Some("owner@example.test".into()) },
        mark_hue: 0.5,
        filing: s::Filing::Labels,
        capabilities: vec![],
        stream: "main".into(),
        collections: vec![place("a:inbox", s::Role::Inbox), place("a:later", s::Role::Custom), place("a:trash", s::Role::Trash), place("a:spam", s::Role::Junk)],
        label_colors: vec![],
    })
    .unwrap();
    let entry = s::Entry {
        size_estimate: None,
        key: "e".into(),
        conversation: "c".into(),
        author: s::Actor { name: "Sam".into(), endpoint: Some("sam@example.com".into()) },
        to: vec![],
        cc: vec![],
        date_ms: AT - 60_000,
        preview: "Lease".into(),
        unread: false,
        starred: false,
        collections: vec!["a:later".into()],
        parts: vec![],
        quoted: None,
        invite: None,
    };
    let conversation = s::Conversation { key: "c".into(), title: "Lease".into(), last_ms: AT - 60_000, category: "People".into(), team: false };
    st.ingest("a", "main", s::ChangePage { changes: vec![s::Change::Conversation(conversation), s::Change::Entry(entry)], end: s::PageEnd::Complete("1".into()) }).unwrap();
    let db = Connection::open(dir.0.join("inbox.sqlite")).unwrap();
    db.execute("INSERT INTO write_group(id,a,created) VALUES(?1,'a',?2)", params![OP, AT]).unwrap();
    job(&db, OP, "applied");
    st.snooze_add("a", "c", AT + 3_600_000, "a:later", AT).unwrap();
    assert_eq!(st.snoozes(None).unwrap().len(), 1);
    (dir, st, db)
}
fn job(db: &Connection, op: i64, state: &str) {
    db.execute("INSERT INTO write_job(op,entry,thread,verb,dest,state) VALUES(?1,'e','c','move','',?2)", params![op, state]).unwrap();
}
/// The undo's own move back, in `state`.
fn move_back(db: &Connection, state: &str) {
    db.execute("INSERT INTO write_group(id,a,created) VALUES(?1,'a',?2)", params![OP + 1, AT + 5_000]).unwrap();
    job(db, OP + 1, state);
}

#[test]
fn a_reminder_ends_once_its_undo_has_landed() {
    let (_dir, mut st, db) = reminded("landed");
    move_back(&db, "queued");
    assert_eq!(st.snoozes_set_aside(OP).unwrap(), 1);
    // On its way: no longer a reminder, and not forgotten yet either.
    assert_eq!(st.snoozes_settle().unwrap(), 0);
    assert!(st.snoozes(None).unwrap().is_empty());
    assert!(st.next_snooze().unwrap().is_none());
    assert_eq!(db.query_row("SELECT count(*) FROM snoozes", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    db.execute("UPDATE write_job SET state='applied' WHERE op=?1", [OP + 1]).unwrap();
    db.execute("UPDATE memberships SET box='a:inbox' WHERE entry='e'", []).unwrap();
    assert_eq!(st.snoozes_settle().unwrap(), 0);
    assert_eq!(db.query_row("SELECT count(*) FROM snoozes", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn a_reminder_stands_again_when_the_server_refuses_its_undo() {
    let (_dir, mut st, db) = reminded("refused");
    move_back(&db, "sending");
    st.snoozes_set_aside(OP).unwrap();
    db.execute("UPDATE write_job SET state='rejected' WHERE op=?1", [OP + 1]).unwrap();
    assert_eq!(st.snoozes_settle().unwrap(), 1, "it still waits in the label, and nothing else would bring it back");
    assert_eq!(st.snoozes(None).unwrap()[0].until_ms, AT + 3_600_000);
}

#[test]
fn undoing_another_action_leaves_the_reminder() {
    let (_dir, mut st, db) = reminded("other");
    move_back(&db, "applied");
    assert_eq!(st.snoozes_set_aside(OP + 1).unwrap(), 0);
    st.snoozes_settle().unwrap();
    assert_eq!(st.snoozes(None).unwrap().len(), 1);
}

/// Done on a mail that waits in Later: it doesn't come back at its time. Undone, it waits again for
/// the time it had, also long after the Done has landed.
#[test]
fn done_ends_the_wait_and_its_undo_has_it_wait_again() {
    let (_dir, mut st, db) = reminded("done");
    let now: i64 = db.query_row("SELECT CAST(unixepoch('subsec')*1000 AS INTEGER)", [], |r| r.get(0)).unwrap();
    move_back(&db, "queued");
    assert!(st.snooze_done("a", "c", now).unwrap());
    assert_eq!(st.snoozes_settle().unwrap(), 0, "on its way");
    assert!(st.snoozes(None).unwrap().is_empty() && st.next_snooze().unwrap().is_none());
    db.execute("UPDATE write_job SET state='applied' WHERE op=?1", [OP + 1]).unwrap();
    db.execute("DELETE FROM memberships WHERE entry='e'", []).unwrap();
    assert_eq!(st.snoozes_settle().unwrap(), 0);
    assert!(st.next_snooze().unwrap().is_none(), "nothing brings it back");
    // The undo puts its label back.
    db.execute("INSERT INTO memberships(a,entry,box) VALUES('a','e','a:later')", []).unwrap();
    assert_eq!(st.snoozes_settle().unwrap(), 1);
    assert_eq!(st.snoozes(None).unwrap()[0].until_ms, AT + 3_600_000);
}

/// Gmail's Trash and Spam are labels over the others, so mail deleted while it waited is under Later
/// still. It doesn't come back at its time, on top of the Trash; taken out of there again, it waits.
#[test]
fn deleted_or_marked_spam_it_never_comes_back() {
    for gone in ["a:trash", "a:spam"] {
        let (_dir, mut st, db) = reminded("gone");
        let now: i64 = db.query_row("SELECT CAST(unixepoch('subsec')*1000 AS INTEGER)", [], |r| r.get(0)).unwrap();
        move_back(&db, "queued");
        assert!(st.snooze_done("a", "c", now).unwrap());
        db.execute("UPDATE write_job SET state='applied' WHERE op=?1", [OP + 1]).unwrap();
        db.execute("INSERT INTO memberships(a,entry,box) VALUES('a','e',?1)", [gone]).unwrap();
        assert_eq!(st.snoozes_settle().unwrap(), 0, "in {gone}");
        assert!(st.snoozes(None).unwrap().is_empty() && st.next_snooze().unwrap().is_none(), "in {gone}: it would come back");
        // Undone: out of there, and its reminder is what brings it back.
        db.execute("DELETE FROM memberships WHERE box=?1", [gone]).unwrap();
        assert_eq!(st.snoozes_settle().unwrap(), 1, "out of {gone} again");
        assert_eq!(st.snoozes(None).unwrap()[0].until_ms, AT + 3_600_000);
    }
}

#[test]
fn a_done_the_server_refuses_leaves_it_waiting() {
    let (_dir, mut st, db) = reminded("done-refused");
    move_back(&db, "sending");
    st.snooze_done("a", "c", AT + 5_000).unwrap();
    db.execute("UPDATE write_job SET state='rejected' WHERE op=?1", [OP + 1]).unwrap();
    assert_eq!(st.snoozes_settle().unwrap(), 1);
    assert_eq!(st.snoozes(None).unwrap()[0].until_ms, AT + 3_600_000);
}
