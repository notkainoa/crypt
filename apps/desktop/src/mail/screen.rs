//! The screener in the app (off until ⌘K "Screen new senders"; the engine's worker/screener.rs
//! holds the mail): while it holds anyone, one line at the top of the inbox says who ("New
//! senders: Dana Lee and 2 more") with Review, or just "3 new senders" where that's all the room;
//! it puts its place in the list's, one row a
//! sender, where Y lets their mail into the inbox from now on and N keeps it out, Return shows it
//! as a search and Esc goes back. Each answer is said in a notice.

use inbox_api::{SenderChoiceKind, SenderGroup};
use inbox_core::{Hotkey, Key as K, MailScope, Route};

use super::{Effects, Event, Mail, NoticeKind, Req, UndoRef};

/// What the screener does (`Event::Screen`).
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open,
    Close,
    Move(i32),
    At(usize),
    /// The pointer moved over this row, to this point (as Cleanup's).
    Point(usize, [f32; 2]),
    Yes,
    No,
    Show,
    /// A row's own button: this account's sender, whatever row the cursor is on.
    On(String, String, Box<Act>),
    /// On or off (the command menu).
    Turn(bool),
}

/// The screener's state in the app.
#[derive(Clone, Debug, Default)]
pub struct Screen {
    /// The engine's last answer: on, and the senders it holds.
    on: bool,
    senders: Vec<SenderGroup>,
    asking: bool,
    again: bool,
    /// Its place is on screen, opened on this route.
    pub(super) route: Option<Route>,
    at: usize,
    /// Answered since it opened (account, sender): their rows leave at once.
    gone: Vec<(String, String)>,
    point: Option<[f32; 2]>,
}

impl Mail {
    pub fn screener_on(&self) -> bool {
        self.screen.on
    }
    /// The screener's place is on screen.
    pub fn screening(&self) -> bool {
        self.screen.route.as_ref() == Some(&self.route) && self.finder.is_none() && self.browse_place().is_none() && self.open_key().is_none() && !self.composing_new()
    }
    /// The senders it holds, less those answered here.
    pub fn screened(&self) -> Vec<&SenderGroup> {
        self.screen.senders.iter().filter(|g| !self.screen.gone.iter().any(|(a, s)| *a == g.account && *s == g.sender)).collect()
    }
    pub fn screen_at(&self) -> usize {
        self.screen.at
    }
    /// The inbox's line while the screener holds anyone, longest first: "New senders: Dana Lee,
    /// Priya Raman and 2 more", then "New senders: Dana Lee and 3 more"; and what's said where
    /// there's no room for a name: "4 new senders". Only on the inbox, with nothing over it.
    pub fn new_senders_line(&self) -> Option<(Vec<String>, String)> {
        if !self.screen.on || !matches!(self.route.scope, MailScope::Inboxes) || self.screening() || self.cleaning() || self.finder.is_some() || self.open_key().is_some() || self.composing_new() {
            return None;
        }
        let held = self.screened();
        let names: Vec<&str> = held.iter().map(|g| g.name.as_str()).collect();
        let named = match names.as_slice() {
            [] => return None,
            [one] => vec![format!("New sender: {one}")],
            [a, b] => vec![format!("New senders: {a} and {b}"), format!("New senders: {a} and 1 more")],
            [a, b, rest @ ..] => vec![format!("New senders: {a}, {b} and {} more", rest.len()), format!("New senders: {a} and {} more", rest.len() + 1)],
        };
        Some((named, if names.len() == 1 { "1 new sender".to_owned() } else { format!("{} new senders", super::dir::grouped(names.len())) }))
    }

    /// The screener's keys while its place is on screen.
    pub(super) fn screen_key(&self, key: Hotkey) -> Option<Event> {
        let act = match key {
            Hotkey { key: K::Escape, .. } => Act::Close,
            Hotkey { key: K::Down | K::Char('j'), primary: false, shift: false } => Act::Move(1),
            Hotkey { key: K::Up | K::Char('k'), primary: false, shift: false } => Act::Move(-1),
            Hotkey { key: K::Char('y'), primary: false, shift: false } => Act::Yes,
            Hotkey { key: K::Char('n'), primary: false, shift: false } => Act::No,
            Hotkey { key: K::Enter | K::Char('o'), primary: false, shift: false } => Act::Show,
            _ => return None,
        };
        Some(Event::Screen(act))
    }

