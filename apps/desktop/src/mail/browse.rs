//! The attachment browser ("Files"): every file of a person, a conversation or a search, newest
//! first, in the list's place (parts/browse.rs draws it as tiles with pictures). Opened from the
//! command menu, the right column and search's filter line; Escape goes back to where it was
//! opened. Its files open, save and drag out as the reader's do (mail/files.rs keeps each
//! file's state for both), Space shows them in Quick Look, and O opens the message one came with.
//!
//! With several Macs: a read, answered by whichever server the app is connected to from its own
//! copy of the mail (every server has the files' names and sizes); a file's bytes come as the
//! reader's do (Attachment).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use inbox_api::{FileHit, FilePage};
use inbox_core::{Group, Hotkey};

use super::*;

/// Files asked for a page at a time.
pub const PAGE: usize = 120;
/// Pictures are fetched for their tile, while it's in view, up to this size.
pub const PICTURE_MAX: u64 = 10 * 1024 * 1024;
/// Tiles' pictures being fetched at once.
pub const PICTURES_AT_ONCE: usize = 4;
/// Documents Quick Look shows (PDF, text) are fetched while in view up to this size, so Space and
/// the arrows have them at once.
pub const LOOK_AHEAD_MAX: u64 = 5 * 1024 * 1024;

/// Whose files.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// The files of the messages a search finds: SearchMail's words and scope.
    Search { text: String, scope: String },
    /// One conversation's.
    Conversation(Key),
}

/// Where Escape goes back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The place under it (the list).
    List,
    /// The search on screen: its results.
    Search,
    /// This conversation, opened again.
    Conversation(Key),
}

/// The browser while it's open.
#[derive(Clone, Debug)]
pub struct Place {
    pub source: Source,
    /// The band's words: "Files from Ana Ortiz", "Files in Menu boards", "Files matching
    /// “invoice”", "Files".
    pub title: String,
    /// The one quiet line an empty place says, said when it opens ("No files.").
    empty: String,
    pub origin: Origin,
    /// Newest first, as the engine listed them, page after page.
    pub files: Vec<FileHit>,
    /// The last page's `next`: more to ask for.
    pub next: Option<String>,
    /// Files in all (the first page's count), and whether there are more than that.
    pub total: usize,
    pub capped: bool,
    /// The first page is in (until then the place shows nothing).
    pub answered: bool,
    /// The engine couldn't list them: the place says so, with Try again.
    pub failed: bool,
    /// The cursor: an index into `files` (0 when there are none).
    pub at: usize,
    /// A page is on its way.
    pub busy: bool,
    /// A page to ask for: `Some(None)` the first, `Some(Some(cursor))` the next.
    pub want: Option<Option<String>>,
    /// Ties the engine's answers to this opening of the place.
    pub round: u64,
}

/// A Files request as the app asked it (`Req::Files`; backend.rs makes it `Command::Files`).
#[derive(Clone, Debug)]
pub struct Ask {
    /// The place's round; 0 for the right column's count.
    pub round: u64,
    pub source: Source,
    pub after: Option<String>,
    pub limit: usize,
    /// The right column's count of files from this (lowercased) address.
    pub count_for: Option<String>,
}

/// The browser's state, kept in `Mail`.
#[derive(Clone, Debug, Default)]
pub struct Browse {
    pub(super) place: Option<Place>,
    pub(super) round: u64,
    /// Changes whenever what the place shows changes (the view's version).
    pub(super) rev: u64,
    /// The right column's count of files from someone, by lowercased address: (total, capped,
    /// the mail's revision it was counted at).
    pub(super) counts: HashMap<String, (usize, bool, u64)>,
    /// The address whose count is on its way.
    pub(super) counting: Option<String>,
    /// Files whose picture was asked for this run, by (message, part): never asked twice (demo
    /// mail has none to give).
    pub(super) tried: HashSet<(String, String)>,
    /// The file a Save dialog is open for, by (message, part): its answer is the browser's.
    pub(super) saving: Option<(String, String)>,
    /// Files the person asked to open or look at that are being fetched, by (message, part).
    pub(super) asked: HashSet<(String, String)>,
    /// Messages known to carry files that weren't listed (their content wasn't here): being
    /// downloaded for the place, by message.
    pub(super) downloading: HashSet<String>,
    /// Every message the place asked to download, answered or not: never asked twice while it's
    /// open (one that fails, or brings no named file, would be listed as unlisted again).
    pub(super) fetched: HashSet<String>,
    /// One of those has come: the place asks for its first page again.
    pub(super) refresh: bool,
    /// The tiles last in view.
    pub(super) visible: Range<usize>,
}

