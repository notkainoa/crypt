//! The person the conversation under the cursor (or the open one) is with, for the command menu's
//! "Files from …", and the menu's own mail from whoever its words name, from the engine's index.

use super::*;

/// How long a pointer's move waits before the person changes with it.
const REST: f64 = 0.25;
/// Conversations the command menu shows under a name.
const NAMED: usize = 4;

#[derive(Clone, Debug, Default)]
pub struct Person {
    /// The pointer moved the cursor: the person the column showed then (none where it showed no
    /// one) stays until it has rested, so sweeping the pointer across rows doesn't flash names.
    held: Option<Held>,
    /// The menu's question is out.
    busy: bool,
    named: Named,
    /// The person last shown, while the next list is on its way: (name, address).
    last: Option<(String, Option<String>)>,
}

impl Person {
    /// The pointer moved the cursor: the column keeps the person it showed until the move has
    /// rested, so sweeping the pointer across rows doesn't flash names.
    pub(super) fn hold(&mut self, shown: Option<(String, Option<String>)>, now: f64) {
        // A move in a sweep that's still waiting keeps what it showed, and waits from this move.
        if let Some(held) = &mut self.held {
            held.due = now + REST;
            return;
        }
        self.held = Some(Held { who: shown, due: now + REST });
    }

    /// A key's or a click's move: the column shows the person the cursor is on at once.
    pub(super) fn show_now(&mut self) {
        self.held = None;
    }
}

/// Mail from whoever the command menu's words name.
#[derive(Clone, Debug, Default)]
struct Named {
    /// The words last asked about, and the ones the mail held is for.
    asked: String,
    words: String,
    hits: Vec<Summary>,
}

/// What the right column shows while a pointer's move settles: the person it showed before it,
/// and when that move has rested.
#[derive(Clone, Debug)]
struct Held {
    who: Option<(String, Option<String>)>,
    due: f64,
}

/// Whether a name, or a word of it, starts with what's typed.
fn called(name: &str, typed: &str) -> bool {
    let name = name.to_lowercase();
    let at = |i: usize| name[i..].starts_with(typed);
    !typed.is_empty() && (at(0) || name.match_indices(|c: char| !c.is_alphanumeric()).any(|(i, c)| at(i + c.len())))
}

/// The engine's search for mail from someone called these words ("from:ana from:ruiz").
pub fn from_query(words: &str) -> String {
    words.split_whitespace().map(|w| format!("from:{w}")).collect::<Vec<_>>().join(" ")
}

impl Mail {
    /// The first recipient of the message being written (the app says as it changes).
    pub fn set_writing_to(&mut self, to: Option<(String, String)>) {
        if self.writing_to != to {
            self.writing_to = to;
            self.revs.reader += 1;
        }
    }

    /// Whether the list is between two states, its rows not yet the ones the cursor is in: one on
    /// its way, a reload due, or an Undo whose row comes back with the engine's list.
    fn list_settling(&self) -> bool {
        self.load.is_some() || self.landing.is_some() || self.reload_due.is_some() || self.undo_busy || !self.undos.is_empty()
    }

    /// The person the column is about: (name, address), or None where there's no one (no row, a
    /// message being written, several picked, a row with no one else in it); while the list is
    /// settling and the row isn't in it yet, the person it last showed.
    pub fn person(&self) -> Option<(String, Option<String>)> {
        // The pointer moved the cursor and it hasn't rested: the column keeps the person it
        // showed (none where it showed no one), so sweeping the pointer across rows doesn't
        // flash names. A message being written, the picks, the drafts or a search still take it.
        if let Some(held) = &self.who.held
            && !self.about_something_else()
        {
            return held.who.clone();
        }
        self.person_for_cursor()
    }

    /// Something other than the cursor's row is what the column is about: a message being written,
    /// the picks, the drafts, the scheduled messages, a search with nothing found.
    fn about_something_else(&self) -> bool {
        self.composing_new() || self.picking() || self.in_drafts() || self.in_scheduled() || (self.finder.as_ref().is_some_and(|f| f.split.is_none() || !f.answered.is_empty()) && self.found_hits().is_empty() && self.open_key().is_none())
    }

