#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Going back to a backup (`scripts/check-migration.sh --install-plan`): nothing that waited in it goes
//! out by itself. The script's own SQL is run, as it stands there.

use inbox_mail::{AttachState, Draft, DraftAttachment, Mode};
use inbox_source as s;
use inbox_store::{Store, identity::InviteAnswer, repl::RelayedSend};

const NOW: i64 = 1_798_000_000_000;
const ME: &str = "owner@example.test";
const UID: &str = "choir@example.org";
const SCRIPT: &str = include_str!("../../../scripts/check-migration.sh");

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn set_up(st: &mut Store) {
    st.init_credentials().unwrap();
    st.init_google().unwrap();
    st.init_outbox().unwrap();
    st.init_submissions().unwrap();
    st.init_attachments().unwrap();
    st.init_search().unwrap();
    st.enable_projection(0).unwrap();
    st.repl_enable().unwrap();
}

fn letter(subject: &str) -> Draft {
    let mut d = inbox_mail::make_draft_at("acct1", &[ME.into()], Mode::New, None, 0).unwrap();
    d.from = Some(ME.into());
    d.fields.to = vec!["kim@example.com".into()];
    d.fields.subject = subject.into();
    d
}
fn waits(st: &mut Store, d: &Draft) -> i64 {
    st.save_new_draft(d).unwrap();
    let f = inbox_mail::freeze_at(d, "Test Owner", ME, NOW, 0, &[]).unwrap();
    st.hold(d, f, "Test Owner", ME, NOW, None, 10_000).unwrap()
}
fn answers(st: &mut Store, answer: &str) -> i64 {
    let mut d = letter(&format!("{answer}: Choir"));
    d.attachments.push(DraftAttachment {
        id: "f1".into(),
        name: "reply.ics".into(),
        mime: "text/calendar; method=REPLY; charset=UTF-8".into(),
        size: 9,
        blob: "made-up".into(),
        sha256: String::new(),
        taken_ms: 0,
        state: AttachState::Ready,
        source: None,
    });
    assert!(d.is_invitation_answer());
    let id = waits(st, &d);
    let kept = InviteAnswer { answer: answer.into(), at_ms: NOW, sequence: 0, start_ms: None, end_ms: None, location: String::new(), held: Some(id) };
    st.set_invite_answer("acct1", UID, "", &kept).unwrap();
    st.set_message_answer("acct1", "m1", &kept).unwrap();
    id
}
/// What the script prints there.
fn sql(name: &str) -> &'static str {
    let (_, rest) = SCRIPT.split_once(&format!("{name}() {{ cat <<'SQL'\n")).expect(name);
    rest.split_once("\nSQL\n").expect(name).0
}

/// The steps are pasted with their comments into the Mac's Terminal, which doesn't take "#" for one: a
/// quotation or a bracket opened there would swallow the step that holds the emails back.
#[test]
fn no_printed_comment_means_anything_to_a_shell() {
    let plan = SCRIPT.split_once("if [ \"$plan\" = yes ]; then\n    # Read-only").expect("the plan").1.split_once("\n    exit 0\n").expect("its end").0;
    let comments: Vec<&str> = plan.lines().filter_map(|l| l.split_once("echo \"#").map(|(_, said)| said.trim_end().strip_suffix('"').expect("all in one line"))).collect();
    assert!(comments.len() > 10, "{comments:?}");
    for said in comments {
        // (What the script fills in itself: numbers.)
        let said = said.replace("${open_by% }", "").replace("$version", "").replace("$reader", "");
        assert!(!said.contains(['\'', '"', '`', '(', ')', '<', '>', '&', '|', ';', '*', '?', '!', '$', '\\']), "#{said}");
    }
    // Both parts teach it first, for the second is pasted another day.
    assert_eq!(plan.matches("echo \"$plain\"").count(), 2);
    // Said last of all, after the change and only if it was made.
    assert!(plan.contains("going_back_change; going_back_left\n    echo \"SQL\""));
}

