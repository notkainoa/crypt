//! What goes to the server (a message, a change) and fails: it waits its own time and goes again,
//! while mail goes on coming in. One send the server puts off, or one change it can't make now,
//! must not hold an account's mail up.
use super::*;

/// A wait between tries, longer after each: 5 s, 10 s, 20 s … at most five minutes.
#[derive(Default)]
pub(super) struct Held {
    until: Option<Instant>,
    tries: u32,
    why: Option<Fault>,
}
impl Held {
    pub(super) fn ready(&self) -> bool {
        self.until.is_none_or(|t| t <= Instant::now())
    }
    pub(super) fn until(&self) -> Option<Instant> {
        self.until
    }
    /// Why it waits and how long still.
    pub(super) fn told(&self) -> Option<(Fault, Duration)> {
        self.why.zip(self.until).map(|(f, t)| (f, t.saturating_duration_since(Instant::now())))
    }
    /// It failed: `poll` scales the wait (a minute in the app; a test's is short).
    pub(super) fn failed(&mut self, poll: Duration, why: Fault) {
        let wait = (poll / 12 * 2u32.pow(self.tries.min(8))).min(Duration::from_secs(300));
        let wait = why.retry_after().map_or(wait, |secs| wait.max(Duration::from_secs(secs)));
        self.tries = self.tries.saturating_add(1);
        self.until = Some(Instant::now() + wait);
        // (It is shown: a server that went at the sign-in is one that can't be reached.)
        self.why = Some(reconnect::plainly(why));
    }
    /// Not a failure (every place is taken just now): only a moment, nothing counted or said.
    pub(super) fn pause(&mut self, wait: Duration) {
        self.until = Some(self.until.unwrap_or_else(Instant::now).max(Instant::now() + wait));
    }
    /// It went, or the person or the network gives it another chance now.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}
/// The account's own trouble, not what was sent: its round fails with it. Everything else is
/// followed by a look at the mail, which finds out by itself whether the server is there (a
/// connection may drop for this one message or change alone, and the outgoing server is another).
pub(super) fn of_the_account(f: &Fault) -> bool {
    matches!(f, Fault::AuthRequired | Fault::Credentials | Fault::Storage | Fault::Closed)
}
