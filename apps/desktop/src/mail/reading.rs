//! What the person really reads: every newsletter with how many issues came and how many were
//! opened (the engine's count of conversations opened, never of ones marked read), and three
//! choices: keep it, mute it, unsubscribe. Muting is a rule like any other (Settings › Rules shows
//! it, with what it did); unsubscribing asks first and says what really happened.

use inbox_api::{Advice, NewsletterReading, SenderChoiceKind, UnsubscribeHow};
use inbox_core::{Hotkey, Key as K, MailScope, Route};

use super::{Effect, Effects, Event, Key, Mail, NoticeKind, Req, UndoRef, UnsubState, UnsubWay};

/// What the place does (`Event::Reading`).
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open,
    Close,
    Move(i32),
    At(usize),
    Point(usize, [f32; 2]),
    /// Keep, or take that back.
    Keep(usize),
    /// Mute, or unmute.
    Mute(usize),
    Unsubscribe(usize),
    /// Their mail, as a search.
    Show,
}

/// Where a newsletter stands here, past the engine's own reading.
#[derive(Clone, Debug, PartialEq)]
pub enum Stands {
    /// Nothing decided.
    Open,
    Kept,
    Muted,
    Unsubscribing,
    Unsubscribed,
    /// The list's page was opened: whether it worked, only the person knows.
    PageOpened,
    Failed(String),
}

/// The sections, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Mail that kept coming after the person unsubscribed.
    StillSending,
    /// Not opened lately.
    Unread,
    Read,
    /// Starred, answered or kept, and hardly opened.
    Prized,
    TooSoon,
    /// Decided here or before: kept, muted, unsubscribed.
    Settled,
}

impl Part {
    pub const ALL: [Part; 6] = [Part::StillSending, Part::Unread, Part::Read, Part::Prized, Part::TooSoon, Part::Settled];
    pub fn name(self) -> &'static str {
        match self {
            Part::StillSending => "Still sending after you unsubscribed",
            Part::Unread => "You don't open these",
            Part::Read => "You read these",
            Part::Prized => "You starred, answered or kept these",
            Part::TooSoon => "Not sure yet",
            Part::Settled => "Muted or unsubscribed",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub(super) route: Option<Route>,
    opening: Option<Route>,
    list: Option<Vec<NewsletterReading>>,
    at: usize,
    /// Where each stood when the place was opened (account, sender): what is decided about one
    /// here shows on its row, and the row stays under the pointer until the place is left.
    stood: Vec<(String, String, Part)>,
    asking: bool,
    /// Kept here since the list was read (account, sender).
    kept: Vec<(String, String)>,
    /// Messages whose list's page was opened here.
    paged: Vec<String>,
    point: Option<[f32; 2]>,
}

impl Mail {
    pub fn reading_places(&self) -> bool {
        self.newsletter_reading.route.as_ref() == Some(&self.route) && self.finder.is_none() && self.browse_place().is_none() && self.open_key().is_none() && !self.composing_new()
    }
    pub fn reading_at(&self) -> usize {
        self.newsletter_reading.at
    }
    /// Whether the person has left this newsletter or muted it (or is leaving it now): its rows
    /// offer no Unsubscribe.
    pub fn newsletter_settled(&self, account: &str, address: &str) -> bool {
        let address = address.trim().to_ascii_lowercase();
        self.unsub_asked(account, &address).is_some_and(|st| !matches!(st, UnsubState::Failed(_))) || self.newsletter_reading.list.as_ref().and_then(|l| l.iter().find(|n| n.account == account && n.sender == address)).is_some_and(|n| matches!(self.reading_stands(n), Stands::Muted | Stands::Unsubscribing | Stands::Unsubscribed))
    }
    /// Changes when what's known of the newsletters does, or what was chosen about one.
    pub fn reading_rev(&self) -> (usize, usize, usize) {
        let list = self.newsletter_reading.list.as_deref().unwrap_or_default();
        let asked = self.unsub_from.keys().filter(|id| self.unsub.get(*id).is_some_and(|st| !matches!(st, UnsubState::Failed(_)))).count();
        (list.len(), list.iter().filter(|n| self.newsletter_settled(&n.account, &n.sender)).count(), asked)
    }
    /// What became of the unsubscribe asked for in any of this sender's mails, one that failed last.
    fn unsub_asked(&self, account: &str, sender: &str) -> Option<&UnsubState> {
        let of = self.unsub_from.iter().filter(|(_, (a, s))| a == account && s == sender).filter_map(|(id, _)| self.unsub.get(id));
        of.min_by_key(|st| matches!(st, UnsubState::Failed(_)))
    }
    /// How many newsletters the person doesn't open, once known: beside the way in.
    pub fn reading_unopened(&self) -> usize {
        self.newsletter_reading.list.as_ref().map_or(0, |l| l.iter().filter(|n| self.reading_part(n) == Part::Unread).count())
    }

