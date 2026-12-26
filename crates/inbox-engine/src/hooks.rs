//! What a finished command did to mail, for hooks: opened, marked done, trashed, starred,
//! labelled or snoozed. The service's hub reads a command's intent as it hands it to the engine
//! and, when the engine answers that it changed something, tells the hook worker (inbox-server's
//! agents::hooks). Nothing here waits or runs: a signal is a few ids, made from what was already
//! asked and answered, so hooks cost the engine and the app nothing.
//!
//! New mail and accepted sends are the engine's own feeds (NewMail, WatchEvents); they are not
//! commands and don't pass through here. A whole-mailbox action (SubmitMailAll) names no
//! conversations and raises no signal.

use crate::{Answer, Command, Edit, Key, MailAction, MailBatchOutcome, Target};

/// The most conversations one command signals: a selection of hundreds is one action of the
/// person's, not hundreds of hook runs.
pub const MOST: usize = 50;

/// What was done to the conversations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    Opened,
    Archived,
    Deleted,
    Starred,
    /// A label put on, or a move to a label or folder: its mailbox id.
    Labeled(String),
    /// Snoozed until this time (UTC ms).
    Snoozed(i64),
}

/// The conversations it was done to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Which {
    Keys(Vec<Key>),
    /// Conversation ids as the tools give them (SubmitMailBatch), to be located.
    Ids(Vec<String>),
}

/// One finished action on mail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    pub did: Did,
    pub which: Which,
}

/// What a command will have done to mail if the engine answers that it did; None for every
/// command hooks don't hear of.
pub fn intent(command: &Command) -> Option<Signal> {
    let keys = |keys: &[Key]| Which::Keys(keys.iter().take(MOST).cloned().collect());
    match command {
        Command::Open { key, .. } => Some(Signal { did: Did::Opened, which: keys(std::slice::from_ref(key)) }),
        Command::Act { target: Target::Thread(key), edit, .. } => {
            let did = match edit {
                Edit::Archive => Did::Archived,
                Edit::Trash => Did::Deleted,
                Edit::Star(true) => Did::Starred,
                Edit::Star(false) | Edit::Read(_) => return None,
            };
            Some(Signal { did, which: keys(std::slice::from_ref(key)) })
        }
        Command::SubmitMail { key, action, .. } => Some(Signal { did: did(action)?, which: keys(std::slice::from_ref(key)) }),
        Command::SubmitMailKeys { keys: picked, action, .. } => Some(Signal { did: did(action)?, which: keys(picked) }),
        Command::SubmitMailBatch { preview: false, conversations, action: Some(action), .. } => Some(Signal { did: did(action)?, which: Which::Ids(conversations.clone()) }),
        Command::Snooze { key, until_ms, .. } => Some(Signal { did: Did::Snoozed(*until_ms), which: keys(std::slice::from_ref(key)) }),
        _ => None,
    }
}

/// What a mail action is, for a hook; None for the ones no event names (read, unstar, spam, a
/// label taken off).
fn did(action: &MailAction) -> Option<Did> {
    match action {
        MailAction::Archive => Some(Did::Archived),
        MailAction::Trash => Some(Did::Deleted),
        MailAction::Star(true) => Some(Did::Starred),
        MailAction::Label { collection, apply: true } | MailAction::Move { collection } => Some(Did::Labeled(collection.clone())),
        MailAction::Star(false) | MailAction::Read(_) | MailAction::Spam(_) | MailAction::Label { apply: false, .. } => None,
    }
}