    /// The person the cursor's row is with, as `person` has it when no pointer's move is waiting.
    fn person_for_cursor(&self) -> Option<(String, Option<String>)> {
        // The attachment browser: who sent the file under its cursor (browse.rs).
        // Until its files land, the person shown before stays (no blink between the two).
        if self.browsing() {
            return match self.browse_place() {
                Some(place) if !place.answered => self.who.last.clone(),
                _ => self.browse_person(),
            };
        }
        // Cleanup or the screener: the sender under their cursor (clean.rs).
        if let Some(sender) = self.senders_person() {
            return Some(sender);
        }
        // A message being written: its first recipient, once there is one.
        if self.composing_new() {
            let (name, address) = self.writing_to.clone().filter(|(_, a)| self.own_account(a).is_none())?;
            return Some((if name.trim().is_empty() { address.clone() } else { name }, Some(address)));
        }
        // Nor while searching with nothing found (or typed): the row under it isn't the search's.
        if self.about_something_else() {
            return None;
        }
        // A list on its way, an Undo's row still awaited: the row it lands on isn't in it yet,
        // and the column keeps the person it had rather than blinking out between the two.
        let kept = || if self.list_settling() { self.who.last.clone() } else { None };
        let Some(Item::Thread(key)) = self.cursor() else { return kept() };
        let Some(s) = self.summary(&key) else { return kept() };
        // The row is here: whoever else is in it, or no one at all (a note to self, a notice).
        let (name, address) = self.other(&key, s)?;
        (!name.trim().is_empty()).then_some((name, address))
    }

    /// The first participant who isn't the person themself under any of their addresses; None
    /// where there's no one else (a note to self, a notice from their own address).
    fn other(&self, key: &Key, s: &Summary) -> Option<(String, Option<String>)> {
        let own = |a: Option<&str>| a.is_some_and(|a| self.own_account(a).is_some());
        if let Some(p) = s.people.iter().find(|p| !p.me && !own(p.address.as_deref())) {
            return Some((crate::parts::rows::without_relay(&p.name).to_owned(), p.address.clone()));
        }
        if s.people.is_empty() && !own(s.facts.sender_address.as_deref()) {
            return Some((s.lead.clone(), s.facts.sender_address.clone()));
        }
        // Every sender is the person: whoever the open conversation's messages are also to.
        let page = self.reader.page.as_ref().filter(|_| self.reader.key.as_ref() == Some(key))?;
        page.messages.iter().flat_map(|m| m.header.to.iter().chain(&m.header.cc)).find(|p| p.address.as_deref().is_some_and(|a| !a.trim().is_empty()) && !own(p.address.as_deref())).map(|p| {
            let name = if p.name.trim().is_empty() { p.address.clone().unwrap_or_default() } else { p.name.clone() };
            (name, p.address.clone())
        })
    }

    /// A conversation the command menu lists, not the mailbox.
    pub(super) fn person_summary(&self, key: &Key) -> Option<&Summary> {
        self.who.named.hits.iter().find(|s| s.key == *key)
    }

    /// After anything that may have moved the cursor: a pointer's move that has rested lets the
    /// person change, and who it is now is kept for while a list is on its way.
    pub(super) fn person_moved(&mut self, now: f64) {
        if let Some(held) = &self.who.held {
            if now < held.due {
                return;
            }
            self.who.held = None;
        }
        let person = self.person_for_cursor();
        // Kept while the list is settling; a row that's here with no one else in it, or a list
        // that has landed with no one, keeps no one.
        let present = matches!(self.cursor(), Some(Item::Thread(key)) if self.summary(&key).is_some());
        if person.is_some() {
            self.who.last = person;
        } else if present || !self.list_settling() {
            self.who.last = None;
        }
    }