    pub fn reading_stands(&self, n: &NewsletterReading) -> Stands {
        if let Some((message, _, u)) = &n.unsubscribe {
            match self.unsub.get(message).or_else(|| self.unsub_asked(&n.account, &n.sender)) {
                Some(UnsubState::Sending | UnsubState::Mailing(_)) => return Stands::Unsubscribing,
                Some(UnsubState::Done) => return Stands::Unsubscribed,
                Some(UnsubState::Failed(why)) => return Stands::Failed(why.clone()),
                None if self.newsletter_reading.paged.contains(message) => return Stands::PageOpened,
                None if u.done_ms.is_some() && !n.still_sending => return Stands::Unsubscribed,
                None => {}
            }
        }
        if self.sender_muted(&n.account, &n.sender) {
            return Stands::Muted;
        }
        if self.newsletter_reading.kept.contains(&(n.account.clone(), n.sender.clone())) {
            return Stands::Kept;
        }
        Stands::Open
    }

    fn reading_part(&self, n: &NewsletterReading) -> Part {
        match self.reading_stands(n) {
            Stands::Muted | Stands::Unsubscribed => Part::Settled,
            Stands::Kept if n.opened * 5 <= n.issues => Part::Prized,
            Stands::Kept => Part::Read,
            _ if n.still_sending => Part::StillSending,
            _ => match n.advice {
                Advice::Unsubscribe | Advice::Mute => Part::Unread,
                Advice::Keep if n.prized && n.opened * 5 <= n.issues => Part::Prized,
                Advice::Keep => Part::Read,
                Advice::TooSoon => Part::TooSoon,
            },
        }
    }

    /// The newsletters on screen, section by section; most mail first in each.
    pub fn reading_rows(&self) -> Vec<(Part, &NewsletterReading)> {
        let Some(list) = &self.newsletter_reading.list else { return vec![] };
        let mut rows: Vec<(Part, &NewsletterReading)> = list.iter().map(|n| (self.newsletter_reading.stood.iter().find(|(a, s, _)| *a == n.account && *s == n.sender).map_or_else(|| self.reading_part(n), |(_, _, p)| *p), n)).collect();
        rows.sort_by(|(a, x), (b, y)| {
            let at = |p: &Part| Part::ALL.iter().position(|q| q == p);
            at(a).cmp(&at(b)).then(y.issues.cmp(&x.issues)).then_with(|| x.name.to_lowercase().cmp(&y.name.to_lowercase()))
        });
        rows
    }

    /// What tells this newsletter from the others here of the same name: its address, where theirs
    /// differ, and its account, where the same one comes to another. `short`: the address up to its
    /// @, for where the whole of it would push the account out of sight.
    pub fn reading_which(&self, n: &NewsletterReading, short: bool) -> Option<String> {
        let same = |o: &&NewsletterReading| o.name.trim().eq_ignore_ascii_case(n.name.trim());
        let others = || self.newsletter_reading.list.iter().flatten().filter(same);
        let mut out = vec![];
        if others().any(|o| o.sender != n.sender) {
            out.push(match n.sender.split_once('@') {
                Some((name, _)) if short => format!("{name}@"),
                _ => n.sender.clone(),
            });
        }
        if others().any(|o| o.sender == n.sender && o.account != n.account) {
            out.push(self.dir.account(&n.account).map_or_else(|| n.account.clone(), |a| crate::parts::rows::short_name(self, a)));
        }
        (!out.is_empty()).then(|| out.join(" · "))
    }

