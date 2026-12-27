//! Knowing the mail, the app's part: a question asked in the command menu (⌘K), answered from the
//! person's mail with the conversations it comes from, and written by the model of OpenCode when
//! the person connected it (Settings › OpenCode); Return asks, nothing goes anywhere before. And
//! the morning brief over the inbox, from the first look of the day until noon or until put away.

use inbox_api::know::{Asked, Know as Request, KnowAnswer, Morning, Named};
use inbox_api::{Answer, Fault, Key, Summary};
use inbox_core::Group;

use super::commands::Command;
use super::{Effects, Event, Item, Mail, Req};

/// The morning brief shows from this hour…
const MORNING_FROM: i64 = 4;
/// …until this one (local).
const MORNING_UNTIL: i64 = 12;
/// "Since last night" is since this many hours before today began (6 PM).
const LAST_NIGHT: i64 = 6;

/// One kind of request: the next to send (the latest asked), and whether one is out.
#[derive(Default)]
struct Slot {
    want: Option<Request>,
    busy: bool,
}
impl Slot {
    fn take(&mut self) -> Option<Request> {
        if self.busy {
            return None;
        }
        let r = self.want.take()?;
        self.busy = true;
        Some(r)
    }
}

/// The question the command menu asked, its answer, a search being read, and the morning brief.
#[derive(Default)]
pub struct Know {
    /// The question asked last: only its answers are kept.
    question: Option<String>,
    /// Its answer as it stands: the mail's own, then with the written sentence.
    asked: Option<Asked>,
    /// Its written answer is on its way.
    writing: bool,
    /// The mail couldn't be read for it.
    failed: bool,
    /// The mail's answers, the model's writing, the model's reading of a search, the brief: each
    /// its own, so a model's slow answer holds nothing else up.
    ask: Slot,
    write: Slot,
    read: Slot,
    morning_slot: Slot,
    /// The morning brief as last read, and the day (its local start) and mail revision it was
    /// read at; the day it was put away.
    morning: Option<Morning>,
    morning_at: Option<(i64, u64)>,
    morning_gone: Option<i64>,
    /// Conversations done here since, with the list's revision then: the brief stops naming
    /// them at once, until a reading asked after the engine took them comes.
    done: Vec<(Key, u64)>,
    /// What the brief named of those, so Undo names them again in its frame though a reading
    /// since has let them go (acceptance N5).
    named_done: Vec<NamedDone>,
    /// When a Done last took something from the brief on screen (brief_leaving).
    left: Option<f64>,
    /// Search's words being read by the model (and whether the quiet line shows for it), and its
    /// last reading: the words, and the search's own words for them when it found good ones.
    interpreting: Option<(String, bool)>,
    interpreted: Option<(String, Option<String>)>,
    /// OpenCode is connected on the server, with a model picked, as last heard from an answer.
    connected: Option<bool>,
}

/// How long after a Done took the brief's last name the brief goes with the row: its fade, the
/// row's room held, and the close (as shell/turn.rs's rows that land after it).
const BRIEF_LEAVES: f64 = 0.6;

/// A conversation the brief named when it was done here: which part (waiting on the person, or
/// since last night), where in it, and whether a reading asked once the engine had it back (Undo)
/// is on its way, which then speaks for it (settled).
#[derive(Clone, Debug)]
struct NamedDone {
    named: Named,
    waiting: bool,
    at: usize,
    settled: bool,
}

/// An event of the knowing kind.
#[derive(Clone, Debug, PartialEq)]
pub enum KnowEvent {
    /// Ask the mail these words (the command menu's).
    Ask(String),
    /// Put the morning brief away for today.
    PutAway,
    /// Search found nothing for words its rules can't read: have the model read them.
    Interpret,
}

/// Whether the menu's words read as a question for the mail (know_text's rule).
pub fn is_question(text: &str) -> bool {
    inbox_core::know_text::is_question(text)
}

/// What the answer block shows.
pub enum Shown<'a> {
    /// The answer as it stands, and whether the written one is still on its way.
    Answer(&'a Asked, bool),
    /// The mail couldn't be read for it.
    Failed,
}

