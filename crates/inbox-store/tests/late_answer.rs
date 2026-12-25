#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The rule every order of work must keep: what the person last did stays until the server has been
//! asked after it was made. On Gmail this is the store's part of it: the history comes a page at a
//! time, oldest first, and a page from before a change arrives after it.

use inbox_api::MailAction;
use inbox_source as s;
use inbox_store::Store;

const A: &str = "alpha";
const INBOX: &str = "alpha:g:l:INBOX";
const KEPT: &str = "alpha:g:l:Label_1";
const ENTRY: &str = "alpha:g:m:1";
const THREAD: &str = "alpha:g:t:1";
const NOW: i64 = 1_798_000_000_000;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

/// A Gmail account with one message in its inbox, that may be changed.
fn store(name: &str) -> (Dir, Store) {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-late-{name}-{}", inbox_mail::new_id())));
    let mut st = Store::create(&dir.0, None, true).unwrap();
    st.init_credentials().unwrap();
    st.init_google().unwrap();
    st.init_outbox().unwrap();
    st.init_submissions().unwrap();
    st.init_attachments().unwrap();
    st.init_search().unwrap();
    st.enable_projection(0).unwrap();
    let collection = |key: &str, name: &str, role| s::Collection { key: key.into(), name: name.into(), role };
    st.register(&s::Discovery {
        account: A.into(),
        name: "Alpha".into(),
        source_kind: "synthetic".into(),
        identity: s::Actor { name: "Alpha".into(), endpoint: Some("alpha@example.test".into()) },
        mark_hue: 0.5,
        filing: s::Filing::Labels,
        capabilities: vec![],
        stream: "gmail-history-v1".into(),
        collections: vec![collection(INBOX, "Inbox", s::Role::Inbox), collection(KEPT, "Kept", s::Role::Custom)],
        label_colors: vec![],
    })
    .unwrap();
    let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
    db.execute("UPDATE accounts SET kind='google'", []).unwrap();
    db.execute("INSERT INTO google_accounts VALUES(?1,'none',NULL,'none',0)", [A]).unwrap();
    db.execute("INSERT INTO modify_grant(a,enabled) VALUES(?1,1)", [A]).unwrap();
    let entry = s::Entry {
        size_estimate: None,
        key: ENTRY.into(),
        conversation: THREAD.into(),
        author: s::Actor { name: "Bea".into(), endpoint: Some("bea@example.com".into()) },
        to: vec![],
        cc: vec![],
        date_ms: NOW,
        preview: "Hello".into(),
        unread: false,
        starred: false,
        collections: vec![INBOX.into(), KEPT.into()],
        parts: vec![],
        quoted: None,
        invite: None,
    };
    let conversation = s::Conversation { key: THREAD.into(), title: "Lunch".into(), last_ms: NOW, category: String::new(), team: false };
    page(&mut st, 5, vec![s::Change::Conversation(conversation), s::Change::Entry(entry)]);
    (dir, st)
}
fn page(st: &mut Store, at: u64, changes: Vec<s::Change>) {
    st.ingest_page(A, "gmail-history-v1", s::ChangePage { changes, end: s::PageEnd::Complete(at.to_string()) }).unwrap();
}
/// What a page of the history says of the message: its labels then, and what became of the inbox's.
fn said(st: &mut Store, at: u64, in_inbox: bool, event: Option<bool>) {
    let collections = if in_inbox { vec![INBOX.into(), KEPT.into()] } else { vec![KEPT.into()] };
    let events = event.map(|added| s::LabelEvent { at, collection: INBOX.into(), added }).into_iter().collect();
    page(st, at, vec![s::Change::Labels { entry: ENTRY.into(), collections, unread: false, starred: false, read: false, at, events }]);
}
fn in_inbox(st: &Store) -> bool {
    st.conversation_for(A, ENTRY).unwrap().expect("the message is here");
    !st.scoped_targets(INBOX, A, THREAD).unwrap().is_empty()
}
/// Archived here, and taken by Gmail.
fn archived(st: &mut Store) {
    st.queue_mail(A, THREAD, &[ENTRY.into()], &MailAction::Archive, NOW).unwrap().expect("a change");
    let job = st.next_write(A, 0).unwrap().expect("waiting to go");
    assert!(st.claim(&job, &job.patches, None).unwrap());
    let job = st.job(job.id).unwrap();
    st.finish_write(&job, "applied", None).unwrap();
    assert_eq!(st.pending_changes(A).unwrap(), 0);
}

#[test]
fn a_page_from_before_an_archive_does_not_bring_the_mail_back() {
    let (_dir, mut st) = store("before");
    assert!(in_inbox(&st));
    archived(&mut st);
    assert!(!in_inbox(&st), "archived");
    // The history is still at what came before: the message was in the inbox then.
    said(&mut st, 7, true, None);
    assert!(!in_inbox(&st), "an older page brought it back");
    // It comes to the archive itself.
    said(&mut st, 9, false, Some(false));
    assert!(!in_inbox(&st));
}

/// The rule holds only until the server has named the change: what is done elsewhere after it wins.
#[test]
fn what_is_done_elsewhere_after_an_archive_wins() {
    let (_dir, mut st) = store("after");
    archived(&mut st);
    said(&mut st, 9, false, Some(false));
    said(&mut st, 11, true, Some(true));
    assert!(in_inbox(&st), "moved back to the inbox on another device");
}
