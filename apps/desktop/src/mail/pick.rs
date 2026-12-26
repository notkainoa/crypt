//! Picking several conversations and acting on all of them at once. X picks the cursor's
//! conversation, Shift-J/K and Shift-click extend from where picking began, Cmd-click toggles
//! a row, Cmd-A picks every conversation in view (and offers the rest of the mailbox when more
//! than are loaded). E, #, S, Shift-U, L and V then act on all of them with one notice and one
//! undo; Escape lets them go. The list shows the change in the frame; the engine catches up.


use super::*;

/// What a bulk action does.
#[derive(Clone, Debug, PartialEq)]
pub enum Bulk {
    Archive,
    Delete,
    Star(bool),
    Read(bool),
    Label { collection: String, apply: bool },
    Move(String),
    Spam(bool),
    Remind(i64),
}

/// What a move on an account with labels (no folders) takes off.
enum Off {
    Inbox,
    Label(String),
    /// Trash or Spam, which the engine's own Move takes off with the rest.
    Held,
    Nothing,
}

impl Mail {
    /// The conversations picked, in the order they were picked.
    pub fn picked(&self) -> &[Key] {
        &self.picked
    }

    pub fn picking(&self) -> bool {
        !self.picked.is_empty() || self.pick_all
    }

    /// How many are picked: with everything picked, the mailbox's count less those let go.
    pub fn picked_count(&self) -> usize {
        if self.pick_all { self.list.count.total.saturating_sub(self.pick_except.len()) } else { self.picked.len() }
    }

    pub fn is_picked(&self, key: &Key) -> bool {
        if self.pick_all {
            return !self.pick_except.contains(key);
        }
        if self.picked.len() < 32 {
            return self.picked.contains(key);
        }
        // A set beside the list, made again when the picks change (pick_rev): with thousands
        // picked, every row asked this each frame (scale).
        let mut cache = self.picked_set.borrow_mut();
        if cache.as_ref().is_none_or(|(rev, n, _)| *rev != self.pick_rev || *n != self.picked.len()) {
            *cache = Some((self.pick_rev, self.picked.len(), self.picked.iter().cloned().collect()));
        }
        cache.as_ref().is_some_and(|(_, _, set)| set.contains(key))
    }

    /// The picked conversations are in more than one account: a label or folder is one
    /// account's, so none is offered for all of them (7W1).
    pub fn picks_span_accounts(&self) -> bool {
        if self.pick_all && !matches!(self.route.scope, MailScope::Mailbox(_)) && self.dir.accounts.len() > 1 {
            return true;
        }
        let first = self.picked.first().map(|k| k.account.as_str());
        self.picked.iter().any(|k| Some(k.account.as_str()) != first)
    }

    /// Bumped whenever the picks change (for the rows' cache).
    pub fn pick_rev(&self) -> u64 {
        self.pick_rev
    }

    /// Every conversation in view is picked and the mailbox holds more than are loaded: how
    /// many it holds in all (for "Select all 3,214 in Inbox").
    pub fn more_to_pick(&self) -> Option<usize> {
        if self.pick_all || self.picked.is_empty() {
            return None;
        }
        // In search's results: every result loaded is picked and more are to come.
        if let Some(f) = self.finder.as_ref().filter(|f| !f.query.trim().is_empty()) {
            let loaded = self.thread_keys();
            return (!self.find_pick_all && f.next.is_some() && f.total > loaded.len() && loaded.iter().all(|k| self.is_picked(k))).then_some(f.total);
        }
        // A tab of Receipts, or a month folded: what is shown is all there is to pick.
        if self.receipts_drawn().is_some_and(|d| d.narrowed) {
            return None;
        }
        // Conversations, not rows (rows count the day headings too: "Select all 405" of 401).
        let total = self.list.count.total;
        let loaded: Vec<Key> = self.thread_keys();
        let kept = self.kept_behind();
        (total > loaded.len() && loaded.iter().all(|k| kept.contains(k) || self.is_picked(k))).then_some(total)
    }

    /// What picking the rest is called, in the band and in ⌘K alike: search's results by
    /// their count, a mailbox by its name.
    pub fn more_to_pick_words(&self) -> Option<String> {
        let total = self.more_to_pick()?;
        Some(match self.finder.as_ref() {
            // The engine gives up to 1,000 results: past that, say it's the first 1,000.
            Some(f) if !f.query.trim().is_empty() && f.more => crate::words::plural_grouped(total, "Select the first {n} results", "Select the first {n} results"),
            Some(f) if !f.query.trim().is_empty() => crate::words::plural_grouped(total, "Select all {n} results", "Select all {n} results"),
            _ => crate::words::fill("Select all {n} in {mailbox}", &[("n", &crate::mail::dir::grouped(total)), ("mailbox", &self.list_name())]),
        })
    }

    /// Every conversation in the mailbox is picked (less any let go), whether held or not.
    pub fn picking_everything(&self) -> bool {
        self.pick_all
    }

    /// Exceptions to the entire-mailbox selection, including rows no longer on screen.
    pub fn pick_exceptions(&self) -> &[Key] {
        &self.pick_except
    }

    /// The conversations the cursor moves over (search's results while searching).
    pub(super) fn thread_keys(&self) -> Vec<Key> {
        if let Some(f) = &self.finder {
            return if f.query.trim().is_empty() { Vec::new() } else { self.found().into_iter().map(|s| s.key.clone()).collect() };
        }
        if let Some(drawn) = self.receipts_drawn() {
            return drawn.keys.clone();
        }
        // A closed sender's row stands for every conversation behind it (mail/fold.rs).
        let mut keys = Vec::new();
        for r in self.list.held() {
            match r {
                Row::Thread(s) | Row::Member { row: s, .. } => keys.push(s.key.clone()),
                Row::Sender(s) if !s.open => keys.extend(s.keys()),
                _ => {}
            }
        }
        keys
    }

    /// What a closed sender's row keeps when the rest behind it is done (mail with a day still to
    /// come): picking past the row, or everything, leaves it there too.
    fn kept_behind(&self) -> std::collections::HashSet<Key> {
        if self.finder.is_some() || self.receipts_drawn().is_some() {
            return Default::default();
        }
        let closed = self.list.held().iter().filter_map(|r| if let Row::Sender(s) = r { (!s.open && !s.rest().is_empty()).then_some(s) } else { None });
        closed.flat_map(|s| s.members.iter().filter(|m| m.ahead.is_some()).map(|m| m.key.clone())).collect()
    }

