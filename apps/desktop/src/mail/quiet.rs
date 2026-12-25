//! Mute and block in the mail model: the commands act on the cursor's conversation (Mute marks it
//! done, Block deletes it, each with its own undo, which the engine takes the mute or the block
//! back with), and the engine's lists are kept for the menu, the reader and Settings.
use super::{Edit, Effect, Effects, Item, Mail, Notice, NoticeKind, UndoRef};
use inbox_api::Key;
use inbox_api::quiet::{Blocked, Muted, Quiet};

/// For the engine (App::quiet_act).
#[derive(Clone, Debug, PartialEq)]
pub enum QuietAct {
    Mute { key: Key, on: bool },
    Block { address: String, name: String, on: bool, from: Option<Key> },
}

impl Mail {
    /// The engine's lists (Quiet).
    pub fn set_quiet(&mut self, quiet: Quiet) {
        if self.quiet != quiet {
            self.quiet = quiet;
            self.revs.reader += 1;
            self.revs.overlay += 1;
        }
    }
    pub fn quiet(&self) -> &Quiet {
        &self.quiet
    }
    pub fn is_muted(&self, key: &Key) -> bool {
        self.quiet.muted.iter().any(|m| m.a == key.account && m.conversation == key.id)
    }
    pub fn is_blocked(&self, address: &str) -> bool {
        let address = address.trim().to_lowercase();
        self.quiet.blocked.iter().any(|b| b.address == address)
    }
    /// Who Block names on a conversation: its first sender who isn't the person, by name (their
    /// address when they gave none), and their address.
    pub fn block_target(&self, key: &Key) -> Option<(String, String)> {
        let s = self.summary(key)?;
        let p = s.people.iter().find(|p| p.sender && !p.me && p.address.as_deref().is_some_and(|a| a.contains('@')))?;
        let address = p.address.clone()?;
        let name = if p.name.trim().is_empty() { address.clone() } else { p.name.clone() };
        Some((name, address))
    }
    /// Whether an account's conversations offer Mute and Block: mail of the person's own (the
    /// engine moves it), never the demo's.
    pub fn can_quiet(&self, account: &str) -> bool {
        self.directory().account(account).is_some_and(|a| a.info.kind != "synthetic")
    }

    /// Mute (marked done as E does, its undo unmutes) or Unmute the cursor's conversation.
    pub(super) fn mute_step(&mut self, on: bool, now: f64, fx: &mut Effects) {
        let Some(Item::Thread(key)) = self.cursor() else { return };
        let subject = self.summary(&key).map(|s| s.facts.subject.clone());
        let inbox = self.inbox_box(&key.account);
        let in_inbox = inbox.is_some_and(|b| self.summary(&key).is_some_and(|s| s.mailboxes.contains(&b)));
        let goes = on && in_inbox && self.rights(&key).archive;
        if goes && self.waits_for_a_look(&key, now, fx) {
            return;
        }
        if on {
            self.quiet.muted.insert(0, Muted { a: key.account.clone(), conversation: key.id.clone(), at_ms: 0 });
        } else {
            self.quiet.muted.retain(|m| !(m.a == key.account && m.conversation == key.id));
        }
        self.revs.reader += 1;
        let quiet = QuietAct::Mute { key: key.clone(), on };
        if goes {
            self.remove_thread(key.clone(), Edit::Archive, now, fx);
            self.say_instead(crate::words::MUTED, &quiet);
        } else {
            self.show_notice(NoticeKind::Info, (if on { crate::words::MUTED } else { crate::words::UNMUTED }).to_owned(), subject, UndoRef::None, now, fx);
        }
        fx.push(Effect::Quiet(quiet));
    }

    /// Block the cursor's conversation's sender (it's deleted as # does, its undo unblocks), or
    /// Unblock them.
    pub(super) fn block_step(&mut self, on: bool, now: f64, fx: &mut Effects) {
        let Some(Item::Thread(key)) = self.cursor() else { return };
        let Some((name, address)) = self.block_target(&key) else { return };
        let subject = self.summary(&key).map(|s| s.facts.subject.clone());
        let goes = on && self.rights(&key).trash;
        if goes && self.waits_for_a_look(&key, now, fx) {
            return;
        }
        let quiet = QuietAct::Block { address: address.clone(), name: name.clone(), on, from: Some(key.clone()) };
        self.note_blocked(&address, &name, on);
        if goes {
            self.remove_thread(key.clone(), Edit::Trash, now, fx);
            self.say_instead(&crate::words::blocked(&name), &quiet);
        } else {
            let words = if on { crate::words::blocked(&name) } else { crate::words::unblocked(&name) };
            self.show_notice(NoticeKind::Info, words, subject, UndoRef::None, now, fx);
        }
        fx.push(Effect::Quiet(quiet));
    }

    /// Settings' Unblock.
    pub(super) fn unblock_step(&mut self, address: String, fx: &mut Effects) {
        let name = self.quiet.blocked.iter().find(|b| b.address == address).map(|b| b.name.clone()).unwrap_or_default();
        self.note_blocked(&address, &name, false);
        fx.push(Effect::Quiet(QuietAct::Block { address, name, on: false, from: None }));
    }

    /// The list as it will be, until the engine's answer replaces it.
    fn note_blocked(&mut self, address: &str, name: &str, on: bool) {
        let address = address.trim().to_lowercase();
        self.quiet.blocked.retain(|b| b.address != address);
        if on {
            self.quiet.blocked.insert(0, Blocked { address, name: name.to_owned(), at_ms: 0 });
        }
        self.revs.reader += 1;
        self.revs.overlay += 1;
    }

    /// The notice the move just showed says what was done instead (as Remind me's does), and so
    /// does Z's "Undone: …" for it; the rule made with the move goes on the action, for Redo.
    fn say_instead(&mut self, words: &str, quiet: &QuietAct) {
        // The move's own notice, not one still up from before: a move whose row stays in this
        // mailbox (Starred's, All mail's) shows its notice only once the engine has it.
        let Some(id) = self.acts.back().map(|a| a.id) else { return };
        if let Notice::Shown { text, undo, .. } = &mut self.notice
            && *undo == UndoRef::Pending(id)
        {
            words.clone_into(text);
            self.revs.notice += 1;
            if let Some(h) = self.history.last_mut().filter(|h| h.undo == *undo) {
                words.clone_into(&mut h.text);
                h.quiet = Some(quiet.clone());
            }
        }
    }
}