    /// The open conversation's newsletter: its place among `reading_rows`, what's known of it, and
    /// its newest message. Only where it was opened from Newsletters.
    pub fn reading_open(&self, key: &Key) -> Option<(usize, &NewsletterReading, String)> {
        if !self.at_newsletters() {
            return None;
        }
        let m = self.reader.page.as_ref().filter(|p| p.key == *key)?.messages.last()?;
        let from = m.header.from.address.as_deref()?.trim().to_ascii_lowercase();
        let (n, (_, r)) = self.reading_rows().into_iter().enumerate().find(|(_, (_, r))| r.account == key.account && r.sender == from)?;
        Some((n, r, m.header.id.clone()))
    }

    pub(super) fn reading_key(&self, key: Hotkey) -> Option<Event> {
        let at = self.newsletter_reading.at;
        let act = match key {
            Hotkey { key: K::Escape, .. } => Act::Close,
            Hotkey { key: K::Down | K::Char('j'), primary: false, shift: false } => Act::Move(1),
            Hotkey { key: K::Up | K::Char('k'), primary: false, shift: false } => Act::Move(-1),
            Hotkey { key: K::Char('y'), primary: false, shift: false } => Act::Keep(at),
            Hotkey { key: K::Char('m'), primary: false, .. } => Act::Mute(at),
            Hotkey { key: K::Char('u'), shift: false, .. } => Act::Unsubscribe(at),
            Hotkey { key: K::Enter | K::Char('o'), primary: false, shift: false } => Act::Show,
            Hotkey { key: K::Char('z'), shift: false, .. } => return Some(Event::Undo),
            _ => return None,
        };
        Some(Event::Reading(act))
    }

