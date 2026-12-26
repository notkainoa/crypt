//! The coach in the first minutes: which basic key to teach next, on the person's own mail, and
//! how far through it they are. It holds the state only, no clock of its own (the app passes the
//! time in) and nothing drawn (parts::coach draws the bar): a press counts only when it is the
//! one the lesson asks for next, so the keys come in order, one at a time, and a finished lesson
//! stays HOLD_SECS, all its keys filled, before the next.

use crate::mail::Event;

/// Where the person is when a lesson would show or a key counts: the list, a conversation, or
/// writing (a reply at a conversation's foot or a new message).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    List,
    Reader,
    Writing,
}

/// One key of a lesson: what the bar shows as a keycap and what it reads from the person's
/// events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Down,
    Up,
    Open,
    Back,
    Done,
    Undo,
    Commands,
}

impl Press {
    /// Its keycap: "J", "K", "Return", "Esc", "E", "Z", "⌘K".
    pub fn cap(self) -> &'static str {
        match self {
            Press::Down => "J",
            Press::Up => "K",
            Press::Open => "Return",
            Press::Back => "Esc",
            Press::Done => "E",
            Press::Undo => "Z",
            Press::Commands => if crate::keys::mac() { "⌘K" } else { "Ctrl+K" },
        }
    }

    /// Whether the person's event, made at `at`, is this press: a step down by J, a step up by
    /// K, opening a conversation from the list by Return or a click, back to the list from a
    /// conversation by Esc (Esc in the list only puts the cursor away), marking it done by E
    /// (from the cursor or a row), undo by Z, and the command menu by ⌘K. Nothing else.
    pub fn is(self, e: &Event, at: Place) -> bool {
        match self {
            Press::Down => matches!(e, Event::Move(1)),
            Press::Up => matches!(e, Event::Move(-1)),
            Press::Open => at == Place::List && matches!(e, Event::OpenCursor | Event::Activate(_)),
            Press::Back => at == Place::Reader && matches!(e, Event::Back),
            Press::Done => matches!(e, Event::Archive | Event::ArchiveItem(_)),
            Press::Undo => matches!(e, Event::Undo),
            Press::Commands => matches!(e, Event::ToggleCommands),
        }
    }
}

/// One lesson: its sentence, the presses it asks for, in order, and where it means something
/// (where its keys do what it says).
pub struct Lesson {
    pub words: &'static str,
    pub presses: &'static [Press],
    pub at: &'static [Place],
}

const ANYWHERE: &[Place] = &[Place::List, Place::Reader];

/// The lessons, in order: moving, opening, going back, marking done and undoing it, and the
/// command menu. None while writing: the keys type there.
pub const LESSONS: [Lesson; 5] = [
    Lesson { words: crate::words::COACH_MOVE, presses: &[Press::Down, Press::Up], at: ANYWHERE },
    Lesson { words: crate::words::COACH_OPEN, presses: &[Press::Open], at: &[Place::List] },
    Lesson { words: crate::words::COACH_BACK, presses: &[Press::Back], at: &[Place::Reader] },
    Lesson { words: crate::words::COACH_DONE, presses: &[Press::Done, Press::Undo], at: ANYWHERE },
    Lesson { words: crate::words::COACH_COMMANDS, presses: &[Press::Commands], at: ANYWHERE },
];

/// How long a finished lesson stays (seconds), all its keys filled, before the next comes.
pub const HOLD_SECS: f64 = 0.2;

/// How long the closing line stays (seconds) before the bar goes.
pub const END_SECS: f64 = 4.0;

/// What the bar offers once the lessons are over. Neither is a must.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Email links open here.
    Links,
    /// The mail on the person's iPhone too (Settings › Your iPhone).
    Phone,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coach {
    /// The lesson it's on; LESSONS.len() once all are done (the closing line).
    pub lesson: usize,
    /// How many of that lesson's presses are done.
    pub pressed: usize,
    /// When the shown lesson's last press counted (the app's clock, seconds); the next lesson
    /// comes HOLD_SECS later.
    pub done_at: Option<f64>,
    /// When the closing line first showed (the app's clock, seconds).
    pub ended_at: Option<f64>,
    /// The closing line has gone and an offer shows in its place, one at a time; the app sets it.
    pub offering: Option<Offer>,
}

impl Coach {
    /// A new coach: the first lesson, nothing pressed, no closing line.
    pub fn new() -> Coach {
        Coach::default()
    }

    /// The lesson showing, None once all are done.
    pub fn current(&self) -> Option<&'static Lesson> {
        LESSONS.get(self.lesson)
    }

    /// All lessons done (the closing line shows).
    pub fn finished(&self) -> bool {
        self.lesson >= LESSONS.len()
    }

    /// An event the person caused at `now` (the app's clock, seconds), made at `at`: when it is
    /// the next press the lesson asks for, it counts. When it is a later lesson's first press
    /// (they opened a conversation by a click before trying K), they're past this one and the
    /// ones between: the coach goes on to that lesson with its first key done, never staying on
    /// a lesson they've gone beyond (fresh-install recording, 2026-12-02: "J moves down" stayed
    /// in the open conversation and the reply). A lesson's last press fills all its keys and holds
    /// it HOLD_SECS, the next lesson coming from `tick`, or from the next lesson's own press if
    /// that comes first. Any other event changes nothing. Returns whether anything changed.
    pub fn saw(&mut self, e: &Event, at: Place, now: f64) -> bool {
        // A finished lesson only waits to be seen: a press for the next one is quicker than that,
        // so it moves on now and the press counts.
        let was = self.clone();
        if self.done_at.is_some() && !self.advance(now) {
            return false;
        }
        if self.press(e, at, now) {
            return true;
        }
        *self = was;
        false
    }

    /// [`Coach::saw`]'s press against the lesson up now.
    fn press(&mut self, e: &Event, at: Place, now: f64) -> bool {
        let Some(lesson) = self.current() else { return false };
        if !lesson.presses.get(self.pressed).is_some_and(|p| p.is(e, at)) {
            let Some(later) = (self.lesson + 1..LESSONS.len()).find(|&n| LESSONS[n].presses[0].is(e, at)) else { return false };
            self.lesson = later;
            self.pressed = 0;
        }
        let lesson = &LESSONS[self.lesson];
        self.pressed += 1;
        if self.pressed == lesson.presses.len() {
            self.done_at = Some(now);
        }
        true
    }

    /// Whether the bar shows at `at`: the lesson's where its keys mean something, the closing
    /// line and the last card in the list or a conversation, and nothing while writing.
    pub fn shows_at(&self, at: Place) -> bool {
        match self.current().filter(|_| self.offering.is_none()) {
            Some(lesson) => lesson.at.contains(&at),
            None => at != Place::Writing,
        }
    }

    /// Moves on once a finished lesson has stayed HOLD_SECS: the next lesson, or the closing
    /// line, whose time starts now. Returns whether it moved.
    pub fn tick(&mut self, now: f64) -> bool {
        self.done_at.is_some_and(|at| now - at >= HOLD_SECS) && self.advance(now)
    }

    /// On to the next lesson, or the closing line.
    fn advance(&mut self, now: f64) -> bool {
        self.lesson += 1;
        self.pressed = 0;
        self.done_at = None;
        if self.finished() {
            self.ended_at = Some(now);
        }
        true
    }

    /// The closing line has stayed END_SECS: the bar goes.
    pub fn over(&self, now: f64) -> bool {
        self.ended_at.is_some_and(|at| now - at >= END_SECS)
    }
}
