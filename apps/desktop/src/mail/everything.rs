//! "Select all" means the mail that was there when it was chosen. What comes after isn't part of
//! it, whether it lands before the person presses Delete, or on its way to the engine. The engine
//! refuses a whole-mailbox action made on an older list than its own (Stale); then the list is read
//! again, what came since is left out, and the action goes again on that list. Where it can't be
//! told what came, nothing is done and that's said.

use std::collections::HashSet;

use super::*;

/// The list a whole-mailbox action was made on: what the person saw.
pub(super) struct Seen {
    pub(super) revision: u64,
    scope: MailScope,
    list: List,
    /// The action takes the rows out of this list, so they're shown gone on the one read again.
    leaving: bool,
}

impl Seen {
    pub(super) fn leaving(self, leaving: bool) -> Seen {
        Seen { leaving, ..self }
    }
}

/// The conversations with mail in `new` that `old` didn't have (the same place, read later): new
/// ones, and those a reply has come in. None where that can't be told: a list that doesn't begin at
/// its top says nothing of what came there, or more came than can be seen.
fn came_between(old: &List, new: &List) -> Option<Vec<Key>> {
    if old.lo > 0 || new.lo > 0 {
        return None;
    }
    // Each conversation with its row's date (a sender's row stands where their newest is).
    let rows = |l: &List| -> Vec<(Key, i64)> {
        let mut out = Vec::new();
        for r in &l.held {
            match r {
                Row::Thread(t) | Row::Member { row: t, .. } => out.push((t.key.clone(), t.facts.date)),
                Row::Sender(s) => out.extend(s.members.iter().map(|m| (m.key.clone(), s.newest))),
                _ => {}
            }
        }
        out
    };
    let whole = |l: &List| l.held.len() >= l.total();
    let (was, is) = (rows(old), rows(new));
    let had: HashSet<&Key> = was.iter().map(|k| &k.0).collect();
    let here: HashSet<&Key> = is.iter().map(|k| &k.0).collect();
    // How far down each was read. A row the old list hadn't come to yet isn't new; one as recent as
    // any it had read is, whatever has been seen in other places since.
    let read_to = |l: &List, rows: &[(Key, i64)]| if whole(l) { i64::MIN } else { rows.last().map_or(i64::MAX, |r| r.1) };
    let (old_to, new_to) = (read_to(old, &was), read_to(new, &is));
    let mut seen = HashSet::new();
    let mut came: Vec<Key> = is.iter().filter(|(k, date)| !had.contains(k) && *date >= old_to && seen.insert(k)).map(|k| k.0.clone()).collect();
    // As many as before, less those that left, and these: any more came out of sight.
    let left = was.iter().filter(|(k, date)| *date >= new_to && !here.contains(k)).count();
    if new.less(&new.count).total > (old.less(&old.count).total + came.len()).saturating_sub(left) {
        return None;
    }
    came.extend(old.grown_in(new).into_iter().filter(|k| !seen.contains(k)));
    Some(came)
}

impl Mail {
    /// What the person sees as they act on everything in it. (Before the action changes the list.)
    pub(super) fn seen_now(&self, leaving: bool) -> Seen {
        Seen { revision: self.list.revision, scope: self.route.scope.clone(), list: self.list.clone(), leaving }
    }

    /// A list read again while everything is picked: what came since isn't. Read from further down
    /// (the person has scrolled), it can't say what came: the list the picks were made on stays the
    /// one to go by, and whatever is done to them is compared with it first.
    pub(super) fn picks_meet(&mut self, new: &List, now: f64, fx: &mut Effects) {
        if !self.pick_all || self.finder.is_some() {
            return;
        }
        let Some(seen) = self.pick_seen.as_ref() else { return };
        if new.lo > 0 || new.revision < seen.revision {
            return;
        }
        match came_between(&seen.list, new) {
            Some(came) => {
                self.pick_seen = Some(Seen { revision: new.revision, scope: self.route.scope.clone(), list: new.clone(), leaving: false });
                let more: Vec<Key> = came.into_iter().filter(|k| !self.pick_except.contains(k)).collect();
                if !more.is_empty() {
                    self.pick_except.extend(more);
                    self.picks_changed();
                }
            }
            None => self.picks_unsure(now, fx),
        }
    }

    fn picks_unsure(&mut self, now: f64, fx: &mut Effects) {
        self.clear_picks();
        self.picks_changed();
        self.show_notice_for(NoticeKind::Info, crate::words::PICK_AGAIN.to_owned(), None, UndoRef::None, 5.0, now, fx);
    }