    /// These aren't picked any more, however they came to be moved.
    pub(crate) fn let_go(&mut self, keys: &[Key]) {
        let n = self.picked.len();
        self.picked.retain(|k| !keys.contains(k));
        if self.find_pick_all {
            self.find_let_go.extend(keys.iter().cloned());
        }
        if self.picked.len() != n {
            if self.picked.is_empty() {
                self.pick_anchor = None;
                self.pick_base.clear();
            }
            self.picks_changed();
        }
    }

    pub(super) fn picks_changed(&mut self) {
        let mut had = std::mem::take(&mut self.picked_seen);
        self.picked_seen = self.picked.iter().filter_map(|k| had.remove(k).or_else(|| self.saw(k, false)).map(|s| (k.clone(), s))).collect();
        self.pick_rev += 1;
        self.revs.list += 1;
        self.revs.reader += 1;
    }

    /// What the person saw of one they act on with others. A row picked before it went out of view can have got a
    /// reply there: then it is what it showed as they picked it.
    pub(super) fn saw_picked(&self, key: &Key, stays: bool) -> Option<Shown> {
        let in_view = match &self.finder {
            Some(f) => self.found_at(key).is_some_and(|i| f.drawn.contains(&i)),
            None => self.list.position(&Item::Thread(key.clone())).is_some_and(|i| self.visible.contains(&i)),
        };
        match self.picked_seen.get(key).filter(|_| !in_view) {
            Some(s) => Some(Shown { stays, ..s.clone() }),
            None => self.saw(key, stays),
        }
    }

    /// X, or Cmd-click: this conversation in or out.
    pub(super) fn toggle_pick(&mut self, key: Key) {
        // Everything picked: X lets one go (or takes it back).
        if self.pick_all {
            if let Some(i) = self.pick_except.iter().position(|k| *k == key) {
                self.pick_except.remove(i);
            } else {
                self.pick_except.push(key.clone());
            }
            self.picked.retain(|k| !self.pick_except.contains(k));
            if self.picked_count() == 0 {
                self.clear_picks();
            } else {
                self.picks_changed();
            }
            return;
        }
        if let Some(i) = self.picked.iter().position(|k| *k == key) {
            self.picked.remove(i);
            // The pages of "Select all" still coming don't pick it again.
            if self.find_pick_all {
                self.find_let_go.push(key.clone());
            }
        } else {
            self.picked.push(key.clone());
            self.find_let_go.retain(|k| *k != key);
        }
        self.pick_anchor = Some(key);
        // A range from here adds to these (Superhuman's and Finder's rule), never replaces them.
        self.pick_base = self.picked.clone();
        if self.picked.is_empty() {
            self.pick_all = false;
        }
        self.picks_changed();
    }

    /// Shift-J/K: the cursor moves and the picks run from where picking began to it, added to
    /// those picked one by one before (X, Cmd-click).
    pub(super) fn extend_pick(&mut self, delta: i32, fx: &mut Effects) {
        // A sender's row is its conversations: the first of them going up, the last going down.
        let at = |m: &Mail| match m.cursor() {
            Some(Item::Thread(k)) => Some(k),
            Some(Item::Sender(id)) => m.list.sender(&id).and_then(|s| if delta > 0 { s.members.last() } else { s.members.first() }).map(|m| m.key.clone()),
            _ => None,
        };
        let Some(from) = at(self) else { return };
        if self.pick_anchor.is_none() || self.picked.is_empty() {
            self.pick_anchor = Some(from.clone());
            self.pick_base.clear();
        }
        self.move_cursor(delta, fx);
        if let Some(to) = at(self) {
            self.pick_range(to);
        }
    }

    /// Shift-click: the picks run from where picking began (else the cursor) to this row,
    /// and the cursor goes there.
    pub(super) fn pick_to(&mut self, key: Key, fx: &mut Effects) {
        if self.pick_anchor.is_none() || self.picked.is_empty() {
            // The pointer took the cursor along to the row it presses: the range begins where the
            // person was before.
            let before = self.before_hand.take().filter(|k| self.thread_keys().contains(k));
            self.pick_anchor = match self.cursor() {
                Some(Item::Thread(k)) if k == key && before.is_some() => before,
                Some(Item::Thread(k)) => Some(k),
                _ => Some(key.clone()),
            };
            self.pick_base.clear();
        }
        self.set_selection(Selection::Cursor(Item::Thread(key.clone())));
        fx.push(Effect::Reveal(item_key(&Item::Thread(key.clone()))));
        self.pick_range(key);
    }

    fn pick_range(&mut self, to: Key) {
        let keys = self.thread_keys();
        let Some(anchor) = self.pick_anchor.clone() else { return };
        // A range instead of everything: what else comes isn't picked.
        if self.bulk_when_held.is_none() {
            self.find_pick_all = false;
        }
        let (Some(a), Some(b)) = (keys.iter().position(|k| *k == anchor), keys.iter().position(|k| *k == to)) else { return };
        let (lo, hi) = (a.min(b), a.max(b));
        let kept = self.kept_behind();
        let range: Vec<&Key> = keys[lo..=hi].iter().filter(|k| !kept.contains(k)).collect();
        let inside: std::collections::HashSet<&Key> = range.iter().copied().collect();
        let mut picked: Vec<Key> = self.pick_base.iter().filter(|k| !inside.contains(k)).cloned().collect();
        picked.extend(range.into_iter().cloned());
        self.picked = picked;
        self.picks_changed();
    }

    /// In Receipts, only what is shown stays picked: "everything" chosen before a tab was, too.
    pub(super) fn picks_as_drawn(&mut self) {
        let Some(drawn) = self.receipts_drawn().filter(|d| d.narrowed && self.picking()) else { return };
        let was = (self.pick_all, self.picked.len());
        if std::mem::take(&mut self.pick_all) {
            let except = std::mem::take(&mut self.pick_except);
            self.picked = drawn.keys.iter().filter(|k| !except.contains(k)).cloned().collect();
        } else {
            self.picked.retain(|k| drawn.has(k));
        }
        if was != (self.pick_all, self.picked.len()) {
            self.picks_changed();
        }
    }

    /// Cmd-A: every conversation in view.
    pub(super) fn pick_all_loaded(&mut self) {
        let kept = self.kept_behind();
        self.picked = self.thread_keys().into_iter().filter(|k| !kept.contains(k)).collect();
        self.pick_anchor = self.picked.first().cloned();
        self.pick_base = self.picked.clone();
        self.picks_changed();
    }

