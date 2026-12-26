//! What comes after the account is in, before the inbox: four quiet pages, one thing to look at on
//! each. The person's own mail comes in on a deck as it downloads, and can be picked up and thrown
//! (`Act::Pour`); an AI is picked, or not, and then sorts it one message at a time into the places
//! the app files it in (`Act::Sort`); a practice inbox is cleared with the app's keys
//! (`Act::Play`); and a small picture of the app shows what the last choices do (`Act::Yours`).
//!
//! The mail on the stage is read, never changed: the counts and the places are the
//! engine's own. The practice mail is made up and is the app's alone. Nothing reaches an AI
//! provider until "Turn on AI" is pressed and its key has answered. (One turned on in Settings sorts
//! too: the page says what the engine has set, always.) Every control on the last page is the setting
//! itself, and no key gets from here to the real inbox behind.
//!
//! Files: this one (state, the clock, what's pressed), `sim.rs` (what moves), `play.rs` (the
//! practice inbox), `view.rs` (what's drawn), `scenes.rs` (stills and rehearsals).

mod layouts;
mod open;
mod play;
pub mod scenes;
mod sim;
mod view;

pub use open::Open;
pub use view::page;

use std::collections::{HashSet, VecDeque};

use inbox_api::{AiConfigPatch, AiProviderId, Answer, Command, Fault, Key, KeySource, PresetId, Row, SidebarBucket, Summary, ViewQuery};
use inbox_core::{KeymapPreset, MailScope, Route, model::MailboxId};
use rune::{KeyEvent, Tx};

use crate::app::App;
use crate::host::Host as _;
use crate::backend::Pending;
use crate::mail::ai_state::AiReq;
use crate::parts::settings::{AiSettingsHost as _, validate_api_key};
use play::Game;
use sim::{Air, Body, Pose, STAGE, steps};

/// The window the stage is in.
pub const WINDOW: (f32, f32) = STAGE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Pour,
    Sort,
    Play,
    Yours,
}

impl Act {
    pub const ALL: [Act; 4] = [Act::Pour, Act::Sort, Act::Play, Act::Yours];
    pub fn nth(self) -> usize {
        self as usize
    }
}

/// A conversation as the stage shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Letter {
    pub key: Key,
    pub who: String,
    pub subject: String,
    pub place: SidebarBucket,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// On the deck, or on its way to it.
    Pile,
    /// In the hand.
    Held,
    /// On its way to the sorter, or being read in it since then.
    Gate(Option<f64>),
    /// Filed, since then.
    Filed(f64),
    /// Off the back of the deck, to make room.
    Under(f64),
}

#[derive(Clone, Debug)]
pub struct Card {
    pub id: u32,
    pub letter: Letter,
    pub body: Body,
    pub phase: Phase,
    /// When it came on the stage.
    pub born: f64,
}

pub const CARD: (f32, f32) = (268.0, 58.0);
/// How many the deck shows at once.
const DECK: usize = 4;
/// How many go through the sorter before the counts speak for the rest.
const SHOWN: usize = 24;
/// Mail read from each place at most: enough for the deck and the sorter.
const PAGE: usize = 40;
/// How long a card takes to fade as it leaves the deck.
pub const FADE: f64 = 0.3;
/// The ask after the four places': the inbox's tabs, for its count.
const TABS: usize = 4;
/// Between two reads of what's new while the mailbox downloads.
const ASK_GAP: f64 = 0.7;

/// Where a card stops to be read.
pub const GATE: Pose = Pose::at(476.0, 340.0);
/// Where the AI's logo stands: in the socket while it's picked, over the card it reads, and in the
/// middle once the stage has no more to show.
pub const SOCKET: Pose = Pose::at(500.0, 232.0);
const READS: Pose = Pose { s: 0.74, ..Pose::at(476.0, 246.0) };
/// The top of the deck while mail comes in, and while it's sorted.
const COMING: Pose = Pose { s: 1.5, ..Pose::at(500.0, 286.0) };
const SORTING: Pose = Pose { s: 0.9, ..Pose::at(172.0, 340.0) };
/// The places' middles, top to bottom as `SidebarBucket::ALL`.
pub fn tray(n: usize) -> Pose {
    Pose::at(822.0, 226.0 + n as f32 * 76.0)
}
pub const TRAY: (f32, f32) = (264.0, 60.0);

/// The place of a deck's `depth`th card, its top one at `top`: each a little higher and smaller.
fn under(top: Pose, depth: usize, up: f32) -> Pose {
    let d = depth as f32;
    Pose { y: top.y - up * d, s: top.s * (1.0 - 0.055 * d), ..top }
}

/// The AIs that can always be picked here. OpenCode has a tile beside them where it's on this Mac, and
/// a quiet line under them where it isn't.
pub const OFFERED: [AiProviderId; 5] = [AiProviderId::Gemini, AiProviderId::Anthropic, AiProviderId::OpenAi, AiProviderId::OpenRouter, AiProviderId::Ollama];