    /// Everything picked is about to be acted on row by row, now that every row is here: those that
    /// came after it was picked aren't among them. False, and nothing picked, where that can't be told.
    pub(super) fn picks_are_what_was_seen(&mut self, now: f64, fx: &mut Effects) -> bool {
        let came = self.pick_seen.as_ref().filter(|_| self.pick_all).map(|seen| came_between(&seen.list, &self.list));
        match came {
            Some(None) => {
                self.picks_unsure(now, fx);
                false
            }
            Some(Some(came)) => {
                self.picked.retain(|k| !came.contains(k));
                true
            }
            None => true,
        }
    }

    /// The engine has moved on from the list a whole-mailbox action was made on: the list is read
    /// again before anything goes. False when that has been tried often enough.
    pub(super) fn all_reads_again(&mut self, id: u64) -> bool {
        if !self.all_stale.again() {
            return false;
        }
        self.all_stale.tries += 1;
        self.all_again = Some(id);
        self.act_rev = 0;
        // From its top: that's where mail comes.
        self.move_anchor = None;
        self.buffer_from_top = true;
        self.read_asked();
        true
    }

    /// The list read again for it: what came since is left out and the action goes again, or it is
    /// given up.
    pub(super) fn all_meets(&mut self, new: &mut List, now: f64, fx: &mut Effects) {
        let Some(id) = self.all_again else { return };
        let Some(seen) = self.all_fixed.get(&id) else {
            self.all_again = None;
            return;
        };
        // Read before the engine's word of the change: the next one.
        if seen.scope == self.route.scope && new.revision <= seen.revision {
            self.schedule_reload();
            return;
        }
        let came = (seen.scope == self.route.scope).then(|| came_between(&seen.list, new)).flatten();
        self.all_again = None;
        let front = self.all_acts.front_mut().filter(|a| a.0 == id);
        let (Some(came), Some(act)) = (came, front) else {
            self.all_given_up(id, now, fx);
            return;
        };
        act.3.extend(came);
        let except = act.3.clone();
        let leaving = seen.leaving;
        self.all_fixed.insert(id, Seen { revision: new.revision, scope: self.route.scope.clone(), list: new.clone(), leaving });
        if leaving {
            let gone: Vec<Key> = came_keys(new).into_iter().filter(|k| !except.contains(k)).collect();
            new.begin_batch();
            for k in gone {
                new.remove(&Item::Thread(k));
            }
            new.end_batch();
        }
    }

    /// Nothing was done, and why.
    pub(super) fn all_given_up(&mut self, id: u64, now: f64, fx: &mut Effects) {
        self.all_again = None;
        self.all_stale = Stale::default();
        self.all_acts.retain(|a| a.0 != id);
        self.all_fixed.remove(&id);
        self.all_done.remove(&id);
        self.all_words.remove(&id);
        self.drop_undo(id);
        self.schedule_reload();
        self.notice_own = true;
        self.show_notice_for(NoticeKind::Info, crate::words::LIST_MOVED.to_owned(), None, UndoRef::None, 6.0, now, fx);
    }
}

