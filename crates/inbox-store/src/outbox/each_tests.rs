//! A group whose messages ended differently: each is kept as when it goes alone.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use super::*;
use inbox_source as s;
use std::path::PathBuf;

const NOW: i64 = 1_800_000_000_000;
struct Profile(PathBuf);
impl Drop for Profile {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.0);
    }
}
fn folder(a: &str, name: &str) -> String {
    format!("{a}:box:{name}")
}
/// Two Gmail accounts over IMAP with the same six message IDs, each marked read.
fn store() -> (Profile, Store) {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Profile(std::env::temp_dir().join(format!("inbox-each-{}-{stamp}", std::process::id())));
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
    let roles = [("in", s::Role::Inbox), ("all", s::Role::Archive), ("trash", s::Role::Trash)];
    for a in ["ana", "bob"] {
        let d = s::Discovery {
            account: a.into(),
            name: a.into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Ana".into(), endpoint: Some("ana@mail.test".into()) },
            mark_hue: 180.0,
            filing: s::Filing::Labels,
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
            caps: "IMAP4rev1 UIDPLUS MOVE X-GM-EXT-1".into(),
            oauth: None,
            writes: true,
            imap_public: false,
            smtp_public: false,
        };
        st.add_imap(&c, &d).expect("account");
        let boxes: Vec<WritableFolder> = roles.iter().map(|(n, _)| WritableFolder { id: folder(a, n), read: true, star: true }).collect();
        st.set_write_folders(a, Some(&folder(a, "all")), Some(&folder(a, "trash")), &boxes).expect("rights");
        let mut changes = vec![];
        for i in 1..=6 {
            changes.push(s::Change::Conversation(s::Conversation { key: format!("{a}:t{i}"), title: format!("Note {i}"), last_ms: NOW - i, category: String::new(), team: false }));
            changes.push(s::Change::Entry(s::Entry {
                size_estimate: None,
                key: format!("{a}:gm:{i}"),
                conversation: format!("{a}:t{i}"),
                author: s::Actor { name: "Bo".into(), endpoint: Some("bo@people.test".into()) },
                to: vec![],
                cc: vec![],
                date_ms: NOW - i,
                preview: String::new(),
                unread: true,
                starred: false,
                collections: vec![folder(a, "in")],
                parts: vec![],
                quoted: None,
                invite: None,
            }));
        }
        st.ingest_target(a, changes).expect("mail");
        let targets: Vec<(String, Vec<String>)> = (1..=6).map(|i| (format!("{a}:t{i}"), vec![format!("{a}:gm:{i}")])).collect();
        st.queue_mail_many(a, &targets, &MailAction::Read(true), NOW).expect("queued").expect("something to do");
    }
    (dir, st)
}

#[test]
fn a_gone_and_a_refused_mail_end_in_a_group_as_they_do_alone() {
    let (_dir, mut st) = store();
    // Together, as an IMAP batch ends them.
    let batch = st.next_batch("ana", 1000).unwrap();
    assert_eq!(batch.len(), 6);
    let batch = st.claim_batch(&batch).unwrap();
    let ends = ["applied", "gone", "refused", "conflict", "applied", "applied"];
    let settled: Vec<(Job, &str, Option<String>)> = batch.into_iter().zip(ends).map(|(j, end)| (j, end, None)).collect();
    st.finish_each(&settled).unwrap();
    // Alone, as finish_mail does.
    for end in ends {
        let j = st.next_write("bob", 0).unwrap().unwrap();
        assert!(st.claim(&j, &j.patches, None).unwrap());
        let (state, why) = if end == "refused" { ("conflict", Some("serverRefused")) } else { (end, None) };
        st.finish_write_reason(&j, state, None, why).unwrap();
    }
    let kept = |a: &str| {
        let op = st.db.query_row("SELECT id FROM write_group WHERE a=?1", [a], |r| r.get::<_, i64>(0)).unwrap();
        let jobs: Vec<_> = st.receipt(op).unwrap().into_iter().map(|j| (j.entry.replace(a, ""), j.state, j.reason, j.detail)).collect();
        let mail: Vec<(String, bool)> = st.db.prepare("SELECT replace(id,a,''),unread FROM entries WHERE a=?1 ORDER BY id").unwrap().query_map([a], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        (jobs, mail, st.action_summary(op).unwrap())
    };
    let ana = kept("ana");
    assert_eq!(ana, kept("bob"));
    assert_eq!((ana.0[2].1.as_str(), ana.0[2].2, ana.0[2].3.as_deref()), ("rejected", Some(ActionFailure::ServerRejected), Some("serverRefused")));
    // Done, changed elsewhere, refused, gone, still to send.
    assert_eq!(ana.2, (3, 1, 1, 1, 0));
    assert_eq!(ana.1.iter().map(|(_, unread)| *unread).collect::<Vec<_>>(), [false, true, true, false, false]);
    assert!(st.next_batch("ana", 1000).unwrap().is_empty());
}
