//! The practice inbox: a few made-up messages cleared with the app's own keys, one suggested for
//! each. Any of Done, Remind me and Delete clears it (Star keeps it for the next key), there's no
//! wrong answer, and nothing here is anyone's mail.

use super::sim::{Body, Pose, STAGE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Done,
    Later,
    Star,
    Delete,
}

impl Move {
    pub const ALL: [Move; 4] = [Move::Done, Move::Later, Move::Star, Move::Delete];
    /// The command its key comes from (`inbox_core::keybindings`).
    pub fn command(self) -> &'static str {
        match self {
            Move::Done => "archive",
            Move::Later => "remind",
            Move::Star => "star",
            Move::Delete => "delete",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Move::Done => "Done",
            Move::Later => "Remind me",
            Move::Star => "Star",
            Move::Delete => "Delete",
        }
    }
    pub fn nth(self) -> usize {
        self as usize
    }
}

pub struct Mail {
    pub who: &'static str,
    pub subject: &'static str,
    pub line: &'static str,
    /// The key worth trying on it.
    pub hint: Move,
}

pub const DECK: [Mail; 5] = [
    Mail { who: "Northlane", subject: "Your weekly digest", line: "14 issues closed, 3 still open. Nothing needs you.", hint: Move::Done },
    Mail { who: "Dr. Okafor's office", subject: "Checkup on Thursday at 3:30", line: "Reply YES to confirm, or call us to move it.", hint: Move::Later },
    Mail { who: "Prize Dept.", subject: "You WON a cruise!!!", line: "Click in the next 9 minutes to claim your cabin.", hint: Move::Delete },
    Mail { who: "Mum", subject: "Flight details for the 28th", line: "Landing 6:40 pm. Can you pick us up?", hint: Move::Star },
    Mail { who: "Relay CI", subject: "All checks have passed", line: "main is green again.", hint: Move::Done },
];

pub const LETTER: (f32, f32) = (456.0, 120.0);
/// The top message's place.
pub const TOP: Pose = Pose::at(500.0, 302.0);
/// How long a message takes to fade as it goes.
pub const GOES: f64 = 0.24;

pub struct Leaving {
    pub n: usize,
    pub at: f64,
    pub body: Body,
}

pub struct Game {
    /// The message on top, and each one's place.
    pub top: usize,
    pub bodies: [Body; DECK.len()],
    pub starred: [Option<f64>; DECK.len()],
    pub leaving: Vec<Leaving>,
    /// When each key was last down.
    pub pressed: [f64; 4],
    pub began: Option<f64>,
    pub ended: Option<f64>,
    pub now: f64,
    /// Its end has been celebrated.
    pub cheered: bool,
}

/// The `depth`th message under the top one: each a little higher and smaller, as on every deck here.
fn place(depth: usize) -> Pose {
    super::under(TOP, depth, 14.0)
}

impl Game {
    pub fn new(now: f64) -> Game {
        let bodies = std::array::from_fn(|n| Body::new(Pose { y: STAGE.1 + 100.0 + 50.0 * n as f32, ..TOP }, place(n)));
        Game { top: 0, bodies, starred: [None; DECK.len()], leaving: Vec::new(), pressed: [f64::NEG_INFINITY; 4], began: None, ended: None, now, cheered: false }
    }

    pub fn over(&self) -> bool {
        self.ended.is_some()
    }
    #[cfg(test)]
    pub fn left(&self) -> usize {
        DECK.len() - self.top
    }
    /// Seconds since the first key.
    pub fn secs(&self) -> f64 {
        self.began.map_or(0.0, |b| self.ended.unwrap_or(self.now) - b)
    }
    /// The key to try on the top message: a starred one is done with next.
    pub fn hint(&self) -> Option<Move> {
        let m = DECK.get(self.top)?.hint;
        Some(if m == Move::Star && self.starred[self.top].is_some() { Move::Done } else { m })
    }

    pub fn tick(&mut self, now: f64) {
        self.now = now;
        self.leaving.retain(|l| now - l.at < GOES);
    }

    pub fn step(&mut self, dt: f32) {
        self.bodies[self.top..].iter_mut().chain(self.leaving.iter_mut().map(|l| &mut l.body)).for_each(|b| b.step(dt));
    }

    pub fn land(&mut self) {
        self.bodies.iter_mut().for_each(Body::land);
        self.leaving.clear();
    }

    /// `m` on the top message.
    pub fn play(&mut self, m: Move, now: f64) {
        self.pressed[m.nth()] = now;
        if self.over() || self.top >= DECK.len() {
            return;
        }
        self.began.get_or_insert(now);
        let n = self.top;
        let mut body = self.bodies[n];
        // Done goes off to the side, a reminder up and away, the bin is down.
        let (dx, dy, s) = match m {
            Move::Star => {
                self.starred[n] = self.starred[n].is_none().then_some(now);
                return;
            }
            Move::Done => (460.0, 0.0, 1.0),
            Move::Later => (160.0, -260.0, 0.8),
            Move::Delete => (0.0, 330.0, 0.94),
        };
        body.send(Pose { x: TOP.x + dx, y: TOP.y + dy, r: 0.0, s }, 15.0, 1.0);
        self.leaving.push(Leaving { n, at: now, body });
        self.top += 1;
        for (d, b) in self.bodies[self.top..].iter_mut().enumerate() {
            b.send(place(d), 14.0, 0.9);
        }
        if self.top == DECK.len() {
            self.ended = Some(now);
        }
    }
}