/// Every conversation a list holds, behind its senders' rows too.
fn came_keys(l: &List) -> Vec<Key> {
    let rows = l.held.iter().flat_map(|r| match r {
        Row::Thread(t) | Row::Member { row: t, .. } => vec![t.key.clone()],
        Row::Sender(s) => s.members.iter().map(|m| m.key.clone()).collect(),
        _ => vec![],
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::pick::Bulk;
    use inbox_api::ListPage;
    use inbox_core::LocalClock;
    use std::collections::HashMap;

    fn row(id: &str, date: i64, messages: usize, unread: bool) -> Row {
        Row::Thread(
            serde_json::from_value(serde_json::json!({
                "key": {"account": "a", "id": id},
                "facts": {"account": "a", "id": id, "sender": "Lumen", "sender_address": "hi@lumen.example", "subject": id, "preview": "", "date": date, "unread": unread, "unread_count": usize::from(unread), "messages": messages, "starred": false, "attachment": false, "draft": false, "invite": false, "category": "People", "team": false, "basis": "", "arrived_at": null},
                "participants": "Lumen", "people": [], "lead": "Lumen", "mailboxes": [], "fresh": unread
            }))
            .expect("a row"),
        )
    }
    fn list(revision: u64, total: usize, rows: Vec<Row>) -> List {
        List::from_page(ListPage { first_ordinal: 0, first_conversation: 0, revision, epoch: 1, clock: LocalClock::new(1_000, 0), title: String::new(), rows_total: total, count: Count { total, unread: 0 }, rows, next: None, sections: vec![], tabs: vec![], active_tab: None })
    }
    /// A mailbox of three, read at revision 7, everything in it picked and deleted.
    fn deleted(held: usize) -> Mail {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &HashMap::new());
        m.engine_ready();
        m.route.scope = MailScope::Mailbox(inbox_core::model::MailboxId::new("a:box".to_owned()));
        let rows = [("x", 30), ("y", 20), ("z", 10)].into_iter().take(held).map(|(id, date)| row(id, date, 1, false)).collect();
        m.land(list(7, 3, rows), false, &mut Effects::new());
        m.pick_everything();
        m.bulk_all(Bulk::Delete, 2.0, &mut Effects::new());
        // The engine has said since that it has moved on.
        m.latest = 9;
        m
    }
    fn sent(m: &mut Mail) -> Option<(Req, u64, Vec<String>)> {
        m.pump().into_iter().find_map(|r| {
            let Req::ActAll { revision, except, .. } = &r else { return None };
            let (revision, except) = (*revision, except.iter().map(|k| k.id.clone()).collect());
            Some((r, revision, except))
        })
    }
    fn stale(m: &mut Mail) {
        let (req, revision, except) = sent(m).expect("it goes to the engine");
        assert_eq!((revision, except.len()), (7, 0), "on the list that was on the screen");
        let _ = m.answer(req, Err(Fault::Stale), 3.0);
        assert!(sent(m).is_none(), "not again before the list is read again");
    }
    fn said(m: &Mail) -> String {
        if let Notice::Shown { text, .. } = m.notice() { text.clone() } else { String::new() }
    }

    /// One row acted on by itself while everything is picked: the rest is still what was seen then.
    #[test]
    fn one_done_alone_keeps_what_everything_was() {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &HashMap::new());
        m.route.scope = MailScope::Mailbox(inbox_core::model::MailboxId::new("a:box".to_owned()));
        m.land(list(7, 2, vec![row("x", 30, 1, false), row("y", 20, 1, false)]), false, &mut Effects::new());
        m.pick_everything();
        let _ = m.alone(Key::new("a", "y"), Event::ToggleStar, 2.0);
        assert!(m.picking_everything());
        assert_eq!(m.pick_seen.as_ref().map(|s| s.revision), Some(7));
    }

    /// A mail comes between the reading and the press: it stays, and so does a conversation with a
    /// new reply; the rest goes.
    #[test]
    fn mail_that_came_since_is_never_deleted_with_all() {
        let mut m = deleted(3);
        stale(&mut m);
        m.land(list(9, 4, vec![row("new", 40, 1, true), row("y", 35, 2, true), row("x", 30, 1, false), row("z", 10, 1, false)]), true, &mut Effects::new());
        assert_eq!(m.list().items().len(), 2, "what stays is on screen, the rest gone");
        let (_, revision, except) = sent(&mut m).expect("it goes again");
        assert_eq!((revision, except), (9, vec!["new".to_owned(), "y".to_owned()]));
    }

    /// The list changed for another reason: the action goes again on it, and nobody is asked.
    #[test]
    fn a_list_that_only_moved_on_is_no_reason_to_stop() {
        let mut m = deleted(3);
        stale(&mut m);
        m.land(list(9, 3, vec![row("x", 30, 1, false), row("y", 20, 1, false), row("z", 10, 1, false)]), true, &mut Effects::new());
        assert_eq!(sent(&mut m).map(|s| (s.1, s.2.len())), Some((9, 0)));
    }

    /// A long label, of which the first two of five are read: a reply comes in one further down, dated
    /// before the newest mail seen elsewhere (the inbox, just before). It isn't deleted unseen.
    #[test]
    fn a_reply_further_down_is_told_by_this_list_and_not_by_the_inbox() {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &HashMap::new());
        m.engine_ready();
        m.land(list(5, 1, vec![row("inbox", 1_200, 1, false)]), false, &mut Effects::new());
        m.route.scope = MailScope::Mailbox(inbox_core::model::MailboxId::new("a:work".to_owned()));
        m.land(list(7, 5, vec![row("x", 30, 1, false), row("y", 20, 1, false)]), false, &mut Effects::new());
        m.pick_everything();
        m.bulk_all(Bulk::Delete, 2.0, &mut Effects::new());
        m.latest = 9;
        stale(&mut m);
        m.land(list(9, 5, vec![row("deep", 1_130, 3, true), row("x", 30, 1, false), row("y", 20, 1, false)]), true, &mut Effects::new());
        assert_eq!(sent(&mut m).map(|s| (s.1, s.2)), Some((9, vec!["deep".to_owned()])));
    }

    /// One left as one came: the number is the same, and the new one stays all the same.
    #[test]
    fn one_that_left_does_not_hide_one_that_came() {
        let mut m = deleted(3);
        stale(&mut m);
        m.land(list(9, 3, vec![row("x", 30, 1, false), row("new", 25, 1, true), row("z", 10, 1, false)]), true, &mut Effects::new());
        assert_eq!(sent(&mut m).map(|s| s.2), Some(vec!["new".to_owned()]));
        // One left where it's seen, and the number is the same: another came where it isn't.
        let mut m = deleted(2);
        stale(&mut m);
        m.land(list(9, 3, vec![row("x", 30, 1, false), row("z", 10, 1, false)]), true, &mut Effects::new());
        assert!(sent(&mut m).is_none());
        assert_eq!(said(&m), crate::words::LIST_MOVED);
    }

    /// Scrolled down, the list is read again from there and says nothing of its top: the action goes by
    /// the list the picks were made on, is refused, and the list is then read from its top.
    #[test]
    fn scrolled_down_the_top_is_read_before_anything_goes() {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &HashMap::new());
        m.engine_ready();
        m.route.scope = MailScope::Mailbox(inbox_core::model::MailboxId::new("a:box".to_owned()));
        let old = |from: i64| (from..40).map(|n| row(&format!("r{n}"), 1_000 - n, 1, false)).collect::<Vec<_>>();
        m.land(list(7, 40, old(0)), false, &mut Effects::new());
        m.pick_everything();
        m.visible = 30..40;
        // One came at the top and one left: this read begins further down and can't say so.
        let mut further = list(8, 40, old(21));
        further.lo = 21;
        m.land(further, true, &mut Effects::new());
        assert!(m.picking_everything(), "still picked: nothing is known to be wrong");
        (m.load, m.list_busy) = (None, None);
        m.bulk_all(Bulk::Delete, 2.0, &mut Effects::new());
        m.latest = 9;
        let (req, revision, _) = sent(&mut m).expect("it goes to the engine");
        assert_eq!(revision, 7, "on the list the picks were made on");
        let _ = m.answer(req, Err(Fault::Stale), 3.0);
        // (Whatever else the list was being read for has been answered.)
        m.list_busy = None;
        let asked = m.pump().into_iter().find_map(|r| if let Req::View { query, .. } = r { Some(query.after) } else { None });
        assert_eq!(asked, Some(None), "from its top");
        let mut now = old(0);
        now.remove(5);
        now.insert(0, row("new", 2_000, 1, true));
        m.land(list(9, 40, now), true, &mut Effects::new());
        assert_eq!(sent(&mut m).map(|s| s.2), Some(vec!["new".to_owned()]));
    }

    /// Picked while only the list's middle was held: what stood above it then isn't known, so older mail
    /// there isn't taken for new, nor new mail for old. Nothing is done, and that's said.
    #[test]
    fn picked_from_the_middle_nothing_is_guessed() {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &HashMap::new());
        m.engine_ready();
        m.route.scope = MailScope::Mailbox(inbox_core::model::MailboxId::new("a:box".to_owned()));
        let old = |from: i64| (from..40).map(|n| row(&format!("r{n}"), 1_000 - n, 1, false)).collect::<Vec<_>>();
        let mut middle = list(7, 40, old(21));
        middle.lo = 21;
        m.land(middle, false, &mut Effects::new());
        m.pick_everything();
        m.bulk_all(Bulk::Delete, 2.0, &mut Effects::new());
        m.latest = 9;
        stale(&mut m);
        m.land(list(9, 40, old(0)), true, &mut Effects::new());
        assert!(sent(&mut m).is_none(), "nothing goes to the engine");
        assert_eq!(said(&m), crate::words::LIST_MOVED);
    }

    /// More came than the list shows: nothing is deleted, and that's said.
    #[test]
    fn where_it_cannot_be_told_what_came_nothing_is_done() {
        let mut m = deleted(2);
        stale(&mut m);
        m.land(list(9, 5, vec![row("x", 30, 1, false), row("y", 20, 1, false)]), true, &mut Effects::new());
        assert!(sent(&mut m).is_none());
        assert_eq!(said(&m), crate::words::LIST_MOVED);
        assert!(!m.can_undo());
    }

    /// Everything picked, then a mail comes, then Delete: the new one was never picked.
    #[test]
    fn mail_that_lands_after_select_all_is_not_picked() {
        let mut m = Mail::new(inbox_core::Settings::default(), LocalClock::new(1_000, 0), &HashMap::new());
        m.land(list(7, 2, vec![row("x", 30, 1, false), row("y", 20, 1, false)]), false, &mut Effects::new());
        m.pick_everything();
        m.land(list(8, 3, vec![row("new", 40, 1, true), row("x", 30, 1, false), row("y", 20, 1, false)]), true, &mut Effects::new());
        assert!(m.picking_everything() && !m.is_picked(&Key::new("a", "new")) && m.is_picked(&Key::new("a", "x")));
        assert_eq!(m.pick_exceptions(), [Key::new("a", "new")]);
    }
}
