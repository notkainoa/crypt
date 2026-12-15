//! Split view's part of the mail's state: the list keeps a column and the conversation reads
//! beside it (shell/split.rs draws it; Settings › Appearance › View chooses it).
//!
//! The list keeps the keys. J, K and the arrows move its cursor and the conversation under it
//! shows beside the list at once, as a conversation the keys step onto does (`open_stepped`):
//! its text is fetched, and it's read once the keys have rested on it. A click shows a row's
//! conversation and reads it now. The pointer moves the cursor as it does in Zen (E, X and the
//! rest act on the row under it) and never changes what's beside the list. Return takes the keys
//! into the conversation; Escape brings them back, and Escape again puts the conversation away:
//! nothing is shown until a row is chosen.
//!
//! All of it is here and in three small calls from `Mail::step`, so Zen's state is untouched
//! while Split is off.

use std::cell::Cell;


use super::{Effect, Effects, Event, Item, Key, LAND_SECS, Mail, Overlay, Reply, Selection};

/// What Split view keeps.
#[derive(Clone, Debug, Default)]
pub struct State {
    /// The window has Split's room this frame (the shell says so before it builds anything).
    wide: Cell<bool>,
    /// A conversation is shown beside the list: a row was chosen, by the keys or a click.
    shown: bool,
    /// The app is putting the cursor on a list's first row, not the person.
    resting: bool,
}

/// What an event means for the conversation beside the list, read before it's applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hint {
    None,
    /// The keys chose a row, or a click did.
    Choose,
    /// Escape with nothing else to go back from.
    PutAway,
}

/// How things stood before an event, for `Mail::split_after`.
pub(super) struct Before {
    hint: Hint,
    /// The place on screen (`Mail::navigate` starts another).
    epoch: u64,
    /// The conversation beside the list, where the pointer had the cursor on another row.
    apart: Option<Key>,
}

impl Mail {
    /// The window is wide enough for Split view (shell/mod.rs, each frame).
    pub fn set_split_wide(&self, wide: bool) {
        self.split.wide.set(wide);
    }

    /// Split view is what the window shows: chosen, in a window with room, over a mailbox's own
    /// list. Search, the attachment browser, cleanup, the screener, Drafts and Scheduled take the
    /// whole window as they do in Zen.
    pub fn split_on(&self) -> bool {
        // Split is how a conversation reads whenever the window has room: the list is Zen's,
        // full width, until a conversation is open (shell/split.rs `active`).
        self.split.wide.get()
            && self.finder.is_none()
            && self.browse.place.is_none()
            && !self.cleaning()
            && !self.screening()
            && !self.in_drafts()
            && !self.in_scheduled()
            && !self.dir.none()
    }

    /// The conversation Split view shows beside the list: the open one, else the one a row's
    /// choice put there.
    pub fn split_key(&self) -> Option<&Key> {
        if !self.split_on() {
            return None;
        }
        match &self.selection {
            Selection::Reading { thread, .. } => Some(thread),
            _ if self.split.shown => self.reader.key.as_ref(),
            _ => None,
        }
    }

    /// The conversation on screen in the reader: the open one, or Split view's.
    pub fn shown_key(&self) -> Option<&Key> {
        self.open_key().or_else(|| self.split_key())
    }

    /// The conversation beside the list while the keys are on the list (not an open one).
    pub(super) fn split_beside(&self) -> Option<&Key> {
        if matches!(self.selection, Selection::Reading { .. }) { None } else { self.split_key() }
    }

    /// The app puts the cursor on a list's first row, unseen, so the first key has a place to
    /// act from: nothing is chosen by it.
    pub fn rest_cursor(&mut self) -> Effects {
        self.split.resting = true;
        let fx = self.step(Event::Move(1), 0.0);
        self.split.resting = false;
        self.cursor_unshown();
        fx
    }

    pub(super) fn split_before(&self, event: &Event) -> Before {
        let mut before = Before { hint: Hint::None, epoch: self.epoch, apart: None };
        if !self.split_on() {
            return before;
        }
        before.hint = match event {
            // The keys step the conversation beside the list only while one is shown; on Zen's
            // full-width list they move the cursor and nothing opens.
            Event::Move(_) if !self.split.resting && self.overlay == Overlay::None && self.split.shown => Hint::Choose,
            Event::SplitShow(_) | Event::Activate(_) | Event::OpenCursor => Hint::Choose,
            // Back from a conversation goes back to Zen's list, whether the keys were in it or not.
            Event::Back if self.overlay == Overlay::None && self.reply == Reply::Closed && !self.picking() => Hint::PutAway,
            // The tab already in view, pressed while a conversation is beside its list: back to
            // that tab's list, as Back does (another tab goes to its own list anyway).
            Event::SetTab(t) if self.split.shown && self.overlay == Overlay::None && self.reply == Reply::Closed && !self.picking() && self.splits_here() && self.page() == format!("split-{t}") => Hint::PutAway,
            _ => Hint::None,
        };
        before.apart = self.split_beside().filter(|k| !matches!(&self.selection, Selection::Cursor(Item::Thread(c)) if c == *k)).cloned();
        before
    }

