#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The answer kept for an invitation: one taken back leaves the one the organiser already has.

use inbox_mail::Mode;
use inbox_source as s;
use inbox_store::{Store, identity::InviteAnswer};

const NOW: i64 = 1_798_000_000_000;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn store(label: &str) -> (Dir, Store) {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-answer-{label}-{}", inbox_mail::new_id())));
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

const UID: &str = "choir@example.org";
/// An answer whose reply is held, as `RespondInvitation` keeps one.
fn say(st: &mut Store, instance: &str, answer: &str) -> i64 {
    let mut d = inbox_mail::make_draft_at("acct1", &["owner@example.test".into()], Mode::New, None, 0).unwrap();
    d.from = Some("owner@example.test".into());
    d.fields.to = vec!["kim@example.com".into()];
    d.fields.subject = format!("{answer}: Choir");
    st.save_new_draft(&d).unwrap();
    let f = inbox_mail::freeze_at(&d, "Test Owner", "owner@example.test", NOW, 0, &[]).unwrap();
    let id = st.hold(&d, f, "Test Owner", "owner@example.test", NOW - 10_000, None, 10_000).unwrap();
    let kept = InviteAnswer { answer: answer.into(), at_ms: NOW, sequence: 0, start_ms: None, end_ms: None, location: String::new(), held: Some(id) };
    st.set_invite_answer("acct1", UID, instance, &kept).unwrap();
    st.set_message_answer("acct1", "m1", &kept).unwrap();
    id
}
fn said(st: &Store, instance: &str) -> Option<String> {
    st.invite_answer("acct1", UID, instance).unwrap().map(|a| a.answer)
}

#[test]
fn a_changed_answer_taken_back_leaves_the_one_the_organiser_has() {
    let (_dir, mut st) = store("changed");
    let yes = say(&mut st, "", "ACCEPTED");
    assert!(st.claim_submission(yes, NOW).unwrap());
    let no = say(&mut st, "", "DECLINED");
    assert_eq!(said(&st, "").as_deref(), Some("DECLINED"));
    assert!(st.discard_held_send(no).unwrap());
    assert_eq!(said(&st, "").as_deref(), Some("ACCEPTED"));
    // Changed twice: each held answer goes back to the one before it was given.
    let maybe = say(&mut st, "", "TENTATIVE");
    assert!(st.discard_held_send(maybe).unwrap());
    let no = say(&mut st, "", "DECLINED");
    assert!(st.discard_held_send(no).unwrap());
    assert_eq!(said(&st, "").as_deref(), Some("ACCEPTED"));
}

/// What sorting goes by: the message, with no need of the event's own name.
#[test]
fn a_message_is_answered_until_its_answer_is_taken_back() {
    let (_dir, mut st) = store("message");
    let answer = |st: &Store| st.message_answer("acct1", "m1").unwrap();
    assert_eq!(answer(&st), None);
    let yes = say(&mut st, "", "ACCEPTED");
    assert_eq!(answer(&st).as_deref(), Some("ACCEPTED"));
    assert_eq!(st.message_answer("acct1", "m2").unwrap(), None, "a later invitation asks again");
    assert_eq!(st.answers_message(yes).unwrap(), Some(("acct1".into(), "m1".into())));
    assert!(st.discard_held_send(yes).unwrap());
    assert_eq!(answer(&st), None);
    assert_eq!(said(&st, ""), None, "nor is the event answered");
    // One already sent stands again when a changed answer is taken back.
    let yes = say(&mut st, "", "ACCEPTED");
    assert!(st.claim_submission(yes, NOW).unwrap());
    let no = say(&mut st, "", "DECLINED");
    assert_eq!(answer(&st).as_deref(), Some("DECLINED"));
    assert!(st.discard_held_send(no).unwrap());
    assert_eq!(answer(&st).as_deref(), Some("ACCEPTED"));
    assert_eq!(said(&st, "").as_deref(), Some("ACCEPTED"));
}

/// The server refused it: the organiser never got it, so nobody answered.
#[test]
fn a_refused_answer_is_forgotten_and_the_one_before_it_stands() {
    let (_dir, mut st) = store("refused");
    let no = inbox_source::SendFailure::RecipientRefused;
    let now = |st: &Store| (said(st, ""), st.message_answer("acct1", "m1").unwrap());
    let yes = say(&mut st, "", "ACCEPTED");
    assert!(st.claim_submission(yes, NOW).unwrap());
    st.reject_submission(yes, &no).unwrap();
    assert_eq!(now(&st), (None, None));
    // Accepted, and that went; then declined, and that was refused.
    let yes = say(&mut st, "", "ACCEPTED");
    assert!(st.claim_submission(yes, NOW).unwrap());
    let changed = say(&mut st, "", "DECLINED");
    assert!(st.claim_submission(changed, NOW).unwrap());
    st.reject_submission(changed, &no).unwrap();
    assert_eq!(now(&st), (Some("ACCEPTED".into()), Some("ACCEPTED".into())));
    // Both on their way, and only the first is refused: the second stands, with none before it.
    let maybe = say(&mut st, "", "TENTATIVE");
    let last = say(&mut st, "", "DECLINED");
    assert!(st.claim_submission(maybe, NOW).unwrap());
    st.reject_submission(maybe, &no).unwrap();
    assert_eq!(now(&st), (Some("DECLINED".into()), Some("DECLINED".into())));
    assert!(st.discard_held_send(last).unwrap());
    assert_eq!(now(&st), (None, None));
}

/// A mailbox from a version that kept a refused answer as given.
#[test]
fn a_refused_answer_an_older_version_kept_goes_when_the_mailbox_opens() {
    for (failure, stands) in [("\"RecipientRefused\"", false), ("{\"SentElsewhere\":{\"entry\":null}}", true), ("{\"MaybeSentElsewhere\":{\"entry\":null}}", true)] {
        let (dir, mut st) = store("older");
        let yes = say(&mut st, "", "ACCEPTED");
        drop(st);
        let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
        assert_eq!(db.execute("UPDATE submission SET state='rejected',failure=?2 WHERE id=?1", rusqlite::params![yes, failure]).unwrap(), 1);
        drop(db);
        let st = Store::open(&dir.0, true).unwrap();
        assert_eq!(said(&st, "").is_some(), stands, "{failure}");
    }
}

#[test]
fn a_first_answer_taken_back_leaves_none() {
    let (_dir, mut st) = store("first");
    let no = say(&mut st, "", "DECLINED");
    // Another date of the series has an answer of its own.
    let date = say(&mut st, "1799000000000", "ACCEPTED");
    assert!(st.discard_held_send(no).unwrap());
    assert_eq!(said(&st, ""), None);
    assert_eq!(said(&st, "1799000000000").as_deref(), Some("ACCEPTED"));
    assert!(st.discard_held_send(date).unwrap());
    assert_eq!(said(&st, "1799000000000"), None);
}
