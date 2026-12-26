//! Set up the outgoing transport without submitting a message.
use super::*;
use inbox_store::submission::SmtpSettings;

/// A check that didn't pass is tried again after 30 s, doubling to 30 minutes.
const FIRST_RETRY: Duration = Duration::from_secs(30);
const LAST_RETRY: Duration = Duration::from_secs(1800);

#[derive(Default)]
pub(super) struct Setup {
    /// Something changed that may let a check run (an account, its sign-in, its server, the
    /// network): looked at on the next turn, at most once a second.
    due: bool,
    looked: Option<Instant>,
    checks: BTreeMap<String, Check>,
    /// Tries so far of the check (or the server's set-up) under way.
    tries: BTreeMap<String, u32>,
    /// An IMAP account's outgoing server as its discovery named it when it was added (taken once)
    /// or as the person chose it (kept for the retries), and the accounts whose server this run
    /// has tried to set up.
    hints: BTreeMap<String, inbox_api::SmtpServer>,
    smtp_tried: BTreeSet<String>,
}
enum Check {
    Running,
    Failed { retry: Instant, tries: u32 },
}
impl Setup {
    /// An account being added names its outgoing server: set up next, whatever an account that had
    /// its name before came to.
    pub(super) fn hint(&mut self, a: String, h: inbox_api::SmtpServer) {
        self.smtp_tried.remove(&a);
        self.hints.insert(a, h);
    }
    /// Its password is a new one: what came of trying the one before says nothing any more.
    pub(super) fn afresh(&mut self, a: &str) {
        self.checks.remove(a);
        self.smtp_tried.remove(a);
        self.due = true;
    }
    /// It was removed: one that comes back by its name has nothing of it.
    pub(super) fn forget(&mut self, a: &str) {
        self.checks.remove(a);
        self.tries.remove(a);
        self.hints.remove(a);
        self.smtp_tried.remove(a);
    }
    fn retry_due(&self, a: &str) -> bool {
        matches!(self.checks.get(a), Some(Check::Failed { retry, .. }) if *retry <= Instant::now())
    }
}
/// How long an outgoing server may take to say whether it takes a new password.
const SAYS_WITHIN: Duration = Duration::from_secs(10);

/// One that turned it down is asked once more after this: some do so by mistake.
const ASKED_AGAIN: Duration = Duration::from_secs(3);

/// Whether an account's outgoing server turns a password down, twice.
pub(super) async fn refuses(c: &ImapAccount, server: &SmtpSettings, dir: &Path, fixture: bool, password: &str) -> bool {
    let refuses = || async {
        let asked = async {
            let at = network::sending_server(c, &server.host, server.port).await?;
            Ok::<_, Fault>(submission::smtp(c, server, dir, fixture, Some(password), at)?.test_sign_in().await?)
        };
        matches!(tokio::time::timeout(SAYS_WITHIN, asked).await, Ok(Err(Fault::AuthRequired)))
    };
    if !refuses().await {
        return false;
    }
    tokio::time::sleep(ASKED_AGAIN).await;
    refuses().await
}

/// Whether an account lets its outgoing server go as it is given a new password: only one that turns
/// that down, twice, and that is found again by itself. One that can't be asked just now stays (what
/// is sent waits for it as for any server that is away), and so does one a person typed in: there is
/// no place in the app to do that again.
pub(super) async fn lets_go(c: &ImapAccount, server: &SmtpSettings, address: Option<&str>, dir: &Path, fixture: bool, password: &str) -> bool {
    if !refuses(c, server, dir, fixture, password).await {
        return false;
    }
    // (A test profile looks nothing up: there, the mail server's own name is what is found.)
    if fixture {
        return server.host.eq_ignore_ascii_case(&c.host);
    }
    // As set_up_smtp looks for it.
    let Some(address) = address.filter(|_| submission::own_server(c, None, &server.host)) else { return false };
    source_gmail::discover::discover(address, true).await.smtp.iter().any(|s| {
        s.host.eq_ignore_ascii_case(&server.host) && s.port == server.port && (s.security == source_gmail::discover::Security::Starttls) == server.starttls
    })
}