    /// Cmd-A, or "Select all 3,214 in Inbox": every conversation in the mailbox, held or not
    /// (the engine acts on them all at once: SubmitMailAll). Nothing more is loaded for it.
    pub(super) fn pick_everything(&mut self) {
        self.pick_seen = Some(self.seen_now(false));
        self.pick_all = true;
        self.pick_except = self.kept_behind().into_iter().collect();
        self.pick_all_loaded();
        if self.missing().is_some() {
            self.want_more = true;
        }
    }

    /// A page arrived while everything is being picked: its conversations join, and the next
    /// page is asked for.
    pub(super) fn pick_page(&mut self) {
        if !self.pick_all {
            return;
        }
        let kept = self.kept_behind().into_iter().filter(|k| !self.pick_except.contains(k) && !self.picked.contains(k)).collect::<Vec<_>>();
        self.pick_except.extend(kept);
        // The held rows, less those let go (for what's shown; is_picked reads the except list).
        let keys: Vec<Key> = self.thread_keys().into_iter().filter(|k| !self.pick_except.contains(k)).collect();
        if keys != self.picked {
            self.picked = keys;
            self.picks_changed();
        }
    }

    /// `event` on `key` alone, as if nothing were picked; then the picks and the cursor are
    /// put back (less the conversation if it left the list). A Label… or Move to… opens the
    /// command menu for it (alone_target) and comes back here once a label is chosen.
    pub(super) fn alone(&mut self, key: Key, event: Event, now: f64) -> Effects {
        let saved = (std::mem::take(&mut self.picked), self.pick_all, std::mem::take(&mut self.pick_except), self.pick_anchor.take(), self.bulk_when_held.take(), self.pick_seen.take());
        let before = self.selection.clone();
        self.pick_all = false;
        self.set_selection(Selection::Cursor(Item::Thread(key.clone())));
        let opens_menu = matches!(event, Event::CommandsWith(_));
        let fx = self.step_inner(event, now);
        if opens_menu && matches!(self.overlay, Overlay::Commands { .. }) {
            self.alone_target = Some(key.clone());
        }
        let (picked, all, except, anchor, held, seen) = saved;
        let gone = if self.finder.is_some() { !self.on_results(&Selection::Cursor(Item::Thread(key.clone()))) } else { self.list.position(&Item::Thread(key.clone())).is_none() };
        self.picked = picked.into_iter().filter(|k| !(gone && *k == key)).collect();
        self.pick_all = all;
        self.pick_except = except;
        self.pick_anchor = anchor;
        self.bulk_when_held = held;
        self.pick_seen = seen;
        self.picks_changed();
        // The cursor goes back where it was, if its row is still here.
        let back = match &before {
            Selection::Cursor(_) if self.finder.is_some() => self.on_results(&before),
            Selection::Cursor(item) => self.list.position(item).is_some(),
            _ => true,
        };
        if back {
            self.set_selection(before);
        }
        fx
    }

    /// The demo's action on everything, or a picked subset's one action, once every row is held.
    pub(super) fn bulk_if_held(&mut self, now: f64, fx: &mut Effects) {
        if (self.pick_all || self.hold_all)
            && self.list.lo() == 0
            && self.list.end() >= self.list.total()
            && let Some((what, clear)) = self.bulk_when_held.take()
        {
            self.hold_all = false;
            self.bulk(what, now, fx);
            if clear {
                self.clear_picks();
            }
        }
    }

    /// Escape: nothing picked.
    pub(super) fn clear_picks(&mut self) {
        // What was waiting on a selection goes with it, even where nothing is picked now.
        self.hold_all = false;
        self.find_pick_all = false;
        self.bulk_when_held = None;
        if self.picked.is_empty() && !self.pick_all {
            return;
        }
        self.picked.clear();
        self.pick_except.clear();
        self.pick_seen = None;
        self.pick_anchor = None;
        self.pick_base.clear();
        self.pick_all = false;
        self.bulk_when_held = None;
        self.hold_all = false;
        self.find_pick_all = false;
        self.picks_changed();
    }

    /// The bulk action an event means while conversations are picked.
    pub(super) fn bulk_of(event: &Event) -> Option<Bulk> {
        Some(match event {
            Event::Archive => Bulk::Archive,
            Event::Delete => Bulk::Delete,
            Event::Label { collection, apply } => Bulk::Label { collection: collection.clone(), apply: *apply },
            Event::MoveTo(c) => Bulk::Move(c.clone()),
            Event::Spam(v) => Bulk::Spam(*v),
            _ => return None,
        })
    }

    /// Whether any picked conversation is unread, behind a closed sender's row too.
    pub fn picks_unread(&self) -> bool {
        self.picked.iter().any(|k| self.known_unread(k) == Some(true))
    }

    /// S and Shift-U on several: all starred unless all are, all read unless all are.
    pub(super) fn bulk_toggle(&self, star: bool) -> Bulk {
        let all = if star { self.picked.iter().all(|k| self.shown(k).is_some_and(|s| s.facts.starred)) } else { self.picked.iter().filter_map(|k| self.known_unread(k)).all(|unread| !unread) };
        if star { Bulk::Star(!all) } else { Bulk::Read(!all) }
    }

