//! How long to wait after a round that failed, or a listening connection (IDLE) that went. Where
//! nobody answered (no network on the way, a server that is down, a dropped connection) a try costs
//! next to nothing and the person is without mail, so the next comes soon. A server that answered
//! and refused is asked less and less often.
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

/// An account's failed tries since it last synced, and its lost listening connections.
#[derive(Default)]
pub(super) struct Tries {
    /// In a row where nobody answered.
    unanswered: u8,
    /// Every other failure.
    refused: u8,
    /// When the last one ended.
    ended: Option<Instant>,
    /// Listening connections lost one soon after another, and when the last one went.
    lost: u8,
    lost_at: Option<Instant>,
}
/// A round that failed.
pub(super) struct Failed {
    /// The first since the account last synced (or since the person asked for a try).
    pub first: bool,
    /// Nobody answered (`Worker::nobody_answered`).
    pub nobody: bool,
    /// It had saved new mail before it failed.
    pub saved: bool,
    /// Somebody looks at the window.
    pub front: bool,
    pub poll: Duration,
    /// Any number (`chance`).
    pub chance: u64,
}
impl Tries {
    /// Counts the failure, and says how long to wait for the next try.
    pub fn failed(&mut self, f: &Failed, now: Instant) -> Duration {
        if f.first {
            self.unanswered = 0;
            self.refused = 0;
        }
        self.ended = Some(now);
        if f.nobody {
            self.unanswered = self.unanswered.saturating_add(1);
        } else {
            self.unanswered = 0;
            self.refused = self.refused.saturating_add(1);
        }
        // The wait there always was, by the failures of the same kind: never later than that,
        // however short the time between two looks for mail is.
        let failures = if f.nobody { self.unanswered } else { self.refused };
        let wait = (f.poll * 2u32.pow(u32::from(failures.clamp(1, 8)))).min(Duration::from_secs(300));
        // A connection lost after the round saved new mail (a long first download over a link
        // that drops): within 5 s.
        if f.saved {
            wait.min(Duration::from_secs(5))
        } else if f.nobody {
            unanswered(self.unanswered, f.front, f.chance).min(wait)
        } else {
            wait
        }
    }
    /// Whether the last failure was one that nobody answered.
    pub fn nobody(&self) -> bool {
        self.unanswered > 0
    }
    /// The listening connection went, and nobody hears of new mail until the next round has looked
    /// and listens again: how long until that. `usual` is the wait without one. At once, spread
    /// over a second by chance; where it keeps going within two minutes, later each time and then
    /// as usual, so that a server that drops every connection is asked a few times more in all.
    pub fn lost(&mut self, usual: Duration, chance: u64, now: Instant) -> Duration {
        let again = self.lost_at.is_some_and(|t| now.saturating_duration_since(t) < LONGEST_BEHIND * 2);
        self.lost = if again { self.lost.saturating_add(1) } else { 1 };
        self.lost_at = Some(now);
        let wait = match self.lost {
            1 => Duration::from_millis(chance % 1000),
            n @ 2..=6 => unanswered(n - 1, false, chance),
            _ => usual,
        };
        wait.min(usual)
    }
    /// The window came forward while the next try waits until `due`: when it comes instead.
    pub fn forward(&self, due: Instant, now: Instant) -> Instant {
        due.min(self.ended.map_or(now, |t| (t + BETWEEN).max(now)))
    }
}
/// The wait after the `nth` try in a row that nobody answered: up to a quarter shorter by chance, so
/// that everyone a server left at the same moment doesn't come back in the same second.
fn unanswered(nth: u8, front: bool, chance: u64) -> Duration {
    let longest = if front { LONGEST_FRONT } else { LONGEST_BEHIND };
    let full = (FIRST * 2u32.pow(u32::from(nth.clamp(1, 8) - 1))).min(longest);
    full - full / 4 * u32::try_from(chance % 1001).unwrap_or(0) / 1000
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
    /// Whether a round failed because nobody answered (`away`).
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
        Failed { first, nobody: true, saved: false, front, poll: POLL, chance }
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
        // An hour of a server that drops every listening connection after 4 s: the rounds there are.
        let rounds = |wait: &mut dyn FnMut(Instant) -> Duration| {
            let start = Instant::now();
            let (mut at, mut rounds) = (Duration::ZERO, 0);
            while at < s(3600) {
                at += wait(start + at) + s(4);
                rounds += 1;
            }
            rounds
        };
        for usual in [s(15), s(60)] {
            for chance in [0, 999, 1000] {
                let mut tries = Tries::default();
                assert!(tries.lost(usual, chance, Instant::now()) < s(1));
                let mut tries = Tries::default();
                let now = rounds(&mut |at| tries.lost(usual, chance, at));
                let before = rounds(&mut |_| usual);
                assert!(now > before && now <= before + 6, "{now} rounds, {before} before");
            }
        }
        // One that went after it had listened for a while: at once again. A round that fails
        // meanwhile doesn't make the next loss the first.
        let start = Instant::now();
        let mut tries = Tries::default();
        tries.lost(POLL, 0, start);
        assert_eq!(tries.lost(POLL, 0, start + s(120)), Duration::ZERO);
        tries.failed(&gone(true, true, 0), start + s(121));
        assert_eq!(tries.lost(POLL, 0, start + s(130)), FIRST);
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
}