/// Whose the sorter is.
#[derive(Clone, Debug, PartialEq)]
pub enum Brain {
    /// Being picked: nothing sorts yet.
    Pick(Option<AiProviderId>),
    /// Its key is being kept, then tried, since then.
    Trying(AiProviderId, Try, f64),
    /// It didn't take: why.
    Refused(AiProviderId, String),
    /// Sorting since then: with this AI, or by the app's own rules.
    On(Option<AiProviderId>, f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Try {
    /// The key typed is being saved.
    Keeping,
    /// Another try is still running: this one's turn comes after it.
    Waiting,
    Asking,
    /// It answered: sorting with it is being turned on.
    Turning,
}

/// How long a provider has to answer before the stage says it didn't.
const ANSWER_IN: f64 = 25.0;

/// A button that went under a sheet, or is off once its key is gone, loses the keys a frame or two later.
const LOOKS: u8 = 3;

/// How long the keys must have been on a button that turns AI on, or starts something for it, before
/// Return or Space presses it: long enough to have seen where they are.
const SEEN: f64 = 0.5;

impl Brain {
    pub fn picked(&self) -> Option<AiProviderId> {
        match self {
            Brain::Pick(p) => *p,
            Brain::Trying(p, _, _) | Brain::Refused(p, _) => Some(*p),
            Brain::On(p, _) => *p,
        }
    }
    pub fn on(&self) -> bool {
        matches!(self, Brain::On(_, _))
    }
}

/// One of the app's places, as mail lands in it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    /// How many the engine has there.
    pub total: usize,
    /// How many landed here on the stage, and when the last did.
    pub landed: usize,
    pub at: f64,
}

pub struct Setup {
    pub act: Act,
    /// When this act began, and the time now (the app's clock).
    pub since: f64,
    pub now: f64,
    pub cards: Vec<Card>,
    /// Read and not on the stage yet, newest first.
    pub waiting: VecDeque<Letter>,
    seen: HashSet<Key>,
    ids: u32,
    next_card: f64,
    pub air: Air,
    /// The pointer on the stage, and the card in the hand with where it's held.
    pub pointer: Option<[f32; 2]>,
    pub hand: Option<(u32, [f32; 2])>,
    /// The number of messages shown: it runs up to how many are here.
    pub counted: f64,
    pub brain: Brain,
    pub places: [Place; 4],
    pub sorted: usize,
    /// The light behind the AI: it swells a little with each card.
    pub hum: f32,
    pub game: Game,
    /// The picked AI's logo: from its tile into the socket, and over the mail once it's on.
    pub plug: Body,
    pub toast: Body,
    /// A card has been thrown: the line that says so has done its work.
    pub thrown: bool,
    asked_at: f64,
    asked_for: Option<u64>,
    asks: [Option<u64>; 5],
    pub still: bool,
    /// A rehearsal (scenes), since then: the download and the AI are played, nothing is asked of
    /// either.
    pub rehearsal: Option<f64>,
    /// The count of keys saved when this one went to be saved, and what the engine said against it, or
    /// against anything else this page waits for.
    key_rev: u64,
    /// The keys are on the page: not as it opens, nor once a sheet over it has closed.
    has_keys: bool,
    /// A sheet has been over the page since it last had the keys.
    sheet: bool,
    /// It has just closed: how many more looks at whether the button it gave the keys back to is there.
    looks: u8,
    /// What shows that it has the keys, and since when, as looked at each frame (`setup_may_press`).
    keys_on: Option<(String, f64)>,
    /// Picked by a click, and whether a key is saved for it isn't known yet: with none, its field is next.
    clicked: Option<AiProviderId>,
    /// The app's own rules have sorted what's here, as far as the page can know: no AI was on at its first
    /// look, and none has been and gone since. None before that look.
    pub by_rules: Option<bool>,
    failed: Option<String>,
    /// When the AI's settings were last asked for, while they aren't known.
    asked_ai: f64,
    /// The AIs that have a tile: settled as the page opens, so none comes or goes under the pointer.
    pub offered: Vec<AiProviderId>,
    /// The rehearsal's OpenCode, and when it was last told to start.
    pub played: Open,
    pub played_at: f64,
}

impl Setup {
    pub fn new(now: f64) -> Setup {
        Setup {
            act: Act::Pour,
            since: now,
            now,
            cards: Vec::new(),
            waiting: VecDeque::new(),
            seen: HashSet::new(),
            ids: 0,
            next_card: now + 0.35,
            air: Air::default(),
            pointer: None,
            hand: None,
            counted: 0.0,
            brain: Brain::Pick(None),
            places: [Place::default(); 4],
            sorted: 0,
            hum: 0.0,
            game: Game::new(now),
            plug: Body::new(SOCKET, SOCKET),
            toast: Body::new(TOAST_AWAY, TOAST_AWAY),
            thrown: false,
            asked_at: f64::NEG_INFINITY,
            asked_for: None,
            asks: [None; 5],
            still: false,
            rehearsal: None,
            key_rev: 0,
            has_keys: false,
            sheet: false,
            looks: 0,
            keys_on: None,
            clicked: None,
            by_rules: None,
            failed: None,
            asked_ai: f64::NEG_INFINITY,
            offered: OFFERED.to_vec(),
            played: Open::Stopped,
            played_at: f64::NEG_INFINITY,
        }
    }

    /// The download and the AI are played from `now` on: nothing is asked of either.
    pub fn rehearse(&mut self, now: f64) {
        self.rehearsal = Some(now);
        self.offer(true);
    }

    fn offer(&mut self, opencode: bool) {
        self.offered = OFFERED.to_vec();
        if opencode {
            self.offered.push(AiProviderId::OpenCode);
        }
    }

    /// Mail read from the engine: new conversations wait their turn, and one already here takes
    /// what's been learned of it (its place) as long as it hasn't been filed.
    fn take(&mut self, place: usize, total: usize, rows: impl Iterator<Item = Letter>) {
        self.places[place].total = total;
        let mut fresh = Vec::new();
        for l in rows {
            if self.seen.insert(l.key.clone()) {
                fresh.push(l);
            } else if let Some(old) = self.cards.iter_mut().filter(|c| !matches!(c.phase, Phase::Filed(_) | Phase::Under(_))).map(|c| &mut c.letter).chain(&mut self.waiting).find(|o| o.key == l.key) {
                *old = l;
            }
        }
        // The four places' mail in turn, so the deck is a mix from its first card.
        for (n, l) in fresh.into_iter().enumerate() {
            let at = (n * (place + 1) + place).min(self.waiting.len());
            self.waiting.insert(at, l);
        }
    }

    /// The deck's top, or None while it's off the stage: an AI is being picked, and that's enough.
    fn deck(&self) -> Option<Pose> {
        match self.act {
            Act::Pour => Some(COMING),
            Act::Sort if self.brain.on() => Some(SORTING),
            Act::Sort | Act::Play | Act::Yours => None,
        }
    }

    /// Every card of the deck to its place on it: the last is the top one.
    fn stack(&mut self) {
        let Some(top) = self.deck() else { return };
        for (depth, c) in self.cards.iter_mut().rev().filter(|c| c.phase == Phase::Pile).enumerate() {
            c.body.home = under(top, depth, if self.act == Act::Pour { 17.0 } else { 11.0 });
        }
    }

    /// One more: on the top of the deck as mail comes in, at the back of it as mail is sorted.
    fn deal(&mut self, letter: Letter, now: f64) {
        let id = self.ids;
        self.ids += 1;
        let body = if self.act == Act::Pour { Body::new(Pose { y: COMING.y + 62.0, ..COMING }, COMING) } else { Body::new(under(SORTING, DECK, 11.0), SORTING) };
        let c = Card { id, letter, body, phase: Phase::Pile, born: now };
        if self.act == Act::Pour { self.cards.push(c) } else { self.cards.insert(0, c) }
    }