    /// Acts on every picked conversation: each change shows at once, one notice says how many,
    /// and one Z takes them all back.
    pub(super) fn bulk(&mut self, what: Bulk, now: f64, fx: &mut Effects) {
        self.picks_as_drawn();
        if !self.picking() {
            return;
        }
        if std::env::var_os("INBOX_METRICS").is_some() {
            eprintln!("inbox: bulk {what:?}: picked {} pick_all {} one_action {} finder {} rows {}..{} of {} (held_when {:?})", self.picked.len(), self.pick_all, self.one_action(), self.finder.is_some(), self.list.lo(), self.list.end(), self.list.total(), self.bulk_when_held.as_ref().map(|b| b.1));
        }
        // Everything picked in an account's mailbox: one engine action for all of it.
        // A reminder is set on each (the engine's Snooze), and Reminders' own are let go of one by
        // one. Trash and Spam say what isn't done there.
        let each = matches!(what, Bulk::Remind(_)) || (self.reminders_here() && matches!(what, Bulk::Archive | Bulk::Delete));
        // (Where senders are folded, what a row further down keeps is known once that row is here.)
        let whole = self.list.lo() == 0 && self.list.end() >= self.list.total();
        if self.pick_all && self.finder.is_none() && self.one_action() && !each && !whole && !matches!(what, Bulk::Star(_) | Bulk::Read(_)) && self.list.folding() {
            self.hold_all = true;
            self.want_more = true;
            self.bulk_when_held = Some((what, false));
            return;
        }
        if self.pick_all && self.finder.is_none() && self.one_action() && !each {
            if let Some(k) = self.thread_keys().first().cloned()
                && let Some(words) = self.held_here(&what, &k)
            {
                self.show_notice_for(NoticeKind::Info, words.to_owned(), None, UndoRef::None, 4.0, now, fx);
                return;
            }
            self.bulk_all(what, now, fx);
            return;
        }
        // Several hand-picked, or search results: one engine action on exactly those
        // (SubmitMailKeys, round 6) in bulk_keys, recorded whole and at once with one Undo.
        // The demo, everything picked: it goes once every row is held (missing() asks for them).
        if self.pick_all && self.finder.is_none() && (self.list.lo() > 0 || self.list.end() < self.list.total()) {
            let clear = self.bulk_when_held.as_ref().is_some_and(|b| b.1);
            self.bulk_when_held = Some((what, clear));
            return;
        }
        // Every search result still being picked: the action waits for the last page.
        if self.find_pick_all {
            self.bulk_when_held = Some((what, false));
            return;
        }
        if !self.picks_are_what_was_seen(now, fx) {
            return;
        }
        let keys = std::mem::take(&mut self.picked);
        self.pick_all = false;
        self.pick_except.clear();
        self.pick_seen = None;
        self.bulk_keys(what, keys, now, fx);
    }

    /// Mark All as Read on a mailbox from the sidebar: the one in view as Select All then Mark
    /// as Read would; another (an account's, not the demo's) as one engine action on it
    /// (SubmitMailAll), with its notice and Undo, without going there.
    pub(super) fn mark_all_read(&mut self, scope: MailScope, now: f64, fx: &mut Effects) {
        let unread = self.dir.unread(&scope);
        let here = scope == self.route.scope && self.finder.is_none();
        if here && !self.splits_here() && self.one_action() {
            // One engine action on the whole mailbox; nothing is picked after it.
            self.pick_all = true;
            self.pick_except.clear();
            self.bulk_all(Bulk::Read(true), now, fx);
            return;
        }
        if !self.one_action_in(&scope) {
            // Row by row (the demo, or an account that can't change mail): only the mailbox in
            // view, once every row of it is held. Nothing stays picked after it.
            if here {
                self.pick_everything();
                self.bulk_when_held = Some((Bulk::Read(true), true));
                self.bulk_if_held(now, fx);
            }
            return;
        }
        if unread == 0 {
            return;
        }
        let id_of = match &scope {
            MailScope::Inboxes => "@inboxes".to_owned(),
            MailScope::Starred => "@starred".to_owned(),
            MailScope::Mailbox(id) => id.as_str().to_owned(),
        };
        self.act_seq += 1;
        let id = self.act_seq;
        self.all_acts.push_back((id, id_of, MailAction::Read(true), Vec::new(), None));
        self.all_done.insert(id, format!("Marked read: {}", dir::grouped(unread)));
        self.all_words.insert(id, (String::new(), "mark"));
        self.show_notice(NoticeKind::Marked, format!("Marking read: {}…", dir::grouped(unread)), None, UndoRef::Pending(id), now, fx);
        if let Some(u) = self.history.last_mut() {
            u.again = None;
        }
    }