#[test]
fn nothing_that_waited_in_a_backup_goes_out_by_itself() {
    let dir = Dir(std::env::temp_dir().join(format!("inbox-back-{}", inbox_mail::new_id())));
    let mut st = Store::create(&dir.0, None, true).unwrap();
    set_up(&mut st);
    st.register(&s::Discovery {
        account: "acct1".into(),
        name: "Personal".into(),
        source_kind: "synthetic".into(),
        identity: s::Actor { name: "Test Owner".into(), endpoint: Some(ME.into()) },
        mark_hue: 0.5,
        filing: s::Filing::Labels,
        capabilities: vec![],
        stream: "main".into(),
        collections: vec![s::Collection { key: "acct1:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox }],
        label_colors: vec![],
    })
    .unwrap();
    // A planned one, one in its hold, an answer that went and the one that was to take its place, and one
    // another computer gave to this one.
    let planned = letter("Rent for \"January\"");
    let id = waits(&mut st, &planned);
    st.schedule_submission(id, NOW + 86_400_000).unwrap();
    let held = letter("");
    waits(&mut st, &held);
    let yes = answers(&mut st, "ACCEPTED");
    assert!(st.claim_submission(yes, NOW + 20_000).unwrap());
    let no = answers(&mut st, "DECLINED");
    let theirs = letter("From the other Mac");
    let f = inbox_mail::freeze_at(&theirs, "Test Owner", ME, NOW, 0, &[]).unwrap();
    let given = RelayedSend { mid: f.mid.clone(), account: "acct1".into(), raw: f.raw, envelope: f.envelope, from: ME.into(), name: "Test Owner".into(), draft: theirs.clone() };
    let relayed = st.accept_send("other-mac", &given, NOW).unwrap();
    drop(st);

    let db = rusqlite::Connection::open(dir.0.join("inbox.sqlite")).unwrap();
    db.execute_batch(sql("going_back_waiting")).unwrap();
    let list: Vec<(String, String, String)> = db.prepare(sql("going_back_list")).unwrap().query_map([], |r| Ok((r.get(2)?, r.get(3)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    let of = |subject: &str| list.iter().find(|l| l.0 == subject).map(|l| l.1.split(':').next().unwrap());
    assert_eq!(list.len(), 4, "{list:?}");
    assert!(list.iter().all(|l| l.2 == "Personal"), "whose it is: {list:?}");
    assert_eq!(of("Rent for \"January\""), Some("becomes a draft"));
    assert_eq!(of("(no subject)"), Some("becomes a draft"));
    assert_eq!(of("DECLINED: Choir"), Some("not sent"));
    assert_eq!(of("From the other Mac"), Some("not sent from here"));
    let left = || db.query_row(sql("going_back_left"), [], |r| r.get::<_, String>(0)).unwrap();
    assert!(left().starts_with("4 emails"), "{}", left());
    db.execute_batch(sql("going_back_change")).unwrap();
    assert!(left().starts_with("0 emails"), "{}", left());
    let told: Option<String> = db.query_row("SELECT state FROM relay_origin WHERE mid=?1", [&f.mid], |r| r.get(0)).unwrap();
    assert_eq!(told.as_deref(), Some("unconfirmed"), "the other computer waits no longer");
    let waiting: i64 = db.query_row("SELECT count(*) FROM submission WHERE state IN ('held','scheduled')", [], |r| r.get(0)).unwrap();
    assert_eq!(waiting, 0);
    let state = |id: i64| db.query_row("SELECT state FROM submission WHERE id=?1", [id], |r| r.get::<_, String>(0)).unwrap();
    assert_eq!((state(no).as_str(), state(relayed).as_str()), ("canceled", "unconfirmed"));
    drop(db);

    let st = Store::open(&dir.0, true).unwrap();
    let mut drafts = st.drafts("acct1").unwrap();
    drafts.sort();
    let mut wanted = vec![planned.id, held.id];
    wanted.sort();
    assert_eq!(drafts, wanted, "no broken draft of an answer or of another computer's email");
    assert!(drafts.iter().all(|d| st.draft(d).unwrap().went.is_some()), "Send asks first: it may have gone");
    // The organiser has the first answer, never the second.
    assert_eq!(st.invite_answer("acct1", UID, "").unwrap().map(|a| a.answer).as_deref(), Some("ACCEPTED"));
    assert_eq!(st.message_answer("acct1", "m1").unwrap().as_deref(), Some("ACCEPTED"));
}