    /// One frame on.
    fn step(&mut self, now: f64) {
        let dt = (now - self.now).max(0.0) as f32;
        self.now = now;
        match self.act {
            Act::Pour => self.pour(now),
            Act::Sort => self.sort(now),
            Act::Play | Act::Yours => {}
        }
        self.stack();
        let (n, dt1) = steps(dt);
        for _ in 0..n {
            for c in &mut self.cards {
                if c.phase == Phase::Held {
                    let (Some((_, grab)), Some(p)) = (self.hand, self.pointer) else { continue };
                    c.body.home = Pose { x: p[0] - grab[0], y: p[1] - grab[1], r: (c.body.speed.x * 0.00014).clamp(-0.2, 0.2), s: c.body.home.s };
                }
                c.body.step(dt1);
            }
            self.toast.step(dt1);
            self.plug.step(dt1);
            self.game.step(dt1);
        }
        self.air.step(dt.min(0.1));
        self.hum *= (-dt * 4.0).exp();
        if self.still {
            self.cards.iter_mut().for_each(|c| c.body.land());
            self.toast.land();
            self.plug.land();
            self.game.land();
            self.air.motes.clear();
        }
        self.cards.retain(|c| match c.phase {
            Phase::Filed(at) => now - at < 0.8,
            Phase::Under(at) => now - at < FADE,
            Phase::Pile | Phase::Held | Phase::Gate(_) => true,
        });
    }

    fn pour(&mut self, now: f64) {
        // A card in the hand has the stage to itself.
        if now < self.next_card || self.hand.is_some() {
            return;
        }
        let Some(l) = self.waiting.pop_front() else { return };
        self.deal(l, now);
        // The deck fills, then one lands now and then for as long as it's looked at.
        self.next_card = now + if self.cards.len() < DECK { 0.24 } else { 1.15 };
        if self.cards.iter().filter(|c| c.phase == Phase::Pile).count() > DECK
            && let Some(c) = self.cards.iter_mut().find(|c| c.phase == Phase::Pile)
        {
            c.phase = Phase::Under(now);
            self.waiting.push_back(c.letter.clone());
        }
    }

    /// The seconds the `n`th card is read for: the first few are slower, to see what's going on.
    pub fn read_for(n: usize) -> f64 {
        if n < 3 { 0.85 } else { 0.5 }
    }

    /// Whether the last card the stage shows has gone.
    pub fn shown_all(&self) -> bool {
        // Nothing at all may just not have come in yet.
        let known = self.sorted > 0 || matches!(self.brain, Brain::On(_, since) if self.now - since > 2.5);
        known && !self.cards.iter().any(|c| !matches!(c.phase, Phase::Filed(_))) && (self.waiting.is_empty() || self.sorted >= SHOWN)
    }

    /// The place the card being read is going to, and how sure of it (0 to 1).
    pub fn aim(&self) -> Option<(usize, f32)> {
        self.cards.iter().find_map(|c| {
            let Phase::Gate(Some(at)) = c.phase else { return None };
            let read = ((self.now - at) / Setup::read_for(self.sorted)) as f32;
            Some((c.letter.place, ((read - 0.4) / 0.3).clamp(0.0, 1.0)))
        }).and_then(|(place, sure)| Some((SidebarBucket::ALL.iter().position(|b| *b == place)?, sure)))
    }

    fn sort(&mut self, now: f64) {
        let Brain::On(_, since) = self.brain else { return };
        // The deck is kept up from what's waiting.
        let here = self.cards.iter().filter(|c| matches!(c.phase, Phase::Pile | Phase::Held | Phase::Gate(_))).count();
        if now >= self.next_card && here < DECK && self.sorted + here < SHOWN
            && let Some(l) = self.waiting.pop_front()
        {
            self.deal(l, now);
            self.next_card = now + 0.12;
        }
        if now - since < 0.9 {
            return;
        }
        if let Some(c) = self.cards.iter_mut().find(|c| matches!(c.phase, Phase::Gate(_))) {
            let Phase::Gate(read) = c.phase else { return };
            match read {
                None if self.still || c.body.now.far(GATE) < 12.0 => {
                    c.phase = Phase::Gate(Some(now));
                    self.hum = 1.0;
                }
                Some(at) if now - at >= Setup::read_for(self.sorted) => {
                    let n = SidebarBucket::ALL.iter().position(|b| *b == c.letter.place).unwrap_or(0);
                    let slot = tray(n);
                    c.phase = Phase::Filed(now);
                    c.body.send(Pose { x: slot.x - 20.0, y: slot.y, r: 0.0, s: 0.62 }, 13.0, 1.0);
                    self.places[n].landed += 1;
                    self.places[n].at = now + 0.2;
                    self.sorted += 1;
                }
                _ => {}
            }
        } else if let Some(c) = self.cards.iter_mut().rev().find(|c| c.phase == Phase::Pile && c.body.now.x > 0.0) {
            c.phase = Phase::Gate(None);
            c.body.send(GATE, 13.0, 1.0);
            if self.plug.home == GATE {
                self.plug.send(READS, 12.0, 0.9);
            }
        } else if self.shown_all() && self.plug.home != GATE {
            // Nothing more to show: the AI waits for the next one.
            self.plug.send(GATE, 9.0, 0.9);
        }
    }

    /// A place's number: it runs up to what the engine has there as the stage's cards go by.
    pub fn count(&self, n: usize) -> usize {
        let left = if self.sorted >= SHOWN { 0 } else { self.waiting.len().min(SHOWN - self.sorted) + self.cards.iter().filter(|c| matches!(c.phase, Phase::Pile | Phase::Held | Phase::Gate(_))).count() };
        let done = self.sorted as f64 / (self.sorted + left).max(1) as f64;
        let p = self.places[n];
        if p.landed == 0 && left > 0 { 0 } else { p.landed.max((p.total as f64 * done * done).round() as usize) }
    }

    fn enter(&mut self, act: Act, now: f64) {
        self.act = act;
        self.since = now;
        self.hand = None;
        self.next_card = now;
        for c in &mut self.cards {
            if c.phase == Phase::Held {
                c.phase = Phase::Pile;
            }
        }
        match act {
            Act::Pour => self.cards.iter_mut().filter(|c| c.phase == Phase::Pile).for_each(|c| c.body.send(COMING, 10.0, 0.95)),
            Act::Sort if self.brain.on() => {}
            Act::Sort => self.off(),
            Act::Play | Act::Yours => {
                self.off();
                if act == Act::Play {
                    self.game = Game::new(now);
                }
            }
        }
        if act != Act::Yours {
            self.toast.send(TOAST_AWAY, 20.0, 1.0);
        }
    }