/// The signal as the engine's answer leaves it: None when nothing changed, and a batch's
/// conversations cut to the ones that did.
pub fn outcome(signal: Signal, answer: &Answer) -> Option<Signal> {
    match (answer, signal.which) {
        (Answer::NoChange | Answer::MailBatchPreview { .. }, _) => None,
        (Answer::MailBatch(outcomes), Which::Ids(ids)) => {
            let done: Vec<String> = ids.into_iter().zip(outcomes).filter(|(_, outcome)| matches!(outcome, MailBatchOutcome::Done(_))).map(|(id, _)| id).take(MOST).collect();
            (!done.is_empty()).then_some(Signal { did: signal.did, which: Which::Ids(done) })
        }
        // A batch answered any other way didn't say which changed.
        (_, Which::Ids(_)) => None,
        // (Some were left alone: mail came to them meanwhile.)
        (Answer::Bulk { left, .. }, Which::Keys(keys)) if !left.is_empty() => Some(Signal { did: signal.did, which: Which::Keys(keys.into_iter().filter(|k| !left.contains(k)).collect()) }),
        (Answer::Opened { .. } | Answer::Action(_) | Answer::Bulk { .. }, which) => Some(Signal { did: signal.did, which }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PresetId, ViewQuery};

    fn key(id: &str) -> Key {
        Key::new("acct", id)
    }

    fn view() -> ViewQuery {
        ViewQuery::new(PresetId::Runway)
    }

    #[test]
    fn the_app_s_own_actions_are_heard() {
        let archive = Command::Act { target: Target::Thread(key("c1")), view: view(), revision: 1, edit: Edit::Archive, seen: vec![] };
        assert_eq!(intent(&archive), Some(Signal { did: Did::Archived, which: Which::Keys(vec![key("c1")]) }));
        let trash = Command::SubmitMail { key: key("c1"), scope: "@inboxes".into(), revision: 1, action: MailAction::Trash, seen: vec![] };
        assert_eq!(intent(&trash).map(|signal| signal.did), Some(Did::Deleted));
        let star = Command::SubmitMailKeys { scope: "@inboxes".into(), revision: 1, action: MailAction::Star(true), keys: vec![key("c1"), key("c2")], seen: vec![] };
        assert_eq!(intent(&star), Some(Signal { did: Did::Starred, which: Which::Keys(vec![key("c1"), key("c2")]) }));
        let label = Command::SubmitMail { key: key("c1"), scope: "@live".into(), revision: 1, action: MailAction::Label { collection: "Label_7".into(), apply: true }, seen: vec![] };
        assert_eq!(intent(&label).map(|signal| signal.did), Some(Did::Labeled("Label_7".into())));
        let snooze = Command::Snooze { key: key("c1"), until_ms: 9, seen: vec![] };
        assert_eq!(intent(&snooze).map(|signal| signal.did), Some(Did::Snoozed(9)));
    }

    #[test]
    fn what_no_event_names_is_not_heard() {
        let read = Command::SubmitMail { key: key("c1"), scope: "@live".into(), revision: 1, action: MailAction::Read(true), seen: vec![] };
        assert_eq!(intent(&read), None);
        let unstar = Command::Act { target: Target::Thread(key("c1")), view: view(), revision: 1, edit: Edit::Star(false), seen: vec![] };
        assert_eq!(intent(&unstar), None);
        let off = Command::SubmitMail { key: key("c1"), scope: "@live".into(), revision: 1, action: MailAction::Label { collection: "L".into(), apply: false }, seen: vec![] };
        assert_eq!(intent(&off), None);
        let all = Command::SubmitMailAll { scope: "@inboxes".into(), revision: 1, action: MailAction::Archive, except: vec![] };
        assert_eq!(intent(&all), None);
        let preview = Command::SubmitMailBatch { preview: true, scope: "@live".into(), conversations: vec!["c1".into()], action: Some(MailAction::Archive), seen: vec![] };
        assert_eq!(intent(&preview), None);
        assert_eq!(intent(&Command::Directory), None);
    }

    #[test]
    fn nothing_changed_is_no_event() {
        let signal = Signal { did: Did::Archived, which: Which::Keys(vec![key("c1")]) };
        assert_eq!(outcome(signal.clone(), &Answer::NoChange), None);
        assert_eq!(outcome(signal.clone(), &Answer::Action(4)), Some(signal.clone()));
        assert_eq!(outcome(signal.clone(), &Answer::Bulk { op: 4, conversations: 1, left: vec![] }), Some(signal));
    }

    #[test]
    fn a_batch_signals_only_what_changed() {
        let signal = Signal { did: Did::Archived, which: Which::Ids(vec!["a".into(), "b".into(), "c".into()]) };
        let answer = Answer::MailBatch(vec![MailBatchOutcome::Done(1), MailBatchOutcome::Unchanged, MailBatchOutcome::Done(1)]);
        assert_eq!(outcome(signal.clone(), &answer), Some(Signal { did: Did::Archived, which: Which::Ids(vec!["a".into(), "c".into()]) }));
        let none = Answer::MailBatch(vec![MailBatchOutcome::Unchanged, MailBatchOutcome::NotFound, MailBatchOutcome::NoInbox]);
        assert_eq!(outcome(signal, &none), None);
    }

    #[test]
    fn a_large_selection_signals_only_its_first() {
        let keys: Vec<Key> = (0..200).map(|n| key(&format!("c{n}"))).collect();
        let command = Command::SubmitMailKeys { scope: "@inboxes".into(), revision: 1, action: MailAction::Archive, keys, seen: vec![] };
        let Some(Signal { which: Which::Keys(kept), .. }) = intent(&command) else { panic!("no signal") };
        assert_eq!(kept.len(), MOST);
    }
}