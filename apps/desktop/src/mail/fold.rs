//! One row a sender in the lists that don't need the person (Updates, Newsletters, Everything
//! Else). The engine plans the rows (`inbox_api::fold`); here they open in place, are marked done
//! or read whole through the picks' own bulk action (one notice, one Undo), and a sender the
//! person unfolds stays unfolded.
//!
//! A sender's row knows exactly which conversations it stands for, so a change made here shows in
//! its count in the same frame, and Undo puts back what it took.

use std::collections::HashSet;

use inbox_api::{Fold, SenderFold};

use super::pick::Bulk;
use super::*;

/// What's done to a sender's row (`Event::Sender`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Open in place, or close.
    Toggle,
    /// Every one of theirs, marked done.
    Done,
    /// Every one of theirs, marked read.
    Read,
    /// Every one of theirs, to Trash; more than `ASKS_OVER` of them only once the question is answered.
    Delete,
    /// The question's yes (`Overlay::DeleteSender`): the ones it counted, and none that came since.
    DeleteAsked,
    /// Into the picks, or out of them.
    Pick,
    /// Their mail never folds again.
    Unfold,
}

/// A sender's Delete takes up to this many at once; more, and it asks first.
pub const ASKS_OVER: usize = 10;

/// A conversation taken out from behind a sender's row here, for Undo.
#[derive(Clone, Debug)]
pub(super) struct FoldTaken {
    sender: String,
    unread: bool,
    /// Its place among the sender's.
    at: usize,
    /// It wasn't a row of its own (the sender's was closed, or its page isn't here yet), so its
    /// leaving was counted here.
    counted: bool,
    /// What the sender's row said while this was behind it: date, subject and start.
    said: (i64, String, String),
    ahead: Option<Box<inbox_api::Coming>>,
}

/// A sender's row that left with its last conversation, and whether the engine's list is one row
/// longer than `List::removed` says for it.
#[derive(Clone, Debug)]
pub(super) struct FoldRow {
    taken: Taken,
    delta: bool,
}

impl List {
    /// How many conversations a row stands for among "3 of 401".
    pub(super) fn stands_for(r: &Row) -> u32 {
        match r {
            Row::Thread(_) | Row::Member { .. } => 1,
            Row::Sender(s) if !s.open => s.count.total as u32,
            _ => 0,
        }
    }

    pub fn sender(&self, id: &str) -> Option<&SenderFold> {
        self.held.iter().find_map(|r| match r {
            Row::Sender(s) if s.id == id => Some(&**s),
            _ => None,
        })
    }

    /// Whether any row here is a sender's.
    pub(super) fn folding(&self) -> bool {
        self.held.iter().any(|r| matches!(r, Row::Sender(_)))
    }

    /// The sender whose open row a conversation shows under.
    pub fn under_sender(&self, key: &Key) -> Option<&SenderFold> {
        let j = self.index.get(key)?.checked_sub(self.lo)?;
        if !matches!(self.held.get(j), Some(Row::Member { stack, .. }) if *stack == inbox_api::FOLD_STACK) {
            return None;
        }
        self.held[..j].iter().rev().find_map(|r| match r {
            Row::Sender(s) => Some(&**s),
            _ => None,
        })
    }

    /// Conversations read or unread here: their sender's row counts them at once.
    pub(super) fn fold_mark(&mut self, unread: &HashMap<Key, bool>) {
        let mut fewer = 0;
        let mut changed = false;
        for j in 0..self.held.len() {
            let Row::Sender(s) = &mut self.held[j] else { continue };
            let marks: Vec<(Key, bool)> = s.members.iter().filter_map(|m| unread.get(&m.key).filter(|u| **u != m.unread).map(|u| (m.key.clone(), *u))).collect();
            if marks.is_empty() {
                continue;
            }
            for m in &mut s.members {
                if let Some(u) = unread.get(&m.key) {
                    m.unread = *u;
                }
            }
            s.recount();
            changed = true;
            // One that's a row too was counted as its row changed (List::apply); one counted here
            // isn't again when its row comes (a page on its way).
            for (k, u) in marks {
                if !self.index.contains_key(&k) {
                    fewer += if u { -1 } else { 1 };
                    self.read_early.insert(k, u);
                }
            }
        }
        self.gone.1 += fewer;
        if changed {
            self.version = self.version.wrapping_add(1);
        }
    }

    /// One read or unread here (part of the bulk action under way, if there is one).
    pub(super) fn fold_read(&mut self, key: &Key, unread: bool) {
        if self.batch.is_some() {
            self.batch_reads.insert(key.clone(), unread);
        } else if self.folding() {
            self.fold_mark(&HashMap::from([(key.clone(), unread)]));
        }
    }

    /// Conversations done with here leave their sender's row, which goes with its last one.
    /// `rows`: those that were rows of their own, already counted as they left. The caller
    /// reindexes; whether anything changed.
    pub(super) fn fold_take(&mut self, gone: &HashSet<Key>, rows: &HashSet<Key>) -> bool {
        let mut changed = false;
        let mut j = 0;
        while j < self.held.len() {
            let Row::Sender(s) = &self.held[j] else {
                j += 1;
                continue;
            };
            if !s.members.iter().any(|m| gone.contains(&m.key)) {
                j += 1;
                continue;
            }
            changed = true;
            let whole = self.held[j].clone();
            let Row::Sender(s) = &mut self.held[j] else { unreachable!("a sender's row") };
            let (id, open) = (s.id.clone(), s.open);
            let said = (s.newest, s.subject.clone(), s.preview.clone());
            let mut one = None;
            for (at, m) in s.members.iter().enumerate().filter(|(_, m)| gone.contains(&m.key)) {
                let counted = !rows.contains(&m.key);
                if counted {
                    self.gone.0 += 1;
                    self.gone.1 += isize::from(m.unread);
                    one.get_or_insert_with(|| m.key.clone());
                    // Taken as a row of its own from an earlier list: it isn't one in this.
                    self.taken.remove(&m.key);
                }
                self.fold_taken.insert(m.key.clone(), FoldTaken { sender: id.clone(), unread: m.unread, at, counted, said: said.clone(), ahead: m.ahead.clone() });
            }
            s.members.retain(|m| !gone.contains(&m.key));
            s.recount();
            if !s.members.is_empty() {
                self.fold_newest(j);
                j += 1;
                continue;
            }
            let taken = self.take_row(j);
            self.total -= 1;
            // One row fewer than the engine's list has: said by one of its conversations where the
            // row was closed (none of them is a row), else by the rows' own difference (each is a
            // row, here or on a page to come, and says so itself).
            let delta = open;
            match one.filter(|_| !open) {
                Some(k) => {
                    self.removed.insert(k);
                }
                None => self.heading_delta -= 1,
            }
            self.fold_rows.insert(id, FoldRow { taken: Taken { row: whole, ..taken }, delta });
            // The next row's place is read from the keys: they're these rows' again.
            self.reindex();
        }
        changed
    }

    /// An open sender's row says its newest conversation, once the one it said has left.
    fn fold_newest(&mut self, j: usize) {
        let under: Vec<&Summary> = self.held[j + 1..].iter().map_while(|r| if let Row::Member { row, .. } = r { Some(row) } else { None }).collect();
        let Row::Sender(s) = &self.held[j] else { return };
        // The newest is one of those with something still to come, which stand first, or the first of
        // the rest: known once all of these are rows here.
        let first = s.members.iter().take_while(|m| m.ahead.is_some()).count() + 1;
        if !s.open || !s.members.iter().take(first).all(|m| under.iter().any(|r| r.key == m.key)) {
            return;
        }
        let Some(said) = under.iter().max_by_key(|r| r.facts.date).map(|r| (r.facts.date, r.facts.subject.clone(), r.facts.preview.clone())) else { return };
        if let Row::Sender(s) = &mut self.held[j] {
            (s.newest, s.subject, s.preview) = said;
        }
    }