    pub(super) fn screen_step(&mut self, act: Act, now: f64) -> Effects {
        let mut fx = Effects::new();
        match act {
            Act::Open => {
                self.browse_leave();
                if !matches!(self.route.scope, MailScope::Inboxes) {
                    fx.extend(self.step(Event::SetScope(MailScope::Inboxes), now));
                }
                self.screen.route = Some(self.route.clone());
                self.screen.at = 0;
                self.screen.gone.clear();
                self.screen_refresh();
            }
            Act::Close => self.screen.route = None,
            Act::Move(d) => {
                let n = self.screened().len();
                if n > 0 {
                    self.screen.at = (self.screen.at as i64 + i64::from(d)).clamp(0, n as i64 - 1) as usize;
                }
            }
            Act::On(account, sender, act) => {
                let Some(at) = self.screened().iter().position(|g| g.account == account && g.sender == sender) else { return fx };
                self.screen.at = at;
                return self.screen_step(*act, now);
            }
            Act::At(n) => self.screen.at = n,
            Act::Point(n, at) => {
                if self.screen.point != Some(at) {
                    self.screen.point = Some(at);
                    self.screen.at = n;
                }
            }
            Act::Yes | Act::No => {
                let yes = act == Act::Yes;
                if let Some(g) = self.screened().get(self.screen.at).map(|g| (*g).clone()) {
                    let choice = if yes { SenderChoiceKind::Yes } else { SenderChoiceKind::No };
                    self.unsub_asks.push(Req::SenderChoice { account: g.account.clone(), sender: g.sender.clone(), choice: Some(choice) });
                    self.screen.gone.push((g.account.clone(), g.sender.clone()));
                    let left = self.screened().len();
                    self.screen.at = self.screen.at.min(left.saturating_sub(1));
                    // The last one answered: back to the inbox.
                    if left == 0 {
                        self.screen.route = None;
                    }
                    let said = if yes { format!("{}'s mail comes to your inbox now.", g.name) } else { format!("{}'s mail won't reach your inbox.", g.name) };
                    self.show_notice_for(NoticeKind::Info, said, None, UndoRef::None, 4.0, now, &mut fx);
                }
            }
            Act::Show => {
                if let Some(g) = self.screened().get(self.screen.at).map(|g| g.sender.clone()) {
                    self.screen.route = None;
                    fx.extend(self.step(Event::FindWith(format!("from:{g}")), now));
                }
            }
            Act::Turn(on) => {
                self.unsub_asks.push(Req::Screener { on });
                self.screen.on = on;
                let said = if on { "New senders' first mail now waits at the top of your inbox." } else { "New senders' mail comes straight to your inbox again. What was held is there now." };
                self.show_notice_for(NoticeKind::Info, said.to_owned(), None, UndoRef::None, 5.0, now, &mut fx);
            }
        }
        self.revs.list += 1;
        fx
    }

    /// Ask the engine how the screener stands (at start, and as the list changes).
    pub fn screen_refresh(&mut self) {
        if self.screen.asking {
            self.screen.again = true;
        } else {
            self.screen.asking = true;
            self.unsub_asks.push(Req::ScreenedSenders);
        }
    }
    pub(super) fn screen_changed(&mut self, list: bool) {
        if list && (self.screen.on || self.screening()) {
            self.screen_refresh();
        }
    }
    pub(super) fn screen_answered(&mut self, answer: Option<(bool, Vec<SenderGroup>)>) {
        self.screen.asking = false;
        if std::mem::take(&mut self.screen.again) {
            self.screen_refresh();
        }
        if let Some((on, senders)) = answer {
            self.screen.on = on;
            // Answered here and now gone from the engine's list too: no longer kept apart.
            self.screen.gone.retain(|(a, s)| senders.iter().any(|g| g.account == *a && g.sender == *s));
            self.screen.senders = senders;
            self.screen.at = self.screen.at.min(self.screened().len().saturating_sub(1));
            self.revs.list += 1;
        }
    }
}
