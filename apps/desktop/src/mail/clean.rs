//! Cleanup: the inbox grouped by who sent it, the most first ("412 conversations from LinkedIn"),
//! and one key a sender: E marks all of theirs done, U unsubscribes and marks them done, Y keeps
//! them (they leave this list, and Z brings them back). Return shows their mail as a search. Done
//! goes through the picks' own bulk action, so its notice and its one Undo are theirs.

use inbox_api::{Key, SenderChoiceKind, SenderGroup};
use inbox_core::{Hotkey, Key as K, Route};

use super::pick::Bulk;
use super::{Effect, Effects, Event, Mail, NoticeKind, Req, UndoRef, UnsubState, UnsubWay};

/// What Cleanup does (`Event::Clean`).
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open,
    Close,
    Move(i32),
    /// The cursor to this row (a press).
    At(usize),
    /// The pointer moved over this row, to this point: the cursor follows it as the list's does.
    Point(usize, [f32; 2]),
    Done,
    Unsubscribe,
    Keep,
    /// Their mail, as a search.
    Show,
    /// Z: a keep taken back here; a done by its bulk's own undo, its row listed again.
    Undo,
    /// A row's own button: this account's sender, whatever row the cursor is on (the list scrolls
    /// under a pointer that rests, and the cursor stays behind).
    On(String, String, Box<Act>),
}

/// Cleanup's state on the list's place.
#[derive(Clone, Debug, Default)]
pub struct Clean {
    /// Opened on this route: going anywhere else closes it.
    pub(super) route: Option<Route>,
    /// Asked for on this route, its groups not here yet: it takes the list's place in the frame
    /// they come in, so nothing blank shows first (a local read).
    pub(super) opening: Option<Route>,
    /// The engine's groups, as last answered; None until the first answer.
    groups: Option<Vec<SenderGroup>>,
    at: usize,
    /// Senders dealt with since it opened (account, sender): their rows leave at once.
    gone: Vec<(String, String)>,
    /// What was done, newest last, for Z: a keep is taken back here, a done by the bulk's undo.
    done: Vec<((String, String), bool)>,
    /// The groups asked again and not answered (after a change to the list).
    asking: bool,
    /// The list changed again while they were being asked: ask once more when they come.
    again: bool,
    /// Groups fetched ahead (the command menu's words find Cleanup), and when: Cleanup opens on
    /// them in the frame it's chosen, then reads them again.
    ahead: Option<(Vec<SenderGroup>, f64)>,
    /// Fetched ahead and not answered.
    fetching: bool,
    /// Where the pointer last moved: a row sliding under a still pointer doesn't take the cursor.
    point: Option<[f32; 2]>,
}

/// Groups fetched ahead are used this long; older ones are asked again.
const AHEAD_SECS: f64 = 30.0;

/// How a sender's row reads: "412 conversations", "2 conversations".
pub fn count_words(n: usize) -> String {
    format!("{} conversation{}", super::dir::grouped(n), if n == 1 { "" } else { "s" })
}

impl Mail {
    /// Cleanup is on screen (on the route it was opened on, with nothing over the list).
    pub fn cleaning(&self) -> bool {
        self.clean.route.as_ref() == Some(&self.route) && self.finder.is_none() && self.browse_place().is_none() && self.open_key().is_none() && !self.composing_new()
    }
    /// The groups on screen: the engine's, less those dealt with. None while the first answer
    /// is awaited.
    pub fn clean_groups(&self) -> Option<Vec<&SenderGroup>> {
        let groups = self.clean.groups.as_ref()?;
        Some(groups.iter().filter(|g| !self.clean.gone.iter().any(|(a, s)| *a == g.account && *s == g.sender)).collect())
    }
    pub fn clean_at(&self) -> usize {
        self.clean.at
    }
    fn clean_target(&self) -> Option<SenderGroup> {
        self.clean_groups()?.get(self.clean.at).map(|g| (*g).clone())
    }
    /// Whether message `id` is a Cleanup row's unsubscribe (its question's answer comes back as
    /// UnsubscribeNow or UnsubscribePage).
    pub(super) fn clean_has(&self, id: &str) -> bool {
        self.cleaning() && self.clean_groups().is_some_and(|gs| gs.iter().any(|g| g.unsubscribe.as_ref().is_some_and(|(m, _, _)| m == id)))
    }
    /// How a group can be unsubscribed from: the reader's ladder, for its newest message that can.
    pub fn clean_way(&self, g: &SenderGroup) -> Option<UnsubWay> {
        let (message, _, u) = g.unsubscribe.as_ref()?;
        self.unsub_way(&g.account, message, u)
    }