    /// Undo: conversations taken from behind a sender's row are behind it again, and the row is
    /// back where it was if it had gone. Whether anything changed.
    pub(super) fn fold_back(&mut self, keys: &[Key]) -> bool {
        let mut due: Vec<(Key, FoldTaken)> = keys.iter().filter_map(|k| self.fold_taken.get(k).map(|t| (k.clone(), t.clone()))).collect();
        if due.is_empty() {
            return false;
        }
        due.sort_by_key(|(_, t)| t.at);
        let mut changed = false;
        for (k, t) in due {
            let find = |l: &List| l.held.iter().position(|r| matches!(r, Row::Sender(s) if s.id == t.sender));
            if find(self).is_none()
                // (Kept: a list read before the undo lands has the row gone, and it goes back on that one too.)
                && let Some(mut gone) = self.fold_rows.get(&t.sender).cloned()
            {
                if let Row::Sender(s) = &mut gone.taken.row {
                    s.members.clear();
                }
                if !self.restore_row(&gone.taken) {
                    continue;
                }
                self.heading_delta += isize::from(gone.delta);
                self.reindex();
            }
            let Some(j) = find(self) else { continue };
            let Row::Sender(s) = &mut self.held[j] else { continue };
            // The engine's newer list has it already.
            if s.members.iter().any(|m| m.key == k) {
                continue;
            }
            let at = t.at.min(s.members.len());
            s.members.insert(at, inbox_api::FoldMember { key: k.clone(), unread: t.unread, ahead: t.ahead });
            s.recount();
            if t.said.0 >= s.newest {
                (s.newest, s.subject, s.preview) = t.said;
            }
            // Counted here unless it's a row of its own again, which counts itself (put_back).
            if t.counted || !s.open {
                self.gone.0 -= 1;
                self.gone.1 -= isize::from(t.unread);
                self.removed.remove(&k);
            }
            changed = true;
        }
        if changed {
            self.reindex();
        }
        changed
    }

    /// Whether a conversation leaving as a row was counted as it left its sender's (its page came
    /// after). It's a row's from here on.
    pub(super) fn fold_counted(&mut self, key: &Key) -> bool {
        // (Undone since, it's behind its sender's row again and counts as any row does.)
        let behind = self.held.iter().any(|r| matches!(r, Row::Sender(s) if s.members.iter().any(|m| m.key == *key)));
        !behind && self.fold_taken.get_mut(key).is_some_and(|t| std::mem::replace(&mut t.counted, false))
    }

    /// Every conversation behind a sender's row.
    pub(super) fn behind_senders(&self) -> impl Iterator<Item = &Key> {
        self.held.iter().filter_map(|r| if let Row::Sender(s) = r { Some(s) } else { None }).flat_map(|s| s.members.iter().map(|m| &m.key))
    }

    /// Whether a conversation is here: a row of its own, or behind its sender's.
    pub(super) fn holds(&self, key: &Key) -> bool {
        self.index.contains_key(key) || self.held.iter().any(|r| matches!(r, Row::Sender(s) if s.members.iter().any(|m| m.key == *key)))
    }

    /// Nothing of this account's is put back any more: it was removed.
    pub(super) fn fold_forget(&mut self, account: &str) {
        self.fold_taken.retain(|k, _| k.account != account);
    }

    /// How a conversation taken from under a sender's row goes back as a row: under it again, not
    /// at all where that row is closed now, or by itself where the sender has no row any more (one
    /// conversation left isn't folded).
    pub(super) fn as_returned(&self, k: &Key, t: &Taken) -> Option<Taken> {
        let Row::Member { row, stack, .. } = &t.row else { return Some(t.clone()) };
        if *stack != inbox_api::FOLD_STACK {
            return Some(t.clone());
        }
        match self.fold_taken.get(k).and_then(|f| self.sender(&f.sender)) {
            Some(s) if s.open => Some(t.clone()),
            Some(_) => None,
            None => Some(Taken { row: Row::Thread(row.clone()), ..t.clone() }),
        }
    }
}

impl Mail {
    /// The keys are on an open sender's row, or in the mail under it: Escape closes that first.
    pub(super) fn in_open_sender(&self) -> bool {
        match self.cursor() {
            Some(Item::Thread(t)) => self.list.under_sender(&t).is_some(),
            Some(Item::Sender(id)) => self.list.sender(&id).is_some_and(|s| s.open),
            _ => false,
        }
    }

    /// Low-priority mail folds by sender (Settings › Inbox).
    pub fn folds_senders(&self) -> bool {
        self.settings.fold_senders
    }

    /// The list on screen is one that folds: Updates, Newsletters or Everything Else.
    pub fn folds_here(&self) -> bool {
        use inbox_api::SidebarBucket as B;
        self.settings.fold_senders
            && self.plain()
            && if self.is_aplos_bucket() {
                matches!(B::from_scope(self.route.scope.mailbox_id()), Some(B::Newsletters | B::EverythingElse))
            } else {
                self.splits_here() && self.route.tab.or(self.list.active_tab).is_some_and(|t| inbox_core::views::split_section_id(t) == Some(inbox_core::views::HOME_UPDATES))
            }
    }

    /// How the list is asked to fold; the engine leaves the tabs that don't.
    pub(super) fn fold_query(&self) -> Option<Fold> {
        (self.settings.fold_senders && self.plain() && (self.splits_here() || self.is_aplos_bucket())).then(|| Fold { open: self.fold_open.clone(), never: self.settings.never_fold.iter().flat_map(|(id, who)| std::iter::once(id.clone()).chain(who.addresses.iter().map(|a| format!("ad:{a}")))).collect() })
    }

    /// The list read again as it folds now, what's on screen staying until it lands.
    fn refold(&mut self) {
        self.split_cache.clear();
        self.warm_split_asking = None;
        // The person asked for it: it doesn't wait for their hand.
        self.read_asked();
        self.revs.list += 1;
    }