    pub(super) fn reading_step(&mut self, act: Act, now: f64) -> Effects {
        let mut fx = Effects::new();
        let row = |m: &Mail, n: usize| m.reading_rows().get(n).map(|(_, r)| (*r).clone());
        match act {
            Act::Open => {
                self.browse_leave();
                let place = super::dir::bucket_scope(inbox_api::SidebarBucket::Newsletters);
                if self.route.scope != place {
                    fx.extend(self.step(Event::SetScope(place), now));
                }
                self.newsletter_reading.at = 0;
                // Read before: on screen at once, read again behind it.
                if self.newsletter_reading.list.is_some() {
                    self.newsletter_reading.route = Some(self.route.clone());
                    self.reading_settle();
                } else {
                    self.newsletter_reading.opening = Some(self.route.clone());
                }
                self.reading_ask();
            }
            Act::Close => {
                self.newsletter_reading.route = None;
                self.newsletter_reading.opening = None;
                self.newsletter_reading.stood.clear();
            }
            Act::Move(d) => {
                let n = self.reading_rows().len();
                if n > 0 {
                    self.newsletter_reading.at = (self.newsletter_reading.at as i64 + i64::from(d)).clamp(0, n as i64 - 1) as usize;
                    if let Some(r) = row(self, self.newsletter_reading.at) {
                        fx.push(Effect::RevealKey(row_key(&r), 0.0));
                    }
                }
            }
            Act::At(n) => self.newsletter_reading.at = n,
            Act::Point(n, at) => {
                if self.newsletter_reading.point != Some(at) {
                    self.newsletter_reading.point = Some(at);
                    self.newsletter_reading.at = n;
                }
            }
            Act::Keep(n) => {
                if let Some(r) = row(self, n) {
                    let who = (r.account.clone(), r.sender.clone());
                    // Kept here a moment ago: the choice is taken back.
                    if self.newsletter_reading.kept.contains(&who) {
                        self.newsletter_reading.kept.retain(|k| *k != who);
                        self.unsub_asks.push(Req::SenderChoice { account: who.0, sender: who.1, choice: None });
                        self.revs.list += 1;
                        return fx;
                    }
                    if self.sender_muted(&r.account, &r.sender) {
                        self.mute_sender(&r.account, &r.sender, r.unsubscribe.is_some(), false);
                    }
                    self.newsletter_reading.kept.push((r.account.clone(), r.sender.clone()));
                    self.unsub_asks.push(Req::SenderChoice { account: r.account.clone(), sender: r.sender.clone(), choice: Some(SenderChoiceKind::Keep) });
                    self.notice_own = true;
                    self.show_notice_for(NoticeKind::Info, format!("Keeping {}.", r.name), None, UndoRef::None, 3.0, now, &mut fx);
                }
            }
            Act::Mute(n) => {
                if let Some(r) = row(self, n) {
                    let on = !self.sender_muted(&r.account, &r.sender);
                    self.mute_sender(&r.account, &r.sender, r.unsubscribe.is_some(), on);
                    let said = if on { format!("New mail from {} will be marked read and done.", r.name) } else { format!("{} comes to Newsletters again.", r.name) };
                    self.notice_own = true;
                    self.show_notice_for(NoticeKind::Info, said, None, UndoRef::None, 5.0, now, &mut fx);
                }
            }
            Act::Unsubscribe(n) => {
                let Some(r) = row(self, n) else { return fx };
                if matches!(self.reading_stands(&r), Stands::Unsubscribing | Stands::Unsubscribed) {
                    return fx;
                }
                match r.unsubscribe.as_ref().and_then(|(message, _, u)| self.unsub_way(&r.account, message, u).map(|way| (message.clone(), way))) {
                    // The reader's own question, at this row's Unsubscribe.
                    Some((message, way)) => fx.push(Effect::ConfirmUnsubscribe(message, way)),
                    None => {
                        self.notice_own = true;
                        self.show_notice_for(NoticeKind::Info, format!("{}'s mail has no way to unsubscribe. Mute it instead.", r.name), None, UndoRef::None, 4.0, now, &mut fx);
                    }
                }
            }
            Act::Show => {
                if let Some(r) = row(self, self.newsletter_reading.at) {
                    self.newsletter_reading.route = None;
                    fx.extend(self.step(Event::FindWith(format!("from:{}", r.sender)), now));
                }
            }
        }
        self.revs.list += 1;
        fx
    }

    /// Whether message `id` is one of these rows' (its question's answer comes back as
    /// UnsubscribeNow or UnsubscribePage).
    pub(super) fn reading_has(&self, id: &str) -> bool {
        self.reading_places() && self.reading_of(id).is_some()
    }
    fn reading_of(&self, id: &str) -> Option<&NewsletterReading> {
        self.newsletter_reading.list.as_ref()?.iter().find(|n| n.unsubscribe.as_ref().is_some_and(|(m, _, _)| m == id))
    }

