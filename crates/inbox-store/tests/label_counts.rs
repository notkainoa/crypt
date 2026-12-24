#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The provider's counts of labels, kept beside a pass (Store::ingest_counts), against the same
//! counts coming with a page, as they did before.

use inbox_source as s;
use inbox_store::Store;
use std::path::PathBuf;

struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}
const PLACES: [&str; 4] = ["INBOX", "Label_1", "label_1", "Two words"];

/// Two accounts whose names differ in case only, with the same labels.
fn store(name: &str) -> (Profile, Store) {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Profile(std::env::temp_dir().join(format!("inbox-label-counts-{name}-{}-{stamp}", std::process::id())));
    let mut st = Store::create(&dir.0, None, true).expect("create");
    st.init_credentials().expect("credentials");
    st.init_google().expect("google");
    st.init_outbox().expect("outbox");
    st.init_submissions().expect("submissions");
    st.init_attachments().expect("attachments");
    st.init_search().expect("search");
    st.enable_projection(0).expect("projection");
    for account in ["a", "A"] {
        st.register(&s::Discovery {
            account: account.into(),
            name: account.into(),
            source_kind: "google".into(),
            identity: s::Actor { name: "Someone".into(), endpoint: Some("someone@example.test".into()) },
            mark_hue: 220.,
            filing: s::Filing::Labels,
            capabilities: vec![],
            stream: "main".into(),
            collections: PLACES
                .iter()
                .map(|p| s::Collection { key: format!("{account}:g:l:{p}"), name: (*p).into(), role: if *p == "INBOX" { s::Role::Inbox } else { s::Role::Custom } })
                .collect(),
            label_colors: vec![],
        })
        .expect("register");
    }
    (dir, st)
}
fn counts(account: &str, places: &[&str], from: u64) -> Vec<s::Change> {
    places
        .iter()
        .zip(from..)
        .map(|(p, n)| s::Change::ProviderCount { collection: format!("{account}:g:l:{p}"), total: n * 3, unread: n, conversations: true })
        .collect()
}
fn kept(st: &Store, account: &str) -> Vec<(String, usize, usize, bool)> {
    let mut rows = st.provider_counts(account).expect("counts");
    rows.sort();
    rows
}

#[test]
fn counts_beside_a_pass_are_kept_as_with_a_page() {
    let (_beside_dir, mut beside) = store("beside");
    let (_page_dir, mut page) = store("page");
    for (account, from) in [("a", 0), ("A", 40)] {
        page.ingest_page(account, "main", s::ChangePage { changes: counts(account, &PLACES, from), end: s::PageEnd::More("next".into()) }).expect("page");
        let before = beside.version().expect("version");
        // The Inbox first, then the others; the Inbox's a second time changes nothing.
        beside.ingest_counts(account, counts(account, &PLACES[..1], from)).expect("the Inbox's");
        beside.ingest_counts(account, counts(account, &PLACES, from)).expect("the rest");
        assert!(beside.version().expect("version") > before, "the sidebar is told");
        assert!(beside.progress(account, "main").expect("progress").continuation.is_none(), "the pass's place is its own");
    }
    for account in ["a", "A"] {
        assert_eq!(kept(&beside, account).len(), PLACES.len());
        assert_eq!(kept(&beside, account), kept(&page, account));
    }
}

#[test]
fn a_count_for_a_label_that_has_gone_is_left_out() {
    let (_dir, mut st) = store("gone");
    let mut late = counts("a", &["INBOX", "Deleted"], 5);
    // Another account's place, and one that isn't here at all.
    late.extend(counts("A", &["Label_1"], 9));
    st.ingest_counts("a", late).expect("counts");
    assert_eq!(kept(&st, "a"), [("a:g:l:INBOX".to_owned(), 15, 5, true)]);
    assert!(kept(&st, "A").is_empty());
}
