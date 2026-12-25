#![allow(clippy::expect_used, clippy::unwrap_used)]

//! An unsent draft stands in its conversation once the server has it. A reply or a forward of the
//! conversation is about the mail in it, never about that draft: it went out as if it were the mail.

use inbox_source as s;
use inbox_store::Store;

const A: &str = "alpha";
const INBOX: &str = "alpha:inbox";
const DRAFTS: &str = "alpha:drafts";
const NOW: i64 = 1_798_000_000_000;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn entry(key: &str, thread: &str, date_ms: i64, place: &str) -> s::Change {
    s::Change::Entry(s::Entry {
        size_estimate: None,
        key: key.into(),
        conversation: thread.into(),
        author: s::Actor { name: "Ben".into(), endpoint: Some("ben@example.com".into()) },
        to: vec![],
        cc: vec![],
        date_ms,
        preview: "Hello".into(),
        unread: false,
        starred: false,
        collections: vec![place.into()],
        parts: vec![],
        quoted: None,
        invite: None,
    })
}

#[test]
fn an_answer_is_never_about_the_persons_own_draft() {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-private-draft-{}", inbox_mail::new_id())));
    let mut st = Store::create(&dir.0, None, true).unwrap();
    // As the engine opens one.
    st.init_credentials().unwrap();
    st.init_google().unwrap();
    st.init_outbox().unwrap();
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
        stream: "test".into(),
        collections: vec![collection(INBOX, "Inbox", s::Role::Inbox), collection(DRAFTS, "Drafts", s::Role::Drafts)],
        label_colors: vec![],
    })
    .unwrap();
    let conversation = |key: &str| s::Change::Conversation(s::Conversation { key: key.into(), title: "Design review".into(), last_ms: NOW, category: String::new(), team: false });
    let changes = vec![
        conversation("t1"),
        entry("first", "t1", NOW, INBOX),
        entry("second", "t1", NOW + 1_000, INBOX),
        entry("draft", "t1", NOW + 2_000, DRAFTS),
        conversation("t2"),
        entry("alone", "t2", NOW, DRAFTS),
    ];
    st.ingest_page(A, "test", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).unwrap();

    // The newest mail beside the draft, and any mail that was asked for itself.
    assert_eq!(st.answerable(A, "draft").unwrap().as_deref(), Some("second"));
    assert_eq!(st.answerable(A, "first").unwrap().as_deref(), Some("first"));
    // A conversation of nothing but a draft has nothing to answer.
    assert_eq!(st.answerable(A, "alone").unwrap(), None);
    // What's saved of the whole conversation is its mail; a draft alone is all there is.
    assert_eq!(st.letter_ids(A, "t1").unwrap(), ["first", "second"]);
    assert_eq!(st.letter_ids(A, "t2").unwrap(), ["alone"]);
    // One the store doesn't know is refused later, for what it is.
    assert_eq!(st.answerable(A, "elsewhere").unwrap().as_deref(), Some("elsewhere"));
}