    pub(super) fn split_after(&mut self, before: Before, now: f64, fx: &mut Effects) {
        // Another place (a split's tab, a label, a mailbox): its list comes up with nothing
        // chosen, as it comes up with no row filled. So too while the window is too narrow for
        // Split, or Zen is chosen: what was beside the list comes back with the room for it,
        // unless the person has gone somewhere else since.
        if self.epoch != before.epoch && !matches!(self.selection, Selection::Reading { .. }) {
            self.split.shown = false;
        }
        if !self.split_on() {
            return;
        }
        let hint = before.hint;
        let was = self.split.shown;
        match hint {
            Hint::Choose => self.split.shown = true,
            Hint::PutAway => self.split.shown = false,
            Hint::None => {}
        }
        // The pointer had the cursor on another row and what was done there moved it on (Done,
        // Delete, Undo): the conversation being read stays beside the list.
        if let Some(read) = before.apart
            && hint == Hint::None
            && self.split.shown
            && matches!(self.selection, Selection::Cursor(_))
            && self.reader.key.as_ref() != Some(&read)
            && self.list.position(&Item::Thread(read.clone())).is_some()
        {
            self.open_reader(read, false);
            self.reader.was_open = true;
            return;
        }
        let cursor = match &self.selection {
            Selection::Reading { .. } => {
                self.split.shown = true;
                None
            }
            Selection::Cursor(Item::Thread(k)) => Some(k.clone()),
            // A bundle's row, or no row at all: nothing to show.
            Selection::Cursor(_) if hint == Hint::Choose => {
                self.split.shown = false;
                None
            }
            Selection::Cursor(_) => None,
            Selection::Empty => {
                self.split.shown = false;
                None
            }
        };
        if self.split.shown != was {
            self.revs.reader += 1;
            self.revs.list += 1;
            self.list.version = self.list.version.wrapping_add(1);
        }
        let Some(key) = cursor.filter(|_| self.split.shown) else { return };
        // The keys chose the row the pointer had put the cursor on: the reader follows.
        if hint == Hint::Choose && self.reader.key.as_ref() != Some(&key) {
            self.open_reader(key.clone(), false);
        }
        // Beside the list it's on screen as an open conversation is: fetched now, read once the
        // keys rest on it (Mail::step's Tick), never as a held key passes.
        if self.reader.key.as_ref() == Some(&key) && !self.reader.was_open {
            self.split_step(key, now, fx);
        }
    }

    fn split_step(&mut self, key: Key, now: f64, fx: &mut Effects) {
        let demo = self.is_demo(&key.account);
        self.reader.held_open = true;
        self.stepped_at = now;
        self.stepping = true;
        self.open_reader(key, !demo);
        self.stepping = false;
        self.reader.was_open = true;
        fx.push(Effect::WakeAt(now + LAND_SECS + 0.02));
    }

    /// A click on a row in Split view: its conversation beside the list, read now, the keys
    /// still the list's.
    pub(super) fn split_show(&mut self, key: Key, fx: &mut Effects) {
        if !self.split_on() {
            self.activate(Item::Thread(key), super::Focus::Reader, fx);
            return;
        }
        self.opened_from = None;
        self.set_selection(Selection::Cursor(Item::Thread(key.clone())));
        if self.reader.key.as_ref() != Some(&key) {
            self.open_reader(key.clone(), false);
        }
        if !self.split.shown {
            self.split.shown = true;
            self.revs.reader += 1;
        }
        self.revs.list += 1;
        self.list.version = self.list.version.wrapping_add(1);
        self.reader.held_open = false;
        self.open_reader(key, true);
        fx.push(Effect::Focus(super::FocusTarget::List));
    }

    /// Split view was just chosen: the row the keys are on is the one beside the list, so
    /// switching from Zen keeps the person's place.
    pub(super) fn split_enter(&mut self) {
        if self.keys_driving && matches!(self.selection, Selection::Cursor(Item::Thread(_))) {
            self.split.shown = true;
        }
    }

    /// Nothing is shown beside the list (the app's own cursor moves).
    pub(super) fn split_put_away(&mut self) {
        if self.split.shown {
            self.split.shown = false;
            self.revs.reader += 1;
            self.revs.list += 1;
            self.list.version = self.list.version.wrapping_add(1);
        }
    }
}
