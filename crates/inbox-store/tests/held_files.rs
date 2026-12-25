#![allow(clippy::expect_used, clippy::unwrap_used)]

//! A draft's files stay to be copied to the draft its words go on in: after it was discarded, and
//! after its message was refused because it may already have been sent.

use inbox_mail::{AttachState, DraftAttachment, Mode};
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
    let dir = Dir(std::env::temp_dir().join(format!("inbox-held-{label}-{}", inbox_mail::new_id())));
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

fn draft_with_file(st: &mut Store) -> inbox_mail::Draft {
    let mut d = inbox_mail::make_draft_at("acct1", &["owner@example.test".into()], Mode::New, None, 0).unwrap();
    d.from = Some("owner@example.test".into());
    d.fields.to = vec!["kim@example.com".into()];
    d.fields.subject = "Lease".into();
    st.save_new_draft(&d).unwrap();
    st.add_attachment(&d.id, DraftAttachment { id: "f1".into(), name: "lease.pdf".into(), mime: "application/pdf".into(), size: 5, blob: "blob-1".into(), sha256: String::new(), taken_ms: NOW, state: AttachState::Ready, source: None }).unwrap()
}
fn kept(st: &Store) -> bool {
    let held = st.held_attachment("f1").unwrap();
    assert_eq!(held.is_some(), st.referenced_blobs().unwrap().contains("blob-1"), "a file that can be copied is one the cleanup leaves");
    held.is_some_and(|(account, a)| account == "acct1" && a.name == "lease.pdf")
}

#[test]
fn a_discarded_drafts_file_can_still_be_copied() {
    let (_dir, mut st) = store("discarded");
    let d = draft_with_file(&mut st);
    assert!(kept(&st));
    st.discard_draft(&d.id, d.revision).unwrap();
    assert!(kept(&st));
    assert!(st.held_attachment("f").unwrap().is_none(), "part of an ID is not a file");
}

#[test]
fn a_message_that_may_have_been_sent_keeps_its_files_until_the_person_decides() {
    let (_dir, mut st) = store("maybe");
    let d = draft_with_file(&mut st);
    let f = inbox_mail::freeze_at(&d, "Test Owner", "owner@example.test", NOW, 0, &[]).unwrap();
    let id = st.hold(&d, f, "Test Owner", "owner@example.test", NOW - 10_000, None, 10_000).unwrap();
    assert!(st.claim_submission(id, NOW).unwrap());
    st.send_state(id, "uncertain").unwrap();
    assert!(kept(&st));
    st.refuse_maybe_sent(id, None).unwrap();
    assert!(kept(&st), "the person may still edit it");
    assert!(st.discard_held_send(id).unwrap());
    assert!(kept(&st), "for the draft its words go on in");
}