    /// The question's yes. Nothing says "Unsubscribed" until the list has answered.
    pub(super) fn reading_unsubscribe_now(&mut self, id: &str, page_instead: bool) -> Effects {
        let mut fx = Effects::new();
        let Some(r) = self.reading_of(id).cloned() else { return fx };
        let Some((message, conversation, u)) = r.unsubscribe.clone() else { return fx };
        let Some(way) = self.unsub_way(&r.account, &message, &u) else { return fx };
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
                Some(UnsubscribeHow::Agent)
            }
            UnsubWay::OneClick => Some(UnsubscribeHow::OneClick),
            UnsubWay::Mail => Some(UnsubscribeHow::Mail),
        };
        match how {
            Some(how) => {
                self.unsub.insert(message.clone(), UnsubState::Sending);
                self.unsub_asks.push(Req::Unsubscribe { key: Key::new(r.account, conversation), message, how });
            }
            None => self.newsletter_reading.paged.push(message),
        }
        self.revs.list += 1;
        fx
    }

    /// Each row in the section it belongs in now, until the place is opened again.
    fn reading_settle(&mut self) {
        let stood = self.newsletter_reading.list.iter().flatten().map(|n| (n.account.clone(), n.sender.clone(), self.reading_part(n))).collect();
        self.newsletter_reading.stood = stood;
    }

    pub(super) fn reading_ask(&mut self) {
        self.want_rules();
        if !self.newsletter_reading.asking {
            self.newsletter_reading.asking = true;
            self.unsub_asks.push(Req::NewsletterReading);
        }
    }

    /// Newsletters came on screen, or its mail changed: the counts are read again.
    pub(super) fn reading_changed(&mut self, list: bool) {
        if list && inbox_api::SidebarBucket::from_scope(self.route.scope.mailbox_id()) == Some(inbox_api::SidebarBucket::Newsletters) {
            self.reading_ask();
        }
    }

    pub(super) fn reading_answered(&mut self, list: Option<Vec<NewsletterReading>>, now: f64) -> Effects {
        let mut fx = Effects::new();
        self.newsletter_reading.asking = false;
        if let Some(route) = self.newsletter_reading.opening.take() {
            if list.is_none() {
                self.show_notice(NoticeKind::Failed, "Couldn't count your newsletters. Try again.".to_owned(), None, UndoRef::None, now, &mut fx);
                return fx;
            }
            if route == self.route {
                self.newsletter_reading.route = Some(route);
            }
        }
        if let Some(list) = list {
            self.newsletter_reading.list = Some(list);
            if self.newsletter_reading.route.is_some() && self.newsletter_reading.stood.is_empty() {
                self.reading_settle();
            }
            let n = self.reading_rows().len();
            self.newsletter_reading.at = self.newsletter_reading.at.min(n.saturating_sub(1));
            self.revs.list += 1;
        }
        fx
    }

    /// The person's newsletters are one place across accounts.
    pub fn at_newsletters(&self) -> bool {
        matches!(&self.route.scope, MailScope::Mailbox(id) if inbox_api::SidebarBucket::from_scope(id.as_str()) == Some(inbox_api::SidebarBucket::Newsletters))
    }
}