/// What the person does in the browser, and how it opens.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Every file from someone: their name as shown, and their address.
    FromPerson { name: String, address: String },
    /// Every file from whoever the command menu's words name (`person::from_query(words)`),
    /// titled with `shown` (the person's name, or the words in quotes).
    FromNamed { words: String, shown: String },
    /// This conversation's files.
    InConversation(Key),
    /// The files of the search on screen.
    InSearch,
    /// Every file.
    All,
    /// The next or previous file (J, K, → and ←).
    Move(i32),
    /// The file a row of tiles down or up (↓ ↑).
    Rows(i32),
    /// The pointer moved onto this tile (an index into the place's files).
    To(usize),
    /// Open the cursor's file (Return).
    Open,
    /// A press on this tile: the cursor there, and it opens.
    OpenAt(usize),
    /// Quick Look on the cursor's file (Space).
    Look,
    /// Save the cursor's file (⌘S): the Save dialog.
    Save,
    /// Open the conversation the cursor's file came with, at its message (O).
    Message,
    /// Escape: back to where the browser was opened.
    Back,
    /// The engine couldn't list them: ask again.
    TryAgain,
}

impl Place {
    /// The one quiet line of an empty place: "No files from Ana Ortiz.", "No files in this
    /// conversation.", "No files in these results.", "No files.".
    pub fn empty_words(&self) -> String {
        self.empty.clone()
    }
    /// The file under the cursor.
    pub fn current(&self) -> Option<&FileHit> {
        self.files.get(self.at)
    }
}