    /// Cleanup's keys while it's on screen: its own, Z and ⇧Z, and the menus; nothing else acts.
    pub(super) fn clean_key(&self, key: Hotkey) -> Option<Event> {
        let act = match key {
            Hotkey { key: K::Escape, .. } => Act::Close,
            Hotkey { key: K::Down | K::Char('j'), primary: false, shift: false } => Act::Move(1),
            Hotkey { key: K::Up | K::Char('k'), primary: false, shift: false } => Act::Move(-1),
            Hotkey { key: K::Char('e'), primary: false, shift: false } => Act::Done,
            Hotkey { key: K::Char('u'), primary: false, shift: false } => Act::Unsubscribe,
            Hotkey { key: K::Char('u'), primary: true, shift: false } => Act::Unsubscribe,
            Hotkey { key: K::Char('y'), primary: false, shift: false } => Act::Keep,
            Hotkey { key: K::Enter | K::Char('o'), primary: false, shift: false } => Act::Show,
            Hotkey { key: K::Char('z'), shift: false, .. } => Act::Undo,
            Hotkey { key: K::Char('z'), shift: true, .. } => return Some(Event::Redo),
            _ => return None,
        };
        Some(Event::Clean(act))
    }

    pub(super) fn clean_step(&mut self, act: Act, now: f64) -> Effects {
        let mut fx = Effects::new();
        match act {
            Act::Open => {
                self.browse_leave();
                // The whole inbox's mail: from the inbox, whichever split was on screen.
                if !matches!(self.route.scope, inbox_core::MailScope::Inboxes) {
                    fx.extend(self.step(Event::SetScope(inbox_core::MailScope::Inboxes), now));
                }
                // Fetched ahead and fresh: on screen at once, read again behind it.
                let ahead = self.clean.ahead.take().filter(|(_, at)| now - at < AHEAD_SECS);
                let fetching = self.clean.fetching;
                self.clean = Clean { opening: Some(self.route.clone()), asking: true, fetching, ..Clean::default() };
                if let Some((groups, _)) = ahead {
                    self.clean.route = self.clean.opening.take();
                    self.clean.groups = Some(groups);
                }
                self.unsub_asks.push(Req::SenderGroups);
            }
            Act::Close => {
                self.clean.route = None;
                self.clean.opening = None;
            }
            Act::Move(d) => {
                let n = self.clean_groups().map_or(0, |g| g.len());
                if n > 0 {
                    self.clean.at = (self.clean.at as i64 + i64::from(d)).clamp(0, n as i64 - 1) as usize;
                }
            }
            Act::On(account, sender, act) => {
                let at = self.clean_groups().and_then(|gs| gs.iter().position(|g| g.account == account && g.sender == sender));
                // (Their row has left meanwhile: nothing, and never the one that took its place.)
                let Some(at) = at else { return fx };
                self.clean.at = at;
                return self.clean_step(*act, now);
            }
            Act::At(n) => self.clean.at = n,
            Act::Point(n, at) => {
                if self.clean.point != Some(at) {
                    self.clean.point = Some(at);
                    self.clean.at = n;
                }
            }
            Act::Done => {
                if let Some(g) = self.clean_target() {
                    self.clean_done(&g, now, &mut fx);
                }
            }
            Act::Unsubscribe => {
                let Some(g) = self.clean_target() else { return fx };
                match (self.clean_way(&g), &g.unsubscribe) {
                    // The reader's own question, at the row's Unsubscribe.
                    (Some(way), Some((message, _, _))) => fx.push(Effect::ConfirmUnsubscribe(message.clone(), way)),
                    _ => {
                        let said = format!("{}'s mail has no way to unsubscribe. Press E to mark it all done.", g.name);
                        self.show_notice_for(NoticeKind::Info, said, None, UndoRef::None, 4.0, now, &mut fx);
                    }
                }
            }
            Act::Keep => {
                if let Some(g) = self.clean_target() {
                    let who = (g.account.clone(), g.sender.clone());
                    self.unsub_asks.push(Req::SenderChoice { account: g.account.clone(), sender: g.sender.clone(), choice: Some(SenderChoiceKind::Keep) });
                    self.clean.gone.push(who.clone());
                    self.clean.done.push((who, true));
                    self.clean_settle();
                    self.show_notice_for(NoticeKind::Info, format!("{} stays. They won't be listed here again.", g.name), None, UndoRef::None, 4.0, now, &mut fx);
                }
            }
            Act::Undo => self.clean_undo(now, &mut fx),
            Act::Show => {
                if let Some(g) = self.clean_target() {
                    self.clean.route = None;
                    fx.extend(self.step(Event::FindWith(format!("from:{}", g.sender)), now));
                }
            }
        }
        self.revs.list += 1;
        fx
    }