    /// The command menu's words, where they could be someone's name.
    fn named_words(&self) -> Option<String> {
        if self.finder.is_some() || !self.command_verb.is_empty() || self.label_for.is_some() {
            return None;
        }
        let words = self.command_query().split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let fits = words.chars().count() >= 2 && words.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '.' | '\'')) && words.chars().any(char::is_alphabetic);
        fits.then_some(words)
    }

    /// Whether the typed words only add to, or take from, the words last answered: a name being
    /// typed further, or rubbed out, whose search is still on its way.
    fn named_near(&self, words: &str) -> bool {
        let asked = &self.who.named.words;
        !asked.is_empty() && (words.starts_with(asked.as_str()) || asked.starts_with(words))
    }

    /// The words the menu's mail is under: what's typed, where it only refines (or backs off) the
    /// words the engine answered; else those words.
    fn named_now(&self) -> String {
        self.named_words().filter(|w| self.named_near(w)).unwrap_or_else(|| self.who.named.words.clone())
    }

    /// The menu's mail: the words under it, and the conversations under them, the engine's answer
    /// or, while a fresher one is out, those of the answer still called the words.
    fn named_rows(&self) -> Option<(String, Vec<&Summary>)> {
        let words = self.named_words()?;
        let named = &self.who.named;
        let hits: Vec<&Summary> = if words == named.words {
            named.hits.iter().collect()
        } else if self.named_near(&words) {
            // A letter typed or taken back: what was answered for the words before, narrowed to
            // the rows still called the words, stands in until the engine says.
            // (By address too, as the engine's from: matches: a row it found by its address stays.)
            named.hits.iter().filter(|s| self.others(s).iter().any(|n| called(n, &words)) || s.people.iter().filter(|p| !p.me).filter_map(|p| p.address.as_deref()).any(|a| called(a, &words))).collect()
        } else {
            Vec::new()
        };
        (!hits.is_empty()).then(|| (words, hits))
    }

    /// Their latest mail under the command menu's words, then all of it: the engine's answer for
    /// the words, or the rows of an answer for a word more or less, narrowed here; nothing where
    /// no sender is called that.
    pub(super) fn named_mail(&self) -> Vec<Command> {
        let Some((words, hits)) = self.named_rows() else { return Vec::new() };
        let row = |label: String, event: Event| Command { group: inbox_core::Group::Mail, label, event, keys: Vec::new(), chord: None, checked: None };
        let mut out: Vec<Command> = hits.iter().take(NAMED).map(|s| row(s.facts.subject.clone(), Event::Activate(Item::Thread(s.key.clone())))).collect();
        // Whose mail it is, where every result is one person's; the words, where it isn't.
        let whose = |s: &Summary| self.others(s).into_iter().find(|n| called(n, &words));
        let one = whose(hits[0]).filter(|one| hits.iter().all(|s| whose(s).as_ref() == Some(one)));
        let all = one.unwrap_or_else(|| format!("“{words}”"));
        out.push(row(format!("All mail from {all}"), Event::FindWith(format!("{} ", from_query(&words)))));
        // Their files, in the attachment browser (browse.rs).
        out.push(row(format!("Files from {all}"), Event::Files(super::browse::Act::FromNamed { words: words.clone(), shown: all.clone() })));
        out
    }

    /// Everyone in a conversation but the person themself, by name.
    fn others(&self, s: &Summary) -> Vec<String> {
        s.people.iter().filter(|p| !p.me && !p.address.as_deref().is_some_and(|a| self.own_account(a).is_some())).map(|p| crate::parts::rows::without_relay(&p.name).to_owned()).collect()
    }

    /// Who a result under the menu's words is with: whoever is called that, else whoever else is
    /// in it; "Me" for mail with no one else in it.
    pub fn named_other(&self, s: &Summary) -> String {
        let words = self.named_now();
        let others = self.others(s);
        others.iter().find(|n| called(n, &words)).or(others.first()).cloned().unwrap_or_else(|| "Me".to_owned())
    }

    fn named_answer(&mut self, words: String, page: Option<inbox_api::SearchPage>) {
        // The row under the menu's cursor stays under it as the mail under the words changes.
        let at = match &self.overlay {
            Overlay::Commands { active, .. } if *active > 0 => self.filtered_commands().get(*active).map(|c| c.event.clone()),
            _ => None,
        };
        let mut hits: Vec<Summary> = page.map(|p| p.hits.into_iter().map(|h| h.row).collect()).unwrap_or_default();
        hits.sort_by_key(|s| std::cmp::Reverse(s.facts.date));
        // The engine's top results come again in their place by date.
        let mut seen = std::collections::HashSet::new();
        hits.retain(|s| seen.insert(s.key.clone()));
        self.who.named = Named { asked: self.who.named.asked.clone(), words, hits };
        if let Some(event) = at
            && let Some(n) = self.filtered_commands().iter().position(|c| c.event == event)
            && let Overlay::Commands { active, .. } = &mut self.overlay
        {
            *active = n;
        }
        self.revs.overlay += 1;
    }

    pub(super) fn person_request(&mut self) -> Option<Req> {
        let words = self.named_words().filter(|w| !self.who.busy && *w != self.who.named.asked)?;
        self.who.named.asked = words.clone();
        self.who.busy = true;
        Some(Req::Named { words })
    }

    pub(super) fn person_answer(&mut self, words: String, page: Option<inbox_api::SearchPage>) {
        self.who.busy = false;
        self.named_answer(words, page);
    }
}