    /// The deck goes off to the side, and its mail waits for the next time it's up.
    fn off(&mut self) {
        for c in self.cards.iter_mut().filter(|c| matches!(c.phase, Phase::Pile | Phase::Gate(_))) {
            c.phase = Phase::Under(self.now);
            c.body.send(Pose { x: c.body.now.x - 160.0, ..c.body.now }, 8.0, 1.0);
            self.waiting.push_front(c.letter.clone());
        }
    }

    /// The card under a point, the top one first.
    fn card_at(&self, p: [f32; 2]) -> Option<usize> {
        self.cards.iter().rposition(|c| {
            let (dx, dy) = (p[0] - c.body.now.x, p[1] - c.body.now.y);
            let (sin, cos) = (-c.body.now.r).sin_cos();
            let (x, y) = (dx * cos - dy * sin, dx * sin + dy * cos);
            c.phase == Phase::Pile && x.abs() <= CARD.0 / 2.0 * c.body.now.s && y.abs() <= CARD.1 / 2.0 * c.body.now.s
        })
    }

    pub fn grab(&mut self, p: [f32; 2]) -> bool {
        self.pointer = Some(p);
        let Some(n) = self.card_at(p) else { return false };
        // In the hand it's over the others.
        let mut c = self.cards.remove(n);
        c.phase = Phase::Held;
        c.body.send(Pose { s: c.body.home.s * 1.03, ..c.body.now }, 42.0, 0.9);
        self.hand = Some((c.id, [p[0] - c.body.now.x, p[1] - c.body.now.y]));
        self.cards.push(c);
        true
    }

    /// Let go: it flies on the way it was going, and comes back to the top of the deck.
    pub fn let_go(&mut self) {
        let Some((id, _)) = self.hand.take() else { return };
        self.thrown = true;
        self.next_card = self.now + 1.4;
        if let Some(c) = self.cards.iter_mut().find(|c| c.id == id) {
            c.phase = Phase::Pile;
            c.body.pull = 8.0;
            c.body.hold = 0.72;
        }
    }
}

/// The picture's notification, off its edge and on it.
pub const TOAST_AWAY: Pose = Pose::at(660.0, 48.0);
pub const TOAST_HOME: Pose = Pose::at(397.0, 48.0);

fn letter(s: &Summary, place: SidebarBucket) -> Letter {
    let t = s.triage.as_ref();
    let subject = if s.facts.subject.trim().is_empty() { s.facts.preview.trim() } else { s.facts.subject.trim() };
    Letter {
        key: s.key.clone(),
        who: crate::parts::rows::who(s).0,
        subject: subject.to_owned(),
        place: t.map_or(place, |t| t.bucket),
    }
}

/// Whether `p` can be turned on now: it needs no key, one is typed, or one is kept already. OpenCode:
/// it's connected and has a model to sort with.
pub fn ready(s: &App, p: AiProviderId) -> bool {
    if p == AiProviderId::OpenCode {
        return s.onboard.setup.as_ref().is_some_and(|x| matches!(open::open(s, x), Open::On { .. }) && open::sorter(s, x).is_some());
    }
    !p.needs_key() || !s.mail.ai_key_input.text.trim().is_empty() || kept(s, p)
}

/// What the AI picked needs next, where there's something to press: its key's field, a button of
/// OpenCode's, or "Turn on AI".
fn next_step(s: &App, x: &Setup) -> Option<&'static str> {
    if matches!(x.brain, Brain::On(..) | Brain::Trying(..)) {
        return None;
    }
    match x.brain.picked()? {
        AiProviderId::OpenCode => open::buttons(s, x).last().copied(),
        p if p.needs_key() => Some("setup-ai-key"),
        _ => Some("setup-turn-on"),
    }
}

/// The keys are in the key's field (the page's only one; the field's own key is its part's).
fn on_the_key(tx: &Tx) -> bool {
    tx.focused().is_some_and(|k| k.contains("setup-ai-key") || k.rsplit('/').next() == Some("input"))
}

/// What has the keys, where it shows: by its ring, or the caret in the key's field.
fn shows_keys(tx: &Tx) -> Option<&str> {
    tx.focused().filter(|_| tx.focus_visible() || on_the_key(tx))
}

/// A key for `p` is on this Mac already.
pub fn kept(s: &App, p: AiProviderId) -> bool {
    s.mail.ai.config.as_ref().is_some_and(|c| c.provider == p && c.key_source != KeySource::None)
}

/// How long "Not now" waits for settings that don't come.
const SETTINGS_IN: f64 = 6.0;

/// What the engine has set for AI is known, so a choice can be made about it.
pub fn known(s: &App, x: &Setup) -> bool {
    x.rehearsal.is_some() || s.mail.ai.config.is_some()
}

/// "Not now" can be pressed: nobody is kept here by settings that never come.
pub fn may_go_on(s: &App, x: &Setup) -> bool {
    known(s, x) || x.now - x.since > SETTINGS_IN
}

impl App {
    /// What a press on the stage's controls does. `now` is the app's clock as the last tick had it.
    pub(crate) fn setup_go(&mut self, act: Act, tx: &mut Tx) {
        let Some(x) = &self.onboard.setup else { return };
        let opencode = x.rehearsal.is_some() || open::open(self, x).here();
        let Some(x) = &mut self.onboard.setup else { return };
        let now = x.now;
        x.enter(act, now);
        if act == Act::Sort && matches!(x.brain, Brain::Pick(None)) {
            x.offer(opencode);
        }
        if act == Act::Yours {
            let shown = self.mac().prefs.notify != crate::native::Notify::Off;
            self.setup_toast(shown, tx);
        }
        self.setup_focus(tx);
        self.setup_changed(tx);
    }

