//! How long to wait after a round that failed, or a listening connection (IDLE) that went.
//!
//! What counts is whether the server let us in (took the sign-in), not what it said as it went:
//! - It never did, for nobody answered (no network on the way, a server that is down): a try costs next
//!   to nothing and the person is without mail, so the next comes soon.
//! - It did, and then the connection went or fell silent: once that is a dropped connection, and the next
//!   try comes as soon. Again, it is a server that has had enough, and it waits like the next.
//! - It answered and refused, or asked for less: it is asked less and less often.
use super::*;
use std::hash::BuildHasher as _;

/// The first wait where nobody answered; each one after is twice as long.
const FIRST: Duration = Duration::from_secs(3);
/// The longest one while somebody looks at the window, and while nobody does (then a server that
/// is away is asked hardly more often than one that answers: once a minute).
const LONGEST_FRONT: Duration = Duration::from_secs(30);
const LONGEST_BEHIND: Duration = Duration::from_secs(60);
/// The window coming forward is a reason to try at once, but never sooner than this after the last
/// try ended: going back and forth between windows asks no more of a server.
const BETWEEN: Duration = Duration::from_secs(5);
/// Accounts that sync at a time.
pub(super) const PLACES: usize = 4;
/// So many of them at most by accounts whose last try nobody answered. Such a try may take 15 s, and
/// comes often: many of them would leave no place to the accounts that work.
const SILENT_PLACES: usize = 2;

