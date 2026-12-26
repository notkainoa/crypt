//! A kept password the server turns down. Servers do that to a right password too (their user
//! database is away for a moment, too many sign-ins at once), so one refusal never asks the
//! person: it is tried again twice, further apart. A password that stays refused, or a server that
//! says what is wrong, asks for the person, and from then on the server is left alone: some lock an
//! account that is tried over and over, and many say the same words to a wrong password and to a
//! block. Not by the clock, nor at a start, nor as the person comes to the window: only as they
//! press Try again or Check for New Mail (once for each), or sign in anew.
use super::*;

/// Refusals waited out before the person is asked. Few: some servers lock an account that is
/// tried with a wrong password over and over.
pub(super) const WAITED_OUT: u8 = 2;
/// The trouble's reason while a refusal is waited out.
pub(super) const UNSURE: &str = "signInUnsure";

/// The gate every sign-in with a kept password passes (`connect` in worker.rs, `submission::smtp`): shut
/// while the account's password is refused, by profile and account, with what stands: false, it is
/// waited out; true, the person is asked. Only the round goes through, at its time or as the person
/// presses, and where this server doesn't fetch the account, one look in the round's place (roles.rs,
/// look_itself): whichever it is, `weigh_refusal` and `password_taken` hear the answer. Here, not where the work is given out: what was on its way already is stopped as well.
static SHUT: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<(PathBuf, String), bool>>> = std::sync::LazyLock::new(Default::default);
fn shut(dir: &Path, a: &str, asks: Option<bool>) {
    let mut gate = SHUT.lock().unwrap_or_else(|p| p.into_inner());
    match asks {
        Some(asks) => drop(gate.insert((dir.to_owned(), a.to_owned()), asks)),
        None => drop(gate.remove(&(dir.to_owned(), a.to_owned()))),
    }
}
pub(super) fn open(dir: &Path, a: &str) {
    shut(dir, a, None);
}
/// Lets a sign-in through, or says why not.
pub(super) fn pass(dir: &Path, a: &str) -> Result<()> {
    match SHUT.lock().unwrap_or_else(|p| p.into_inner()).get(&(dir.to_owned(), a.to_owned())) {
        None => Ok(()),
        Some(false) => Err(unsure()),
        Some(true) => Err(Fault::AuthRequired),
    }
}
pub(super) fn unsure() -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::Unavailable, UNSURE))
}