    /// The keys to the act's own button, so Return goes on; the practice inbox takes keys itself.
    pub(crate) fn setup_focus(&self, tx: &mut Tx) {
        // A sheet over the page has them, and gives them back as it closes (`setup_tick`).
        if *self.mail.overlay() != crate::mail::Overlay::None {
            return;
        }
        let picked = self.onboard.setup.as_ref().and_then(|x| x.brain.picked());
        let key = match self.onboard.setup.as_ref().map(|x| (x.act, x.brain.on())) {
            Some((Act::Play, _)) if self.onboard.setup.as_ref().is_some_and(|x| x.game.over()) => "setup-next-play",
            Some((Act::Pour, _)) => "setup-next-pour",
            // Its tile (on another's, Return would pick that one instead), or nowhere where it has none.
            Some((Act::Sort, false)) if picked.is_some_and(|p| self.onboard.setup.as_ref().is_some_and(|x| !x.offered.contains(&p))) => {
                tx.blur();
                return;
            }
            Some((Act::Sort, false)) => &format!("setup-ai-{}", picked.unwrap_or(AiProviderId::Gemini).slug()),
            Some((Act::Sort, true)) => "setup-next-sort",
            Some((Act::Yours, _)) => "setup-next-yours",
            Some((Act::Play, _)) | None => {
                tx.blur();
                return;
            }
        };
        tx.focus_when_shown(key, false);
    }

    /// Return on the AI that's picked already: the keys go to what it needs next, and it shows. That
    /// presses nothing.
    pub(crate) fn setup_next(&self, tx: &mut Tx) {
        if let Some(step) = self.onboard.setup.as_ref().and_then(|x| next_step(self, x)) {
            tx.focus_when_shown(step, true);
        }
    }

    /// Whether a press may turn AI on, or start something for it. The pointer's may. A key's only on a
    /// button that has shown for a moment that it has the keys: one Return too many, or one meant for what
    /// was there before, does nothing but show it, and the moment begins again.
    pub(crate) fn setup_may_press(&mut self, tx: &mut Tx) -> bool {
        let Some(x) = &mut self.onboard.setup else { return false };
        if !tx.by_keys() {
            return true;
        }
        let now = x.now;
        if let Some((_, since)) = x.keys_on.as_mut().filter(|(k, _)| shows_keys(tx) == Some(k.as_str())) {
            return now - std::mem::replace(since, now) >= SEEN && !tx.key_repeat();
        }
        if let Some(k) = tx.focused().filter(|_| shows_keys(tx).is_none()).map(str::to_owned) {
            tx.focus(k, true);
        }
        false
    }

    /// A click on an AI that needs a key goes to its field, to paste it, once it's known that none is
    /// saved: with one, Return there would turn it on.
    fn setup_after_click(&mut self, tx: &mut Tx) {
        let Some(x) = &mut self.onboard.setup else { return };
        let Some(p) = x.clicked else { return };
        // Gone on to something else, the person isn't fetched back by the answer.
        let elsewhere = tx.focused().is_some_and(|k| k != format!("setup-ai-{}", p.slug())) || *self.mail.overlay() != crate::mail::Overlay::None;
        if elsewhere || x.act != Act::Sort || !matches!(x.brain, Brain::Pick(Some(q)) if q == p) {
            x.clicked = None;
            return;
        }
        let known = x.rehearsal.is_some() || !self.mail.ai.saving_config && self.mail.ai.config.as_ref().is_some_and(|c| c.provider == p);
        if !known {
            return;
        }
        x.clicked = None;
        if !kept(self, p) {
            tx.focus_when_shown("setup-ai-key", false);
        }
    }

    /// A button that had the keys and goes, as OpenCode is found, started and connected or an AI is asked,
    /// leaves them on the AI's tile: never on the button that comes in its place, nor on "Not now", where
    /// the window would hand them.
    fn setup_keep_off(&self, tx: &mut Tx) {
        // (A sheet over the page has buttons and fields of its own.)
        if *self.mail.overlay() != crate::mail::Overlay::None {
            return;
        }
        let Some(x) = self.onboard.setup.as_ref().filter(|x| x.act == Act::Sort && !x.brain.on()) else { return };
        let opencode = x.brain.picked() == Some(AiProviderId::OpenCode);
        // With nothing picked any more (another AI chosen over the page) all of them go, and the key's field too.
        let none = x.brain.picked().is_none();
        let gone = tx.focused().is_some_and(|k| (k.starts_with("setup-open-") || k == "setup-turn-on") && (none || matches!(x.brain, Brain::Trying(..)) || opencode && !open::buttons(self, x).contains(&k))) || none && on_the_key(tx);
        if gone {
            match x.brain.picked().filter(|p| x.offered.contains(p)) {
                // (Shown there as it was on the button.)
                Some(p) => tx.focus_when_shown(format!("setup-ai-{}", p.slug()), tx.focus_visible()),
                None => tx.blur(),
            }
        }
    }

    fn setup_changed(&mut self, tx: &mut Tx) {
        self.accounts.revision += 1;
        tx.animated();
    }

    /// The page says what the engine has set, whoever set it: an AI turned on in Settings over it, or
    /// before the setup was closed, sorts, and is never spoken of as off; one turned off there is asked
    /// about again. "No AI" is an answer: the page says so, and Return goes on.
    fn setup_follow(&mut self, now: f64, tx: &mut Tx) {
        let Some(x) = &mut self.onboard.setup else { return };
        if x.rehearsal.is_some() || self.mail.ai.saving_config {
            return;
        }
        let Some(c) = &self.mail.ai.config else {
            if now - x.asked_ai > 1.0 {
                x.asked_ai = now;
                self.ai_ask(AiReq::ConfigGet, tx);
            }
            return;
        };
        let (on, off) = (c.auto_triage.then_some(c.provider), c.off);
        // What's chosen in Settings over the page is the last word, "No AI" (below) or another one: the page's pick
        // goes at once, not only as it's turned on, and one being asked isn't turned on by its answer. (A
        // pick made here is being saved until the settings have it, and isn't looked at before.)
        let dropped = match &x.brain {
            Brain::Pick(Some(p)) | Brain::Refused(p, _) | Brain::Trying(p, _, _) => c.provider != *p,
            Brain::Pick(None) | Brain::On(_, _) => false,
        };
        let been = matches!(x.brain, Brain::On(Some(_), _)) && on.is_none() || on.is_some_and(|p| p != AiProviderId::OpenCode);
        x.by_rules = Some(!been && x.by_rules.unwrap_or(on.is_none()));
        match (&x.brain, on) {
            (Brain::On(was, _), Some(p)) if *was == Some(p) => {}
            (_, Some(p)) => {
                self.setup_begin(Some(p), tx);
                if p == AiProviderId::OpenCode {
                    // What its model is asked about is in its list of them.
                    self.ai_ask(AiReq::FetchModels { provider: p, force_refresh: false }, tx);
                }
            }
            (Brain::On(Some(_), _) | Brain::Pick(_) | Brain::Refused(_, _) | Brain::Trying(_, _, _), None) if off => {
                (x.clicked, x.failed) = (None, None);
                self.setup_begin(None, tx);
            }
            (Brain::On(Some(_), _), None) => {
                x.brain = Brain::Pick(None);
                x.enter(x.act, now);
                self.setup_focus(tx);
                self.setup_changed(tx);
            }
            (_, None) if dropped => {
                x.brain = Brain::Pick(None);
                (x.clicked, x.failed) = (None, None);
                self.setup_changed(tx);
            }
            (Brain::On(None, _) | Brain::Pick(_) | Brain::Refused(_, _) | Brain::Trying(_, _, _), None) => {}
        }
    }