    /// Every conversation in the mailbox (less those let go) as one engine action
    /// (SubmitMailAll): shown done at once on the rows held, one notice, one Undo; the list is
    /// read again once the engine has answered.
    pub(super) fn bulk_all(&mut self, what: Bulk, now: f64, fx: &mut Effects) {
        // Where nothing in view is a label (All mail, Starred), a move only adds the label, and its
        // rows stay: as a move of picked mail does.
        let what = match what {
            Bulk::Move(c) if matches!(self.move_takes_off(), Off::Nothing) && !self.list.is_empty() && self.thread_keys().iter().all(|k| !self.rights(k).move_to) => Bulk::Label { collection: c, apply: true },
            what => what,
        };
        let action = match &what {
            Bulk::Archive => MailAction::Archive,
            Bulk::Delete => MailAction::Trash,
            Bulk::Star(v) => MailAction::Star(*v),
            Bulk::Read(v) => MailAction::Read(*v),
            Bulk::Label { collection, apply } => MailAction::Label { collection: collection.clone(), apply: *apply },
            Bulk::Move(c) => MailAction::Move { collection: c.clone() },
            Bulk::Spam(v) => MailAction::Spam(*v),
            Bulk::Remind(_) => return,
        };
        let scope = match &self.route.scope {
            MailScope::Inboxes => "@inboxes".to_owned(),
            MailScope::Starred => "@starred".to_owned(),
            MailScope::Mailbox(id) => id.as_str().to_owned(),
        };
        // New mail nobody has seen stays, as in `bulk_keys`: in a row, or behind a sender's.
        let unseen: Vec<Key> = self.thread_keys().into_iter().filter(|k| !self.pick_except.contains(k) && self.takes_out(&what, k) && (self.unseen_in(k) || self.landed_behind.contains_key(k))).collect();
        if let Some(k) = unseen.first().cloned()
            && unseen.len() + self.pick_except.len() >= self.list.count.total
        {
            return self.show_unseen(&k, now, fx);
        }
        let mut except = std::mem::take(&mut self.pick_except);
        except.extend(unseen);
        // Mark as read says how many it marks: the unread ones (review 7).
        let n = if matches!(what, Bulk::Read(true)) && except.is_empty() { self.dir.unread(&self.route.scope) } else { self.list.count.total.saturating_sub(except.len()) };
        let held: Vec<Key> = self.thread_keys().into_iter().filter(|k| !except.contains(k)).collect();
        // Done keeps every row in All mail, Starred, Sent, Drafts and on a label (a reminder's
        // leaves with it), so it leaves only where a held row actually goes (B19's rule).
        let leaving = match &what {
            Bulk::Archive => !held.iter().all(|k| self.archive_keeps_row(k)),
            Bulk::Delete | Bulk::Move(_) | Bulk::Spam(_) => true,
            Bulk::Label { collection, apply: false } => matches!(&self.route.scope, MailScope::Mailbox(id) if id.as_str() == collection),
            _ => false,
        };
        // A Done that keeps every row leaves the picks as they are, as the hand-picked one does
        // (B19); every other action here is done to the whole mailbox, with nothing picked after.
        let keep_picks = matches!(what, Bulk::Archive) && !leaving;
        // As it was when everything was picked: a list read since from further down hasn't said what came
        // at its top.
        let seen = self.pick_seen.take().map_or_else(|| self.seen_now(leaving), |s| s.leaving(leaving));
        self.list.begin_batch();
        for k in &held {
            match &what {
                _ if leaving => {
                    self.cache_drop_key(k);
                    self.list.remove(&Item::Thread(k.clone()));
                }
                Bulk::Star(v) => {
                    if let Some(s) = self.list.summary_mut(k) {
                        s.facts.starred = *v;
                    }
                }
                Bulk::Read(v) => {
                    if let Some(s) = self.list.summary_mut(k) {
                        s.facts.unread = !*v;
                    }
                    self.list.fold_read(k, !*v);
                }
                _ => {}
            }
        }
        self.list.end_batch();
        self.list.version = self.list.version.wrapping_add(1);
        self.revs.list += 1;
        if keep_picks {
            self.pick_except = except.clone();
        } else {
            self.picked.clear();
            self.pick_all = false;
            self.pick_anchor = None;
            self.pick_base.clear();
            self.picks_changed();
        }
        if leaving {
            self.set_selection(Selection::Empty);
        }
        self.act_seq += 1;
        let id = self.act_seq;
        self.all_acts.push_back((id, scope, action, except, None));
        self.all_fixed.insert(id, seen);
        if self.pick_all {
            self.pick_seen = Some(self.seen_now(false));
        }
        let verb = match &what {
            Bulk::Archive => crate::words::MARKED_DONE,
            Bulk::Delete => "Deleted",
            Bulk::Star(true) => "Starred",
            Bulk::Star(false) => "Unstarred",
            Bulk::Read(true) => "Marked read",
            Bulk::Read(false) => "Marked unread",
            Bulk::Label { apply: true, .. } => "Labeled",
            Bulk::Label { apply: false, .. } => "Label removed from",
            Bulk::Move(_) => "Moved",
            Bulk::Spam(true) => crate::words::MARKED_SPAM,
            Bulk::Spam(false) => "Moved to Inbox",
            Bulk::Remind(_) => "",
        };
        let kind = match &what {
            Bulk::Delete => NoticeKind::Deleted,
            Bulk::Star(_) => NoticeKind::Starred,
            Bulk::Read(_) => NoticeKind::Marked,
            _ => NoticeKind::Archived,
        };
        // As the one-by-one runs say it: "Archived 2,218", "Marked read: 2,218". Until the engine
        // has it recorded (its answer), it says "Archiving 2,218…" (5B2: nothing claims it's done
        // before it's kept).
        let sep = if verb.contains(' ') { ": " } else { " " };
        let doing = match &what {
            Bulk::Archive => "Marking done",
            Bulk::Delete => "Deleting",
            Bulk::Star(true) => "Starring",
            Bulk::Star(false) => "Unstarring",
            Bulk::Read(true) => "Marking read",
            Bulk::Read(false) => "Marking unread",
            Bulk::Label { apply: true, .. } => "Labeling",
            Bulk::Label { apply: false, .. } => "Removing the label from",
            Bulk::Move(_) => "Moving",
            Bulk::Spam(true) => "Marking as spam",
            Bulk::Spam(false) => "Moving to Inbox",
            Bulk::Remind(_) => "",
        };
        let small = match &what { Bulk::Archive => "mark done", Bulk::Delete => "delete", Bulk::Star(_) => "star", Bulk::Read(_) => "mark", Bulk::Label { .. } => "label", Bulk::Move(_) | Bulk::Spam(false) => "move", Bulk::Spam(true) => "mark", Bulk::Remind(_) => "change" };
        let dsep = if doing.contains(' ') { ": " } else { " " };
        self.all_done.insert(id, format!("{verb}{sep}{}", dir::grouped(n)));
        self.all_words.insert(id, (String::new(), small));
        self.show_notice(kind, format!("{doing}{dsep}{}…", dir::grouped(n)), None, UndoRef::Pending(id), now, fx);
        if let Some(u) = self.history.last_mut() {
            u.again = None;
        }
    }

    /// What a move on an account with labels takes off here.
    fn move_takes_off(&self) -> Off {
        use dir::Role;
        let everywhere = self.searches_everywhere();
        match &self.route.scope {
            _ if everywhere => Off::Nothing,
            MailScope::Inboxes => Off::Inbox,
            MailScope::Mailbox(id) => match self.dir.mailbox(id).map(|b| Role::of(&b.role)) {
                Some(Role::Inbox) => Off::Inbox,
                Some(Role::Other) => Off::Label(id.as_str().to_owned()),
                Some(Role::Trash | Role::Junk) => Off::Held,
                _ => Off::Nothing,
            },
            MailScope::Starred => Off::Nothing,
        }
    }

