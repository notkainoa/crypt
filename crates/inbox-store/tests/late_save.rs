#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Send pressed while the draft was still being saved to the account: the copy saved there goes with the
//! send, and stays the draft's own when the send is taken back.

use inbox_mail::Mode;
use inbox_source as s;
use inbox_store::Store;

const NOW: i64 = 1_798_000_000_000;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn store(label: &str) -> (Dir, Store) {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-late-save-{label}-{}", inbox_mail::new_id())));
    let mut st = Store::create(&dir.0, None, true).unwrap();
    st.init_credentials().unwrap();
    st.init_google().unwrap();
    st.init_outbox().unwrap();
    st.init_submissions().unwrap();
    st.init_attachments().unwrap();
    st.init_search().unwrap();
    st.enable_projection(0).unwrap();
    st.register(&s::Discovery {
        account: "acct1".into(),
        name: "Personal".into(),
        source_kind: "synthetic".into(),
        identity: s::Actor { name: "Test Owner".into(), endpoint: Some("owner@example.test".into()) },
        mark_hue: 0.5,
        filing: s::Filing::Labels,
        capabilities: vec![],
        stream: "main".into(),
        collections: vec![s::Collection { key: "acct1:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox }],
        label_colors: vec![],
    })
    .unwrap();
    (dir, st)
}

/// The save's end, with the message in its hold; then Undo, or sent.
#[test]
fn a_copy_saved_after_send_belongs_to_the_send() {
    for undone in [true, false] {
        let (dir, mut st) = store(if undone { "undone" } else { "sent" });
        let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
        db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        let mut d = inbox_mail::make_draft_at("acct1", &["owner@example.test".into()], Mode::New, None, 0).unwrap();
        d.from = Some("owner@example.test".into());
        d.fields.to = vec!["kim@example.com".into()];
        d.fields.subject = "Lease".into();
        st.save_new_draft(&d).unwrap();
        st.draft_save_begin(&d.id, "acct1", "copy@example.test", None).unwrap();
        let f = inbox_mail::freeze_at(&d, "Test Owner", "owner@example.test", NOW, 0, &[]).unwrap();
        let id = st.hold(&d, f, "Test Owner", "owner@example.test", NOW, None, 10_000).unwrap();
        st.draft_saved(&d.id, "acct1", "9", "acct1:copy", d.revision, NOW + 1_000).unwrap();
        assert!(st.draft_cleanup_due("acct1", NOW + 2_000).unwrap().is_empty(), "it isn't sent yet");
        if undone {
            let back = st.undo_send(id, NOW + 2_000).unwrap();
            assert_eq!(back.id, d.id);
            assert!(st.draft_cleanup_due("acct1", NOW + 60_000).unwrap().is_empty(), "the draft's own copy stays");
            assert_eq!(st.continued_entry(&d.id).unwrap().as_deref(), Some("acct1:copy"), "and the next save takes its place");
        } else {
            assert!(st.claim_submission(id, NOW + 10_000).unwrap());
            db.execute("UPDATE submission SET state='accepted' WHERE id=?1", [id]).unwrap();
            assert_eq!(st.draft_cleanup_due("acct1", NOW + 20_000).unwrap(), ["acct1:copy"], "sent: it goes");
        }
    }
}

/// Discarded meanwhile: the copy goes at once, as before.
#[test]
fn a_copy_of_a_draft_that_is_gone_goes() {
    let (_dir, mut st) = store("gone");
    let mut d = inbox_mail::make_draft_at("acct1", &["owner@example.test".into()], Mode::New, None, 0).unwrap();
    d.from = Some("owner@example.test".into());
    st.draft_save_begin(&d.id, "acct1", "copy@example.test", None).unwrap();
    st.draft_saved(&d.id, "acct1", "9", "acct1:copy", 1, NOW).unwrap();
    assert_eq!(st.draft_cleanup_due("acct1", NOW + 1_000).unwrap(), ["acct1:copy"]);
}