/// An account's failed tries since it last synced, and its lost listening connections.
#[derive(Default)]
pub(super) struct Tries {
    /// In a row where nobody answered.
    unanswered: u8,
    /// The server has been heard since the last failure.
    heard: bool,
    /// Every other failure.
    refused: u8,
    /// A round was let in and broke off: the next one that does counts as refused. Set back only with all
    /// the rest (`Failed::first`): by a round that ends well or has saved mail that wasn't here before, by
    /// the person's "Check for new mail", or as the computer's network comes back. Not by an outage: a
    /// server that takes every second connection would be hurried for ever.
    broke_off: bool,
    /// The round under way: when it began, whether the server let it in, and whether it saved mail that
    /// wasn't here before.
    began: Option<Instant>,
    let_in: bool,
    saved: bool,
    /// When the last one ended.
    ended: Option<Instant>,
    /// Listening connections lost one soon after another, and when the last one went.
    lost: u8,
    lost_at: Option<Instant>,
    /// When the one there is now, or was last, began.
    listening: Option<Instant>,
}
/// A round that failed.
pub(super) struct Failed {
    /// The first since the account last synced (or since the person asked for a try).
    pub first: bool,
    /// Nobody answered (`Worker::nobody_answered`).
    pub nobody: bool,
    /// The server had taken the sign-in before (`Worker::was_let_in`).
    pub let_in: bool,
    /// It had saved new mail before it failed.
    pub saved: bool,
    /// The person asked for this try (Try again), and the next was planned for then.
    pub pressed: Option<Instant>,
    /// Somebody looks at the window.
    pub front: bool,
    pub poll: Duration,
    /// Any number (`chance`).
    pub chance: u64,
}
impl Failed {
    /// A Try again that found nobody. It costs nothing: it isn't counted, and the next try comes no
    /// later than it would have. (One that the server answered and refused counts as ever.)
    pub fn in_vain(&self) -> bool {
        self.pressed.is_some() && self.nobody && !self.first && !self.saved
    }
}
impl Tries {
    /// Counts the failure, and says how long to wait for the next try.
    pub fn failed(&mut self, f: &Failed, now: Instant) -> Duration {
        if f.first {
            (self.unanswered, self.refused, self.broke_off) = (0, 0, false);
        }
        self.ended = Some(now);
        self.heard = f.let_in;
        // What is left of the wait that was planned; none if its time came while this try waited for an
        // answer, and then it waits as long again.
        let left = f.pressed.filter(|_| f.in_vain()).map(|at| at.saturating_duration_since(now)).filter(|left| !left.is_zero());
        if f.in_vain() && self.unanswered == 0 {
            // The server had answered before, and turned the account away or asked for less: finding
            // nobody now is no reason to be back sooner than that, nor to hurry from here on.
            return left.unwrap_or_else(|| usual(f.poll, self.refused));
        }
        let again = f.nobody && f.let_in && !f.saved && std::mem::replace(&mut self.broke_off, true);
        let nobody = f.nobody && !again;
        let left = left.filter(|_| nobody);
        if nobody && f.in_vain() {
            // Not another one.
        } else if nobody {
            self.unanswered = self.unanswered.saturating_add(1);
        } else {
            self.unanswered = 0;
            self.refused = self.refused.saturating_add(1);
        }
        // The wait there always was, by the failures of the same kind: never later than that,
        // however short the time between two looks for mail is.
        let wait = usual(f.poll, if nobody { self.unanswered } else { self.refused });
        // A connection lost after the round saved new mail (a long first download over a link
        // that drops): within 5 s.
        let wait = if f.saved {
            wait.min(Duration::from_secs(5))
        } else if nobody {
            unanswered(self.unanswered, f.front, f.chance).min(wait)
        } else {
            wait
        };
        left.map_or(wait, |left| left.min(wait))
    }
    /// A round begins (or a send, or a change).
    pub fn begins(&mut self, now: Instant) {
        (self.began, self.let_in, self.saved) = (Some(now), false, false);
    }
    /// Its server took the sign-in.
    pub fn let_in(&mut self) {
        self.let_in = true;
    }
    /// Whether an IMAP server took the sign-in of the round under way, or Google (which `answered` then
    /// last) said anything since it began. What is in memory is no answer, nor is a new token.
    pub fn was_let_in(&self, answered: Option<Instant>) -> bool {
        self.let_in || answered.zip(self.began).is_some_and(|(answered, began)| answered > began)
    }
    /// It saved mail that wasn't here before.
    pub fn saved(&mut self) {
        self.saved = true;
    }
    pub fn has_saved(&self) -> bool {
        self.saved
    }
    /// The account's server answered in the round under way, or the round was fine.
    pub fn heard(&mut self) {
        self.heard = true;
    }
    /// Whether nobody answered the last try, nor has anybody since.
    pub fn silent(&self) -> bool {
        self.unanswered > 0 && !self.heard
    }
    /// The same, for a server that says itself when it last answered (Gmail's own interface).
    pub fn silent_since(&self, answered: Option<Instant>) -> bool {
        self.silent() && !answered.zip(self.ended).is_some_and(|(answered, ended)| answered > ended)
    }
    /// Whether the last failure was one that nobody answered (or the first that broke off).
    pub fn nobody(&self) -> bool {
        self.unanswered > 0
    }
    /// The listening connection went, and nobody hears of new mail until the next round has looked
    /// and listens again: how long until that. `usual` is the wait without one. At once, spread
    /// over a second by chance; where each goes soon after it began, later each time and then
    /// as usual, so that a server that drops every connection is asked a few times more in all. It
    /// starts anew after one that held for two minutes, or a long time without a loss (new mail ends a
    /// listening connection too, so a short one alone says little).
    pub fn lost(&mut self, usual: Duration, chance: u64, now: Instant) -> Duration {
        let held = self.listening.take().map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        let again = held < LONGEST_BEHIND * 2 && self.lost_at.is_some_and(|t| now.saturating_duration_since(t) < usual * 2 + LONGEST_BEHIND * 10);
        self.lost = if again { self.lost.saturating_add(1) } else { 1 };
        self.lost_at = Some(now);
        let wait = match self.lost {
            1 => Duration::from_millis(chance % 1000),
            n @ 2..=6 => unanswered(n - 1, false, chance),
            _ => usual,
        };
        wait.min(usual)
    }
    /// It listens for new mail from now on.
    pub fn listens(&mut self, now: Instant) {
        self.listening = Some(now);
    }
    /// The window came forward while the next try waits until `due`: when it comes instead.
    pub fn forward(&self, due: Instant, now: Instant) -> Instant {
        due.min(self.ended.map_or(now, |t| (t + BETWEEN).max(now)))
    }
}
/// The wait there always was after so many failures.
fn usual(poll: Duration, failures: u8) -> Duration {
    (poll * 2u32.pow(u32::from(failures.clamp(1, 8)))).min(Duration::from_secs(300))
}
/// The wait after the `nth` try in a row that nobody answered: up to a quarter shorter by chance, so
/// that everyone a server left at the same moment doesn't come back in the same second.
fn unanswered(nth: u8, front: bool, chance: u64) -> Duration {
    let longest = if front { LONGEST_FRONT } else { LONGEST_BEHIND };
    let full = (FIRST * 2u32.pow(u32::from(nth.clamp(1, 8) - 1))).min(longest);
    full - full / 4 * u32::try_from(chance % 1001).unwrap_or(0) / 1000
}
/// An account that syncs, or waits to.
#[derive(Clone, Copy)]
pub(super) struct Round<'a> {
    pub account: &'a str,
    pub due: Instant,
    /// It syncs now.
    pub busy: bool,
    pub silent: bool,
}
/// Which account syncs next, and when: the one that is due first, of those there's a place for. (By
/// name, those at the end would never have their turn behind many that nobody answers.)
pub(super) fn next<'a>(rounds: impl Iterator<Item = Round<'a>> + Clone) -> Option<(&'a str, Instant)> {
    let busy = rounds.clone().filter(|r| r.busy).count();
    let silent = rounds.clone().filter(|r| r.busy && r.silent).count();
    if busy >= PLACES {
        return None;
    }
    rounds.filter(|r| !r.busy && (!r.silent || silent < SILENT_PLACES)).min_by_key(|r| r.due).map(|r| (r.account, r.due))
}
/// A number that differs from one call, account and computer to the next.
pub(super) fn chance(a: &str) -> u64 {
    std::hash::RandomState::new().hash_one(a)
}
/// Whether a fault says that nobody answered. Not where a password was sent and the connection
/// then went or stayed silent (the connection says that of itself: SIGN_IN_CUT, SIGN_IN_SILENT):
/// some servers answer a wrong one like that, and lock an account that is tried too often.
fn away(f: &Fault) -> bool {
    *f == Fault::Offline || matches!(f, Fault::Provider(p) if p.reason == "noAnswer")
}
/// The fault as it leaves the engine: to the person, a server that went at the sign-in is one that
/// can't be reached, as it always was.
pub(super) fn plainly(f: Fault) -> Fault {
    match f {
        Fault::Provider(p) if p.reason == source_imap::SIGN_IN_CUT => Fault::Offline,
        Fault::Provider(p) if p.reason == source_imap::SIGN_IN_SILENT => Fault::Provider(s::ProviderFailure::local(s::FailureKind::Unavailable, "noAnswer")),
        f => f,
    }
}
impl Worker {
    /// The account whose round starts next by itself, and when.
    pub(super) fn next_round(&self) -> Option<(String, Instant)> {
        next(self.accounts.iter().filter(|(_, w)| w.job.is_some() || w.state != SyncState::SignInNeeded).map(|(a, w)| Round { account: a, due: w.due, busy: w.job.is_some(), silent: w.tries.silent_since(self.google_clients.get(a).and_then(|c| c.api.answered())) })).map(|(a, due)| (a.to_owned(), due))
    }
    /// Something came from the account's server in the round under way.
    pub(super) fn heard(&mut self, a: &str) {
        if let Some(w) = self.accounts.get_mut(a) {
            w.tries.heard();
        }
    }
    /// Whether the server let the round under way in (`Tries::was_let_in`).
    pub(super) fn was_let_in(&self, a: &str) -> bool {
        self.accounts.get(a).is_some_and(|w| w.tries.was_let_in(self.google_clients.get(a).and_then(|c| c.api.answered())))
    }
    /// Whether a round failed because nobody answered, or the connection went or fell silent (`away`).
    pub(super) fn nobody_answered(&self, a: &str, f: &Fault) -> bool {
        // (A copy follows another of the person's computers, not the mail server.)
        away(f) && (self.peers.is_none() || self.fetches(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLL: Duration = Duration::from_secs(60);
    const fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }
    fn gone(first: bool, front: bool, chance: u64) -> Failed {
        Failed { first, nobody: true, let_in: false, saved: false, pressed: None, front, poll: POLL, chance }
    }
    /// The rule there was for every failure: `attempt` failures so far.
    fn before(attempt: u8) -> Duration {
        (POLL * 2u32.pow(u32::from(attempt.min(8)))).min(s(300))
    }
    /// An outage on a made-up clock, tried first at its start: how long after its end the next try
    /// comes, and how many found nobody.
    fn outage(length: Duration, mut wait: impl FnMut(u8, Instant) -> Duration) -> (Duration, u8) {
        let start = Instant::now();
        let (mut at, mut tries) = (Duration::ZERO, 0);
        while at < length {
            tries += 1;
            at += wait(tries, start + at);
        }
        (at - length, tries)
    }

    #[test]
    fn a_server_that_is_back_is_found_soon() {
        for (front, longest) in [(true, 30), (false, 60)] {
            for chance in [0, 500, 1000, u64::MAX] {
                for length in [5, 20, 60, 300, 1800] {
                    let mut tries = Tries::default();
                    let (late, _) = outage(s(length), |n, now| tries.failed(&gone(n == 1, front, chance), now));
                    // Never later than the outage was long, nor than the longest wait.
                    assert!(late <= s(length.min(longest)), "{length} s away, found {late:?} after");
                }
            }
        }
        // The rule before, on the same clock.
        assert_eq!(outage(s(5), |n, _| before(n)).0, s(115));
        assert_eq!(outage(s(20), |n, _| before(n)).0, s(100));
        assert_eq!(outage(s(300), |n, _| before(n)).0, s(60));
        assert_eq!(outage(s(1800), |n, _| before(n)).0, s(60));
    }
    #[test]
    fn a_server_that_stays_away_is_not_hammered() {
        // Half an hour, each wait as short as chance makes it.
        for (front, most) in [(true, 85), (false, 45)] {
            let mut tries = Tries::default();
            let (_, n) = outage(s(1800), |n, now| tries.failed(&gone(n == 1, front, 1000), now));
            assert!(n <= most, "{n} tries in half an hour");
        }
        // For days: no wait is ever short again.
        let mut tries = Tries::default();
        for n in 0..2000u32 {
            let wait = tries.failed(&gone(n == 0, false, 1000), Instant::now());
            assert!(n < 5 || wait >= s(45), "try {n} waits {wait:?}");
        }
    }
    #[test]
    fn those_left_together_come_back_apart() {
        for nth in 1..=8 {
            let waits: BTreeSet<_> = (0..1001).map(|c| unanswered(nth, false, c)).collect();
            let (first, last) = (waits.first().copied().unwrap_or_default(), waits.last().copied().unwrap_or_default());
            assert!(waits.len() > 900 && first * 4 == last * 3, "{nth}: {first:?} to {last:?}");
        }
        assert_ne!(chance("work"), chance("work"));
    }
    /// A refusal, a server that asks for less or a full disk waits as it always has.
    #[test]
    fn an_answer_waits_as_before() {
        for front in [true, false] {
            let mut tries = Tries::default();
            for n in 1..=255u8 {
                let f = Failed { nobody: false, ..gone(n == 1, front, 7) };
                assert_eq!(tries.failed(&f, Instant::now()), before(n), "failure {n}");
            }
        }
        // After tries that nobody answered: its own first wait, and the next outage begins anew.
        let mut tries = Tries::default();
        for n in 0..9 {
            tries.failed(&gone(n == 0, true, 0), Instant::now());
        }
        let refused = Failed { nobody: false, ..gone(false, true, 0) };
        assert_eq!(tries.failed(&refused, Instant::now()), before(1));
        assert_eq!(tries.failed(&gone(false, true, 0), Instant::now()), FIRST);
        assert_eq!(tries.failed(&refused, Instant::now()), before(2));
    }
    #[test]
    fn a_round_that_saved_mail_waits_as_before() {
        for nobody in [true, false] {
            let f = Failed { nobody, saved: true, ..gone(true, true, 1000) };
            assert_eq!(Tries::default().failed(&f, Instant::now()), s(5));
        }
    }
    /// A round that was let in and then broke off.
    fn broke(first: bool, front: bool) -> Failed {
        Failed { let_in: true, ..gone(first, front, 0) }
    }
    #[test]
    fn a_server_that_lets_us_in_and_breaks_off_is_hurried_once() {
        for front in [true, false] {
            let now = Instant::now();
            let mut tries = Tries::default();
            assert_eq!(tries.failed(&broke(true, front), now), FIRST);
            assert!(tries.nobody() && !tries.silent(), "a dropped connection, and its server is there");
            for n in 1..=9 {
                assert_eq!(tries.failed(&broke(false, front), now), before(n));
                assert!(!tries.nobody() && !tries.silent(), "the window coming forward doesn't hurry it");
            }
            // An outage is still one, and what comes after it no second beginning.
            for n in 1..=5 {
                assert_eq!(tries.failed(&gone(false, front, 0), now), unanswered(n, front, 0));
            }
            assert!(tries.failed(&broke(false, front), now) >= before(1));
            // A round that ended well, or saved mail, is.
            assert_eq!(tries.failed(&broke(true, front), now), FIRST);
            assert_eq!(tries.failed(&broke(false, front), now), before(1));
            assert_eq!(tries.failed(&Failed { saved: true, ..broke(true, front) }, now), s(5));
            assert_eq!(tries.failed(&broke(false, front), now), FIRST * 2);
            assert_eq!(tries.failed(&broke(false, front), now), before(1));
        }
    }
    /// The connection drops in the middle of a round and the server is away then: found as soon as after
    /// any outage.
    #[test]
    fn an_outage_that_begins_in_the_middle_of_a_round_is_an_outage() {
        for (front, longest) in [(true, 30), (false, 60)] {
            for length in [5, 20, 60, 300, 1800] {
                let mut tries = Tries::default();
                let (late, _) = outage(s(length), |n, now| tries.failed(&if n == 1 { broke(true, front) } else { gone(false, front, 0) }, now));
                assert!(late <= s(length.min(longest)), "{length} s away, found {late:?} after");
            }
        }
    }
    /// Two hours of a server that lets in every `nth` connection, breaks off each time, and can't be reached
    /// between, with somebody going back and forth between windows all the while.
    #[test]
    fn a_server_that_never_lets_a_round_end_is_signed_in_to_as_seldom_as_before() {
        let sign_ins = |nth: u32| {
            let start = Instant::now();
            let (mut tries, mut due, mut asked, mut let_in) = (Tries::default(), start, 0, 0);
            for tick in 0..7200 {
                let now = start + s(tick);
                if due <= now {
                    let f = if asked % nth == 0 { broke(asked == 0, true) } else { gone(asked == 0, true, 0) };
                    let_in += u32::from(f.let_in);
                    asked += 1;
                    due = now + tries.failed(&f, now);
                }
                // As `freshen` does.
                if tries.nobody() {
                    due = tries.forward(due, now);
                }
            }
            let_in
        };
        let as_before = (0..).scan(Duration::ZERO, |at, n| { *at += before(n + 1); Some(*at) }).take_while(|at| *at < s(7200)).count() as u32 + 1;
        for nth in [1, 2, 3, 5] {
            let n = sign_ins(nth);
            assert!(n <= as_before + 1, "every {nth}: {n} sign-ins, {as_before} before");
        }
    }
    /// Try again on such a server costs its own try: what was planned stays.
    #[test]
    fn a_try_again_leaves_the_wait_of_a_server_that_breaks_off() {
        let start = Instant::now();
        let mut tries = Tries::default();
        tries.failed(&broke(true, true), start);
        let due = start + tries.failed(&broke(false, true), start);
        for press in [s(10), s(50), s(100)] {
            for let_in in [true, false] {
                let f = Failed { pressed: Some(due), let_in, ..gone(false, true, 0) };
                assert_eq!(start + press + tries.failed(&f, start + press), due);
                assert!(!tries.nobody());
            }
        }
        // Pressed in an outage, it finds a server that breaks off once more.
        let mut tries = Tries::default();
        tries.failed(&broke(true, true), start);
        let due = start + tries.failed(&gone(false, true, 0), start);
        assert_eq!(tries.failed(&Failed { pressed: Some(due), ..broke(false, true) }, start), before(1));
    }
    #[test]
    fn a_round_is_let_in_by_its_own_sign_in_or_answer() {
        let start = Instant::now();
        let mut tries = Tries::default();
        assert!(!tries.was_let_in(None) && !tries.was_let_in(Some(start)));
        tries.begins(start + s(10));
        assert!(!tries.was_let_in(None) && !tries.was_let_in(Some(start)), "Google's answer to an earlier round");
        assert!(tries.was_let_in(Some(start + s(11))));
        tries.let_in();
        tries.saved();
        assert!(tries.was_let_in(None) && tries.has_saved());
        tries.begins(start + s(20));
        assert!(!tries.was_let_in(Some(start + s(11))) && !tries.has_saved());
    }
    /// Never later than before, however short the time between two looks for mail is, and later each
    /// time all the same.
    #[test]
    fn a_short_poll_keeps_its_short_waits_and_they_grow() {
        let poll = Duration::from_millis(500);
        for (front, longest) in [(true, LONGEST_FRONT), (false, LONGEST_BEHIND)] {
            let mut tries = Tries::default();
            let waits: Vec<_> = (0..12u32).map(|n| tries.failed(&Failed { poll, ..gone(n == 0, front, 0) }, Instant::now())).collect();
            for (n, wait) in waits.iter().enumerate() {
                let before = (poll * 2u32.pow((n as u32 + 1).min(8))).min(s(300));
                assert_eq!(*wait, before.min(longest), "try {n}: {waits:?}");
            }
            assert_eq!(waits.last(), Some(&longest));
        }
    }

    /// Try again, while nobody answers: the next try comes no later than it was planned, however often it
    /// is pressed, and the waits after it are the ones there would have been.
    #[test]
    fn a_try_again_in_vain_costs_nothing() {
        for front in [true, false] {
            for failures in 1..=8u8 {
                let start = Instant::now();
                let (mut pressed, mut alone) = (Tries::default(), Tries::default());
                let mut due = start;
                for n in 1..=failures {
                    due = start + pressed.failed(&gone(n == 1, front, 0), start);
                    alone.failed(&gone(n == 1, front, 0), start);
                }
                let planned = due;
                for press in 1..=5u32 {
                    let now = start + (planned - start) / 6 * press;
                    let f = Failed { pressed: Some(due), ..gone(false, front, 1000) };
                    assert!(f.in_vain());
                    due = now + pressed.failed(&f, now);
                    assert!(due <= planned && due > now, "{failures} failures, press {press}");
                }
                assert_eq!(pressed.failed(&gone(false, front, 0), planned), alone.failed(&gone(false, front, 0), planned), "{failures} failures");
            }
        }
        // Its answer took longer than the wait that was left: as long again, and not twice as long.
        let start = Instant::now();
        let mut tries = Tries::default();
        let wait = tries.failed(&gone(true, true, 0), start);
        let late = start + wait + s(9);
        assert_eq!(tries.failed(&Failed { pressed: Some(start + wait), ..gone(false, true, 0) }, late), wait);
    }

    /// A server that answered and asked for less, or turned the account away, is left alone as long as ever:
    /// a Try again that finds it gone neither shortens that nor makes it longer, and one that it refuses
    /// once more counts.
    #[test]
    fn a_try_again_shortens_no_wait_a_server_asked_for() {
        let refused = |first| Failed { nobody: false, ..gone(first, true, 0) };
        let start = Instant::now();
        let mut tries = Tries::default();
        tries.failed(&refused(true), start);
        let due = start + tries.failed(&refused(false), start);
        assert_eq!(due - start, before(2));
        for press in [s(20), s(100), s(200)] {
            let f = Failed { pressed: Some(due), ..gone(false, true, 0) };
            assert_eq!(start + press + tries.failed(&f, start + press), due);
            assert!(!tries.nobody(), "nor does the window coming forward hurry it");
        }
        // Pressed just before its time, and 15 s of silence: the same wait once more, however often.
        let mut due = due;
        for _ in 0..3 {
            let end = due + s(10);
            let f = Failed { pressed: Some(due), ..gone(false, true, 0) };
            assert_eq!(tries.failed(&f, end), before(2));
            assert!(!tries.nobody() && !tries.silent());
            due = end + before(2);
        }
        let again = Failed { pressed: Some(due), ..refused(false) };
        assert!(!again.in_vain());
        assert_eq!(tries.failed(&again, due - s(30)), before(3));
    }
    /// A sign-in that went unanswered isn't "nobody answered", however the connection ended, and
    /// leaves the engine in the words it always had.
    #[test]
    fn a_sign_in_that_went_unanswered_is_not_a_server_that_is_away() {
        let provider = |reason| s::SourceError::Provider(s::ProviderFailure::local(s::FailureKind::Unavailable, reason));
        let silent = Fault::from(provider("noAnswer"));
        for (error, is_away, leaves_as) in [
            (s::SourceError::Offline, true, Fault::Offline),
            (provider("noAnswer"), true, silent),
            (provider(source_imap::SIGN_IN_CUT), false, Fault::Offline),
            (provider(source_imap::SIGN_IN_SILENT), false, silent),
            (s::SourceError::Authorization, false, Fault::AuthRequired),
            (source_gmail::microsoft::reason("temporarily_unavailable", ""), false, Fault::from(provider("temporarily_unavailable"))),
            (provider("imapUnavailable"), false, Fault::from(provider("imapUnavailable"))),
        ] {
            let fault = Fault::from(error);
            assert_eq!((away(&fault), plainly(fault)), (is_away, leaves_as), "{fault:?}");
        }
        // The window coming forward goes by the last failure's kind, not by its words.
        let mut tries = Tries::default();
        tries.failed(&gone(true, true, 0), Instant::now());
        assert!(tries.nobody());
        tries.failed(&Failed { nobody: false, ..gone(false, true, 0) }, Instant::now());
        assert!(!tries.nobody());
    }
    #[test]
    fn a_lost_listener_comes_back_at_once_but_not_over_and_over() {
        // Hours of a server that drops every listening connection when it has held for `held`: the
        // rounds there are.
        let rounds = |held: Duration, wait: &mut dyn FnMut(Instant) -> Duration| {
            let start = Instant::now();
            let (mut at, mut rounds) = (held, 0);
            while at < s(6 * 3600) {
                at += wait(start + at) + held;
                rounds += 1;
            }
            rounds
        };
        for usual in [s(15), s(60), s(180), s(3600)] {
            for (held, chance) in [(s(4), 0), (s(4), 999), (s(4), 1000), (s(65), 0), (s(119), 0)] {
                let mut tries = Tries::default();
                assert!(tries.lost(usual, chance, Instant::now()) < s(1));
                let mut tries = Tries::default();
                let now = rounds(held, &mut |at| {
                    tries.listens(at.checked_sub(held).unwrap_or(at));
                    tries.lost(usual, chance, at)
                });
                let before = rounds(held, &mut |_| usual);
                assert!(now >= before && now <= before + 6, "{usual:?}, held {held:?}: {now} rounds, {before} before");
            }
        }
        // One that had held for a while: at once again. A round that fails meanwhile doesn't make the
        // next loss the first.
        let start = Instant::now();
        let mut tries = Tries::default();
        tries.lost(POLL, 0, start);
        tries.listens(start + s(1));
        assert_eq!(tries.lost(POLL, 0, start + s(121)), Duration::ZERO);
        tries.failed(&gone(true, true, 0), start + s(122));
        tries.listens(start + s(125));
        assert_eq!(tries.lost(POLL, 0, start + s(130)), FIRST);
        // Long after the last one, though new mail ended the listening just before.
        tries.listens(start + s(4000));
        assert_eq!(tries.lost(POLL, 0, start + s(4003)), Duration::ZERO);
    }
    #[test]
    fn coming_forward_tries_now_but_not_over_and_over() {
        let start = Instant::now();
        let mut tries = Tries::default();
        let mut due = start;
        let mut tried = vec![];
        // Ten minutes of going back and forth between windows, ten times a second.
        for tenth in 0..6000u32 {
            let now = start + Duration::from_millis(100) * tenth;
            if due <= now {
                tried.push(now);
                due = now + tries.failed(&gone(tried.len() == 1, true, 0), now);
            }
            due = tries.forward(due, now);
        }
        assert!(tried.windows(2).skip(1).all(|w| w[1] - w[0] >= BETWEEN), "tries too close together");
        assert!((115..=122).contains(&tried.len()), "{} tries", tried.len());
        // Once, long after the last try: at once.
        let later = start + s(620);
        assert_eq!(tries.forward(later + s(20), later), later);
        // Just before a try that comes anyway: as it was.
        assert_eq!(tries.forward(later, later), later);
    }
    /// Accounts whose servers swallow everything beside one that works, on a made-up clock for an hour.
    /// Each try at a silent one takes 15 s. How late the working one's rounds were at most, and the
    /// longest that a silent one waited for its turn.
    fn an_hour_beside(silent: u32, begins: impl Fn(&mut Tries), places: impl Fn(&[(String, Instant, Option<Instant>, Tries)], Instant) -> Option<usize>) -> (Duration, Duration, Duration) {
        let start = Instant::now();
        let mut accounts: Vec<(String, Instant, Option<Instant>, Tries)> = (0..silent).map(|n| (format!("a{n:02}"), start, None, Tries::default())).collect();
        accounts.push(("z".into(), start, None, Tries::default()));
        let works = accounts.len() - 1;
        let (mut late, mut waited, mut later) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        for tick in 0..36_000u32 {
            let now = start + Duration::from_millis(100) * tick;
            for (i, (_, due, ends, tries)) in accounts.iter_mut().enumerate() {
                if ends.is_some_and(|t| t <= now) {
                    *ends = None;
                    *due = now + if i == works { tries.heard(); s(15) } else { tries.failed(&gone(false, true, u64::from(tick)), now) };
                }
            }
            while let Some(i) = places(&accounts, now) {
                accounts[i].2 = Some(now + if i == works { s(1) } else { s(15) });
                if i != works {
                    begins(&mut accounts[i].3);
                }
            }
            for (i, (_, due, ends, _)) in accounts.iter().enumerate() {
                if ends.is_none() {
                    let since = now.saturating_duration_since(*due);
                    if i == works { late = late.max(since) } else { waited = waited.max(since) }
                    // Two minutes in, every one is known.
                    if i == works && tick > 1200 { later = later.max(since) }
                }
            }
        }
        (late, waited, later)
    }
    #[test]
    fn servers_that_are_silent_leave_places_to_the_accounts_that_work() {
        // As it was: by name, four at a time, whoever is due.
        let by_name = |v: &[(String, Instant, Option<Instant>, Tries)], now: Instant| (v.iter().filter(|a| a.2.is_some()).count() < PLACES).then(|| v.iter().position(|a| a.2.is_none() && a.1 <= now)).flatten();
        let now_is = |v: &[(String, Instant, Option<Instant>, Tries)], now: Instant| {
            let rounds = v.iter().map(|(account, due, ends, tries)| Round { account, due: *due, busy: ends.is_some(), silent: tries.silent() });
            next(rounds).filter(|(_, due)| *due <= now).and_then(|(a, _)| v.iter().position(|b| b.0 == a))
        };
        assert!(an_hour_beside(12, |_| {}, by_name).0 > s(1800), "twelve take every place, and the one that works has none");
        for silent in [1, 4, 6, 12, 30] {
            let (late, waited, _) = an_hour_beside(silent, |_| {}, now_is);
            // Only at the very start, when nothing is known of any yet.
            assert!(late <= s(15) * silent.div_ceil(4), "{silent} silent: {late:?} late");
            // They take turns, and none is forgotten.
            assert!(waited <= s(15) * (silent / 2 + 2), "{silent} silent: one waited {waited:?}");
        }
    }
    /// Gmail accounts whose profile and labels are still in memory from before their server went silent:
    /// each round has those at once, and nobody has answered.
    #[test]
    fn what_a_round_has_from_memory_is_no_answer() {
        // (Google's last answer was before any of these rounds.)
        let earlier = Instant::now();
        let places = |v: &[(String, Instant, Option<Instant>, Tries)], now: Instant| {
            let rounds = v.iter().map(|(account, due, ends, tries)| Round { account, due: *due, busy: ends.is_some(), silent: tries.silent_since(Some(earlier)) });
            next(rounds).filter(|(_, due)| *due <= now).and_then(|(a, _)| v.iter().position(|b| b.0 == a))
        };
        for silent in [6, 12, 30] {
            // Taken for an answer, what is in memory gives them every place, time and again.
            assert!(an_hour_beside(silent, Tries::heard, places).2 > s(3), "{silent} silent");
            assert!(an_hour_beside(silent, |_| {}, places).2 < s(1), "{silent} silent");
        }
        // An answer in the round under way is one, and an older one isn't.
        let mut tries = Tries::default();
        tries.failed(&gone(true, true, 0), earlier + s(10));
        assert!(tries.silent_since(None) && tries.silent_since(Some(earlier)) && tries.silent_since(Some(earlier + s(10))));
        assert!(!tries.silent_since(Some(earlier + s(11))));
        tries.failed(&gone(false, true, 0), earlier + s(20));
        assert!(tries.silent_since(Some(earlier + s(11))));
    }
    #[test]
    fn a_place_is_kept_only_from_those_nobody_answers() {
        let now = Instant::now();
        let round = |account, busy, silent| Round { account, due: now, busy, silent };
        let who = |rounds: &[Round<'static>]| next(rounds.iter().copied()).map(|v| v.0);
        let two = [round("a", true, true), round("b", true, true)];
        assert_eq!(who(&[two[0], two[1], round("c", false, true)]), None, "and the engine doesn't wake for it");
        assert_eq!(who(&[two[0], two[1], round("c", false, true), round("d", false, false)]), Some("d"));
        assert_eq!(who(&[two[0], round("c", false, true)]), Some("c"));
        assert_eq!(who(&[two[0], two[1], round("d", true, false), round("e", true, false), round("f", false, false)]), None);
        // The first one due, whatever its name.
        assert_eq!(who(&[Round { due: now + s(1), ..round("a", false, false) }, round("b", false, false)]), Some("b"));
        // Back again: once its server is heard, a long round of its doesn't count as silent.
        let mut tries = Tries::default();
        assert!(!tries.silent());
        tries.failed(&gone(true, true, 0), now);
        assert!(tries.silent());
        tries.heard();
        assert!(!tries.silent() && tries.nobody());
        tries.failed(&gone(false, true, 0), now);
        assert!(tries.silent());
    }
}