impl Mail {
    /// The browser is on screen with the keys: open, with no conversation open over it and no
    /// new message being written.
    pub fn browsing(&self) -> bool {
        self.browse.place.is_some() && self.open_key().is_none() && !self.composing_new()
    }
    /// The browser while it's open (under a conversation opened from it too).
    pub fn browse_place(&self) -> Option<&Place> {
        self.browse.place.as_ref()
    }
    /// What the place shows changed (for the view's `virtual_rows_version`).
    pub fn browse_rev(&self) -> u64 {
        self.browse.rev
    }
    /// The words for where Escape goes back to, for the band's back glyph: the list's name
    /// (`list_name`), "Search", or the conversation's subject.
    pub fn browse_back_name(&self) -> String {
        match self.browse.place.as_ref().map(|place| &place.origin) {
            Some(Origin::Search) => "Search".to_owned(),
            Some(Origin::Conversation(key)) => self.browse_subject(key).unwrap_or_else(|| "Conversation".to_owned()),
            Some(Origin::List) | None => self.list_name(),
        }
    }
    /// Who sent the file under the cursor, for the right column: (name, address); None for the
    /// person's own files.
    pub(super) fn browse_person(&self) -> Option<(String, Option<String>)> {
        let h = self.browse.place.as_ref()?.current()?;
        if h.from_me || h.address.as_deref().is_some_and(|a| self.own_account(a).is_some()) {
            return None;
        }
        let name = if h.from.trim().is_empty() { h.address.clone().unwrap_or_default() } else { crate::parts::rows::without_relay(&h.from).to_owned() };
        (!name.trim().is_empty()).then(|| (name, h.address.clone()))
    }
    /// How many files the right column's person (`person()`'s address) has sent, as last counted
    /// (kept while mail that came since is counted): (total, capped). None until it's known.
    pub fn browse_count(&self) -> Option<(usize, bool)> {
        let (_, address) = self.person()?;
        let address = address?.to_lowercase();
        let &(total, capped, _) = self.browse.counts.get(&address)?;
        Some((total, capped))
    }
    /// Tiles in view (indexes into the place's files): pictures for them, and the next page
    /// near the end.
    pub fn browse_visible(&mut self, tiles: Range<usize>) {
        self.browse.visible = tiles.clone();
        self.browse_pictures();
        let Some(place) = &self.browse.place else { return };
        // The next page comes as the tiles near the end of what's listed.
        let more = tiles.end + 2 * crate::parts::browse::columns() >= place.files.len() && !place.busy && place.want.is_none();
        let next = place.next.clone();
        if more
            && let Some(next) = next
            && let Some(place) = &mut self.browse.place
        {
            place.want = Some(Some(next));
        }
    }
    /// Pictures for the tiles in view, and the documents Quick Look shows, a few at a time: asked
    /// again on each pump, so the next ones go as earlier ones come.
    fn browse_pictures(&mut self) {
        let Some(place) = &self.browse.place else { return };
        let tiles = self.browse.visible.clone();
        let pictures: Vec<(Key, String, String)> = tiles
            .clone()
            .filter_map(|i| place.files.get(i))
            // Fetch-ahead obeys the reader's gate (fetch_ahead): nothing comes down on a metered,
            // paused or offline account, but a file already here is shown (a person's own Open
            // or Space still fetches too).
            .filter(|h| h.cached || self.fetch_ahead(&h.key.account))
            .filter(|h| (picture(h) && h.size <= PICTURE_MAX) || (lookable(h) && h.size <= LOOK_AHEAD_MAX))
            .filter(|h| self.files.state(&h.message, &h.part).is_none() && !self.browse.tried.contains(&(h.message.clone(), h.part.clone())))
            .map(|h| (h.key.clone(), h.message.clone(), h.part.clone()))
            .collect();
        for (key, message, part) in pictures {
            let peeking = place.files.iter().filter(|h| matches!(self.files.state(&h.message, &h.part), Some(files::State::Busy { want: files::Want::Peek, .. }))).count();
            if peeking >= PICTURES_AT_ONCE {
                break;
            }
            self.browse.tried.insert((message.clone(), part.clone()));
            self.files.peek(&key, &message, &part);
        }
    }
    /// The person went somewhere else (another place, a new search): the browser closes where it
    /// is, with nothing to go back to.
    pub(super) fn browse_leave(&mut self) {
        if self.browse.place.is_some() {
            self.browse_closed();
        }
    }
    /// One act of the person's.
    pub(super) fn browse_step(&mut self, act: Act, now: f64) -> Effects {
        let mut fx = Effects::new();
        // Opening the place: from someone, a conversation, the search on screen, or everyone.
        if let Some((source, title, empty)) = self.browse_opening(&act) {
            self.browse.round += 1;
            let round = self.browse.round;
            let origin = match self.open_key().cloned() {
                // The reader closes over the place: Escape opens it again.
                Some(key) => {
                    self.set_selection(Selection::Cursor(Item::Thread(key.clone())));
                    Origin::Conversation(key)
                }
                None if self.finder.is_some() => Origin::Search,
                None => Origin::List,
            };
            // What the place it replaces was waiting on is no longer anyone's.
            self.browse.saving = None;
            self.browse.asked.clear();
            self.browse.downloading.clear();
            self.browse.fetched.clear();
            self.browse.refresh = false;
            self.browse.place = Some(Place { source, title, empty, origin, files: Vec::new(), next: None, total: 0, capped: false, answered: false, failed: false, at: 0, busy: false, want: Some(None), round });
            self.browse.rev += 1;
            self.revs.list += 1;
            // The app gives the keys to the grid.
            fx.push(Effect::Focus(FocusTarget::List));
            return fx;
        }
        match act {
            Act::Move(by) => fx.extend(self.browse_move(by)),
            Act::Rows(rows) => fx.extend(self.browse_move(rows.saturating_mul(crate::parts::browse::columns() as i32))),
            Act::To(i) => self.browse_to(i),
            Act::Open => fx.extend(self.browse_here(false, now)),
            Act::OpenAt(i) => {
                self.browse_to(i);
                fx.extend(self.browse_here(false, now));
            }
            Act::Look => fx.extend(self.browse_here(true, now)),
            Act::Save => {
                if let Some(h) = self.browse_current() {
                    self.browse.saving = Some((h.message.clone(), h.part.clone()));
                    fx.push(Effect::SaveDialog { message: h.message, part: h.part, name: files::safe_file_name(&h.name) });
                }
            }
            Act::Message => fx.extend(self.browse_message(now)),
            Act::Back => {
                if let Some(place) = self.browse.place.as_ref() {
                    let origin = place.origin.clone();
                    self.browse_closed();
                    match origin {
                        // Opened again, its page starts at its top: the person's place in it is
                        // put back, as search and the drawer do.
                        Origin::Conversation(key) => {
                            let scroll = self.places.get(&key_str(&key)).copied();
                            fx = self.step_inner(Event::Activate(Item::Thread(key)), now);
                            if let Some(y) = scroll {
                                fx.push(Effect::ScrollReader(y));
                            }
                        }
                        Origin::Search | Origin::List => fx.push(Effect::Focus(FocusTarget::List)),
                    }
                }
            }
            Act::TryAgain => {
                if let Some(place) = &mut self.browse.place
                    && place.failed
                {
                    place.failed = false;
                    place.answered = false;
                    place.files.clear();
                    place.at = 0;
                    place.want = Some(None);
                    self.browse.rev += 1;
                }
            }
            // The ways in are above.
            Act::FromPerson { .. } | Act::FromNamed { .. } | Act::InConversation(_) | Act::InSearch | Act::All => {}
        }
        fx
    }
    /// A message's content came down (`Req::Hydrate`'s answer): one the place was waiting for
    /// lists its files on the next pump.
    pub(super) fn browse_hydrated(&mut self, message: &str) {
        if self.browse.downloading.remove(message) && self.browse.place.is_some() {
            self.browse.refresh = true;
        }
    }
    /// What to ask the engine for now (`pump`).
    pub(super) fn browse_requests(&mut self) -> Vec<Req> {
        let mut out = Vec::new();
        self.browse_pictures();
        // Files came down for messages the place was waiting on: its first page again, once
        // nothing else of it is on its way.
        if let Some(place) = &mut self.browse.place
            && self.browse.refresh
            && !place.busy
            && place.want.is_none()
        {
            self.browse.refresh = false;
            place.want = Some(None);
        }
        if let Some(place) = &mut self.browse.place
            && !place.busy
            && let Some(after) = place.want.take()
        {
            place.busy = true;
            out.push(Req::Files(Ask { round: place.round, source: place.source.clone(), after, limit: PAGE, count_for: None }));
        }
        // The right column's count of the person's files, with their conversations: the column
        // shows neither until both are here (shell/aside.rs).
        if self.browse.counting.is_none()
            && let Some((_, Some(address))) = self.person_coming()
        {
            let address = address.to_lowercase();
            let counted = self.browse.counts.get(&address).is_some_and(|count| count.2 == self.latest);
            if !counted && (self.person_asked(&address) || self.person_recent().is_some()) {
                self.browse.counting = Some(address.clone());
                out.push(Req::Files(Ask { round: 0, source: Source::Search { text: format!("from:{address}"), scope: "@live".to_owned() }, after: None, limit: 1, count_for: Some(address) }));
            }
        }
        // Then the people either side's, once their conversations are here (mail/person.rs asks
        // them ahead): the next key's column then lands whole, files line and all.
        let settled = self.person_coming().and_then(|p| p.1).is_none_or(|a| self.person_complete(&a.to_lowercase()));
        if self.browse.counting.is_none() && settled {
            let next = self.person_ahead().into_iter().find(|a| self.person_missing(a).is_none() && !self.browse.counts.get(a).is_some_and(|count| count.2 == self.latest));
            if let Some(address) = next {
                self.browse.counting = Some(address.clone());
                out.push(Req::Files(Ask { round: 0, source: Source::Search { text: format!("from:{address}"), scope: "@live".to_owned() }, after: None, limit: 1, count_for: Some(address) }));
            }
        }
        out
    }
    /// The engine couldn't take this asking now (at capacity): ask again on the next pump.
    pub(super) fn browse_unsent(&mut self, ask: Ask) {
        if ask.count_for.is_some() {
            self.browse.counting = None;
            return;
        }
        if let Some(place) = &mut self.browse.place
            && place.round == ask.round
        {
            place.busy = false;
            place.want = Some(ask.after);
        }
    }
    /// The engine's answer to a Files asking.
    pub(super) fn browse_answer(&mut self, ask: Ask, result: Result<Answer, Fault>) {
        // The right column's count.
        if let Some(address) = ask.count_for {
            self.browse.counting = None;
            let (total, capped) = match result {
                Ok(Answer::FilePage(page)) => (page.total, page.capped),
                _ => (0, false),
            };
            self.browse.counts.insert(address, (total, capped, self.latest));
            self.revs.list += 1;
            return;
        }
        let Some(place) = self.browse.place.as_mut().filter(|place| place.round == ask.round) else { return };
        place.busy = false;
        match result {
            Ok(Answer::FilePage(page)) if ask.after.is_none() => {
                // The first page: the place shows these. Asked again (files came down), the
                // cursor stays on its file.
                let on = place.files.get(place.at).map(|h| (h.message.clone(), h.part.clone()));
                place.files = page.files;
                place.total = page.total;
                place.capped = page.capped;
                place.next = page.next;
                place.answered = true;
                place.at = on.and_then(|(m, p)| place.files.iter().position(|h| h.message == m && h.part == p)).unwrap_or(place.at).min(place.files.len().saturating_sub(1));
                // Messages whose files can't be listed until their content is here: download
                // them (as the reader does a message it opens), and list again as they come.
                for (key, message) in page.unlisted {
                    // The same gate as read-ahead: Files doesn't download then.
                    if self.fetch_ahead(&key.account) && self.browse.fetched.insert(message.clone()) {
                        self.browse.downloading.insert(message.clone());
                        let want = (key, message);
                        if !self.hydrate.contains(&want) && !self.hydrating.contains(&want) {
                            self.hydrate.push(want);
                        }
                    }
                }
            }
            Ok(Answer::FilePage(page)) => {
                // A later page: what the person scrolled to.
                let FilePage { files, next, .. } = page;
                place.files.extend(browse_new(&place.files, files));
                place.next = next;
            }
            _ if ask.after.is_none() => {
                place.failed = true;
                place.answered = true;
            }
            // A later page that didn't come: the next is as it was, to try again.
            _ => {}
        }
        self.browse.rev += 1;
        self.revs.list += 1;
    }
    /// A file the person asked the browser to open (`look`: show in Quick Look) has been
    /// fetched to `path`: what to do with it, as the reader decides it (files::hand). Nothing
    /// when the browser didn't ask for it.
    pub(super) fn browse_landed(&mut self, at: &files::Part, path: std::path::PathBuf, detected: Option<String>, look: bool, now: f64) -> Effects {
        let mut fx = Effects::new();
        if self.browse.place.is_none() || !self.browse.asked.remove(&(at.message.clone(), at.part.clone())) {
            return fx;
        }
        let Some(h) = self.browse.place.as_ref().and_then(|place| place.files.iter().find(|h| h.message == at.message && h.part == at.part)).cloned() else { return fx };
        match files::hand(&h.name, &h.mime, detected.as_deref(), Some(&path), look, self.file_trusted.contains(&(h.message.clone(), h.part.clone()))) {
            files::Hand::Nothing => {}
            // Space asked for it: Quick Look now it's here (the panel's, or Inbox's own).
            files::Hand::Look | files::Hand::Show => fx.extend(self.browse_quick_look(&h)),
            files::Hand::Save => {
                self.browse.saving = Some((h.message.clone(), h.part.clone()));
                fx.push(Effect::SaveDialog { message: h.message.clone(), part: h.part.clone(), name: files::safe_file_name(&h.name) });
            }
            // A page asks before it opens: its conversation opens at the message it came with,
            // with the reader's question in the foot.
            files::Hand::Ask => {
                fx.extend(self.step_inner(Event::Activate(Item::Thread(h.key.clone())), now));
                self.reader.arrive = Some(Arrive::Message(h.message.clone()));
                // After the conversation is the reader's: opening it clears the question.
                self.file_ask = Some((h.message.clone(), h.part.clone()));
            }
            _ => fx.push(Effect::OpenFile { path, name: h.name, detected }),
        }
        fx
    }
    /// The Save dialog's answer for the browser's file (message, part): fetch it and save it
    /// there. False when the dialog wasn't the browser's.
    pub(super) fn browse_save_to(&mut self, message: &str, part: &str, to: std::path::PathBuf) -> bool {
        if !self.browse.saving.as_ref().is_some_and(|(m, p)| m == message && p == part) {
            return false;
        }
        let Some(h) = self.browse.place.as_ref().and_then(|place| place.files.iter().find(|h| h.message == message && h.part == part)) else { return false };
        let key = h.key.clone();
        self.browse.saving = None;
        self.files.want(&key, files::Part { message: message.to_owned(), part: part.to_owned() }, files::Want::Save(to));
        self.revs.reader += 1;
        true
    }
    /// The subject of a conversation the browser lists, as its band and back name it ("Files
    /// in …"): the list's or the results' row, else the page open in the reader's.
    fn browse_subject(&self, key: &Key) -> Option<String> {
        if let Some(summary) = self.summary(key) {
            return Some(crate::words::subject(&summary.facts.subject));
        }
        let page = self.reader.page.as_ref().filter(|page| page.key == *key)?;
        Some(crate::words::subject(&page.title))
    }
    /// What opening the browser for `act` shows: whose files, the band's words, and the line an
    /// empty place says. None where it doesn't open (a message being written, a reply, no search
    /// on screen).
    fn browse_opening(&self, act: &Act) -> Option<(Source, String, String)> {
        if self.composing_new() || *self.reply() != Reply::Closed {
            return None;
        }
        Some(match act {
            Act::FromPerson { name, address } => {
                let who = if name.trim().is_empty() { address.as_str() } else { name.as_str() };
                (Source::Search { text: format!("from:{address}"), scope: "@live".to_owned() }, format!("Files from {who}"), format!("No files from {who}."))
            }
            Act::FromNamed { words, shown } => (Source::Search { text: person::from_query(words), scope: "@live".to_owned() }, format!("Files from {shown}"), format!("No files from {shown}.")),
            Act::InConversation(key) => {
                let title = match self.browse_subject(key) {
                    Some(subject) => format!("Files in {subject}"),
                    None => "Files in this conversation".to_owned(),
                };
                (Source::Conversation(key.clone()), title, "No files in this conversation.".to_owned())
            }
            Act::InSearch => {
                let finder = self.finder.as_ref()?;
                let words = finder.query.trim();
                let title = if words.is_empty() { "Files in these results".to_owned() } else { format!("Files matching “{words}”") };
                (Source::Search { text: find::engine_text(&finder.query), scope: self.find_scope() }, title, "No files in these results.".to_owned())
            }
            Act::All => (Source::Search { text: String::new(), scope: "@live".to_owned() }, "Files".to_owned(), "No files.".to_owned()),
            _ => return None,
        })
    }
    /// The browser closes where it is: nothing to go back to, and nothing reopened.
    fn browse_closed(&mut self) {
        self.files.leave_page();
        self.browse.place = None;
        self.browse.saving = None;
        self.browse.asked.clear();
        self.browse.downloading.clear();
        self.browse.fetched.clear();
        self.browse.refresh = false;
        self.browse.rev += 1;
        self.revs.list += 1;
    }
    /// Moves the browser's cursor by `by` files, as far as there are, and brings its tile into
    /// view.
    fn browse_move(&mut self, by: i32) -> Effects {
        let mut fx = Effects::new();
        let Some(place) = &mut self.browse.place else { return fx };
        if place.files.is_empty() {
            return fx;
        }
        let at = (place.at as i32).saturating_add(by).clamp(0, place.files.len() as i32 - 1) as usize;
        if at != place.at {
            place.at = at;
            self.browse.rev += 1;
            fx.push(Effect::Reveal(crate::parts::browse::tile_key(at)));
        }
        fx
    }
    /// Puts the browser's cursor on the tile at `i`, when there is one.
    fn browse_to(&mut self, i: usize) {
        if let Some(place) = &mut self.browse.place
            && i < place.files.len()
            && i != place.at
        {
            place.at = i;
            self.browse.rev += 1;
        }
    }
    /// The file under the browser's cursor, when it has one.
    fn browse_current(&self) -> Option<FileHit> {
        self.browse_place().and_then(Place::current).cloned()
    }
    /// Does what the cursor's file does: opens it (Return), or shows it in Quick Look (`look`,
    /// Space).
    fn browse_here(&mut self, look: bool, now: f64) -> Effects {
        let Some(h) = self.browse_current() else { return Effects::new() };
        if look { self.browse_look(&h) } else { self.browse_open(&h, now) }
    }
    /// Opens a file of the place's, as the reader decides it (files::hand) with the file's bytes
    /// when they're here: a shortcut or Outlook's wrapper is saved, a page asks first, a file
    /// that's here opens, and one that isn't comes.
    fn browse_open(&mut self, h: &FileHit, now: f64) -> Effects {
        let mut fx = Effects::new();
        let ready = match self.files.state(&h.message, &h.part) {
            Some(files::State::Ready { path, detected, .. }) => Some((path.clone(), detected.clone().or(Some(h.mime.clone())))),
            _ => None,
        };
        let detected = ready.as_ref().and_then(|(_, d)| d.as_deref());
        match files::hand(&h.name, &h.mime, detected, ready.as_ref().map(|(p, _)| p.as_path()), false, self.file_trusted.contains(&(h.message.clone(), h.part.clone()))) {
            // A page a browser would show asks first, as the reader's Return does: its
            // conversation opens at the message it came with, with the reader's question.
            files::Hand::Ask => {
                let fx = self.browse_message(now);
                // After the conversation is the reader's: opening it clears the question.
                self.file_ask = Some((h.message.clone(), h.part.clone()));
                fx
            }
            // An internet shortcut follows its address in any scheme, and Outlook's wrapper
            // opens in nothing: Save instead.
            files::Hand::Save => {
                self.browse.saving = Some((h.message.clone(), h.part.clone()));
                fx.push(Effect::SaveDialog { message: h.message.clone(), part: h.part.clone(), name: files::safe_file_name(&h.name) });
                fx
            }
            _ => {
                match ready {
                    Some((path, detected)) => fx.push(Effect::OpenFile { path, name: h.name.clone(), detected }),
                    None => {
                        self.files.want(&h.key, files::Part { message: h.message.clone(), part: h.part.clone() }, files::Want::Open);
                        self.browse.asked.insert((h.message.clone(), h.part.clone()));
                        self.revs.reader += 1;
                    }
                }
                fx
            }
        }
    }
    /// Shows a file of the place's in Quick Look, as the reader's row does: web content and
    /// shortcuts open nothing from Space, what the panel wouldn't draw shows in Inbox's own
    /// preview, and one that isn't here comes for it.
    fn browse_look(&mut self, h: &FileHit) -> Effects {
        let ready = match self.files.state(&h.message, &h.part) {
            Some(files::State::Ready { path, detected, .. }) => Some((path.clone(), detected.clone().or(Some(h.mime.clone())))),
            _ => None,
        };
        let detected = ready.as_ref().and_then(|(_, d)| d.as_deref());
        match files::hand(&h.name, &h.mime, detected, ready.as_ref().map(|(p, _)| p.as_path()), true, false) {
            files::Hand::Nothing => Effects::new(),
            files::Hand::Save => {
                self.browse.saving = Some((h.message.clone(), h.part.clone()));
                vec![Effect::SaveDialog { message: h.message.clone(), part: h.part.clone(), name: files::safe_file_name(&h.name) }]
            }
            _ => match ready {
                Some(_) => self.browse_quick_look(h).into_iter().collect(),
                None => {
                    self.files.want(&h.key, files::Part { message: h.message.clone(), part: h.part.clone() }, files::Want::Look);
                    self.browse.asked.insert((h.message.clone(), h.part.clone()));
                    self.revs.reader += 1;
                    Effects::new()
                }
            },
        }
    }
    /// Opens the conversation the cursor's file came with, at its message: the place stays under
    /// it.
    fn browse_message(&mut self, now: f64) -> Effects {
        let Some(h) = self.browse_current() else { return Effects::new() };
        let fx = self.step_inner(Event::Activate(Item::Thread(h.key)), now);
        self.reader.arrive = Some(Arrive::Message(h.message));
        fx
    }
    /// Quick Look over the place's files that are here and safe to show, in the place's order,
    /// starting at `pressed`: None when it isn't one of them.
    fn browse_quick_look(&self, pressed: &FileHit) -> Option<Effect> {
        let place = self.browse.place.as_ref()?;
        // The pressed file's panel: the system's, which draws the kinds it draws, or Inbox's own.
        let panel = match self.files.state(&pressed.message, &pressed.part) {
            Some(files::State::Ready { path, detected, .. }) => files::hand(&pressed.name, &pressed.mime, detected.as_deref(), Some(path), true, false) == files::Hand::Look,
            _ => false,
        };
        let mut at = None;
        let mut out = Vec::new();
        for h in &place.files {
            if let Some(files::State::Ready { path, detected, .. }) = self.files.state(&h.message, &h.part)
                && match files::hand(&h.name, &h.mime, detected.as_deref(), Some(path), true, false) {
                    files::Hand::Look => true,
                    files::Hand::Show => !panel,
                    _ => false,
                }
            {
                if h.message == pressed.message && h.part == pressed.part {
                    at = Some(out.len());
                }
                out.push((path.clone(), h.name.clone(), detected.clone().or(Some(h.mime.clone()))));
            }
        }
        Some(Effect::QuickLook { files: out, at: at?, part: format!("{}/{}", pressed.message, pressed.part) })
    }
}