impl Watch {
    /// Whether rounds start by themselves: always, but where only the person can help.
    pub(super) fn tried(&self) -> bool {
        self.state != SyncState::SignInNeeded
    }
}
impl Worker {
    /// An account that signs in with a password (not Google's or Microsoft's own sign-in, whose
    /// refusals are final).
    pub(super) fn by_password(&self, a: &str) -> bool {
        !self.google_clients.contains_key(a) && self.config(a).is_ok_and(|c| c.oauth.is_none())
    }
    /// The next round, which the person asked for, only finds out whether the kept password is
    /// taken again.
    pub(super) fn proving(&self, a: &str) -> bool {
        self.accounts.get(a).is_some_and(|w| w.state == SyncState::SignInNeeded) && self.by_password(a) && self.store.imap_signin_needed(a).unwrap_or(false)
    }
    /// A refusal is being waited out: only the round tries the password then, at its time. Opening a
    /// mail, a draft's save, a search on the server and the like hear of the doubt instead: each
    /// would be one more try, uncounted.
    pub(super) fn waits_out(&self, a: &str) -> bool {
        self.accounts.get(a).is_some_and(|w| w.refusals > 0)
    }
    /// The gate for this account, by what is known of its password now.
    pub(super) fn gate(&self, a: &str) {
        let asks = self.store.imap_signin_needed(a).unwrap_or(false);
        shut(&self.dir, a, if asks { Some(true) } else { self.waits_out(a).then_some(false) });
    }
    /// A round's end as it should be taken: a refusal to wait out reads as the server being
    /// unavailable, one that says what is wrong as sign-in needed (with that reason).
    pub(super) fn weigh_refusal(&mut self, a: &str, r: Result<bool>) -> (Result<bool>, Option<&'static str>) {
        let named = match &r {
            Err(Fault::Provider(p)) if p.needs_person() => Some(p.reason),
            Err(Fault::AuthRequired) => None,
            _ => return (r, None),
        };
        if !self.by_password(a) {
            return (r, None);
        }
        if named.is_some() || self.store.imap_signin_needed(a).unwrap_or(true) {
            shut(&self.dir, a, Some(true));
            return (Err(Fault::AuthRequired), named);
        }
        let poll = self.poll;
        let Some(w) = self.accounts.get_mut(a) else { return (r, None) };
        // Several connections refused in one moment are one refusal.
        if w.refused_at.is_none_or(|t| t.elapsed() >= poll / 4) {
            w.refused_at = Some(Instant::now());
            w.refusals = w.refusals.saturating_add(1);
        }
        let asks = w.refusals > WAITED_OUT;
        shut(&self.dir, a, Some(asks));
        if asks {
            return (r, None);
        }
        (Err(unsure()), None)
    }
    /// How long a refusal is waited out: half a minute, then two (at the app's poll).
    pub(super) fn doubt(&self, a: &str) -> Duration {
        self.poll / 2 * if self.accounts.get(a).is_some_and(|w| w.refusals > 1) { 4 } else { 1 }
    }
    /// The server took the kept password: nothing is asked of the person any more.
    pub(super) fn password_taken(&mut self, a: &str) -> Result<()> {
        if self.proving(a) {
            self.store.set_imap_signin_needed(a, false)?;
            if let Some(w) = self.accounts.get_mut(a) {
                w.state = SyncState::Syncing { pages: 0 };
                w.sign_in_reason = None;
                w.fail_since = None;
                w.attempt = 0;
            }
            self.notify_account(a);
        }
        if let Some(w) = self.accounts.get_mut(a) {
            w.refusals = 0;
            w.refused_at = None;
        }
        self.gate(a);
        Ok(())
    }
    /// The same, heard by a look in a round's place (roles.rs, look_itself), for an account this server
    /// doesn't fetch now: its trouble is over, and what waited here goes on.
    pub(super) fn password_proved(&mut self, a: &str) {
        crate::log::ok_or_note("the password is taken", self.password_taken(a));
        crate::log::ok_or_note("record sync outcome", self.store.note_sync_outcome(a, None));
        self.down.remove(a);
        let Some(w) = self.accounts.get_mut(a) else { return };
        w.state = SyncState::Idle;
        w.attempt = 0;
        w.fail_since = None;
        w.sign_in_reason = None;
        w.held_back = false;
        w.due = Instant::now();
        let request = w.request.take();
        self.notify_account(a);
        if let Some(id) = request
            && let Err(f) = self.start_sync(a, Some(id), None)
        {
            self.reply(id, Err(f));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::same_mailbox;

    #[test]
    fn one_mailbox_is_known_by_whatever_name_it_is_signed_in_to() {
        let (gmail, other) = ("imap.gmail.com", "IMAP.googlemail.com.");
        for (a, b) in [
            ((gmail, "test.user@gmail.com"), (gmail, "TestUser@gmail.com")),
            ((gmail, "testuser@googlemail.com"), (other, "test.user+mail@gmail.com")),
            (("imap.mail.test", "user@mail.test"), ("IMAP.mail.test.", "User@Mail.test")),
        ] {
            assert!(same_mailbox(a, b) && same_mailbox(b, a), "{a:?} {b:?}");
        }
        for (a, b) in [
            // The same person at two providers.
            ((gmail, "testuser@gmail.com"), ("imap.mail.me.com", "testuser@icloud.com")),
            ((gmail, "testuser@gmail.com"), (gmail, "other@gmail.com")),
            // Dots count everywhere else, at a company's own domain at Google too.
            ((gmail, "test.user@work.test"), (gmail, "testuser@work.test")),
            (("imap.mail.test", "test.user@mail.test"), ("imap.mail.test", "testuser@mail.test")),
        ] {
            assert!(!same_mailbox(a, b), "{a:?} {b:?}");
        }
    }
}