    pub(super) fn sender_step(&mut self, id: &str, act: Act, now: f64) -> Effects {
        let mut fx = Effects::new();
        let item = Item::Sender(id.to_owned());
        let asked = match &self.overlay {
            Overlay::DeleteSender { id: of, keys, .. } if act == Act::DeleteAsked && of == id => keys.clone(),
            _ => Vec::new(),
        };
        if act == Act::DeleteAsked {
            self.set_overlay(Overlay::None);
        }
        let Some(s) = self.list.sender(id) else {
            // It left meanwhile, or its row is further up than what's held: a close still closes.
            if act == Act::Toggle && self.fold_open.iter().any(|o| o == id) {
                self.fold_open.retain(|o| o != id);
                self.refold();
            }
            return fx;
        };
        let (name, addresses, keys, rest, unread) = (s.name.clone(), s.addresses.clone(), s.keys(), s.rest(), s.count.unread);
        match act {
            Act::Toggle => {
                let inside = matches!(self.cursor(), Some(Item::Thread(t)) if self.list.under_sender(&t).is_some_and(|s| s.id == id));
                match self.fold_open.iter().position(|o| o == id) {
                    Some(at) => {
                        self.fold_open.remove(at);
                    }
                    None => self.fold_open.push(id.to_owned()),
                }
                self.refold();
                if inside || self.cursor().as_ref() != Some(&item) {
                    fx.push(Effect::Reveal(item_key(&item)));
                    self.set_selection(Selection::Cursor(item));
                }
                fx.push(Effect::Focus(FocusTarget::List));
            }
            Act::Done | Act::Delete | Act::DeleteAsked => {
                // What is still to come in them isn't cleared with the rest: each has its own row to
                // do that from, and where there is nothing else, the sender's row opens on them.
                let left: Vec<String> = self.list.sender(id).map(|s| s.members.iter().filter_map(|m| m.ahead.as_ref()).map(|c| c.subject.clone()).collect()).unwrap_or_default();
                let mut keys = rest;
                if act == Act::DeleteAsked {
                    keys.retain(|k| asked.contains(k));
                    if keys.is_empty() {
                        return fx;
                    }
                }
                if keys.is_empty() {
                    if !self.fold_open.iter().any(|o| o == id) {
                        fx.extend(self.sender_step(id, Act::Toggle, now));
                    }
                    self.notice_own = true;
                    let said = crate::words::all_stays(&left, act == Act::Delete);
                    self.show_notice_for(NoticeKind::Info, said, None, UndoRef::None, 5.0, now, &mut fx);
                    return fx;
                }
                // Mail that came behind the row as the key went down hasn't been seen: it stays.
                keys.retain(|k| !self.landed_behind.contains_key(k));
                if keys.is_empty() {
                    return fx;
                }
                if act == Act::Delete && keys.len() > ASKS_OVER {
                    self.set_overlay(Overlay::DeleteSender { id: id.to_owned(), name, keys, left });
                    return fx;
                }
                let here = matches!(self.cursor(), Some(c) if c == item) || matches!(self.cursor(), Some(Item::Thread(t)) if keys.contains(&t));
                // The row after the sender's, past its own conversations.
                let next = if here {
                    let own: HashSet<&Key> = keys.iter().collect();
                    let items = self.cursor_items();
                    let at = items.iter().position(|i| *i == item).unwrap_or(0);
                    let stays = |i: &&Item| **i != item && !matches!(i, Item::Thread(k) if own.contains(k));
                    items[at..].iter().find(stays).or_else(|| items[..at].iter().rev().find(stays)).cloned()
                } else {
                    None
                };
                // (It stays open for when Undo brings it back.)
                let before = Selection::Cursor(item.clone());
                let shown = self.history.len();
                self.left_ahead = left;
                self.fold_done = Some((id.to_owned(), now));
                self.bulk_keys(if act == Act::Done { Bulk::Archive } else { Bulk::Delete }, keys, now, &mut fx);
                self.left_ahead.clear();
                // (Only what is still to come left: the rest is done with, and the cursor goes on.)
                if self.list.sender(id).is_some_and(|s| !s.rest().is_empty()) {
                    // Refused (its own notice says why), or it has mail that had only just come: the
                    // cursor stays on it.
                    return fx;
                }
                if here {
                    if let Some(n) = &next {
                        fx.push(Effect::Reveal(item_key(n)));
                    }
                    self.set_selection(next.map_or(Selection::Empty, Selection::Cursor));
                    // Z brings the cursor back to the sender's row.
                    if let Notice::Shown { selection, .. } = &mut self.notice {
                        *selection = before.clone();
                    }
                    if self.history.len() >= shown
                        && let Some(u) = self.history.last_mut()
                    {
                        u.selection = before;
                    }
                }
                fx.push(Effect::Focus(FocusTarget::List));
            }
            // The words of the row close up once the rest is done, and another comes under the pointer: the
            // second press of a double one isn't meant for it.
            Act::Read | Act::Unfold if self.fold_done.as_ref().is_some_and(|(who, at)| who == id && now - at < 0.6) => {}
            Act::Read => {
                if unread == 0 {
                    self.notice_own = true;
                    self.show_notice_for(NoticeKind::Info, format!("Nothing unread from {name}."), None, UndoRef::None, 3.0, now, &mut fx);
                    return fx;
                }
                let keys = s_unread(self.list.sender(id));
                let picked = std::mem::take(&mut self.picked);
                self.bulk_keys(Bulk::Read(true), keys, now, &mut fx);
                // Nothing is picked by it, and what was stays picked.
                self.picked = picked;
                self.picks_changed();
            }
            Act::Pick => {
                // As Done does: what is still coming up is picked on its own row.
                let keys = if rest.is_empty() { keys } else { rest };
                let all = keys.iter().all(|k| self.is_picked(k));
                for k in keys {
                    if self.is_picked(&k) == all {
                        self.toggle_pick(k);
                    }
                }
            }
            Act::Unfold => {
                self.settings.never_fold.insert(id.to_owned(), inbox_core::settings::Unfolded { name: name.clone(), addresses });
                self.fold_open.retain(|o| o != id);
                self.revs.settings += 1;
                fx.push(Effect::Save);
                self.refold();
                self.set_selection(keys.first().map_or(Selection::Empty, |k| Selection::Cursor(Item::Thread(k.clone()))));
                self.notice_own = true;
                self.show_notice(NoticeKind::Info, format!("{name} won't be folded."), None, UndoRef::Unfold(id.to_owned()), now, &mut fx);
            }
        }
        fx
    }

    /// Undo of "never fold this sender", and Settings' "Fold again".
    pub(super) fn fold_again(&mut self, id: &str, fx: &mut Effects) {
        if self.settings.never_fold.remove(id).is_some() {
            self.revs.settings += 1;
            fx.push(Effect::Save);
            self.refold();
        }
    }

    pub(super) fn set_fold_senders(&mut self, on: bool, fx: &mut Effects) {
        if self.settings.fold_senders != on {
            self.settings.fold_senders = on;
            self.fold_open.clear();
            self.revs.settings += 1;
            fx.push(Effect::Save);
            self.refold();
        }
    }

    /// Whether a conversation in the list is unread, a row of its own or behind its sender's.
    pub(super) fn known_unread(&self, key: &Key) -> Option<bool> {
        self.shown(key).map(|s| s.facts.unread).or_else(|| {
            self.list.held().iter().find_map(|r| match r {
                Row::Sender(s) => s.members.iter().find(|m| m.key == *key).map(|m| m.unread),
                _ => None,
            })
        })
    }

    /// Every conversation behind a sender's row is picked.
    pub fn sender_picked(&self, id: &str) -> bool {
        self.picking() && self.list.sender(id).is_some_and(|s| {
            let rest = s.rest();
            (if rest.is_empty() { s.keys() } else { rest }).iter().all(|k| self.is_picked(k))
        })
    }
}