impl Mail {
    /// The answer to the words in the command menu, if they were asked.
    pub fn answer_shown(&self) -> Option<Shown<'_>> {
        let q = self.command_query().trim();
        if self.know.question.as_deref() != Some(q) {
            return None;
        }
        if self.know.failed {
            return Some(Shown::Failed);
        }
        self.know.asked.as_ref().map(|a| Shown::Answer(a, self.know.writing))
    }

    /// Search in plain words: the search's own words for what's typed (natural.rs's rules, else
    /// the model's checked reading when it was asked for these words), offered as the one
    /// suggestion under the field, so Return takes it and the field then shows exactly what's
    /// searched, to change as any search. None when neither has one.
    pub(super) fn natural_suggestion(&self, q: &str) -> Option<super::find::Suggestions> {
        let read = self.natural_read(q).or_else(|| self.know.interpreted.as_ref().filter(|(t, _)| t == q.trim()).and_then(|(_, r)| r.clone()))?;
        (read.trim() != q.trim()).then(|| (0..q.len(), vec![(read.clone(), format!("{read} "))]))
    }

    /// natural.rs's reading of search's words, on the person's today.
    fn natural_read(&self, q: &str) -> Option<String> {
        let today = self.clock().civil(self.clock().now_ms);
        super::natural::read(q, (i32::try_from(today.year).ok()?, today.month, today.day))
    }

    /// The model is reading what's in the search field (a quiet line holds the suggestion's place).
    pub fn interpreting_search(&self) -> bool {
        self.finder().is_some_and(|f| matches!(&self.know.interpreting, Some((t, true)) if *t == f.query.trim()))
    }

    /// Whether OpenCode is connected (configured on), as Settings last heard — regardless of
    /// whether its daemon was already running when the startup probe fired.
    pub fn opencode_on(&self) -> Option<bool> {
        self.opencode.status.as_ref().map(|s| s.on)
    }
    /// Whether it would write or read something asked here: connected on the server, with a model
    /// picked for it. Settings' word when it has one, else the last answer's.
    fn opencode_writes(&self) -> Option<bool> {
        self.opencode.status.as_ref().map(|s| s.writes).or(self.know.connected)
    }

    /// A conversation an answer names, as rows show it.
    pub(super) fn know_summary(&self, key: &Key) -> Option<&Summary> {
        self.know.asked.as_ref()?.sources.iter().map(|s| &s.row).find(|r| r.key == *key)
    }

    /// The command menu's rows for its words, put in place in `out`: "Ask “…”" before they're
    /// asked (first when they read as a question, else after "Search mail for"); once asked, the
    /// conversations the answer comes from, the ones it names first, leading the menu ("Search mail
    /// for “…”" in their place when nothing answers).
    pub(super) fn know_commands(&self, query: &str, out: &mut Vec<Command>) {
        let q = query.trim();
        if q.is_empty() || !self.command_verb().is_empty() || self.label_for().is_some() {
            return;
        }
        let row = |group, label: String, event| Command { group, label, event, keys: Vec::new(), chord: None, checked: None };
        let search = |c: &Command| c.event == Event::FindWith(q.to_owned());
        match self.answer_shown() {
            Some(Shown::Answer(a, _)) => {
                // Best first, as read: the answer is drawn from the first, and the order holds when
                // the written answer lands, so nothing under the pointer moves.
                let mut rows: Vec<Command> = a
                    .sources
                    .iter()
                    .map(|s| row(Group::Answer, crate::words::subject(&s.row.facts.subject), Event::Activate(Item::Thread(s.row.key.clone()))))
                    .collect();
                // The same conversations under the person's name aren't listed twice.
                out.retain(|c| !rows.iter().any(|r| r.event == c.event));
                if rows.is_empty() {
                    out.retain(|c| !search(c));
                    rows.push(row(Group::Answer, format!("Search mail for “{q}”"), Event::FindWith(q.to_owned())));
                }
                out.splice(0..0, rows);
            }
            Some(Shown::Failed) => {
                out.retain(|c| !search(c));
                out.insert(0, row(Group::Answer, format!("Search mail for “{q}”"), Event::FindWith(q.to_owned())));
            }
            None => {
                let ask = row(Group::Mail, format!("Ask “{q}”"), Event::Know(KnowEvent::Ask(q.to_owned())));
                if is_question(q) {
                    // Asking leads, with the menu's mail after it; Return asks.
                    let mail: Vec<Command> = out.iter().filter(|c| c.group == Group::Mail).cloned().collect();
                    out.retain(|c| c.group != Group::Mail);
                    out.splice(0..0, std::iter::once(ask).chain(mail));
                } else if q.split_whitespace().count() >= 3
                    && let Some(at) = out.iter().position(search)
                {
                    out.insert(at + 1, ask);
                }
            }
        }
        // Who's waiting on whom: two places in search's own words, found by their names and the
        // words a person might use for them; one whose name starts with what's typed leads.
        let lower = q.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        let mut lead: Vec<Command> = vec![];
        for (label, also, query) in [("Waiting on you", "unanswered reply owe answer", "is:unanswered"), ("Waiting on others", "waiting follow up reply sent", "is:waiting"), (crate::words::PROMISES, "promises promised owe said will do", "is:promised")] {
            let hay = format!("go to {} {also}", label.to_lowercase());
            if !words.iter().all(|w| hay.contains(w)) || out.iter().any(|c| c.label == label) {
                continue;
            }
            let place = row(Group::GoTo, label.to_owned(), Event::FindWith(query.to_owned()));
            if label.to_lowercase().starts_with(&lower) {
                lead.push(place);
            } else {
                // After the places whose names start so ("other": the Other tab first).
                let at = out.iter().position(|c| c.group == Group::GoTo && !c.label.to_lowercase().starts_with(&lower)).or_else(|| out.iter().rposition(|c| c.group == Group::GoTo).map(|i| i + 1)).unwrap_or(out.len());
                out.insert(at, place);
            }
        }
        // Leading, with the rest of Go to after them: one heading for the group.
        if !lead.is_empty() {
            let places: Vec<Command> = out.iter().filter(|c| c.group == Group::GoTo).cloned().collect();
            out.retain(|c| c.group != Group::GoTo);
            out.splice(0..0, lead.into_iter().chain(places));
        }
    }

    /// Ask the mail: the answer comes into the menu, which stays open. Have a search read, or put
    /// the brief away.
    pub(super) fn know_event(&mut self, e: KnowEvent, _now: f64) -> Effects {
        let fx = Effects::new();
        match e {
            KnowEvent::PutAway => {
                self.know.morning_gone = Some(self.clock().start_of_day(self.clock().now_ms));
                self.revs.list += 1;
            }
            KnowEvent::Interpret => {
                // Only words the rules can't read, of three or more, whose own results are in and
                // found nothing; once each; never where OpenCode is known not to read them.
                let Some(f) = self.finder() else { return fx };
                let q = f.query.trim().to_owned();
                let current = !f.answered.is_empty() && f.answered == super::find::engine_text(&f.query) && f.hits.is_empty();
                let done = self.know.interpreted.as_ref().is_some_and(|(t, _)| *t == q) || self.know.interpreting.as_ref().is_some_and(|(t, _)| *t == q);
                if !current || done || q.contains(':') || q.split_whitespace().count() < 3 || self.natural_read(&q).is_some() || self.opencode_writes() == Some(false) {
                    return fx;
                }
                // The quiet line only where a model is known to be reading; an earlier reading
                // still out isn't waited for (its answer keeps its own words).
                self.know.interpreting = Some((q.clone(), self.opencode_writes() == Some(true)));
                self.know.read = Slot { want: Some(Request::Interpret { text: q }), busy: false };
            }
            KnowEvent::Ask(q) => {
                let q = q.trim().to_owned();
                if q.is_empty() || self.know.question.as_deref() == Some(q.as_str()) && !self.know.failed {
                    return fx;
                }
                // A new question: what was asked before is let go (its late answers are dropped),
                // and its writing, if any, isn't waited for.
                self.know.question = Some(q.clone());
                self.know.asked = None;
                self.know.writing = false;
                self.know.failed = false;
                self.know.write = Slot::default();
                self.know.ask.want = Some(Request::Ask { question: q });
            }
        }
        fx
    }

    /// The morning brief, while it's the morning, an inbox's split is on screen and it hasn't
    /// been put away today; and only when it has something to say. It agrees with the list: of
    /// the place's account alone (an account's inbox), without what was done or read here since
    /// it was read, and nothing over an emptied list.
    pub fn morning(&self) -> Option<Morning> {
        let m = self.know.morning.as_ref().filter(|_| self.morning_now())?;
        if self.ready() && self.list.is_empty() {
            return None;
        }
        let account = match self.band_scope() {
            inbox_core::MailScope::Mailbox(id) => self.dir.mailbox(id).map(|b| b.account.clone()).filter(|a| !a.is_empty()),
            _ => None,
        };
        let here = |n: &Named| account.as_ref().is_none_or(|a| n.key.account == *a);
        // Named before it was done here and back in the list (Undo): named again at once, though
        // the reading since was asked while it was gone.
        let with_back = |v: &[Named], total: usize, waiting: bool| {
            let mut v = v.to_vec();
            let mut total = total;
            for d in self.know.named_done.iter().filter(|d| d.waiting == waiting) {
                if !v.iter().any(|n| n.key == d.named.key) && self.list.position(&Item::Thread(d.named.key.clone())).is_some() {
                    v.insert(d.at.min(v.len()), d.named.clone());
                    total += 1;
                }
            }
            (v, total)
        };
        let (overnight_all, overnight_all_total) = with_back(&m.overnight, m.overnight_total, false);
        let (waiting_all, waiting_all_total) = with_back(&m.waiting, m.waiting_total, true);
        // Done here since it was read (and not back in the list, as Undo brings it).
        let taken = |n: &Named| self.list.removed.contains(&n.key) || (self.know.done.iter().any(|(k, _)| *k == n.key) && self.list.position(&Item::Thread(n.key.clone())).is_none());
        let read = |n: &Named| self.list.summary(&n.key).is_some_and(|s| !s.facts.unread);
        // What's left of a list and how many in all: the engine's count less those let go, or
        // under one account, those left of the 50 newest the engine names (every account's: an
        // account whose mail is all older than those counts short).
        let left = |v: &[Named], total: usize, keep: &dyn Fn(&Named) -> bool| {
            let kept: Vec<Named> = v.iter().filter(|n| keep(n)).cloned().collect();
            let total = if account.is_some() { kept.len() } else { total.saturating_sub(v.len() - kept.len()) };
            (kept, total)
        };
        let (overnight, overnight_total) = left(&overnight_all, overnight_all_total, &|n| here(n) && !taken(n) && !read(n));
        let (waiting, waiting_total) = left(&waiting_all, waiting_all_total, &|n| here(n) && !taken(n));
        let m = Morning { overnight, overnight_total, today: m.today.iter().filter(|n| here(n)).cloned().collect(), back: m.back.iter().filter(|n| here(n)).cloned().collect(), waiting, waiting_total };
        (m.overnight_total > 0 || !m.today.is_empty() || !m.back.is_empty() || m.waiting_total > 0).then_some(m)
    }

    /// A conversation done here (Done, Delete, a move out): the brief stops naming it now.
    pub(super) fn brief_done(&mut self, key: Key) {
        if self.morning().is_some() {
            self.know.left = Some(self.last_now);
        }
        if let Some(m) = &self.know.morning {
            let of = |v: &[Named], waiting: bool| v.iter().position(|n| n.key == key).map(|at| NamedDone { named: v[at].clone(), waiting, at, settled: false });
            let named: Vec<NamedDone> = [of(&m.overnight, false), of(&m.waiting, true)].into_iter().flatten().collect();
            self.know.named_done.retain(|d| d.named.key != key);
            self.know.named_done.extend(named);
            let over = self.know.named_done.len().saturating_sub(64);
            self.know.named_done.drain(..over);
        }
        self.know.done.push((key, self.list.revision));
        let over = self.know.done.len().saturating_sub(64);
        self.know.done.drain(..over);
    }

    /// A Done here took the brief's last name a moment ago: the brief fades with the row and its
    /// room closes with the row's, rather than going in the key's frame (acceptance N5).
    pub fn brief_leaving(&self) -> bool {
        self.know.left.is_some_and(|t| self.last_now - t < BRIEF_LEAVES) && self.morning().is_none()
    }

    /// Whether the brief belongs on screen now.
    fn morning_now(&self) -> bool {
        let clock = self.clock();
        let day = clock.start_of_day(clock.now_ms);
        let hour = (clock.now_ms - day) / 3_600_000;
        // Off unless the person turned it on (Settings › Inbox, or an agent's set_morning_brief).
        self.settings.morning_brief && (MORNING_FROM..MORNING_UNTIL).contains(&hour) && self.know.morning_gone != Some(day) && self.finder().is_none() && self.browse_place().is_none() && !self.sender_overlay() && self.splits_on_screen()
    }

    /// The next requests to send: each kind's latest, one of each out at a time; the brief when
    /// the day or the mail has changed since it was read.
    pub(super) fn know_request(&mut self) -> Vec<Req> {
        let mut out: Vec<Req> = [self.know.ask.take(), self.know.write.take(), self.know.read.take()].into_iter().flatten().map(Req::Know).collect();
        if self.know.morning_slot.busy {
            return out;
        }
        let clock = self.clock();
        let day = clock.start_of_day(clock.now_ms);
        // The mail's own revision, not the view's: read again only when mail changed.
        let at = (day, self.list.revision);
        if self.morning_now() && self.know.morning_at != Some(at) {
            if self.know.morning_at.is_some_and(|(d, _)| d != day) {
                self.know.named_done.clear();
            }
            // Back in the engine's own list (not only put back by Undo): this reading speaks for it.
            let settled: Vec<bool> = self.know.named_done.iter().map(|d| self.list.position(&Item::Thread(d.named.key.clone())).is_some() && !self.put_back.iter().any(|(p, _)| *p == d.named.key)).collect();
            for (d, s) in self.know.named_done.iter_mut().zip(settled) {
                d.settled |= s;
            }
            self.know.morning_at = Some(at);
            self.know.morning_slot.busy = true;
            out.push(Req::Know(Request::Morning { since_ms: day - LAST_NIGHT * 3_600_000 }));
        }
        out
    }

    /// A request that couldn't go: the current question's go again; a search's reading and the
    /// brief are asked again when next wanted.
    pub(super) fn know_unsent(&mut self, r: Request) {
        match r {
            Request::Ask { question } => {
                self.know.ask.busy = false;
                if self.know.question.as_ref() == Some(&question) {
                    self.know.ask.want.get_or_insert(Request::Ask { question });
                }
            }
            Request::Write { asked } => {
                if self.know.question.as_ref() == Some(&asked.question) {
                    self.know.write.busy = false;
                    self.know.write.want.get_or_insert(Request::Write { asked });
                }
            }
            Request::Interpret { text } => {
                if self.know.interpreting.as_ref().is_none_or(|(t, _)| *t == text) {
                    self.know.read.busy = false;
                    self.know.interpreting = None;
                }
            }
            Request::Morning { .. } => {
                self.know.morning_slot.busy = false;
                self.know.morning_at = None;
            }
            // promises.rs's and between.rs's own, and the service's (the app never asks which are tender).
            Request::Promises | Request::PromiseDone { .. } | Request::Between { .. } | Request::Tender { .. } => {}
        }
    }

    /// An answer. The mail's own shows at once; where a model can write it, that's asked for next
    /// and quiet lines hold the sentence's place until it comes, into the same rows. Answers to a
    /// question no longer asked are dropped.
    pub(super) fn know_answer(&mut self, r: Request, result: Result<Answer, Fault>) {
        match r {
            Request::Ask { question } => {
                self.know.ask.busy = false;
                if self.know.question.as_ref() != Some(&question) {
                    return;
                }
                match result {
                    Ok(Answer::Know(KnowAnswer::Asked(a))) => {
                        if !a.sources.is_empty() {
                            self.know.connected = Some(a.can_write);
                        }
                        if a.can_write {
                            self.know.writing = true;
                            self.know.write.want = Some(Request::Write { asked: a.clone() });
                        }
                        self.know.asked = Some(a);
                    }
                    _ => self.know.failed = true,
                }
            }
            Request::Write { asked } => {
                // A stale one's slot was let go when the new question came.
                if self.know.question.as_ref() != Some(&asked.question) {
                    return;
                }
                self.know.write.busy = false;
                self.know.writing = false;
                // The written sentence into the answer on screen: its rows stay as they are, its
                // citations found among them.
                if let Ok(Answer::Know(KnowAnswer::Asked(w))) = result
                    && w.written
                    && let Some(a) = &mut self.know.asked
                {
                    a.cites = w.cites.iter().filter_map(|&n| w.sources.get(n)).filter_map(|s| a.sources.iter().position(|x| x.row.key == s.row.key)).collect();
                    a.answer = w.answer;
                    a.written = true;
                }
            }
            Request::Interpret { text } => {
                if self.know.interpreting.as_ref().is_none_or(|(t, _)| *t == text) {
                    self.know.read.busy = false;
                    self.know.interpreting = None;
                }
                // Kept only for the words in the field (an earlier reading answering late is let go).
                let current = self.finder().is_some_and(|f| f.query.trim() == text);
                if let Ok(Answer::Know(KnowAnswer::Interpreted { text: t, query, read })) = result
                    && t == text
                {
                    self.know.connected = Some(read);
                    if current {
                        self.know.interpreted = Some((text, query));
                    }
                }
                self.revs.list += 1;
            }
            Request::Morning { .. } => {
                self.know.morning_slot.busy = false;
                // What was done before the list this reading was asked at is in it.
                if result.is_ok()
                    && let Some((_, at)) = self.know.morning_at
                {
                    self.know.done.retain(|(_, rev)| *rev >= at);
                    self.know.named_done.retain(|d| !d.settled);
                }
                if let Ok(Answer::Know(KnowAnswer::Morning(m))) = result
                    && self.know.morning.as_ref() != Some(&m)
                {
                    self.know.morning = Some(m);
                    self.revs.list += 1;
                }
            }
            // promises.rs's and between.rs's own, and the service's (the app never asks which are tender).
            Request::Promises | Request::PromiseDone { .. } | Request::Between { .. } | Request::Tender { .. } => {}
        }
    }
}
