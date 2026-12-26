//! What moves on the setup's stage: bodies pulled to a place on a spring (so every change of mind
//! carries on from where a thing is, at the speed it has), and the confetti at the end of the
//! practice. Plain numbers in the stage's own points; nothing here draws or knows about mail.

/// The stage's size, in its own points: everything on it is placed in these.
pub const STAGE: (f32, f32) = (1000.0, 700.0);
/// The longest step taken at once: a slow frame is caught up in several, so a stiff spring holds.
const STEP: f32 = 1.0 / 240.0;
/// A window that was away comes back where it left off instead of racing through what it missed.
const CATCH_UP: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub x: f32,
    pub y: f32,
    /// Radians.
    pub r: f32,
    /// Scale.
    pub s: f32,
}

impl Pose {
    pub const fn at(x: f32, y: f32) -> Pose {
        Pose { x, y, r: 0.0, s: 1.0 }
    }
    pub const fn scaled(self, s: f32) -> Pose {
        Pose { s, ..self }
    }
    pub fn far(self, o: Pose) -> f32 {
        (self.x - o.x).hypot(self.y - o.y)
    }
}

/// A thing on the stage: where it is, how fast it's going, and the place it's pulled to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    pub now: Pose,
    pub speed: Pose,
    pub home: Pose,
    /// How hard it's pulled (radians a second) and how much it's held back (1 lands with no
    /// bounce).
    pub pull: f32,
    pub hold: f32,
}

const STILL: Pose = Pose { x: 0.0, y: 0.0, r: 0.0, s: 0.0 };
impl Body {
    pub fn new(now: Pose, home: Pose) -> Body {
        Body { now, speed: STILL, home, pull: 12.0, hold: 0.9 }
    }

    /// Off to a new place, from wherever it is.
    pub fn send(&mut self, home: Pose, pull: f32, hold: f32) {
        self.home = home;
        self.pull = pull;
        self.hold = hold;
    }

    /// `dt` seconds on.
    pub fn step(&mut self, dt: f32) {
        let k = self.pull * self.pull;
        let c = 2.0 * self.hold * self.pull;
        let one = |x: &mut f32, v: &mut f32, home: f32| {
            *v += (k * (home - *x) - c * *v) * dt;
            *x += *v * dt;
        };
        one(&mut self.now.x, &mut self.speed.x, self.home.x);
        one(&mut self.now.y, &mut self.speed.y, self.home.y);
        one(&mut self.now.r, &mut self.speed.r, self.home.r);
        one(&mut self.now.s, &mut self.speed.s, self.home.s);
    }

    /// There at once (Reduce Motion).
    pub fn land(&mut self) {
        self.now = self.home;
        self.speed = STILL;
    }
}

/// `dt` as steps short enough for the springs: how many, and how long each.
pub fn steps(dt: f32) -> (usize, f32) {
    let dt = dt.clamp(0.0, CATCH_UP);
    let n = (dt / STEP).ceil() as usize;
    (n, if n == 0 { 0.0 } else { dt / n as f32 })
}

/// A number from `a` to `b` that is always the same for `seed`: the same show every time.
pub fn rnd(seed: u32, a: f32, b: f32) -> f32 {
    let mut h = seed.wrapping_add(1).wrapping_mul(0x9E37_79B1);
    h ^= h >> 15;
    h = h.wrapping_mul(0x85EB_CA77);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 16;
    a + (b - a) * ((h >> 8) as f32 / 16_777_216.0)
}

/// A piece of the confetti that ends the practice, the stage's one flourish.
#[derive(Clone, Copy, Debug)]
pub struct Mote {
    /// Which of its colours.
    pub paper: u8,
    pub at: [f32; 2],
    pub v: [f32; 2],
    pub turn: f32,
    pub spin: f32,
    pub size: f32,
    /// Seconds since it came (below zero: it waits), and how many it has.
    pub age: f32,
    pub life: f32,
}

impl Mote {
    fn step(&mut self, dt: f32) {
        self.age += dt;
        if self.age < 0.0 {
            return;
        }
        let slow = (-2.6 * dt).exp();
        self.v = [self.v[0] * slow, self.v[1] * slow + 380.0 * dt];
        self.at = [self.at[0] + self.v[0] * dt, self.at[1] + self.v[1] * dt];
        self.turn += self.spin * dt;
    }
    /// 1 as it comes, 0 as it goes; None before and after.
    pub fn left(&self) -> Option<f32> {
        (self.age >= 0.0 && self.age < self.life).then(|| 1.0 - self.age / self.life)
    }
}

/// How many pieces: a handful, not a storm.
const CONFETTI: u8 = 36;

#[derive(Clone, Debug, Default)]
pub struct Air {
    pub motes: Vec<Mote>,
}

impl Air {
    pub fn step(&mut self, dt: f32) {
        for m in &mut self.motes {
            m.step(dt);
        }
        self.motes.retain(|m| m.age < m.life);
    }

    /// One soft burst from `at`, up and out.
    pub fn confetti(&mut self, at: [f32; 2]) {
        self.motes = (0..CONFETTI)
            .map(|n| {
                let roll = |k: u32, a: f32, b: f32| rnd(u32::from(n) * 8 + k + 900, a, b);
                let way = roll(0, -2.85, -0.29);
                let v = roll(1, 320.0, 980.0);
                Mote { paper: n % 5, at: [at[0] + roll(2, -150.0, 150.0), at[1]], v: [way.cos() * v, way.sin() * v], turn: roll(3, 0.0, 6.0), spin: roll(4, -5.0, 5.0), size: roll(5, 6.0, 9.0), age: -roll(6, 0.0, 0.08), life: roll(7, 1.4, 2.4) }
            })
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(b: &mut Body, secs: f32) {
        let mut left = secs;
        while left > 0.0 {
            let (n, dt) = steps(left.min(1.0 / 60.0));
            for _ in 0..n {
                b.step(dt);
            }
            left -= 1.0 / 60.0;
        }
    }

    #[test]
    fn a_body_gets_home_and_stays() {
        for (pull, hold) in [(13.0, 0.68), (26.0, 0.8), (34.0, 1.0)] {
            let mut b = Body::new(Pose { r: 2.0, s: 0.2, ..Pose::at(-300.0, -900.0) }, Pose::at(500.0, 300.0));
            b.pull = pull;
            b.hold = hold;
            run(&mut b, 2.0);
            assert!(b.now.far(b.home) < 0.5 && b.now.r.abs() < 0.01 && (b.now.s - 1.0).abs() < 0.01, "{b:?}");
        }
    }

    #[test]
    fn a_change_of_mind_carries_on_from_where_it_is() {
        let mut b = Body::new(Pose::at(0.0, 0.0), Pose::at(400.0, 0.0));
        run(&mut b, 0.12);
        let (at, speed) = (b.now, b.speed.x);
        assert!(speed > 100.0);
        b.send(Pose::at(0.0, 0.0), 13.0, 0.68);
        assert_eq!(b.now, at);
        b.step(1.0 / 240.0);
        assert!(b.now.x > at.x, "it's still going the way it was");
    }

    #[test]
    fn a_window_that_was_away_isnt_caught_up() {
        let (n, dt) = steps(3600.0);
        assert!(n as f32 * dt <= CATCH_UP + 1e-4);
        assert_eq!(steps(0.0), (0, 0.0));
    }

    #[test]
    fn the_confetti_goes() {
        let mut air = Air::default();
        air.confetti([500.0, 300.0]);
        assert!(!air.motes.is_empty());
        for _ in 0..180 {
            air.step(1.0 / 60.0);
        }
        assert!(air.motes.is_empty());
    }
}