pub fn row_key(n: &NewsletterReading) -> String {
    format!("reading-{}-{}", n.account, n.sender)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::{Answer, Unsubscribe};

    fn letter(name: &str, issues: u32, advice: Advice, done_ms: Option<i64>) -> NewsletterReading {
        NewsletterReading {
            account: "a".into(),
            sender: format!("{name}@list.example"),
            name: name.into(),
            issues,
            opened: 0,
            last_issue_ms: 0,
            last_opened_ms: None,
            unopened_in_a_row: issues,
            per_month: 4.0,
            since_ms: 0,
            unsubscribe: Some((format!("m-{name}"), format!("c-{name}"), Unsubscribe { https: vec!["https://list.example/u".into()], mailto: vec![], one_click: true, done_ms, done_how: None })),
            still_sending: false,
            prized: false,
            advice,
            because: String::new(),
        }
    }
    fn place() -> Mail {
        let mut m = Mail::new(inbox_core::Settings::default(), inbox_core::LocalClock::new(1_000, 0), &std::collections::HashMap::new());
        m.engine_ready();
        let _ = m.step(Event::Reading(Act::Open), 1.0);
        let loved = NewsletterReading { opened: 9, ..letter("loved", 10, Advice::Keep, None) };
        let list = vec![letter("daily", 90, Advice::Unsubscribe, None), letter("weekly", 12, Advice::Mute, None), loved];
        let _ = m.answer(Req::NewsletterReading, Ok(Answer::NewsletterReading(list)), 2.0);
        assert!(m.reading_places());
        m
    }
    fn names(m: &Mail) -> Vec<(Part, String)> {
        m.reading_rows().into_iter().map(|(p, n)| (p, n.name.clone())).collect()
    }

    #[test]
    fn a_choice_shows_on_its_row_and_the_row_stays_where_it_is() {
        let mut m = place();
        let was = names(&m);
        assert_eq!(was, [(Part::Unread, "daily".to_owned()), (Part::Unread, "weekly".to_owned()), (Part::Read, "loved".to_owned())]);
        assert_eq!(m.reading_unopened(), 2);
        let _ = m.step(Event::Reading(Act::Keep(0)), 3.0);
        assert_eq!(m.reading_stands(m.reading_rows()[0].1), Stands::Kept);
        assert_eq!(names(&m), was, "a second press is still on the same newsletter");
        assert_eq!(m.reading_unopened(), 1);
        // Taken back, and chosen again.
        let _ = m.step(Event::Reading(Act::Keep(0)), 3.2);
        assert_eq!((m.reading_stands(m.reading_rows()[0].1), m.reading_unopened()), (Stands::Open, 2));
        let choices: Vec<_> = m.pump().into_iter().filter_map(|r| if let Req::SenderChoice { choice, .. } = r { Some(choice) } else { None }).collect();
        assert_eq!(choices, [Some(SenderChoiceKind::Keep), None]);
        let _ = m.step(Event::Reading(Act::Keep(0)), 3.4);
        // The place opened again: each where it belongs now.
        let _ = m.step(Event::Reading(Act::Close), 4.0);
        let _ = m.step(Event::Reading(Act::Open), 5.0);
        assert_eq!(names(&m), [(Part::Unread, "weekly".to_owned()), (Part::Read, "loved".to_owned()), (Part::Prized, "daily".to_owned())]);
    }

    /// "Unsubscribed" is what the list said, never what was pressed.
    #[test]
    fn unsubscribed_shows_only_once_the_list_has_answered() {
        let mut m = place();
        let _ = m.reading_unsubscribe_now("m-daily", false);
        assert_eq!(m.reading_stands(m.reading_rows()[0].1), Stands::Unsubscribing);
        let req = m.pump().into_iter().find(|r| matches!(r, Req::Unsubscribe { .. })).expect("the list is asked");
        let _ = m.answer(req, Err(inbox_api::Fault::Invalid), 4.0);
        assert!(!matches!(m.reading_stands(m.reading_rows()[0].1), Stands::Unsubscribed | Stands::Unsubscribing), "{:?}", m.reading_stands(m.reading_rows()[0].1));
        // Left before, as the engine remembers it: listed as settled, and not offered again.
        let _ = m.answer(Req::NewsletterReading, Ok(Answer::NewsletterReading(vec![letter("daily", 90, Advice::Unsubscribe, Some(5))])), 5.0);
        m.unsub.clear();
        assert!(m.newsletter_settled("a", "Daily@list.example"));
    }

    /// Asked for in one mail, it's true of every row of its sender: gone while it is on its way and
    /// once it's done, offered again when it failed or was undone.
    #[test]
    fn a_senders_rows_follow_what_became_of_unsubscribing() {
        let mut m = place();
        let who = ("a", "daily@list.example");
        m.unsub_from.insert("an-older-one".into(), (who.0.into(), who.1.into()));
        assert!(!m.newsletter_settled(who.0, who.1));
        for (st, settled) in [(UnsubState::Sending, true), (UnsubState::Failed("No answer".into()), false), (UnsubState::Mailing(7), true)] {
            let before = m.reading_rev();
            m.unsub.insert("an-older-one".into(), st.clone());
            assert_eq!(m.newsletter_settled(who.0, who.1), settled, "{st:?}");
            assert_ne!(m.reading_rev(), before, "{st:?}: drawn again");
        }
        // By mail, held with Undo: taken back, then sent.
        m.note_unsub_mail(|_| Some((false, true)));
        assert!(m.newsletter_settled(who.0, who.1));
        m.note_unsub_mail(|_| None);
        assert!(!m.newsletter_settled(who.0, who.1), "undone: offered again");
        m.unsub.insert("an-older-one".into(), UnsubState::Mailing(8));
        m.note_unsub_mail(|_| Some((true, false)));
        assert_eq!(m.reading_stands(m.reading_rows()[0].1), Stands::Unsubscribed);
        // One nobody has counted yet, and the same address in another account.
        m.unsub_from.insert("m9".into(), ("a".into(), "new@list.example".into()));
        m.unsub.insert("m9".into(), UnsubState::Done);
        assert!(m.newsletter_settled("a", "New@list.example") && !m.newsletter_settled("b", "new@list.example"));
    }

    /// Nothing under "You read these" that isn't read, and no two rows that can't be told apart.
    #[test]
    fn a_heading_is_true_of_its_rows_and_each_row_says_which_it_is() {
        let mut m = place();
        let of = |name: &str, sender: &str, account: &str| NewsletterReading { name: name.into(), sender: sender.into(), account: account.into(), ..letter("x", 14, Advice::Keep, None) };
        let list = vec![
            NewsletterReading { prized: true, ..of("Times", "am@times.example", "a") },
            NewsletterReading { opened: 12, ..of("Times", "pm@times.example", "a") },
            NewsletterReading { opened: 12, prized: true, ..of("times", "pm@times.example", "b") },
            NewsletterReading { opened: 12, ..of("Only One", "one@one.example", "a") },
        ];
        let _ = m.step(Event::Reading(Act::Close), 3.0);
        let _ = m.answer(Req::NewsletterReading, Ok(Answer::NewsletterReading(list)), 4.0);
        let _ = m.step(Event::Reading(Act::Open), 5.0);
        let got: Vec<(Part, String, Option<String>)> = m.reading_rows().into_iter().map(|(p, n)| (p, n.sender.clone(), m.reading_which(n, false))).collect();
        let which = |sender: &str, says: &str| got.iter().any(|(_, s, w)| s == sender && w.as_deref() == Some(says));
        assert!(which("am@times.example", "am@times.example"), "{got:?}");
        assert!(which("pm@times.example", "pm@times.example · a") && which("pm@times.example", "pm@times.example · b"), "{got:?}");
        let b = m.reading_rows().into_iter().map(|(_, n)| n).find(|n| n.account == "b").expect("the one in b");
        assert_eq!(m.reading_which(b, true).as_deref(), Some("pm@ · b"));
        assert!(got.iter().any(|(_, s, w)| s == "one@one.example" && w.is_none()), "a name of its own needs nothing more");
        assert_eq!(got.iter().filter(|(p, ..)| *p == Part::Prized).map(|(_, s, _)| s.as_str()).collect::<Vec<_>>(), ["am@times.example"]);
    }

    /// Footer owns Unsubscribe only on an Open/Failed issue (handing it back when Kept/Muted or
    /// already Done so there is always exactly one Unsubscribe and no duplicate key); prized lists
    /// and multi-message threads keep the big Reply button.
    #[test]
    fn newsletter_foot_owns_unsubscribe_cleanly_and_keeps_reply_on_prized_lists() {
        let mut m = place();
        m.rules.kept = Some(inbox_api::rules::Autopilot::default());
        let key = Key::new("a", "c-daily");
        let msg_id = "m-daily".to_owned();
        let unsub = Unsubscribe { https: vec!["https://list.example/u".into()], mailto: vec![], one_click: true, done_ms: None, done_how: None };
        let make_msg = |id: &str| inbox_api::ReaderMessage {
            text_cut: None,
            code_to_copy: None,
            from_raw: "daily <daily@list.example>".into(),
            headers: inbox_api::MessageHeaders::default(),
            text: inbox_api::TextState::Here,
            from_me: false,
            header: inbox_api::Header {
                automated: None,
                images_allowed: false,
                unsubscribe: Some(unsub.clone()),
                problem: None,
                arrived_at: None,
                starred: false,
                size_estimate: None,
                unread: true,
                parts: Vec::new(),
                mailboxes: Vec::new(),
                id: id.into(),
                date: 500,
                from: inbox_api::mail::Person { name: "daily".into(), address: Some("daily@list.example".into()) },
                to: Vec::new(),
                cc: Vec::new(),
                preview: "Issue".into(),
                quoted: None,
                invite: None,
                attachments: Vec::new(),
                mime: None,
                fetchable: false,
                text: Some("Issue".into()),
                clipped: false,
            },
            content: inbox_api::ContentState::Loaded,
            markup: Vec::new(),
            authenticated_domain: None,
            impostor: None,
        };
        let make_page = |msgs: Vec<inbox_api::ReaderMessage>| inbox_api::ReaderPage {
            earlier: None,
            failure: None,
            failed: 0,
            ready: msgs.len(),
            start: None,
            focus: None,
            key: key.clone(),
            title: "Daily issue".into(),
            revision: 1,
            total: msgs.len(),
            messages: msgs,
            next: None,
            triage: None,
        };
        let _ = m.step(Event::Activate(crate::mail::Item::Thread(key.clone())), 2.5);
        let _ = m.answer(Req::Reader { key: key.clone(), after: None }, Ok(Answer::Reader(make_page(vec![make_msg(&msg_id)]))), 2.6);

        assert!(crate::parts::reading::foot_owns_unsubscribe(&m, &key, &msg_id));
        assert!(crate::parts::reading::hides_newsletter_reply(&m, &key));

        // Open newsletter: footer owns Unsubscribe in both full email and Summary views, so AI's
        // bar button is suppressed in both.
        assert!(crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), false));
        assert!(crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), true));

        // Kept -> footer yields Unsubscribe back to header: full email view suppresses AI's
        // Unsubscribe (header draws it), while Summary view (no header drawn) keeps AI's bar
        // Unsubscribe so the person still has one on screen.
        let _ = m.step(Event::Reading(Act::Keep(0)), 3.0);
        assert!(!crate::parts::reading::foot_owns_unsubscribe(&m, &key, &msg_id));
        assert!(crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), false));
        assert!(!crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), true));
        // Unkept -> footer owns Unsubscribe again.
        let _ = m.step(Event::Reading(Act::Keep(0)), 3.5);
        assert!(crate::parts::reading::foot_owns_unsubscribe(&m, &key, &msg_id));
        // Opening an inline reply hides the sticky bottom bar, so footer yields Unsubscribe back
        // to the header (full view suppresses AI's button; Summary view keeps it).
        m.reply = crate::mail::Reply::Open { thread: key.clone() };
        assert!(!crate::parts::reading::foot_owns_unsubscribe(&m, &key, &msg_id));
        assert!(crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), false));
        assert!(!crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), true));
        m.reply = crate::mail::Reply::Closed;
        assert!(crate::parts::reading::foot_owns_unsubscribe(&m, &key, &msg_id));
        // Muted -> footer yields Unsubscribe back to header; full view suppresses AI's button,
        // Summary view keeps it.
        let _ = m.step(Event::Reading(Act::Mute(0)), 4.0);
        assert!(!crate::parts::reading::foot_owns_unsubscribe(&m, &key, &msg_id));
        assert!(crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), false));
        assert!(!crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), true));
        // Unmuted + already Done (e.g. pre-unsub issue on a still_sending list) -> footer yields
        // and AI's button stays suppressed in both full and Summary views.
        let _ = m.step(Event::Reading(Act::Mute(0)), 4.5);
        m.unsub.insert(msg_id.clone(), UnsubState::Done);
        assert!(!crate::parts::reading::foot_owns_unsubscribe(&m, &key, &msg_id));
        assert!(crate::parts::chips::should_suppress_ai_unsubscribe(&m, &key, m.reader().page.as_ref(), true));

        // Prized list (replied-to / starred) keeps the big Reply button.
        let prized = NewsletterReading { prized: true, ..letter("daily", 90, Advice::Keep, None) };
        let _ = m.answer(Req::NewsletterReading, Ok(Answer::NewsletterReading(vec![prized])), 5.0);
        assert!(!crate::parts::reading::hides_newsletter_reply(&m, &key));

        // Multi-message discussion thread also keeps the big Reply button even if not prized.
        let plain = letter("daily", 90, Advice::Unsubscribe, None);
        let _ = m.answer(Req::NewsletterReading, Ok(Answer::NewsletterReading(vec![plain])), 6.0);
        let _ = m.answer(
            Req::Reader { key: key.clone(), after: None },
            Ok(Answer::Reader(make_page(vec![make_msg("m-old"), make_msg(&msg_id)]))),
            6.1,
        );
        assert!(!crate::parts::reading::hides_newsletter_reply(&m, &key));
    }
}
