#![allow(clippy::expect_used, clippy::unwrap_used)]

//! A send whose outcome never came back (the app was killed, the server's answer was lost) and
//! whose Message-ID isn't in Sent: when a sent message looks the same, the person is told it may
//! already have gone instead of being offered a second copy.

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
    let dir = Dir(std::env::temp_dir().join(format!("inbox-unclear-{label}-{}", inbox_mail::new_id())));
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

/// A new message handed over at `NOW`, with nothing heard back.
fn handed_over(st: &mut Store) -> i64 {
    let mut d = inbox_mail::make_draft_at("acct1", &["owner@example.test".into()], Mode::New, None, 0).unwrap();
    d.from = Some("owner@example.test".into());
    d.fields.to = vec!["\"Reed, Sam\" <Sam@Example.com>".into(), "kim@example.com".into()];
    d.fields.cc = vec!["boss@example.com".into()];
    d.fields.subject = "Lease for the flat".into();
    d.fields.body = "Signed.".into();
    st.save_new_draft(&d).unwrap();
    let f = inbox_mail::freeze_at(&d, "Test Owner", "owner@example.test", NOW, 0, &[]).unwrap();
    let id = st.hold(&d, f, "Test Owner", "owner@example.test", NOW - 10_000, None, 10_000).unwrap();
    assert!(st.claim_submission(id, NOW).unwrap());
    st.send_state(id, "uncertain").unwrap();
    id
}

#[test]
fn an_unclear_send_is_recognised_by_its_subject_recipients_and_time() {
    let (dir, mut st) = store("look");
    let id = handed_over(&mut st);
    // Another provider files a message under the Message-ID it was sent with.
    assert!(st.unclear_look(id).unwrap().is_none());
    let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
    db.execute("UPDATE accounts SET kind='google'", []).unwrap();
    let look = st.unclear_look(id).unwrap().unwrap();
    assert_eq!(look.subject, "Lease for the flat");
    // To alone, bare and lowercased, as a source reads a sent message's To.
    assert_eq!(look.to, ["sam@example.com", "kim@example.com"]);
    // A clock five minutes fast still finds it.
    assert_eq!(look.after_ms, NOW - 300_000);
    // Sent anyway: the person has answered the question.
    st.refuse_maybe_sent(id, None).unwrap();
    st.send_anyway(id, NOW).unwrap();
    st.send_state(id, "uncertain").unwrap();
    assert!(st.unclear_look(id).unwrap().is_none());
}

#[test]
fn a_message_with_nobody_in_to_is_told_from_no_other() {
    let (dir, mut st) = store("bcc");
    let id = handed_over(&mut st);
    let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
    db.execute("UPDATE accounts SET kind='google'", []).unwrap();
    db.execute("UPDATE submission SET draft=json_set(draft,'$.fields.to',json('[]'))", []).unwrap();
    assert!(st.unclear_look(id).unwrap().is_none());
}

#[test]
fn one_that_may_have_gone_can_be_ended_for_good() {
    let (_dir, mut st) = store("end");
    let id = handed_over(&mut st);
    st.refuse_maybe_sent(id, None).unwrap();
    assert!(st.discard_held_send(id).unwrap());
    assert_eq!(st.outgoing(id).unwrap().state, "canceled");
    assert!(st.send_anyway(id, NOW).is_err());
}

#[test]
fn a_look_alike_found_later_replaces_send_again_with_the_persons_choice() {
    let (_dir, mut st) = store("maybe");
    let id = handed_over(&mut st);
    // The first look found nothing (Sent can lag); the person pressed Send again, which looks again.
    st.send_state(id, "unconfirmed").unwrap();
    st.refuse_maybe_sent(id, Some("acct1:g:m:1")).unwrap();
    let o = st.outgoing(id).unwrap();
    assert_eq!(o.state, "rejected");
    assert!(matches!(o.failure, Some(s::SendFailure::MaybeSentElsewhere { entry: Some(ref e) }) if e == "acct1:g:m:1"));
    // Nothing goes again by itself, and Send anyway still works.
    assert!(!st.claim_submission(id, NOW + 60_000).unwrap());
    st.send_anyway(id, NOW + 60_000).unwrap();
    assert_eq!(st.outgoing(id).unwrap().state, "held");
}
