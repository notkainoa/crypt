//! What an earlier build must still be able to read. The rule: something new in an answer that
//! existed before is a field of its own with a default, which an earlier reader passes over. A new
//! word in an enum it already reads makes the whole answer unreadable to it.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use inbox_api::{Answer, BoxBackfill, BoxInfo, Command, Count, Key, MailAction, Shown};
use serde::Deserialize;

/// As `main` had it on 24 December 2026.
#[derive(Debug, PartialEq, Deserialize)]
enum Backfill {
    Complete,
    Pending,
    Unknown,
}
#[derive(Debug, Deserialize)]
struct Folder {
    id: String,
    backfill: Backfill,
}

fn folder(backfill: BoxBackfill, refused: bool) -> BoxInfo {
    BoxInfo {
        account: "a".into(),
        id: "f".into(),
        name: "Shared".into(),
        role: "custom".into(),
        count: Count { total: 0, unread: 0 },
        parent: None,
        leaf: "Shared".into(),
        depth: 0,
        hidden: false,
        backfill,
        refused,
        assigned: false,
        suggested_role: None,
        color: None,
        provider: None,
        provider_unit: None,
    }
}

#[test]
fn a_folder_that_cant_be_opened_doesnt_stop_an_earlier_reader() {
    for (new, old) in [(BoxBackfill::Complete, Backfill::Complete), (BoxBackfill::Pending, Backfill::Pending), (BoxBackfill::Unknown, Backfill::Unknown)] {
        for refused in [false, true] {
            let wire = serde_json::to_string(&folder(new, refused)).unwrap();
            let read: Folder = serde_json::from_str(&wire).expect("an earlier build reads it");
            assert_eq!((read.id.as_str(), &read.backfill), ("f", &old));
            // One that is fine is told as it always was, byte for byte.
            assert_eq!(wire.contains("refused"), refused);
            assert_eq!(serde_json::from_str::<BoxInfo>(&wire).unwrap().refused, refused);
        }
    }
}

/// Builds of that day said it with a word in `backfill`: this one reads it.
#[test]
fn the_word_that_was_there_for_a_day_is_read() {
    let wire = serde_json::to_string(&folder(BoxBackfill::Unknown, false)).unwrap().replace("\"Unknown\"", "\"Refused\"");
    // This is what went wrong: the whole of it was lost to an earlier build.
    assert!(serde_json::from_str::<Folder>(&wire).is_err());
    assert_eq!(serde_json::from_str::<BoxInfo>(&wire).unwrap().backfill, BoxBackfill::Unknown);
}

/// `Command::SubmitMailKeys` and `Answer::Bulk` before what the person saw went along.
#[derive(Debug, Deserialize)]
enum OldCommand {
    SubmitMailKeys { revision: u64, keys: Vec<Key> },
}
#[derive(Debug, Deserialize)]
enum OldAnswer {
    Bulk { op: i64, conversations: usize },
}

#[test]
fn what_the_person_saw_is_told_to_and_by_an_earlier_build() {
    let key = |id: &str| Key::new("a", id);
    let new = |seen: Vec<Shown>| serde_json::to_string(&Command::SubmitMailKeys { scope: "@inboxes".into(), revision: 7, action: MailAction::Archive, keys: vec![key("t1")], seen }).unwrap();
    // A new window and an older service: it passes over what it doesn't know.
    let OldCommand::SubmitMailKeys { revision, keys } = serde_json::from_str(&new(vec![Shown { key: key("t1"), messages: Some(2), date_ms: 5, stays: false }])).expect("an earlier service reads it");
    assert_eq!((revision, keys), (7, vec![key("t1")]));
    // An older window or phone and a new service: nothing was said of what they saw.
    let said = r#"{"SubmitMailKeys":{"scope":"@inboxes","revision":7,"action":"Archive","keys":[{"account":"a","id":"t1"}]}}"#;
    assert!(matches!(serde_json::from_str(said), Ok(Command::SubmitMailKeys { seen, .. }) if seen.is_empty()));
    assert_eq!(new(vec![]), said, "byte for byte as it was");
    for (left, word) in [(vec![], false), (vec![key("t2")], true)] {
        let wire = serde_json::to_string(&Answer::Bulk { op: 4, conversations: 1, left }).unwrap();
        let OldAnswer::Bulk { op, conversations } = serde_json::from_str(&wire).expect("an earlier window reads it");
        assert_eq!((op, conversations, wire.contains("left")), (4, 1, word));
    }
    let said = r#"{"Bulk":{"op":4,"conversations":1}}"#;
    assert!(matches!(serde_json::from_str(said), Ok(Answer::Bulk { left, .. }) if left.is_empty()));
}