    /// Why an action isn't done to a conversation in Trash or Spam, where it isn't.
    fn held_here(&self, what: &Bulk, k: &Key) -> Option<&'static str> {
        let (trash, spam) = (self.in_trash(k), self.in_spam(k));
        let (r, there) = (self.rights(k), self.dir.rights(&k.account));
        if matches!(what, Bulk::Archive) && self.in_done(k) {
            return Some(crate::words::IN_DONE);
        }
        let held = (trash || spam)
            && match what {
                Bulk::Archive => there.archive && !r.archive,
                Bulk::Delete => there.trash && !r.trash,
                Bulk::Remind(_) => true,
                _ => false,
            };
        held.then_some(if trash { crate::words::IN_TRASH } else { crate::words::IN_SPAM })
    }

    /// Whether this takes a conversation out of where it is, and not only marks it. Everything that
    /// does leaves one with mail nobody has seen where it is (`waits_for_a_look`, for one alone).
    pub(super) fn takes_out(&self, what: &Bulk, k: &Key) -> bool {
        match what {
            Bulk::Archive | Bulk::Delete | Bulk::Remind(_) | Bulk::Spam(_) => true,
            // With labels and none in view to take off, a move only adds one.
            Bulk::Move(_) => self.rights(k).move_to || !matches!(self.move_takes_off(), Off::Nothing),
            Bulk::Label { collection, apply } => !apply && matches!(&self.route.scope, MailScope::Mailbox(id) if id.as_str() == collection),
            Bulk::Star(_) | Bulk::Read(_) => false,
        }
    }

    pub(super) fn bulk_keys(&mut self, what: Bulk, keys: Vec<Key>, now: f64, fx: &mut Effects) {
        let before = self.selection.clone();
        // What was picked stays picked after a star or a read, the ones it didn't change too.
        let asked = keys.clone();
        // Those with new mail nobody has seen stay (mod.rs `unseen_in`); the rest go.
        let (unseen, keys): (Vec<Key>, Vec<Key>) = keys.into_iter().partition(|k| self.takes_out(&what, k) && self.unseen_in(k));
        if keys.is_empty() && let Some(k) = unseen.first() {
            return self.show_unseen(k, now, fx);
        }
        let edit = match &what {
            Bulk::Archive => Some(Edit::Archive),
            Bulk::Remind(_) => Some(Edit::Archive),
            Bulk::Delete => Some(Edit::Trash),
            Bulk::Star(v) => Some(Edit::Star(*v)),
            Bulk::Read(v) => Some(Edit::Read(*v)),
            _ => None,
        };
        // What a place doesn't do is said, never nothing (they stay picked).
        let held = keys.first().and_then(|k| self.held_here(&what, k));
        let mut seen = std::collections::HashSet::new();
        let keys: Vec<Key> = keys
            .into_iter()
            .filter(|k| seen.insert(k.clone()))
            // Only what changes: a read one isn't marked read again (its "nothing changed" answer
            // took the whole run's notice down when it came first), and the count says what moved.
            .filter(|k| match (&what, self.shown(k)) {
                (Bulk::Read(v), _) => self.known_unread(k).is_none_or(|unread| unread == *v),
                (Bulk::Star(v), Some(s)) => s.facts.starred != *v,
                _ => true,
            })
            .filter(|k| match (&what, edit) {
                (Bulk::Remind(_), _) => self.can_remind(k),
                (Bulk::Archive, _) if self.in_done(k) => false,
                (_, Some(e)) => self.allowed(k, e),
                (Bulk::Label { .. }, None) => self.rights(k).label,
                (Bulk::Spam(v), None) => (self.has_spam(k) || (!*v && self.in_trash(k))) != *v && self.spam_action(k, *v).is_some(),
                (_, None) => self.rights(k).move_to || self.rights(k).label,
            })
            .collect();
        if keys.is_empty() {
            let words = match (&what, held) {
                (_, Some(words)) => Some(words),
                (Bulk::Remind(_), None) => Some(crate::words::REMIND_INBOX),
                _ => None,
            };
            if let Some(words) = words {
                let mut seen = std::collections::HashSet::new();
                self.picked = asked.into_iter().filter(|k| seen.insert(k.clone())).collect();
                self.show_notice_for(NoticeKind::Info, words.to_owned(), None, UndoRef::None, 4.0, now, fx);
            }
            self.picks_changed();
            return;
        }
        // What a move on labels takes off: the inbox, the label in view, or nothing (All mail,
        // Starred, Sent, a search everywhere).
        let gmail_off = self.move_takes_off();
        let leaves = |m: &Mail, w: &Bulk| match w {
            Bulk::Move(_) if matches!(gmail_off, Off::Nothing) && keys.iter().all(|k| !m.rights(k).move_to) => false,
            Bulk::Remind(_) => !m.reminders_here(),
            Bulk::Archive => !keys.iter().all(|k| m.archive_keeps_row(k)),
            Bulk::Delete | Bulk::Move(_) | Bulk::Spam(_) => true,
            Bulk::Label { collection, apply } => !apply && matches!(&m.route.scope, MailScope::Mailbox(id) if id.as_str() == collection),
            _ => false,
        };
        let leaving = leaves(self, &what);
        // Where the cursor goes when its row leaves: the next row that stays.
        let cursor = self.cursor();
        let set: std::collections::HashSet<&Key> = keys.iter().collect();
        let next = match &cursor {
            Some(Item::Thread(c)) if leaving && set.contains(c) => {
                let items = self.cursor_items();
                let at = items.iter().position(|i| matches!(i, Item::Thread(k) if k == c)).unwrap_or(0);
                let stays = |i: &Item| !matches!(i, Item::Thread(k) if set.contains(k));
                items[at..].iter().find(|i| stays(i)).or_else(|| items[..at].iter().rev().find(|i| stays(i))).cloned()
            }
            _ => None,
        };
        // One conversation's notice names it (read before its row leaves).
        let subject = if keys.len() == 1 && unseen.is_empty() { self.summary(&keys[0]).map(|s| s.facts.subject.clone()) } else { None };
        let mut ids = Vec::new();
        // Which conversation each change is for (a move on labels is two): the tally is by
        // conversation.
        let mut owners: Vec<(u64, Key)> = Vec::new();
        // Several of an account's own (not the demo's): one engine action on exactly those
        // (SubmitMailKeys, round 6: batched to the server), each row's change shown at once. A
        // move on labels is two (the label added, the one in view taken off), under one Undo.
        // A move across folder and label accounts at once goes one by one, as before.
        let mixed_move = matches!(what, Bulk::Move(_)) && keys.iter().any(|k| self.rights(k).move_to) && keys.iter().any(|k| !self.rights(k).move_to);
        let each = matches!(what, Bulk::Remind(_)) || (matches!(what, Bulk::Archive | Bulk::Delete) && keys.iter().any(|k| self.in_reminders(k)));
        // Found by a search of all mail, each is changed where it is, as one alone is: together only
        // when that's one place (an engine action is made in one).
        let act = match &what {
            Bulk::Spam(v) => MailAction::Spam(*v),
            Bulk::Move(c) => MailAction::Move { collection: c.clone() },
            Bulk::Label { collection, apply } => MailAction::Label { collection: collection.clone(), apply: *apply },
            Bulk::Archive | Bulk::Remind(_) => MailAction::Archive,
            Bulk::Delete => MailAction::Trash,
            Bulk::Star(v) => MailAction::Star(*v),
            Bulk::Read(v) => MailAction::Read(*v),
        };
        let mut places = keys.iter().map(|k| self.found_scope(k, &act)).collect::<Vec<_>>();
        places.dedup();
        let apart = places.len() > 1;
        let place = places.pop().flatten();
        let subset = keys.len() > 1 && !apart && !mixed_move && !each && keys.iter().all(|k| self.mail_action(&Target::Thread(k.clone()), MailAction::Archive).is_some());
        // The demo's several are one action too, on this computer: one answer, one undo.
        let together = edit.filter(|_| !subset && !apart && !each && keys.len() > 1 && keys.iter().all(|k| self.mail_action(&Target::Thread(k.clone()), MailAction::Archive).is_none()));
        let whole = subset || together.is_some();
        // What they show now (before the rows of those it takes away go).
        let seen: Vec<Shown> = keys.iter().filter_map(|k| self.saw_picked(k, !self.takes_out(&what, k))).collect();
        self.list.begin_batch();
        if let Some(e) = together {
            self.act_seq += 1;
            let id = self.act_seq;
            for k in &keys {
                let target = Target::Thread(k.clone());
                if let Some(place) = &place {
                    self.found_moved(k, place, &act);
                }
                let stays = matches!(e, Edit::Archive) && self.archive_keeps_row(k);
                if let Some(f) = &mut self.finder {
                    f.touched.insert(k.clone());
                }
                self.edit_found(&target, e);
                if matches!(e, Edit::Archive | Edit::Trash) && !stays {
                    self.cache_drop_key(k);
                }
                let le = LocalEdit { act: id, target, edit: e, revision: self.list.revision, answered: false, answered_at: 0.0, op: None, stays };
                self.list.apply(&le);
                self.local.push(le);
            }
            self.revs.list += 1;
            self.revs.reader += 1;
            self.acts.push_back(Act { id, target: Target::Threads(keys.clone()), edit: e, mail: None, place: place.clone(), until: None, subject: None, seen: seen.clone(), stale: Stale::default() });
            ids.push(id);
        }
        if subset {
            let actions: Vec<MailAction> = match (&what, edit) {
                (_, Some(e)) => vec![edit_action(e)],
                (Bulk::Label { collection, apply }, None) => vec![MailAction::Label { collection: collection.clone(), apply: *apply }],
                (Bulk::Move(c), None) if matches!(gmail_off, Off::Held) => vec![MailAction::Move { collection: c.clone() }],
                (Bulk::Move(c), None) if keys.iter().all(|k| !self.rights(k).move_to) => {
                    let mut v = vec![MailAction::Label { collection: c.clone(), apply: true }];
                    match &gmail_off {
                        Off::Inbox => v.push(MailAction::Archive),
                        Off::Label(id) => v.push(MailAction::Label { collection: id.clone(), apply: false }),
                        Off::Held | Off::Nothing => {}
                    }
                    v
                }
                (Bulk::Move(c), None) => vec![MailAction::Move { collection: c.clone() }],
                (Bulk::Spam(v), None) => vec![MailAction::Spam(*v)],
                _ => Vec::new(),
            };
            let scope = if let Some(place) = place {
                place
            } else if self.searches_everywhere() {
                "@live".to_owned()
            } else {
                match &self.route.scope {
                    MailScope::Inboxes => "@inboxes".to_owned(),
                    MailScope::Starred => "@starred".to_owned(),
                    MailScope::Mailbox(id) => id.as_str().to_owned(),
                }
            };
            // What shows at once: the edit itself, or, for a label or move that takes the row
            // out of what's on screen, its leaving.
            let shown = match (edit, leaving) {
                (Some(e), _) => Some(e),
                (None, true) if matches!(what, Bulk::Spam(true)) => Some(Edit::Trash),
                (None, true) => Some(Edit::Archive),
                _ => None,
            };
            for (n, action) in actions.into_iter().enumerate() {
                for k in &keys {
                    self.found_moved(k, &scope, &action);
                }
                self.act_seq += 1;
                let id = self.act_seq;
                if n == 0
                    && let Some(e) = shown
                {
                    for k in &keys {
                        let target = Target::Thread(k.clone());
                        let stays = matches!(e, Edit::Archive) && self.archive_keeps_row(k);
                        if let Some(f) = &mut self.finder {
                            f.touched.insert(k.clone());
                        }
                        self.edit_found(&target, e);
                        let le = LocalEdit { act: id, target, edit: e, revision: self.list.revision, answered: false, answered_at: 0.0, op: None, stays };
                        self.list.apply(&le);
                        self.local.push(le);
                    }
                    self.revs.list += 1;
                    self.revs.reader += 1;
                }
                // Its failure line names what it did ("Couldn't archive"), not "change".
                self.all_words.insert(id, (String::new(), super::verb(&action)));
                self.all_seen.insert(id, seen.clone());
                self.all_acts.push_back((id, scope.clone(), action, Vec::new(), Some(keys.clone())));
                ids.push(id);
            }
        }
        for k in keys.iter().filter(|_| !whole) {
            let waiting = matches!(what, Bulk::Archive | Bulk::Delete | Bulk::Remind(_)) && self.in_reminders(k);
            // (Done and Delete end the wait in the engine, under their own Undo.)
            if waiting && matches!(what, Bulk::Remind(_)) {
                self.wake(k);
            }
            let id = match (&what, edit) {
                (Bulk::Remind(until), _) if waiting => {
                    self.snooze_act(k, *until);
                    self.act_seq
                }
                (_, Some(e)) => {
                    let id = self.edit(Target::Thread(k.clone()), e);
                    if let Some(a) = self.acts.back_mut() {
                        if let Bulk::Remind(until) = what {
                            a.until = Some(until);
                        }
                        if waiting && let Some((scope, _)) = a.mail.as_mut() {
                            *scope = "@inboxes".to_owned();
                        }
                    }
                    id
                }
                (Bulk::Label { collection, apply }, None) => {
                    let action = MailAction::Label { collection: collection.clone(), apply: *apply };
                    self.server_act(k, action, leaving, !leaving)
                }
                (Bulk::Move(c), None) if matches!(gmail_off, Off::Held) => self.server_act(k, MailAction::Move { collection: c.clone() }, true, false),
                (Bulk::Move(c), None) if !self.rights(k).move_to => {
                    // Labels, no folders: the label added, and the one in view taken off (the
                    // inbox by archiving); where nothing in view is a label, it only adds.
                    let add = self.server_act(k, MailAction::Label { collection: c.clone(), apply: true }, false, matches!(gmail_off, Off::Nothing));
                    let off = match &gmail_off {
                        Off::Inbox => self.edit(Target::Thread(k.clone()), Edit::Archive),
                        Off::Label(id) => self.server_act(k, MailAction::Label { collection: id.clone(), apply: false }, true, false),
                        Off::Held | Off::Nothing => 0,
                    };
                    if off != 0 {
                        ids.push(off);
                        owners.push((off, k.clone()));
                    }
                    add
                }
                (Bulk::Move(c), None) => self.server_act(k, MailAction::Move { collection: c.clone() }, true, false),
                (Bulk::Spam(v), None) => self.server_act(k, MailAction::Spam(*v), true, false),
                _ => continue,
            };
            if id != 0 {
                ids.push(id);
                owners.push((id, k.clone()));
            }
        }
        self.list.end_batch();
        // (Each on its own says the same as all in one would.)
        for (id, key) in &owners {
            if let Some(a) = self.acts.iter_mut().find(|a| a.id == *id) {
                a.seen = seen.iter().filter(|s| s.key == *key).cloned().collect();
            }
        }
        if ids.is_empty() {
            self.picks_changed();
            return;
        }
        if leaving {
            self.picked.clear();
            self.pick_anchor = None;
            self.pick_base.clear();
            if let Some(n) = next {
                fx.push(Effect::Reveal(item_key(&n)));
                self.set_selection(Selection::Cursor(n));
                fx.push(Effect::Focus(FocusTarget::List));
            } else if matches!(cursor, Some(Item::Thread(ref c)) if set.contains(c)) && !(self.finder.is_some() && self.on_results(&self.selection)) {
                self.set_selection(Selection::Empty);
            }
        } else {
            // A star or a read keeps them picked, for the next action.
            let mut seen = std::collections::HashSet::new();
            self.picked = asked.into_iter().filter(|k| seen.insert(k.clone())).collect();
        }
        let n = if whole { keys.len() } else { ids.len() };
        let name = |m: &Mail, id: &str| m.dir.boxes.iter().find(|b| b.id == id).map_or_else(|| "label".to_owned(), |b| b.leaf.clone());
        // One conversation reads as it always has ("Archived", "Moved to Work"); several say how
        // many. A move that takes nothing off says where it stays.
        let n = keys.len().min(n);
        // (With those that stay for their new mail, which it then says.)
        let all = n + unseen.len();
        let many = |s: String, sep: &str| if all == 1 { s } else { format!("{s}{sep}{all}") };
        let stays = matches!(&what, Bulk::Move(_)) && !leaving;
        // (A sender's mail with a day still to come: mail/fold.rs.)
        let left = crate::words::and_stays(&std::mem::take(&mut self.left_ahead));
        let (kind, text) = match &what {
            Bulk::Archive => (NoticeKind::Archived, many(crate::words::MARKED_DONE.into(), ": ") + self.stays_words(n) + &left),
            Bulk::Delete => (NoticeKind::Deleted, many("Deleted".into(), " ") + &left + &match keys.iter().filter(|k| !self.still_in(k).is_empty()).count() {
                0 => String::new(),
                several => crate::words::some_still_in(several),
            }),
            Bulk::Star(true) => (NoticeKind::Starred, many("Starred".into(), " ")),
            Bulk::Star(false) => (NoticeKind::Starred, many("Unstarred".into(), " ")),
            Bulk::Read(true) => (NoticeKind::Marked, many("Marked read".into(), ": ")),
            Bulk::Read(false) => (NoticeKind::Marked, many("Marked unread".into(), ": ")),
            Bulk::Label { collection, apply: true } => (NoticeKind::Labeled, many(format!("Labeled {}", name(self, collection)), ": ")),
            Bulk::Label { collection, apply: false } => (NoticeKind::Labeled, many(format!("Removed {}", name(self, collection)), ": ")),
            Bulk::Move(c) if stays => (NoticeKind::Labeled, many(format!("Labeled {}", name(self, c)), ": ") + &format!(" · it stays in {}", if self.searches_everywhere() { "All mail".to_owned() } else { self.title() })),
            Bulk::Move(c) => (NoticeKind::Moved, many(format!("Moved to {}", name(self, c)), ": ")),
            Bulk::Spam(true) => (NoticeKind::Archived, many(crate::words::MARKED_SPAM.into(), ": ")),
            Bulk::Spam(false) => (NoticeKind::Archived, many("Moved to Inbox".into(), ": ")),
            // "3 reminders set for 8:00 AM tomorrow", not a count after the time.
            Bulk::Remind(until) => (NoticeKind::Reminded, if n == 1 { crate::words::reminder_set(&self.clock.when(*until)) } else { crate::words::fill("{n} reminders set for {when}", &[("n", &n.to_string()), ("when", &self.clock.when(*until))]) }),
        };
        let text = match &what {
            _ if unseen.is_empty() => text,
            Bulk::Remind(_) => crate::words::and_some_came(&text, unseen.len()),
            _ => crate::words::some_came(&text, all, n),
        };
        // One by one: each answer's tally (one engine action answers whole).
        if keys.len() > 1 && !whole {
            let said = if matches!(what, Bulk::Remind(_)) { Some("Reminders") } else if text.starts_with("Marked") { text.split(':').next() } else { text.split([' ', ':']).next() }.unwrap_or("Changed").to_owned();
            self.bulk_run.push((said, keys.len(), owners, Vec::new(), None, ids[0]));
        }
        self.show_notice(kind, text, subject, UndoRef::Pending(ids[0]), now, fx);
        if let Some(u) = self.history.last_mut() {
            u.group = ids[1..].iter().map(|id| UndoRef::Pending(*id)).collect();
            u.bulk = Some((what, keys));
            u.again = None;
        }
        if let Notice::Shown { selection, .. } = &mut self.notice {
            *selection = before.clone();
        }
        if let Some(u) = self.history.last_mut() {
            u.selection = before;
        }
        self.picks_changed();
    }

    /// A label or move for one conversation, as part of a bulk action: the row leaves at once
    /// when it leaves the view; the server makes the change. The act's ID, 0 if none. `stays`: all of the
    /// action leaves it where it is (the first half of a move doesn't, though it only adds a label).
    fn server_act(&mut self, key: &Key, action: MailAction, leaves: bool, stays: bool) -> u64 {
        let shown = if matches!(action, MailAction::Spam(true)) { Edit::Trash } else { Edit::Archive };
        let Some(mail) = self.mail_action(&Target::Thread(key.clone()), action.clone()) else { return 0 };
        if leaves {
            self.edit_as(Target::Thread(key.clone()), shown, action)
        } else {
            self.act_seq += 1;
            let id = self.act_seq;
            let subject = self.summary(key).map(|s| s.facts.subject.clone());
            let seen = self.saw(key, stays).into_iter().collect();
            self.found_moved(key, &mail.0, &mail.1);
            self.acts.push_back(Act { id, target: Target::Thread(key.clone()), edit: Edit::Star(false), mail: Some(mail), place: None, until: None, subject, seen, stale: Stale::default() });
            id
        }
    }
}