    /// Z: a keep is taken back here (the sender is listed again); a done goes to the bulk's own
    /// undo, and its row is listed again as its conversations come back.
    fn clean_undo(&mut self, now: f64, fx: &mut Effects) {
        match self.clean.done.pop() {
            Some(((a, s), true)) => {
                self.clean.gone.retain(|g| *g != (a.clone(), s.clone()));
                self.unsub_asks.push(Req::SenderChoice { account: a, sender: s, choice: None });
                self.show_notice_for(NoticeKind::Undone, "Listed again.".to_owned(), None, UndoRef::None, 3.0, now, fx);
            }
            Some((who, false)) => {
                self.clean.gone.retain(|g| *g != who);
                fx.extend(self.step(Event::Undo, now));
            }
            None => fx.extend(self.step(Event::Undo, now)),
        }
    }

    /// The list changed (an undo, a done landing, mail arriving): the groups are asked again.
    pub(super) fn clean_changed(&mut self, list: bool) {
        if !list || !self.cleaning() {
            return;
        }
        if self.clean.asking {
            self.clean.again = true;
        } else {
            self.clean.asking = true;
            self.unsub_asks.push(Req::SenderGroups);
        }
    }

    /// Every one of a sender's conversations in the inbox, marked done at once: the picks' bulk
    /// action, with its notice and its one Undo.
    fn clean_done(&mut self, g: &SenderGroup, now: f64, fx: &mut Effects) {
        let keys: Vec<Key> = g.conversations.iter().map(|c| Key::new(g.account.clone(), c.clone())).collect();
        let who = (g.account.clone(), g.sender.clone());
        self.clean.gone.push(who.clone());
        self.clean.done.push((who, false));
        self.clean_settle();
        self.bulk_keys(Bulk::Archive, keys, now, fx);
    }

    /// After a row leaves: the cursor stays on the row that took its place.
    fn clean_settle(&mut self) {
        let n = self.clean_groups().map_or(0, |g| g.len());
        self.clean.at = self.clean.at.min(n.saturating_sub(1));
    }

    /// The question's yes for a Cleanup row: unsubscribe as the reader would, then mark all of
    /// the sender's conversations done.
    pub(super) fn clean_unsubscribe_now(&mut self, id: &str, page_instead: bool, now: f64) -> Effects {
        let mut fx = Effects::new();
        let Some(g) = self.clean_groups().and_then(|gs| gs.into_iter().find(|g| g.unsubscribe.as_ref().is_some_and(|(m, _, _)| m == id)).cloned()) else { return fx };
        let (Some(way), Some((message, conversation, _))) = (self.clean_way(&g), g.unsubscribe.clone()) else { return fx };
        let key = Key::new(g.account.clone(), conversation);
        let how = match way {
            UnsubWay::Page(url) => {
                fx.push(Effect::OpenUrl(url));
                None
            }
            UnsubWay::Agent(url) if page_instead => {
                fx.push(Effect::OpenUrl(url));
                None
            }
            UnsubWay::Agent(_) => {
                if !self.agent_unsub_ok() {
                    self.set_agent_unsub_ok(true);
                    fx.push(Effect::SavePanes);
                }
                Some(inbox_api::UnsubscribeHow::Agent)
            }
            UnsubWay::OneClick => Some(inbox_api::UnsubscribeHow::OneClick),
            UnsubWay::Mail => Some(inbox_api::UnsubscribeHow::Mail),
        };
        if let Some(how) = how {
            self.unsub.insert(message.clone(), UnsubState::Sending);
            self.unsub_asks.push(Req::Unsubscribe { key, message, how });
        }
        self.clean_done(&g, now, &mut fx);
        self.revs.list += 1;
        fx
    }

    /// Out of Cleanup, the screener, the suggestions or the newsletters, to the list under them.
    pub(super) fn leave_senders(&mut self) {
        if self.sender_overlay() {
            self.clean.route = None;
            self.screen.route = None;
            self.suggest.route = None;
            self.newsletter_reading.route = None;
            self.revs.list += 1;
        }
    }