    pub(crate) fn setup_pick(&mut self, p: AiProviderId, tx: &mut Tx) {
        if !self.onboard.setup.as_ref().is_some_and(|x| known(self, x)) {
            return;
        }
        let Some(x) = &mut self.onboard.setup else { return };
        if x.brain.on() || matches!(x.brain, Brain::Trying(_, _, _)) {
            return;
        }
        if x.brain.picked() == Some(p) && tx.by_keys() {
            self.setup_next(tx);
            return;
        }
        x.clicked = (p.needs_key() && !tx.by_keys()).then_some(p);
        if matches!(&x.brain, Brain::Pick(Some(was)) if *was == p) {
            return;
        }
        if x.brain.picked() != Some(p) {
            // A key typed for one is never another's.
            self.mail.ai_key_input = rune::TextEdit::new("").secure();
        }
        x.brain = Brain::Pick(Some(p));
        x.hum = 0.6;
        // Off its tile and into the socket.
        x.plug.now = x.offered.iter().position(|a| *a == p).map_or(view::QUIET, |n| view::tile(n, x.offered.len())).scaled(0.3);
        x.plug.send(SOCKET, 14.0, 0.8);
        if x.rehearsal.is_none() {
            // Which provider, so its kept key (or none) is known. Sorting is off until it's turned on
            // here, said each time: with it on, choosing another would send that one the recent mail.
            self.ai_ask(AiReq::ConfigSet(AiConfigPatch { provider: Some(p), auto_triage: Some(false), ..AiConfigPatch::default() }), tx);
            if p == AiProviderId::OpenCode {
                // How it stands now, and its models where it's connected already.
                self.send(crate::mail::Event::OpenCodeLook, tx);
                self.ai_ask(AiReq::FetchModels { provider: p, force_refresh: false }, tx);
            }
        }
        // The keys stay on its tile. The quiet line for one without a tile goes as it's picked.
        if self.onboard.setup.as_ref().is_some_and(|x| !x.offered.contains(&p)) {
            tx.blur();
        }
        self.setup_changed(tx);
    }

    /// "Turn on AI": the key is saved, then tried, and only one that answers turns sorting on.
    pub(crate) fn setup_turn_on(&mut self, tx: &mut Tx) {
        let Some(p) = self.onboard.setup.as_ref().filter(|x| known(self, x) && !x.brain.on() && !matches!(x.brain, Brain::Trying(_, _, _))).and_then(|x| x.brain.picked()) else { return };
        // (A key being saved from Settings: its answer would pass for this one's.)
        if !ready(self, p) || self.mail.ai.saving_key {
            return;
        }
        let typed = p.needs_key() && !self.mail.ai_key_input.text.trim().is_empty();
        let key = if typed { Some(validate_api_key(&self.mail.ai_key_input.text)) } else { None };
        let saved = self.mail.ai.key_saved_rev;
        let Some(x) = &mut self.onboard.setup else { return };
        let now = x.now;
        x.failed = None;
        match key {
            Some(Err(why)) => x.brain = Brain::Refused(p, why.to_owned()),
            Some(Ok(key)) => {
                x.brain = Brain::Trying(p, Try::Keeping, now);
                x.key_rev = saved;
                if x.rehearsal.is_none() {
                    self.ai_ask(AiReq::KeySet { provider: p, key: zeroize::Zeroizing::new(key) }, tx);
                }
            }
            // Connecting to it was its answer; a try of its writing model would refuse one that only sorts.
            None if p == AiProviderId::OpenCode => self.setup_start(p, tx),
            None => x.brain = Brain::Trying(p, Try::Waiting, now),
        }
        self.setup_keep_off(tx);
        self.setup_changed(tx);
    }

    /// The model OpenCode sorts with. (The list's own entries for older and other models are Settings'.)
    pub(crate) fn setup_model(&mut self, model: String, tx: &mut Tx) {
        if AiProviderId::OpenCode.model_matches(&model) {
            self.ai_ask(AiReq::ConfigSet(AiConfigPatch { triage_model: Some(model), ..AiConfigPatch::default() }), tx);
        }
        self.setup_changed(tx);
    }

    /// A press on OpenCode's next step: Settings' own event, or the rehearsal's answer to it.
    pub(crate) fn setup_open(&mut self, event: crate::mail::Event, tx: &mut Tx) {
        use crate::mail::Event;
        let Some(x) = &mut self.onboard.setup else { return };
        if x.rehearsal.is_none() {
            self.send(event, tx);
        } else if matches!(event, Event::OpenCodeStart | Event::OpenCodeConnect) {
            x.played = if event == Event::OpenCodeStart { Open::Starting } else { Open::Connecting };
            x.played_at = x.now;
        }
        // The button pressed can be gone with this very change.
        self.setup_keep_off(tx);
        self.setup_changed(tx);
    }