/// Whether a file has a picture for its tile: one of the picture types or names.
fn picture(h: &FileHit) -> bool {
    let kind = h.detected.as_deref().unwrap_or(&h.mime).trim().to_ascii_lowercase();
    let name = h.name.trim().to_ascii_lowercase();
    matches!(kind.as_str(), "image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp") || [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|ext| name.ends_with(ext))
}

/// Whether Quick Look shows a file without loading anything (a PDF, plain text, CSV, Markdown):
/// worth having here before Space is pressed. Never web content (files::quick_look_ok).
fn lookable(h: &FileHit) -> bool {
    let ext = h.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "pdf" | "txt" | "csv" | "md" | "log") && files::quick_look_ok(&h.name, &h.mime, h.detected.as_deref(), None)
}

/// The files of a later page that the place doesn't list yet (by message and part).
fn browse_new(listed: &[FileHit], fresh: Vec<FileHit>) -> Vec<FileHit> {
    fresh.into_iter().filter(|h| !listed.iter().any(|f| f.message == h.message && f.part == h.part)).collect()
}

/// A letter key, as commands.rs writes its own.
const fn ch(c: char) -> Hotkey {
    Hotkey::plain(inbox_core::Key::Char(c))
}

/// The browser's own keys while the grid has them (commands.rs's letters mean the list's).
const OPEN: &[Hotkey] = &[Hotkey::plain(inbox_core::Key::Enter)];
const SAVE: &[Hotkey] = &[Hotkey::primary(inbox_core::Key::Char('s'))];
const MESSAGE: &[Hotkey] = &[ch('o')];
const NEXT: &[Hotkey] = &[ch('j'), Hotkey::plain(inbox_core::Key::Right)];
const PREVIOUS: &[Hotkey] = &[ch('k'), Hotkey::plain(inbox_core::Key::Left)];
const ROW_DOWN: &[Hotkey] = &[Hotkey::plain(inbox_core::Key::Down)];
const ROW_UP: &[Hotkey] = &[Hotkey::plain(inbox_core::Key::Up)];