    /// The right column's person while Cleanup or the screener is on screen: the sender under the
    /// cursor.
    pub(super) fn senders_person(&self) -> Option<(String, Option<String>)> {
        let g = if self.cleaning() {
            self.clean_groups()?.get(self.clean.at).map(|g| (*g).clone())
        } else if self.screening() {
            self.screened().get(self.screen_at()).map(|g| (*g).clone())
        } else {
            None
        }?;
        Some((g.name, Some(g.sender)))
    }

    /// The engine's groups came.
    /// The command menu's words: when they find Cleanup ("cl", "clean up", "tidy"), its groups
    /// are fetched ahead, once.
    pub(super) fn clean_prefetch(&mut self, query: &str) {
        let q = query.trim().to_lowercase();
        let finds = q.len() >= 2 && ["clean up inbox", "cleanup", "tidy"].iter().any(|w| w.starts_with(q.as_str()));
        if finds && self.clean.ahead.is_none() && !self.clean.fetching && !self.cleaning() {
            self.clean.fetching = true;
            self.unsub_asks.push(Req::SenderGroups);
        }
    }

    pub(super) fn clean_answered(&mut self, groups: Option<Vec<SenderGroup>>, now: f64) -> Effects {
        let mut fx = Effects::new();
        // Fetched ahead, nothing open or opening: kept for the open to come.
        if self.clean.fetching && !self.clean.asking {
            self.clean.fetching = false;
            self.clean.ahead = groups.map(|g| (g, now));
            return fx;
        }
        self.clean.fetching = false;
        self.clean.asking = false;
        // Opening: on screen now, with its rows, if the person is still where they asked it.
        if let Some(route) = self.clean.opening.take() {
            if groups.is_none() {
                self.show_notice(NoticeKind::Failed, "Couldn't list your inbox's senders. Try again.".to_owned(), None, UndoRef::None, now, &mut fx);
                return fx;
            }
            if route == self.route {
                self.clean.route = Some(route);
            }
        }
        if std::mem::take(&mut self.clean.again) && self.cleaning() {
            self.clean.asking = true;
            self.unsub_asks.push(Req::SenderGroups);
        }
        let Some(groups) = groups else { return fx };
        self.clean.groups = Some(groups);
        self.clean_settle();
        self.revs.list += 1;
        fx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::screen;
    use inbox_api::Answer;

    fn group(name: &str) -> SenderGroup {
        SenderGroup { account: "a".into(), sender: format!("{name}@shop.example"), name: name.into(), conversations: vec![format!("{name}-1"), format!("{name}-2")], unread: 0, latest_ms: 1, subject: "Hello".into(), unsubscribe: None }
    }
    fn choices(m: &mut Mail) -> Vec<(String, Option<SenderChoiceKind>)> {
        m.pump().into_iter().filter_map(|r| if let Req::SenderChoice { sender, choice, .. } = r { Some((sender, choice)) } else { None }).collect()
    }
    fn mail() -> Mail {
        let mut m = Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(1_000, 0), &std::collections::HashMap::new());
        m.engine_ready();
        m
    }

    /// The cursor stayed on the first row as the list scrolled under a resting pointer: the button of
    /// the third acts on the third. One whose row has left does nothing.
    #[test]
    fn a_rows_button_acts_on_its_own_sender() {
        let groups = || ["one", "two", "three"].map(group).to_vec();
        let three = |act| Event::Clean(Act::On("a".into(), "three@shop.example".into(), Box::new(act)));
        let mut m = mail();
        let _ = m.step(Event::Clean(Act::Open), 1.0);
        let _ = m.answer(Req::SenderGroups, Ok(Answer::SenderGroups(groups())), 1.1);
        assert_eq!((m.cleaning(), m.clean_at()), (true, 0));
        let _ = m.step(three(Act::Keep), 2.0);
        assert_eq!(choices(&mut m), [("three@shop.example".to_owned(), Some(SenderChoiceKind::Keep))]);
        let _ = m.step(three(Act::Keep), 3.0);
        assert!(choices(&mut m).is_empty());
        assert_eq!(m.clean_groups().map(|g| g.len()), Some(2));

        let mut m = mail();
        let _ = m.step(Event::Screen(screen::Act::Open), 1.0);
        let _ = m.answer(Req::ScreenedSenders, Ok(Answer::Screened { on: true, senders: groups() }), 1.1);
        let _ = m.step(Event::Screen(screen::Act::On("a".into(), "three@shop.example".into(), Box::new(screen::Act::No))), 2.0);
        assert_eq!(choices(&mut m), [("three@shop.example".to_owned(), Some(SenderChoiceKind::No))]);
    }
}