    /// "Not now": the app's own rules sort, and no AI is asked. Said to the engine too, whatever it had:
    /// the page says that nothing is sent. (It isn't Settings' "No AI": no such choice was made.)
    pub(crate) fn setup_no_ai(&mut self, tx: &mut Tx) {
        let Some(x) = self.onboard.setup.as_ref().filter(|x| may_go_on(self, x)) else { return };
        if x.rehearsal.is_none() {
            self.ai_ask(AiReq::ConfigSet(AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() }), tx);
        }
        self.setup_begin(None, tx);
    }

    /// Sorting with `p` is turned on. The page says so once the engine has it (`setup_follow`).
    fn setup_start(&mut self, p: AiProviderId, tx: &mut Tx) {
        let Some(x) = &mut self.onboard.setup else { return };
        if x.rehearsal.is_some() {
            // As the engine would answer, so the inbox after it says the same.
            x.by_rules = Some(true);
            let c = self.mail.ai.config.get_or_insert_default();
            (c.auto_triage, c.provider) = (true, p);
            self.setup_begin(Some(p), tx);
            return;
        }
        x.brain = Brain::Trying(p, Try::Turning, x.now);
        x.failed = None;
        self.ai_ask(AiReq::ConfigSet(AiConfigPatch { provider: Some(p), auto_triage: Some(true), from_now: p == AiProviderId::OpenCode, ..AiConfigPatch::default() }), tx);
        self.setup_changed(tx);
    }

    /// The mail begins to be sorted on the stage: by `p`, or by the app's own rules.
    fn setup_begin(&mut self, p: Option<AiProviderId>, tx: &mut Tx) {
        let Some(x) = &mut self.onboard.setup else { return };
        x.brain = Brain::On(p, x.now);
        x.next_card = x.now + 0.35;
        x.plug.send(READS, 9.0, 0.9);
        x.hum = 1.0;
        self.setup_focus(tx);
        self.setup_changed(tx);
    }

    /// Something the page waits for was refused (a key not saved, a try, a setting): kept for it to say.
    /// Whether it was the page's to say.
    pub(crate) fn setup_refused(&mut self) -> bool {
        let Some(x) = self.onboard.setup.as_mut().filter(|x| x.rehearsal.is_none() && matches!(x.brain, Brain::Trying(_, _, _))) else { return false };
        x.failed = self.mail.ai.pending_fault_toast.take();
        true
    }

    /// The provider's answer, as it comes.
    fn setup_try(&mut self, now: f64, tx: &mut Tx) {
        let Some(x) = &self.onboard.setup else { return };
        let Brain::Trying(p, step, since) = x.brain else { return };
        if x.rehearsal.is_some() {
            if now - since > 0.9 {
                self.setup_start(p, tx);
            }
            return;
        }
        let ai = &self.mail.ai;
        let said = || x.failed.clone().unwrap_or_else(|| view::NO_ANSWER.to_owned());
        // The next step, or why there is none.
        let next = match step {
            Try::Keeping if ai.saving_key => None,
            // Only this very key: with an older one still kept, a try of that would have answered.
            Try::Keeping if ai.key_saved_rev != x.key_rev => Some(Ok(Try::Waiting)),
            Try::Keeping => Some(Err(view::NOT_SAVED.to_owned())),
            // (What's being saved can be "No AI": looked at first, in `setup_follow`. Nobody is asked before.)
            Try::Waiting if ai.saving_config => None,
            Try::Waiting => ai.testing.is_none().then_some(Ok(Try::Asking)),
            Try::Asking if ai.saving_config => None,
            Try::Asking => match &ai.test {
                Some(t) if t.provider == p => Some(if t.ok { Ok(Try::Turning) } else { Err(t.message.clone()) }),
                _ if ai.testing.is_none() => Some(Err(said())),
                _ => None,
            },
            // (Saved, `setup_follow` has gone on already.)
            Try::Turning if ai.saving_config => None,
            Try::Turning => Some(Err(said())),
        };
        let next = next.or_else(|| (now - since > ANSWER_IN).then(|| Err(view::NO_ANSWER.to_owned())));
        match next {
            None => {}
            Some(Ok(Try::Turning)) => self.setup_start(p, tx),
            Some(Ok(step)) => {
                if let Some(x) = &mut self.onboard.setup {
                    x.brain = Brain::Trying(p, step, now);
                    x.failed = None;
                }
                if step == Try::Asking {
                    self.ai_ask(AiReq::TestProvider { provider: p }, tx);
                }
            }
            Some(Err(why)) => {
                // The provider's words send people to Settings; here the key's own field is right there.
                let why = if why.starts_with("Invalid API key") { view::refused(p) } else { why };
                if let Some(x) = &mut self.onboard.setup {
                    x.brain = Brain::Refused(p, why);
                }
                self.setup_changed(tx);
            }
        }
    }

    /// Asks the engine what's in each place, while mail is on the stage and more is coming.
    fn setup_ask(&mut self, now: f64) {
        let latest = self.mail.revisions().list;
        let Some(x) = &self.onboard.setup else { return };
        if !matches!(x.act, Act::Pour | Act::Sort) || now - x.asked_at < ASK_GAP || x.asks.iter().any(Option::is_some) || (x.asked_for == Some(latest) && now - x.asked_at < 3.0) {
            return;
        }
        let mut asks = [None; 5];
        for (n, place) in SidebarBucket::ALL.into_iter().enumerate() {
            let scope = if place == SidebarBucket::Home { MailScope::Inboxes } else { MailScope::Mailbox(MailboxId::new(place.scope_str().to_owned())) };
            let query = ViewQuery { route: Route { scope, all: true, ..Route::default() }, limit: PAGE, passive: true, ..ViewQuery::new(PresetId::Column) };
            asks[n] = self.submit(Command::View(query), Pending::Setup(n));
        }
        // How many are the Inbox's own: every inbox's mail, asked for above, is the other places' too.
        let tabs = ViewQuery { route: Route { scope: MailScope::Inboxes, ..Route::default() }, limit: 1, passive: true, ..ViewQuery::new(PresetId::Splits) };
        asks[TABS] = self.submit(Command::View(tabs), Pending::Setup(TABS));
        if let Some(x) = &mut self.onboard.setup {
            x.asks = asks;
            x.asked_at = now;
            x.asked_for = Some(latest);
        }
    }

    pub(crate) fn setup_answer(&mut self, place: usize, id: u64, result: Result<Answer, Fault>) {
        let Some(x) = &mut self.onboard.setup else { return };
        if x.asks.get(place) != Some(&Some(id)) {
            return;
        }
        x.asks[place] = None;
        if let Ok(Answer::View(page)) = result {
            let many = |n: usize| if x.rehearsal.is_some() { scenes::many(n) } else { n };
            if place == TABS {
                x.places[0].total = many(page.sections.iter().map(|t| t.count.total).sum());
                return;
            }
            let rows = page.rows.iter().filter_map(|r| match r {
                Row::Thread(t) | Row::Member { row: t, .. } => Some(letter(t, SidebarBucket::ALL[place])),
                Row::Heading { .. } | Row::Stack(_) | Row::Sender(_) | Row::More { .. } => None,
            });
            let total = if place == 0 { x.places[0].total } else { many(page.count.total) };
            x.take(place, total, rows);
        }
    }

    /// Each frame while the stage is up.
    pub(crate) fn setup_tick(&mut self, now: f64, tx: &mut Tx) {
        if self.onboard.setup.is_none() {
            return;
        }
        let over = *self.mail.overlay() != crate::mail::Overlay::None;
        let Some(x) = &mut self.onboard.setup else { return };
        x.sheet |= over;
        if x.has_keys == over {
            x.has_keys = !over;
            if !over && std::mem::take(&mut x.sheet) {
                // The window gives them back to the button they were on.
                x.looks = LOOKS;
                if x.rehearsal.is_none() && !self.mail.ai_key_input.text.is_empty() {
                    // Settings has the same field: a key left in it there may be for another provider.
                    // (One being tried was taken from it already.)
                    self.mail.ai_key_input = rune::TextEdit::new("").secure();
                    self.setup_changed(tx);
                }
            } else if !over {
                self.setup_focus(tx);
            }
        } else if x.looks > 0 && !over {
            x.looks -= 1;
            if tx.focused().is_none() {
                x.looks = 0;
                self.setup_focus(tx);
            }
        }
        self.setup_ask(now);
        self.setup_follow(now, tx);
        self.setup_try(now, tx);
        self.setup_keep_off(tx);
        if let Some(x) = &mut self.onboard.setup
            && x.keys_on.as_ref().map(|(k, _)| k.as_str()) != shows_keys(tx)
        {
            x.keys_on = shows_keys(tx).map(|k| (k.to_owned(), now));
        }
        self.setup_after_click(tx);
        let still = crate::shell::turn::reduced() || self.mail.settings().reduce_motion;
        let here = view::download(self).0;
        let Some(x) = &mut self.onboard.setup else { return };
        x.still = still;
        if matches!(x.played, Open::Starting | Open::Connecting) && now - x.played_at > open::STARTS_IN {
            x.played = open::PLAYED_ON;
        }
        let goal = here as f64;
        let dt = (now - x.now).clamp(0.0, 0.1);
        x.counted = if still { goal } else { x.counted + (goal - x.counted) * (1.0 - (-dt * 3.2).exp()) };
        if (goal - x.counted).abs() < 0.6 {
            x.counted = goal;
        }
        x.step(now);
        x.game.tick(now);
        if x.game.over() && !x.game.cheered {
            x.game.cheered = true;
            if !x.still {
                x.air.confetti([500.0, 330.0]);
            }
            tx.focus_when_shown("setup-next-play", false);
            tx.animated();
        }
        tx.wake_after(std::time::Duration::from_secs_f64(1.0 / 120.0));
    }

    /// A key while the stage is up: whether it was taken, None where it's for what's over the stage.
    /// The practice inbox takes the app's own mail keys, and Return presses the button that has the
    /// keys. No other key gets past the stage to the real mail behind it, whatever is focused: Tab,
    /// Settings (⌘,) and the window's own chords are all there is besides.
    pub(crate) fn setup_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> Option<bool> {
        let x = self.onboard.setup.as_mut()?;
        // Settings can open over the stage, and sheets from there: their keys are their own.
        if *self.mail.overlay() != crate::mail::Overlay::None {
            return None;
        }
        if x.act == Act::Play
            && !tx.key_repeat()
            && let Some(hot) = crate::keys::hotkey(ev)
            && let Some(m) = play::Move::ALL.into_iter().find(|m| crate::keybindings::keys_for(m.command()).contains(&hot))
        {
            self.setup_play(m, tx);
            return Some(true);
        }
        let typing = on_the_key(tx);
        let picked = x.act == Act::Sort && !x.brain.on() && x.brain.picked().is_some();
        match &ev.key {
            rune::Key::Command(',') if !ev.mods.shift && !ev.mods.alt => None,
            // Not handled here, and nobody else's business either: the menu bar has them.
            rune::Key::Command('q' | 'w' | 'm' | 'h') | rune::Key::Tab => Some(false),
            // The window presses only on Space (`app/enter.rs`). One that nothing took comes back as a
            // letter, and stops here.
            rune::Key::Enter if !typing && !tx.key_repeat() && ev.mods == rune::Mods::default() && tx.focused().is_some() => {
                tx.send_key(KeyEvent { key: rune::Key::Text(" ".into()), mods: rune::Mods::default() });
                Some(true)
            }
            // Pressed before the page's button was there to have the keys (a key calls off waiting for it).
            rune::Key::Enter if !typing && tx.focused().is_none() => {
                if picked {
                    self.setup_next(tx);
                } else {
                    self.setup_focus(tx);
                }
                Some(true)
            }
            _ => Some(true),
        }
    }

    pub(crate) fn setup_play(&mut self, m: play::Move, tx: &mut Tx) {
        let Some(x) = &mut self.onboard.setup else { return };
        let now = x.now;
        x.game.play(m, now);
        self.setup_changed(tx);
    }

    /// The practice's keys, from Superhuman's to Gmail's and back: the app's own setting.
    pub(crate) fn setup_keys(&mut self, tx: &mut Tx) {
        let next = if crate::keybindings::current().preset == KeymapPreset::Gmail { KeymapPreset::Superhuman } else { KeymapPreset::Gmail };
        self.send(crate::mail::Event::SetKeymapPreset(next), tx);
        // The next key is the game's again.
        tx.blur();
        self.setup_changed(tx);
    }

    /// "Open inbox": the stage gives way to the app.
    pub(crate) fn setup_done(&mut self, tx: &mut Tx) {
        let Some(x) = self.onboard.setup.take() else { return };
        // A key typed and never used isn't left in the field for Settings to find.
        self.mail.ai_key_input = rune::TextEdit::new("").secure();
        self.onboard.scene = false;
        self.onboard.unfinished = false;
        self.save_panes();
        self.onboard_arrive(x.now, tx);
        self.focus_list_after_add();
    }

    /// The last page's notification comes again, to show the choice just made.
    pub(crate) fn setup_toast(&mut self, shown: bool, tx: &mut Tx) {
        if let Some(x) = &mut self.onboard.setup {
            if shown {
                x.toast.now = TOAST_AWAY;
                x.toast.send(TOAST_HOME, 11.0, 0.85);
            } else {
                x.toast.send(TOAST_AWAY, 13.0, 1.0);
            }
        }
        self.setup_changed(tx);
    }
}

#[cfg(test)]
mod tests;