/// The browser's commands while it has the keys (the command menu shows them, and they take
/// the keys first): Open, Quick Look, Save…, Open message, the moves and Back.
pub(super) fn commands(s: &Mail) -> Vec<commands::Command> {
    if !s.browsing() {
        return Vec::new();
    }
    let row = |group: Group, label: &str, act: Act, keys: &'static [Hotkey]| commands::Command { group, label: label.to_owned(), event: Event::Files(act), keys: keys.to_vec(), chord: None, checked: None };
    let place = s.browse_place();
    let mut out = Vec::new();
    if place.is_some_and(|place| place.current().is_some()) {
        out.push(row(Group::Conversation, "Open file", Act::Open, OPEN));
        // Space is the grid's own key: the menu shows it as the chord.
        out.push(commands::Command { group: Group::Conversation, label: "Quick Look".to_owned(), event: Event::Files(Act::Look), keys: Vec::new(), chord: Some("Space"), checked: None });
        out.push(row(Group::Conversation, "Save file…", Act::Save, SAVE));
        out.push(row(Group::Conversation, "Open conversation", Act::Message, MESSAGE));
    }
    out.push(row(Group::Move, "Next file", Act::Move(1), NEXT));
    out.push(row(Group::Move, "Previous file", Act::Move(-1), PREVIOUS));
    out.push(row(Group::Move, "Down a row", Act::Rows(1), ROW_DOWN));
    out.push(row(Group::Move, "Up a row", Act::Rows(-1), ROW_UP));
    if place.is_some_and(|place| place.failed) {
        out.push(row(Group::Conversation, "Try again", Act::TryAgain, &[]));
    }
    out
}

/// The ways into the browser the command menu offers from where the person is: the files of
/// the conversation open or under the cursor, of the right column's person, of the search on
/// screen, and every file.
pub(super) fn entries(s: &Mail) -> Vec<commands::Command> {
    if s.browsing() || s.composing_new() || *s.reply() != Reply::Closed {
        return Vec::new();
    }
    let row = |group: Group, label: String, act: Act| commands::Command { group, label, event: Event::Files(act), keys: Vec::new(), chord: None, checked: None };
    let mut out = Vec::new();
    let here = s.open_key().cloned().or_else(|| match s.cursor() {
        Some(Item::Thread(key)) if s.summary(&key).is_some_and(|summary| summary.facts.attachment) => Some(key),
        _ => None,
    });
    if let Some(key) = here {
        out.push(row(Group::Conversation, "Files in this conversation".to_owned(), Act::InConversation(key)));
    }
    if let Some((name, Some(address))) = s.person() {
        out.push(row(Group::GoTo, format!("Files from {name}"), Act::FromPerson { name, address }));
    }
    if s.finder().is_some() {
        out.push(row(Group::GoTo, "Files in these results".to_owned(), Act::InSearch));
    }
    out.push(row(Group::GoTo, "Files".to_owned(), Act::All));
    out
}