fn s_unread(s: Option<&SenderFold>) -> Vec<Key> {
    s.map(|s| s.members.iter().filter(|m| m.unread).map(|m| m.key.clone()).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::{FoldMember, ListPage};

    fn thread(id: &str, date: i64, unread: bool) -> Summary {
        serde_json::from_value(serde_json::json!({
            "key": {"account": "a", "id": id},
            "facts": {"account": "a", "id": id, "sender": "Lumen", "sender_address": "hi@lumen.example", "subject": format!("Subject {id}"), "preview": "", "date": date, "unread": unread, "unread_count": usize::from(unread), "messages": 1, "starred": false, "attachment": false, "draft": false, "invite": false, "category": "Promotions", "team": false, "basis": "", "arrived_at": null},
            "participants": "Lumen", "people": [], "lead": "Lumen", "mailboxes": [], "fresh": unread
        }))
        .expect("a row")
    }
    fn coming(when: inbox_api::Ahead, subject: &str) -> Option<Box<inbox_api::Coming>> {
        Some(Box::new(inbox_api::Coming { when, subject: subject.into(), preview: String::new() }))
    }
    fn key(id: &str) -> Key {
        Key::new("a", id)
    }
    fn heading(label: &str) -> Row {
        Row::Heading { key: format!("h:{label}"), label: label.into(), count: 0 }
    }
    fn sender(ids: &[(&str, bool)], open: bool) -> Row {
        let mut s = SenderFold { id: "co:lumen.example".into(), name: "Lumen".into(), addresses: vec!["hi@lumen.example".into()], count: Count::default(), newest: 90, subject: "Subject s1".into(), preview: String::new(), members: ids.iter().map(|(id, unread)| FoldMember { key: key(id), unread: *unread, ahead: None }).collect(), open };
        s.recount();
        Row::Sender(Box::new(s))
    }
    /// Today: x, Lumen's three (two unread), y. Yesterday: z.
    fn list(open: bool) -> List {
        let ids = [("s1", true), ("s2", false), ("s3", true)];
        let mut rows = vec![heading("Today"), Row::Thread(thread("x", 100, true)), sender(&ids, open)];
        if open {
            rows.extend(ids.iter().enumerate().map(|(n, (id, unread))| Row::Member { row: thread(id, 90 - n as i64, *unread), stack: inbox_api::FOLD_STACK, last: n == 2 }));
        }
        rows.extend([Row::Thread(thread("y", 80, false)), heading("Yesterday"), Row::Thread(thread("z", 10, false))]);
        List::from_page(ListPage { first_ordinal: 0, first_conversation: 0, revision: 1, epoch: 1, clock: LocalClock::new(1_000, 0), title: String::new(), rows_total: rows.len(), count: Count { total: 6, unread: 3 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None })
    }
    fn shape(l: &List) -> Vec<String> {
        l.held()
            .iter()
            .map(|r| match r {
                Row::Thread(s) => s.key.id.clone(),
                Row::Member { row, .. } => format!("+{}", row.key.id),
                Row::Sender(s) => format!("Lumen {}/{}", s.count.unread, s.count.total),
                Row::Heading { label, .. } => format!("[{label}]"),
                _ => "?".into(),
            })
            .collect()
    }
    fn done(l: &mut List, ids: &[&str]) {
        l.begin_batch();
        for id in ids {
            l.remove(&Item::Thread(key(id)));
        }
        l.end_batch();
    }
    fn undo(l: &mut List, ids: &[&str]) {
        let keys: Vec<Key> = ids.iter().map(|i| key(i)).collect();
        l.fold_back(&keys);
        for k in keys.iter().rev() {
            if let Some(t) = l.taken.get(k).cloned() {
                l.put_back(k, &t);
            }
        }
    }

    #[test]
    fn all_of_a_closed_senders_done_and_undone() {
        let mut l = list(false);
        let was = shape(&l);
        assert_eq!(was, ["[Today]", "x", "Lumen 2/3", "y", "[Yesterday]", "z"]);
        assert_eq!((l.ordinal(1), l.ordinal(3), l.ordinal(5)), (Some(1), Some(5), Some(6)), "a closed row stands for its three");
        done(&mut l, &["s1", "s2", "s3"]);
        assert_eq!(shape(&l), ["[Today]", "x", "y", "[Yesterday]", "z"]);
        let less = l.less(&Count { total: 6, unread: 3 });
        assert_eq!((l.total(), less.total, less.unread), (5, 3, 1));
        // The engine's row after the ones held is still one further on.
        assert_eq!(l.engine_index(l.end()), 6);
        undo(&mut l, &["s1", "s2", "s3"]);
        assert_eq!(shape(&l), was);
        let less = l.less(&Count { total: 6, unread: 3 });
        assert_eq!((l.total(), less.total, less.unread, l.engine_index(l.end())), (6, 6, 3, 6));
        assert_eq!(l.sender("co:lumen.example").expect("the row").keys(), [key("s1"), key("s2"), key("s3")], "in their order");
    }

    #[test]
    fn all_of_an_open_senders_done_and_undone() {
        let mut l = list(true);
        let was = shape(&l);
        assert_eq!(was, ["[Today]", "x", "Lumen 2/3", "+s1", "+s2", "+s3", "y", "[Yesterday]", "z"]);
        assert_eq!((l.ordinal(1), l.ordinal(3), l.ordinal(6)), (Some(1), Some(2), Some(5)), "each counted once");
        done(&mut l, &["s1", "s2", "s3"]);
        assert_eq!(shape(&l), ["[Today]", "x", "y", "[Yesterday]", "z"]);
        let less = l.less(&Count { total: 6, unread: 3 });
        assert_eq!((less.total, less.unread, l.engine_index(l.end())), (3, 1, 9));
        undo(&mut l, &["s1", "s2", "s3"]);
        assert_eq!(shape(&l), was);
        let less = l.less(&Count { total: 6, unread: 3 });
        assert_eq!((less.total, less.unread, l.engine_index(l.end())), (6, 3, 9));
    }

    #[test]
    fn one_from_under_an_open_sender() {
        let mut l = list(true);
        l.remove(&Item::Thread(key("s1")));
        assert_eq!(shape(&l)[2..5], ["Lumen 1/2", "+s2", "+s3"]);
        let s = l.sender("co:lumen.example").expect("the row");
        assert_eq!((s.subject.as_str(), s.newest), ("Subject s2", 89), "it says what's newest now");
        let less = l.less(&Count { total: 6, unread: 3 });
        assert_eq!((less.total, less.unread), (5, 2));
        undo(&mut l, &["s1"]);
        assert_eq!(shape(&l)[2..6], ["Lumen 2/3", "+s1", "+s2", "+s3"]);
    }

    #[test]
    fn reading_moves_the_senders_count_and_the_badge_once() {
        for open in [false, true] {
            let mut l = list(open);
            let read = |l: &mut List, id: &str, v: bool| {
                l.apply(&LocalEdit { act: 1, target: Target::Thread(key(id)), edit: Edit::Read(v), revision: 1, answered: false, answered_at: 0.0, op: None, stays: false });
            };
            read(&mut l, "s1", true);
            assert_eq!((l.sender("co:lumen.example").expect("the row").count.unread, l.less(&Count { total: 6, unread: 3 }).unread), (1, 2), "open: {open}");
            // Read already: nothing moves.
            read(&mut l, "s1", true);
            read(&mut l, "s2", true);
            assert_eq!(l.less(&Count { total: 6, unread: 3 }).unread, 2);
            read(&mut l, "s1", false);
            assert_eq!((l.sender("co:lumen.example").expect("the row").count.unread, l.less(&Count { total: 6, unread: 3 }).unread), (2, 3));
            // All at once, as a bulk action applies them.
            l.begin_batch();
            for id in ["s1", "s3"] {
                read(&mut l, id, true);
            }
            l.end_batch();
            assert_eq!((l.sender("co:lumen.example").expect("the row").count.unread, l.less(&Count { total: 6, unread: 3 }).unread), (0, 1), "open: {open}");
        }
    }

    #[test]
    fn the_only_sender_under_a_day_takes_its_heading_and_brings_it_back() {
        let ids = [("s1", true), ("s2", false)];
        let rows = vec![heading("Today"), Row::Thread(thread("x", 100, false)), heading("Yesterday"), sender(&ids, false)];
        let mut l = List::from_page(ListPage { first_ordinal: 0, first_conversation: 0, revision: 1, epoch: 1, clock: LocalClock::new(1_000, 0), title: String::new(), rows_total: rows.len(), count: Count { total: 3, unread: 1 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None });
        done(&mut l, &["s1", "s2"]);
        assert!(l.bare_heading(2), "drawn as nothing");
        undo(&mut l, &["s1", "s2"]);
        assert_eq!(shape(&l), ["[Today]", "x", "[Yesterday]", "Lumen 1/2"]);
        assert!(!l.bare_heading(2));
    }

    fn counts(l: &List) -> (usize, usize) {
        let c = l.less(&Count { total: 6, unread: 3 });
        (c.total, c.unread)
    }
    fn page(rows: Vec<Row>, count: Count) -> List {
        List::from_page(ListPage { first_ordinal: 0, first_conversation: 0, revision: 2, epoch: 1, clock: LocalClock::new(1_000, 0), title: String::new(), rows_total: rows.len(), count, rows, next: None, sections: vec![], tabs: vec![], active_tab: None })
    }
    /// The engine's next list in the same place, as Mail::land takes it.
    fn next(from: &mut List, mut to: List) -> List {
        to.taken = std::mem::take(&mut from.taken);
        to.fold_taken = std::mem::take(&mut from.fold_taken);
        to.fold_rows = std::mem::take(&mut from.fold_rows);
        to
    }

    #[test]
    fn done_undone_and_done_again_counts_the_same() {
        let mut l = list(false);
        for _ in 0..3 {
            done(&mut l, &["s1", "s2", "s3"]);
            assert_eq!(counts(&l), (3, 1));
            undo(&mut l, &["s1", "s2", "s3"]);
            assert_eq!(counts(&l), (6, 3));
        }
        // One of an open sender's after that: once, and back.
        let mut o = next(&mut l, list(true));
        done(&mut o, &["s1"]);
        assert_eq!(counts(&o), (5, 2));
        undo(&mut o, &["s1"]);
        assert_eq!(counts(&o), (6, 3));
    }

    #[test]
    fn a_list_read_while_the_undo_is_on_its_way_keeps_what_came_back() {
        let mut l = list(false);
        let was = shape(&l);
        done(&mut l, &["s1", "s2", "s3"]);
        // The engine's list without them, then Undo, then the same list again before it lands.
        let without = || page(vec![heading("Today"), Row::Thread(thread("x", 100, true)), Row::Thread(thread("y", 80, false)), heading("Yesterday"), Row::Thread(thread("z", 10, false))], Count { total: 3, unread: 1 });
        let keys = [key("s1"), key("s2"), key("s3")];
        let mut l = next(&mut l, without());
        for _ in 0..2 {
            assert!(l.fold_back(&keys));
            assert_eq!(shape(&l), was);
            let c = l.less(&Count { total: 3, unread: 1 });
            assert_eq!((c.total, c.unread), (6, 3));
            l = next(&mut l, without());
        }
    }

    #[test]
    fn the_last_days_only_sender_comes_back_after_the_engine_dropped_the_day() {
        let mut l = page(vec![heading("Today"), Row::Thread(thread("x", 100, false)), heading("Yesterday"), sender(&[("s1", true), ("s2", false)], false)], Count { total: 3, unread: 1 });
        done(&mut l, &["s1", "s2"]);
        let mut l = next(&mut l, page(vec![heading("Today"), Row::Thread(thread("x", 100, false))], Count { total: 1, unread: 0 }));
        assert!(l.fold_back(&[key("s1"), key("s2")]));
        assert_eq!(shape(&l), ["[Today]", "x", "[Yesterday]", "Lumen 1/2"]);
    }

    #[test]
    fn one_left_of_two_is_no_sender_and_the_other_comes_back_as_itself() {
        let two = [("s1", true), ("s2", false)];
        let member = |id: &str, date, last| Row::Member { row: thread(id, date, id == "s1"), stack: inbox_api::FOLD_STACK, last };
        let mut l = page(vec![heading("Today"), sender(&two, true), member("s1", 90, false), member("s2", 20, true)], Count { total: 2, unread: 1 });
        done(&mut l, &["s1"]);
        // The engine's next list has the one left as a conversation of its own.
        let mut l = next(&mut l, page(vec![heading("Yesterday"), Row::Thread(thread("s2", 20, false))], Count { total: 1, unread: 0 }));
        undo(&mut l, &["s1"]);
        assert!(l.held().iter().all(|r| !matches!(r, Row::Member { .. })), "nothing stands under a row that isn't there: {:?}", shape(&l));
        assert!(l.position(&Item::Thread(key("s1"))).is_some());
        let c = l.less(&Count { total: 1, unread: 0 });
        assert_eq!((c.total, c.unread), (2, 1));
    }

    #[test]
    fn a_row_shown_elsewhere_doesnt_make_the_next_page_repeat_one() {
        // A fresh sign-in goes to its own tab: the engine's Updates still has its row.
        let mut l = list(false);
        l.exclude_keys(&HashSet::from([key("x")]));
        assert_eq!((l.end(), l.engine_index(l.end()), l.local_index(6)), (5, 6, 5));
    }

    #[test]
    fn a_page_that_comes_after_counts_nothing_twice() {
        // An open sender whose last two are on the next page.
        let ids = [("s1", true), ("s2", true), ("s3", true)];
        let first = vec![heading("Today"), sender(&ids, true), Row::Member { row: thread("s1", 90, true), stack: inbox_api::FOLD_STACK, last: false }];
        let rest = || vec![Row::Member { row: thread("s2", 89, true), stack: inbox_api::FOLD_STACK, last: false }, Row::Member { row: thread("s3", 88, true), stack: inbox_api::FOLD_STACK, last: true }, Row::Thread(thread("y", 80, false))];
        let start = || {
            let mut p = ListPage { first_ordinal: 0, first_conversation: 0, revision: 1, epoch: 1, clock: LocalClock::new(1_000, 0), title: String::new(), rows_total: 6, count: Count { total: 4, unread: 3 }, rows: first.clone(), next: Some("page:1:1:3".into()), sections: vec![], tabs: vec![], active_tab: None };
            p.rows_total = 6;
            List::from_page(p)
        };
        let edit = |id: &str, edit: Edit| LocalEdit { act: 1, target: Target::Thread(key(id)), edit, revision: 1, answered: false, answered_at: 0.0, op: None, stays: false };
        for what in [Edit::Archive, Edit::Read(true)] {
            let mut l = start();
            let edits: Vec<LocalEdit> = ["s1", "s2", "s3"].iter().map(|id| edit(id, what)).collect();
            l.begin_batch();
            edits.iter().for_each(|e| l.apply(e));
            l.end_batch();
            let expect = if matches!(what, Edit::Archive) { (1, 0) } else { (4, 0) };
            let now = |l: &List| {
                let c = l.less(&Count { total: 4, unread: 3 });
                (c.total, c.unread)
            };
            assert_eq!(now(&l), expect, "{what:?}");
            // The next page lands where the engine says, and the edits are laid over it again.
            let at = l.local_index(3);
            assert_eq!(at, l.end(), "{what:?}: the page goes right after what's here");
            l.place(at, rest(), None);
            edits.iter().for_each(|e| l.apply(e));
            assert_eq!(now(&l), expect, "{what:?} after the page");
            if matches!(what, Edit::Archive) {
                assert_eq!(shape(&l), ["[Today]", "y"]);
                assert_eq!(l.engine_index(l.end()), 6);
            }
        }
    }

    /// The app with that list on screen, on Updates.
    fn mail(open: bool) -> Mail {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &HashMap::new());
        let mut l = list(open);
        l.active_tab = Some(inbox_core::views::HOME_UPDATES);
        m.land(l, false, &mut Effects::new());
        m
    }
    const LUMEN: &str = "co:lumen.example";

    /// Picked past a closed sender, or with everything, what their row keeps stays unpicked too.
    #[test]
    fn a_range_past_a_closed_sender_leaves_what_its_row_keeps() {
        let ids = |m: &Mail| m.picked().iter().map(|k| k.id.clone()).collect::<Vec<_>>();
        let with_a_parcel = || {
            let mut m = mail(false);
            for r in &mut m.list.held {
                if let Row::Sender(s) = r {
                    s.members[0].ahead = coming(inbox_api::Ahead::Coming, "Your parcel");
                }
            }
            m
        };
        let mut m = with_a_parcel();
        let _ = m.step(Event::Point(Item::Thread(key("x"))), 1.0);
        for n in 0..2 {
            let _ = m.step(Event::ExtendPick(1), 2.0 + f64::from(n));
        }
        assert_eq!(ids(&m), ["x", "s2", "s3", "y"]);
        let mut m = with_a_parcel();
        m.pick_all_loaded();
        assert_eq!(ids(&m), ["x", "s2", "s3", "y", "z"]);
        assert_eq!(m.more_to_pick(), None, "that is all there is to pick");
        let mut m = with_a_parcel();
        m.pick_everything();
        assert_eq!((ids(&m).len(), m.picked_count(), m.is_picked(&key("s1"))), (5, 5, false));
        // A sender of nothing else is picked by their row, as before.
        let mut m = mail(false);
        m.pick_all_loaded();
        assert_eq!(ids(&m).len(), 6);
    }

    #[test]
    fn e_on_a_senders_row_marks_all_of_theirs_done_and_z_brings_all_of_it_back() {
        for open in [false, true] {
            let mut m = mail(open);
            assert!(m.folds_here(), "Updates folds");
            let was = shape(m.list());
            let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
            let _ = m.step(Event::Archive, 2.0);
            assert_eq!(shape(m.list()).into_iter().filter(|r| !r.starts_with('[')).collect::<Vec<_>>(), ["x", "y", "z"], "open: {open}");
            assert_eq!(m.cursor(), Some(Item::Thread(key("y"))), "on to what came after");
            assert!(matches!(&m.notice, Notice::Shown { text, .. } if text.contains('3')), "one notice, of three: {:?}", m.notice);
            let _ = m.step(Event::Undo, 3.0);
            assert_eq!(shape(m.list()), was, "open: {open}");
            let less = m.list().less(&Count { total: 6, unread: 3 });
            assert_eq!((less.total, less.unread), (6, 3));
        }
    }

    #[test]
    fn u_reads_all_of_theirs_and_only_the_unread_count() {
        let mut m = mail(false);
        let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
        let _ = m.step(Event::ToggleRead, 2.0);
        assert_eq!(shape(m.list())[2], "Lumen 0/3");
        assert!(matches!(&m.notice, Notice::Shown { text, .. } if text.contains('2')), "two were unread: {:?}", m.notice);
        assert!(!m.picking(), "nothing left picked");
        // Again: nothing is marked unread by a second press.
        let _ = m.step(Event::ToggleRead, 3.0);
        assert_eq!(shape(m.list())[2], "Lumen 0/3");
    }

    #[test]
    fn x_picks_all_of_theirs_and_select_all_takes_what_is_behind_a_row() {
        let mut m = mail(false);
        let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
        let _ = m.step(Event::TogglePick, 2.0);
        assert_eq!(m.picked_count(), 3);
        assert!(m.sender_picked(LUMEN));
        let _ = m.step(Event::TogglePick, 3.0);
        assert!(!m.picking());
        assert_eq!(m.thread_keys().len(), 6);
    }

    /// One mail is picked and the highlight stands on a sender's row: the keys take the picked one. (They
    /// took the sender's, and the picked one stayed.)
    #[test]
    fn with_mail_picked_the_keys_on_a_senders_row_are_the_picks() {
        for delete in [false, true] {
            let mut m = mail(false);
            let _ = m.step(Event::Point(Item::Thread(key("x"))), 1.0);
            let _ = m.step(Event::TogglePick, 2.0);
            let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 3.0);
            assert_eq!((m.picked_count(), m.cursor()), (1, Some(Item::Sender(LUMEN.into()))));
            let commands = crate::mail::commands::build(&m);
            assert!(!commands.iter().any(|c| matches!(c.event, Event::Sender(_, Act::Done | Act::Delete | Act::Read))), "the sender's own are not offered");
            let want = if delete { Event::Delete } else { Event::Archive };
            assert!(commands.iter().any(|c| c.event == want), "{want:?}");
            let _ = m.step(want, 4.0);
            assert_eq!(shape(&m.list), ["[Today]", "Lumen 2/3", "y", "[Yesterday]", "z"], "delete {delete}");
        }
    }

    /// A reply that came is new until the person has had a second to see it, however often the list is
    /// read again in that second, and not while a menu covers it.
    #[test]
    fn a_reply_is_unseen_for_a_second_in_sight() {
        let with_reply = || {
            let mut l = list(false);
            l.active_tab = Some(inbox_core::views::HOME_UPDATES);
            for r in &mut l.held {
                if let Row::Thread(t) = r
                    && t.key == key("y")
                {
                    t.facts.unread = true;
                    t.facts.messages += 1;
                }
            }
            l
        };
        let mut m = mail(false);
        for at in [2.0, 2.5] {
            let _ = m.show_waiting(at);
            m.land(with_reply(), true, &mut Effects::new());
        }
        for (at, unseen) in [(2.9, true), (3.1, false)] {
            let _ = m.show_waiting(at);
            assert_eq!(m.unseen_in(&key("y")), unseen, "at {at}");
        }
        let mut m = mail(false);
        let _ = m.show_waiting(2.0);
        m.land(with_reply(), true, &mut Effects::new());
        let _ = m.show_waiting(2.2);
        m.set_overlay(Overlay::Commands { query: String::new(), active: 0 });
        let _ = m.show_waiting(6.0);
        assert!(m.unseen_in(&key("y")), "under the menu");
        m.set_overlay(Overlay::None);
        for (at, unseen) in [(6.0, true), (6.7, true), (6.9, false)] {
            let _ = m.show_waiting(at);
            assert_eq!(m.unseen_in(&key("y")), unseen, "at {at}, the menu gone");
        }
    }

    #[test]
    fn a_sender_unfolded_for_good_is_asked_for_that_way_and_can_be_folded_again() {
        let mut m = mail(true);
        // Said at once, over the Undo of something done before it.
        let _ = m.step(Event::Point(Item::Thread(key("y"))), 0.2);
        let _ = m.step(Event::Archive, 0.5);
        let _ = m.step(Event::Sender(LUMEN.into(), Act::Unfold), 1.0);
        assert!(matches!(m.notice(), Notice::Shown { text, .. } if text == "Lumen won't be folded."), "{:?}", m.notice());
        let asked = m.fold_query().expect("still folding");
        assert_eq!((asked.never, asked.open), (vec![LUMEN.to_owned(), "ad:hi@lumen.example".to_owned()], vec![]));
        assert_eq!(m.settings().never_fold.get(LUMEN).map(|u| u.name.as_str()), Some("Lumen"));
        let _ = m.step(Event::Undo, 2.0);
        assert!(m.fold_query().expect("folding").never.is_empty());
        let _ = m.step(Event::FoldSenders(false), 3.0);
        assert!(m.fold_query().is_none() && !m.folds_here());
    }

    #[test]
    fn escape_closes_the_sender_the_cursor_is_in() {
        let mut m = mail(true);
        let _ = m.step(Event::Sender(LUMEN.into(), Act::Toggle), 0.5);
        assert_eq!(m.fold_query().expect("folding").open, [LUMEN]);
        let _ = m.step(Event::Point(Item::Thread(key("s2"))), 1.0);
        let _ = m.step(Event::Back, 2.0);
        assert!(m.fold_query().expect("folding").open.is_empty());
        assert_eq!(m.cursor(), Some(Item::Sender(LUMEN.into())));
    }

    /// Updates with these rows, as the engine answers a read of it.
    fn updates(rows: Vec<Row>) -> List {
        let mut l = List::from_page(ListPage { first_ordinal: 0, first_conversation: 0, revision: 2, epoch: 1, clock: LocalClock::new(1_000, 0), title: String::new(), rows_total: rows.len(), count: Count { total: 7, unread: 4 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None });
        l.active_tab = Some(inbox_core::views::HOME_UPDATES);
        l
    }

    /// What the person opens shows when it's read, though their hand moves on the row meanwhile.
    #[test]
    fn what_a_press_opens_never_waits_for_the_hand() {
        let row = Item::Sender(LUMEN.into());
        for again in [false, true] {
            let mut m = mail(false);
            let _ = m.step(Event::Hover(row.clone(), [600.0, 200.0]), 20.0);
            let _ = m.step(Event::Sender(LUMEN.into(), Act::Toggle), 20.1);
            let _ = m.step(Event::Hover(row.clone(), [601.0, 200.0]), 20.2);
            if again {
                // The list changed while it was read: read from the start, still for the person.
                m.start_load(LoadKind::Buffer);
            }
            m.last_now = 20.3;
            let mut open = list(true);
            open.active_tab = Some(inbox_core::views::HOME_UPDATES);
            m.bring(open, &mut Effects::new());
            assert_eq!(shape(m.list()), shape(&list(true)), "read again: {again}");
            // The next read is nobody's: it waits as any does.
            m.start_load(LoadKind::Buffer);
            m.bring(updates(vec![heading("Today"), Row::Thread(thread("x", 100, true))]), &mut Effects::new());
            assert_eq!(shape(m.list()), shape(&list(true)));
        }
        // A bundle opened, and an Undo, are the person's too.
        for undo in [false, true] {
            let mut m = mail(false);
            let _ = m.step(Event::Hover(row.clone(), [600.0, 200.0]), 20.0);
            if undo {
                m.reload_now();
                m.start_load(LoadKind::Buffer);
            } else {
                m.toggle_stack("receipts", &mut Effects::new());
            }
            let _ = m.step(Event::Hover(row.clone(), [601.0, 200.0]), 20.2);
            m.bring(updates(vec![heading("Today"), Row::Thread(thread("n", 110, true)), Row::Thread(thread("x", 100, true))]), &mut Effects::new());
            assert_eq!(shape(m.list()), ["[Today]", "n", "x"], "undo: {undo}");
        }
    }

    /// "1 new" counts conversations, wherever the list keeps them.
    #[test]
    fn mail_that_waits_is_counted_once_behind_a_senders_row_or_not() {
        let old = [("s1", true), ("s2", false), ("s3", true)];
        let more = [("s0", true), ("s1", true), ("s2", false), ("s3", true)];
        let rest = || vec![Row::Thread(thread("y", 80, false)), heading("Yesterday"), Row::Thread(thread("z", 10, false))];
        let with = |first: Vec<Row>| updates([vec![heading("Today")], first, rest()].concat());
        let x = || Row::Thread(thread("x", 100, true));
        let inside = |ids: &[(&str, bool)]| ids.iter().map(|(id, unread)| Row::Member { row: thread(id, 90, *unread), stack: inbox_api::FOLD_STACK, last: false }).collect::<Vec<_>>();
        for (says, new) in [
            // One more from a sender whose row is there already, closed and open.
            (1, with(vec![sender(&more, false), x()])),
            (1, with([vec![sender(&more, true)], inside(&more), vec![x()]].concat())),
            // The same mail, folded another way.
            (0, with(vec![sender(&[("x", true), ("s1", true), ("s2", false), ("s3", true)], false)])),
            // One of its own beside it.
            (2, with(vec![Row::Thread(thread("n", 120, true)), sender(&more, false), x()])),
            (0, with(vec![x(), sender(&old, false)])),
        ] {
            let mut m = mail(false);
            let _ = m.step(Event::Hover(Item::Thread(key("x")), [600.0, 200.0]), 20.0);
            m.last_now = 21.0;
            let was = shape(m.list());
            m.bring(new, &mut Effects::new());
            assert_eq!((shape(m.list()), m.waiting_new()), (was, says));
        }
    }

    /// A closed sender's row is held where it is as any row on screen is, by the two that place it.
    #[test]
    fn a_senders_row_on_screen_is_held_still() {
        let mut m = mail(false);
        m.visible = 0..m.list().total();
        let mut out = vec![];
        m.rows_in_view(&mut out);
        let said: Vec<Vec<String>> = out.into_iter().filter_map(|r| if let crate::mail::Req::RowsInView { conversations, .. } = r { Some(conversations) } else { None }).collect();
        assert_eq!(said, [["x", "s1", "s2", "y", "z"]]);
        // Pressed the moment new mail slid another row under the pointer: it is still the row meant.
        let _ = m.step(Event::Hover(Item::Sender(LUMEN.into()), [600.0, 200.0]), 1.0);
        let mut l = list(false);
        l.active_tab = Some(inbox_core::views::HOME_UPDATES);
        m.last_now = 2.0;
        m.land(l, true, &mut Effects::new());
        assert_eq!(m.meant(&Item::Thread(key("x")), 2.1), Some(Item::Sender(LUMEN.into())));
    }

    /// Return opens and closes, J and K walk through what is under the row and out again, and Done
    /// goes on to the next one, under the row or after it.
    #[test]
    fn the_keys_walk_through_a_sender() {
        let mut m = mail(false);
        let answered = |m: &mut Mail, open: bool| {
            let mut l = list(open);
            l.active_tab = Some(inbox_core::views::HOME_UPDATES);
            m.land(l, true, &mut Effects::new());
        };
        let lumen = || Some(Item::Sender(LUMEN.into()));
        let on = |id: &str| Some(Item::Thread(key(id)));
        let _ = m.step(Event::Point(Item::Thread(key("x"))), 1.0);
        // The cursor isn't shown yet: the first press shows it where it is, as in any list.
        let _ = m.step(Event::Move(1), 1.5);
        assert!(m.cursor_shown() && m.cursor() == on("x"));
        let _ = m.step(Event::Move(1), 2.0);
        assert_eq!(m.cursor(), lumen());
        // Closed, it is one step.
        let _ = m.step(Event::Move(1), 3.0);
        assert_eq!(m.cursor(), on("y"));
        let _ = m.step(Event::Move(-1), 4.0);
        let _ = m.step(Event::OpenCursor, 5.0);
        assert_eq!(m.fold_query().expect("folding").open, [LUMEN]);
        answered(&mut m, true);
        assert_eq!(m.cursor(), lumen(), "opening leaves the keys on the row");
        let mut walked = vec![];
        for n in 0..4 {
            let _ = m.step(Event::Move(1), 6.0 + f64::from(n));
            walked.push(m.cursor());
        }
        assert_eq!(walked, [on("s1"), on("s2"), on("s3"), on("y")]);
        for _ in 0..3 {
            let _ = m.step(Event::Move(-1), 10.0);
        }
        // Done under the row: on to the next one there, and after the last, to what follows.
        let _ = m.step(Event::Archive, 11.0);
        assert_eq!(m.cursor(), on("s2"));
        let _ = m.step(Event::Move(1), 12.0);
        let _ = m.step(Event::Archive, 13.0);
        assert_eq!(m.cursor(), on("y"));
        let _ = m.step(Event::Undo, 14.0);
        assert_eq!(m.cursor(), on("s3"), "back on the one Undo brought back");
        // Return on the row closes it, the keys staying there.
        let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 15.0);
        let _ = m.step(Event::OpenCursor, 16.0);
        assert!(m.fold_query().expect("folding").open.is_empty());
        answered(&mut m, false);
        assert_eq!(m.cursor(), lumen());
    }

    /// A ticket for Friday behind a sender's row: "Mark the rest done" leaves it, says so, and Undo
    /// brings the rest back beside it. Asked of it alone, nothing is done and the row opens on it.
    #[test]
    fn what_is_still_to_come_is_not_done_with_the_rest() {
        let dated = |m: &mut Mail| {
            for r in &mut m.list.held {
                if let Row::Sender(s) = r {
                    s.members[2].ahead = coming(inbox_api::Ahead::Day(20_000), "Your tickets for Friday");
                    s.members.rotate_right(1);
                }
            }
        };
        for (act, said) in [(Act::Done, "Marked done: 2. Kept: \u{201c}Your tickets for Friday\u{201d}."), (Act::Delete, "Deleted 2. Kept: \u{201c}Your tickets for Friday\u{201d}.")] {
            let mut m = mail(false);
            dated(&mut m);
            let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
            let _ = m.step(Event::Sender(LUMEN.into(), act), 2.0);
            let behind = |m: &Mail| m.list().behind_senders().map(|k| k.id.clone()).collect::<Vec<_>>();
            assert_eq!(behind(&m), ["s3"]);
            assert!(matches!(m.notice(), Notice::Shown { text, .. } if text == said), "{:?}", m.notice());
            assert_eq!(m.cursor(), Some(Item::Thread(key("y"))), "the cursor goes on");
            // Again, of the one that is left: by its key, as the person does it.
            let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 2.5);
            let key = if act == Act::Done { 'e' } else { '#' };
            let event = m.event_for_key(inbox_core::Hotkey { key: inbox_core::Key::Char(key), primary: false, shift: false }).expect("the key does something");
            let _ = m.step(event, 3.0);
            assert_eq!(behind(&m), ["s3"]);
            assert!(m.fold_open.iter().any(|o| o == LUMEN));
            assert!(matches!(m.notice(), Notice::Shown { text, .. } if *text == crate::words::all_stays(&["Your tickets for Friday".to_owned()], act == Act::Delete)), "{:?}", m.notice());
            let _ = m.step(Event::Undo, 4.0);
            assert_eq!(behind(&m), ["s3", "s1", "s2"]);
            assert_eq!(m.list().sender(LUMEN).map(|s| (s.subject.as_str(), s.count.total)), Some(("Subject s1", 3)));
        }
    }

    /// `#` on a sender with more than ten asks first, with the count that would go. Escape keeps all
    /// of them; Return moves the ones it counted, not the one that came while it asked, nor the one
    /// still to come; and Undo brings them back.
    #[test]
    fn many_of_a_senders_go_to_trash_only_after_a_yes() {
        let of = |n: usize| {
            let mut m = mail(false);
            let ids: Vec<String> = (0..n).map(|i| format!("p{i}")).collect();
            for r in &mut m.list.held {
                if let Row::Sender(s) = r {
                    s.members = ids.iter().map(|id| FoldMember { key: key(id), unread: false, ahead: None }).collect();
                    s.recount();
                }
            }
            let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
            m
        };
        let press = |m: &mut Mail, key: inbox_core::Key, now: f64| {
            let event = m.event_for_key(inbox_core::Hotkey { key, primary: false, shift: false }).expect("the key does something");
            let _ = m.step(event, now);
        };
        let total = |m: &Mail| m.list().sender(LUMEN).map(|s| s.count.total);
        let mut m = of(ASKS_OVER);
        press(&mut m, inbox_core::Key::Char('#'), 2.0);
        assert_eq!((total(&m), matches!(m.overlay(), Overlay::None)), (None, true), "ten go at once");

        let mut m = of(12);
        for r in &mut m.list.held {
            if let Row::Sender(s) = r {
                s.members[0].ahead = coming(inbox_api::Ahead::Coming, "Your parcel has shipped");
            }
        }
        press(&mut m, inbox_core::Key::Char('#'), 2.0);
        let Overlay::DeleteSender { name, keys, left, .. } = m.overlay().clone() else { panic!("{:?}", m.overlay()) };
        assert_eq!(crate::words::delete_sender_question(&name, keys.len(), &left).0, "Move 11 from Lumen to Trash?");
        assert_eq!(total(&m), Some(12), "nothing has gone yet");
        press(&mut m, inbox_core::Key::Escape, 3.0);
        assert_eq!((total(&m), matches!(m.overlay(), Overlay::None)), (Some(12), true));

        press(&mut m, inbox_core::Key::Char('#'), 4.0);
        for r in &mut m.list.held {
            if let Row::Sender(s) = r {
                s.members.push(FoldMember { key: key("late"), unread: true, ahead: None });
                s.recount();
            }
        }
        press(&mut m, inbox_core::Key::Enter, 5.0);
        assert!(matches!(m.overlay(), Overlay::None));
        assert_eq!(m.list().behind_senders().map(|k| k.id.clone()).collect::<Vec<_>>(), ["p0", "late"]);
        assert!(matches!(m.notice(), Notice::Shown { text, .. } if text.starts_with("Deleted 11. ")), "{:?}", m.notice());
        let _ = m.step(Event::Undo, 6.0);
        assert_eq!(total(&m), Some(13));
    }

    /// "Mark the rest done" pressed twice: "Mark all read" has come to where it was, and isn't pressed.
    #[test]
    fn a_double_press_on_the_rest_does_not_read_what_stays() {
        let mut m = mail(false);
        for r in &mut m.list.held {
            if let Row::Sender(s) = r {
                s.members[2].ahead = coming(inbox_api::Ahead::Coming, "Your parcel has shipped");
                s.members.rotate_right(1);
            }
        }
        let unread = |m: &Mail| m.list().sender(LUMEN).map(|s| s.count.unread);
        let _ = m.step(Event::Sender(LUMEN.into(), Act::Done), 2.0);
        let _ = m.step(Event::Sender(LUMEN.into(), Act::Read), 2.2);
        assert_eq!(unread(&m), Some(1));
        let _ = m.step(Event::Sender(LUMEN.into(), Act::Read), 4.0);
        assert_eq!(unread(&m), Some(0), "a moment later it is meant");
    }

    /// X on the row picks what its Done would take; the ticket is picked on its own row.
    #[test]
    fn picking_a_sender_leaves_what_is_still_coming_up() {
        let mut m = mail(false);
        for r in &mut m.list.held {
            if let Row::Sender(s) = r {
                s.members[2].ahead = coming(inbox_api::Ahead::Coming, "Your parcel has shipped");
                s.members.rotate_right(1);
            }
        }
        let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
        // By its key, as the person does it.
        let press = |m: &mut Mail, c: char, now: f64| {
            let event = m.event_for_key(inbox_core::Hotkey { key: inbox_core::Key::Char(c), primary: false, shift: false }).expect("the key does something");
            let _ = m.step(event, now);
        };
        press(&mut m, 'x', 2.0);
        assert!(m.sender_picked(LUMEN) && m.is_picked(&key("s1")) && m.is_picked(&key("s2")) && !m.is_picked(&key("s3")));
        press(&mut m, 'x', 3.0);
        assert!(!m.is_picked(&key("s1")) && !m.is_picked(&key("s2")));
        press(&mut m, 'u', 4.0);
        assert_eq!(m.list().sender(LUMEN).map(|s| s.count.unread), Some(0), "and U reads all of theirs");
    }

    /// The engine's count goes into the first sentence, never into the second.
    #[test]
    fn what_stays_is_still_said_once_the_engine_has_counted() {
        use crate::words::{and_stays, stays, stays_at};
        let left = |n: usize| (1..=n).map(|n| format!("Ticket {n}")).collect::<Vec<_>>();
        let said = format!("Marked done: 4{}", and_stays(&left(1)));
        assert_eq!(said, "Marked done: 4. Kept: \u{201c}Ticket 1\u{201d}.");
        assert_eq!(stays_at(&said).map(|at| &said[..at]), Some("Marked done: 4"));
        assert_eq!(stays_at("Moved to St. \u{201c}Ives\u{201d}: 12"), None);
        assert_eq!([stays(&left(2)), stays(&left(4))], ["\u{201c}Ticket 1\u{201d} and \u{201c}Ticket 2\u{201d} stay", "\u{201c}Ticket 1\u{201d} and 3 more stay"]);
        assert!(stays(&["abc ".repeat(40)]).ends_with("abc\u{2026}\u{201d} stays"));
    }

    /// A key acts on a sender's row only where it's on screen, as on a mail's.
    #[test]
    fn a_senders_row_out_of_sight_is_shown_before_a_key_acts_on_it() {
        let mut m = mail(false);
        let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
        let at = m.list.position(&Item::Sender(LUMEN.into())).expect("a row");
        for k in ['e', '#', 'u'] {
            let event = m.event_for_key(inbox_core::Hotkey::plain(inbox_core::Key::Char(k))).expect("a command");
            assert!(matches!(event, Event::Sender(..)), "{k}: {event:?}");
            m.visible = at..at + 1;
            assert_eq!(m.out_of_sight(&event, 9.0), None, "{k}");
            m.visible = at + 1..at + 3;
            assert!(m.out_of_sight(&event, 9.0).is_some(), "{k}");
        }
    }

    /// "Mark all done" is for what the row stood for when the person could last have seen it.
    #[test]
    fn mail_that_lands_as_all_done_is_pressed_stays() {
        // (The list lands at 2.)
        let seen = 2.0 + super::super::JUST_LANDED;
        for (pressed, left) in [(seen - 0.2, vec!["s0"]), (seen + 0.1, vec![])] {
            let mut m = mail(false);
            let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
            let mut l = list(false);
            l.active_tab = Some(inbox_core::views::HOME_UPDATES);
            for r in &mut l.held {
                if let Row::Sender(s) = r {
                    s.members.insert(0, FoldMember { key: key("s0"), unread: true, ahead: None });
                    s.recount();
                }
            }
            let _ = m.show_waiting(2.0);
            m.land(l, true, &mut Effects::new());
            let _ = m.step(Event::Archive, pressed);
            let behind: Vec<&str> = m.list().behind_senders().map(|k| k.id.as_str()).collect();
            assert_eq!(behind, left, "pressed at {pressed}");
            let n = 4 - left.len();
            assert!(matches!(m.notice(), Notice::Shown { text, .. } if *text == format!("Marked done: {n}")), "{:?}", m.notice());
        }
    }

    #[test]
    fn undo_of_all_read_shows_them_unread_in_the_same_frame() {
        let mut m = mail(false);
        let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
        let _ = m.step(Event::ToggleRead, 2.0);
        let _ = m.step(Event::Undo, 3.0);
        assert_eq!(shape(m.list())[2], "Lumen 2/3");
        assert_eq!(counts(m.list()), (6, 3));
    }

    #[test]
    fn a_star_on_what_is_behind_a_row_stars() {
        let mut m = mail(false);
        let _ = m.step(Event::Point(Item::Sender(LUMEN.into())), 1.0);
        let _ = m.step(Event::TogglePick, 2.0);
        assert_eq!(m.bulk_toggle(true), Bulk::Star(true), "none of them is known to be starred");
        assert_eq!(m.bulk_toggle(false), Bulk::Read(true));
    }
}