impl Worker {
    pub(super) fn send_setup_soon(&mut self) {
        self.send_setup.due = true;
    }
    /// A turn of the worker's loop: when something changed, or a check's retry is due.
    pub(super) fn send_setup_tick(&mut self) {
        let retry = self.send_setup.checks.keys().any(|a| self.send_setup.retry_due(a));
        if !self.send_setup.due && !retry || self.send_setup.looked.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.send_setup.due = false;
        self.send_setup.looked = Some(Instant::now());
        // A copy of a profile contacts no server.
        if crate::api::PROFILE_COPY.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
            return;
        }
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            if self.peers.is_none() || self.has_sign_in(&a) {
                crate::log::ok_or_note("outgoing server", self.set_up_smtp(&a));
            }
        }
    }
    /// An IMAP account with no outgoing server: the person's own choice as it was added, or the one
    /// its discovery names (then, or looked up again) on the account's own server only. With its
    /// own sign-in, tested as TestSmtp tests it and kept; without sending mail. Once a run, or when
    /// a retry is due; never for one the person gave none.
    fn set_up_smtp(&mut self, a: &str) -> Result<()> {
        if self.google_config(a)?.is_some() || self.store.smtp(a)?.is_some() {
            return Ok(());
        }
        let Ok(c) = self.config(a) else { return Ok(()) };
        // Microsoft accounts are given theirs as they sign in. A password its server refuses isn't
        // tried at the outgoing one either; signed in again, the account is looked at anew.
        if c.oauth.is_some() || self.store.receive_only(a)? || self.store.imap_signin_needed(a)? || self.waits_out(a) {
            return Ok(());
        }
        let hint = self.send_setup.hints.get(a).cloned();
        let retry = self.send_setup.retry_due(a);
        let chosen = hint.as_ref().is_some_and(|h| h.chosen);
        if matches!(self.send_setup.checks.get(a), Some(Check::Running)) || (hint.is_none() || chosen) && !retry && self.send_setup.smtp_tried.contains(a) {
            return Ok(());
        }
        if self.path == NetworkPath::Offline {
            return Ok(());
        }
        let Some(address) = self.store.own_address(a)? else { return Ok(()) };
        let sent = self.store.imap_sent_box(a)?;
        if !chosen {
            self.send_setup.hints.remove(a);
        }
        self.send_setup.smtp_tried.insert(a.to_owned());
        let tries = match self.send_setup.checks.get(a) {
            Some(Check::Failed { tries, .. }) => *tries,
            _ => 0,
        };
        self.send_setup.checks.insert(a.to_owned(), Check::Running);
        self.send_setup.tries.insert(a.to_owned(), tries);
        let (dir, fixture, epoch, account) = (self.dir.clone(), self.fixture, self.accounts.get(a).map_or(0, |w| w.epoch), a.to_owned());
        crate::log::note("outgoing server", format!("{a}: setting up its outgoing server"));
        self.jobs.spawn(async move {
            let result = caught("signIn", async {
                let found: Vec<(String, u16, bool)> = match hint {
                    Some(h) => vec![(h.host, h.port, matches!(h.tls, Tls::Starttls))],
                    None if fixture => vec![],
                    None => source_gmail::discover::discover(&address, true)
                        .await
                        .smtp
                        .into_iter()
                        .map(|s| (s.host, s.port, s.security == source_gmail::discover::Security::Starttls))
                        .collect(),
                };
                let mut last = Fault::Provider(s::ProviderFailure::local(s::FailureKind::NotFound, "smtpNotFound"));
                for (host, port, starttls) in found.into_iter().filter(|(h, ..)| chosen || submission::own_server(&c, None, h)).take(3) {
                    if fixture && !source_imap::loopback(&host) {
                        continue;
                    }
                    let settings = SmtpSettings { host, port, starttls, user: c.user.clone(), credential: None, sent: sent.clone(), filing: inbox_store::submission::SentFiling::Observe };
                    let tried = async {
                        let client = submission::smtp(&c, &settings, &dir, fixture, None, None)?;
                        client.test_sign_in().await?;
                        let size = client.size_limit().await.ok().flatten();
                        Ok::<_, Fault>(size)
                    }
                    .await;
                    match tried {
                        Ok(size) => return Ok((settings, size)),
                        Err(f) => last = f,
                    }
                }
                Err(last)
            })
            .await;
            Done::SmtpSetUp { a: account, epoch, result }
        });
        Ok(())
    }
    /// An outgoing server tested as the account was added: kept with it, before it is said to be
    /// here, so that it can send at once.
    pub(super) fn smtp_with_add(&mut self, a: &str, public: bool, tested: Option<(SmtpSettings, Option<u64>)>) -> Result<()> {
        let Some((settings, size)) = tested else { return Ok(()) };
        let epoch = self.accounts.get(a).map_or(0, |w| w.epoch);
        self.save_smtp(a, epoch, public.then_some(None), settings, None)?;
        self.send_setup.hints.remove(a);
        Ok(self.store.set_smtp_size(a, size, submission::now())?)
    }
    pub(super) fn smtp_set_up(&mut self, a: String, epoch: u64, result: Result<(SmtpSettings, Option<u64>)>) {
        let r = result.and_then(|(settings, size)| {
            self.save_smtp(&a, epoch, None, settings, None)?;
            self.store.set_smtp_size(&a, size, submission::now())?;
            Ok(())
        });
        let tries = self.send_setup.tries.remove(&a).unwrap_or(0);
        match r {
            Ok(()) => {
                crate::log::note("outgoing server", format!("{a}: outgoing server set up"));
                self.send_setup.hints.remove(&a);
                self.send_setup.checks.remove(&a);
            }
            Err(f) => {
                let tries = tries.saturating_add(1);
                // The password turned down there: once more, then not again in this run.
                if f == Fault::AuthRequired && tries > 1 {
                    crate::log::note("outgoing server", format!("{a}: its outgoing server refused the password"));
                    self.send_setup.checks.remove(&a);
                    return;
                }
                let wait = (FIRST_RETRY * 2u32.saturating_pow(tries - 1)).min(LAST_RETRY);
                crate::log::note("outgoing server", format!("{a}: no outgoing server set up ({f:?}); again in {} s", wait.as_secs()));
                self.send_setup.checks.insert(a.clone(), Check::Failed { retry: Instant::now() + wait, tries });
                crate::log::ok_or_note("change not announced", self.changed(vec![a], vec![], true, false, false, false));
            }
        }
        self.send_setup.due = true;
    }
}
