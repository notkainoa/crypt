//! New mail as it happens: IMAP IDLE on the inbox, checks on demand ("Check for New Mail",
//! "Try now"), a quick look when a window comes forward or the network comes back, and a
//! shorter poll while a window is active.
use super::*;
/// A round or a look for new mail that ended this recently (an IDLE push's included) leaves an
/// account fresh: the window coming forward again within it looks no further.
pub(super) const FRESH_FOR: i64 = 15_000;
/// How often to look for new mail while a window is active.
pub(super) const FOREGROUND_POLL: Duration = Duration::from_secs(15);
/// IDLE is renewed on the same connection well before servers or NATs silently drop it
/// (RFC 2177 allows up to 29 minutes, but iCloud and home NATs often drop quiet sockets in ~10-15m).
const IDLE_MAX: Duration = Duration::from_secs(10 * 60);
/// Round 12: a Gmail account with a window active looks every 5 s (history.list, 2 units).
pub(super) const FOREGROUND_POLL_GMAIL: Duration = Duration::from_secs(5);
pub(super) fn interval(poll: Duration, foreground: bool, idling: bool, gmail: bool) -> Duration {
    if foreground && !idling { poll.min(if gmail { FOREGROUND_POLL_GMAIL } else { FOREGROUND_POLL }) } else { poll }
}
/// Round 12: while a Gmail account's first pass (or any backlog) downloads, how often its newest
/// inbox mail is looked at: every 5 s while a window is active, at most every 30 s otherwise.
pub(super) const PASS_HEAD_FOREGROUND: Duration = Duration::from_secs(5);
/// Floor between periodic head checks during a deep pass, matching the initial 2 s delay in
/// `start_sync` so fast poll intervals cannot starve background backfill.
const PASS_HEAD_MIN: Duration = Duration::from_secs(2);
impl Worker {
    pub(super) fn pass_head_interval(&self) -> Duration {
        let every = if self.foreground { PASS_HEAD_FOREGROUND.min(self.poll) } else { self.poll.min(Duration::from_secs(30)) };
        every.max(PASS_HEAD_MIN)
    }
    pub(super) fn check_now(&mut self, account: Option<&str>) -> Result<()> {
        let list: Vec<String> = match account {
            Some(a) => vec![self.account_id(a)?],
            None => self.accounts.keys().cloned().collect(),
        };
        for a in list {
            let had_waits = self.meta.clear_folder_waits(&a);
            if let Some(w) = self.accounts.get_mut(&a) {
                if !w.cooldown.lock().unwrap_or_else(|p| p.into_inner()).remaining().is_zero() { continue; }
                if had_waits && w.job.is_some() {
                    w.retry_folders = true;
                }
                w.attempt = 0;
                w.sends.clear();
                w.changes.clear();
                if w.tried() {
                    w.due = Instant::now();
                } else {
                    // The person asks: the kept password is tried, once (signin.rs).
                    w.asked = w.job.is_none();
                    if w.asked && self.proving(&a)
                        && let Err(f) = self.start_sync(&a, None, None)
                        && f != Fault::Full
                    {
                        self.sync_end(&a, Err(f));
                    }
                    if let Some(w) = self.accounts.get_mut(&a) {
                        w.asked = false;
                    }
                    continue;
                }
            }
            // Gmail: a history check even while a long sync runs; IMAP: a round when idle.
            // (A round that runs says itself how it ends.)
            if let Err(f) = self.check_head(&a, None)
                && f != Fault::Full
                && self.accounts.get(&a).is_none_or(|w| w.job.is_none())
            {
                self.sync_end(&a, Err(f));
            }
        }
        Ok(())
    }
    /// A window came forward, or the network came back: each account that hasn't looked in the
    /// last FRESH_FOR has a quick look for new mail, at most one under way per account, and an
    /// IMAP inbox's IDLE is set up again if it went (a sleep, a network change). Gmail: the
    /// history since the last look (one history.list); IMAP: the inbox's UIDs above the last
    /// known one on a connection of its own. No backoff is cleared (CheckNow does that). An account
    /// whose server didn't answer is tried now (reconnect.rs: not again within a few seconds); one
    /// cooling down, refused or signed out waits for its own next try.
    pub(super) fn freshen(&mut self, why: &str) {
        if !self.auto || self.path == NetworkPath::Offline {
            return;
        }
        let now = submission::now();
        let mut looked = Vec::new();
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            let Some(w) = self.accounts.get(&a) else { continue };
            let asked_to_wait = !w.cooldown.lock().unwrap_or_else(|p| p.into_inner()).remaining().is_zero();
            if let SyncState::Retry { cause, .. } = &w.state
                && w.job.is_none()
                && !asked_to_wait
                && w.tries.nobody()
                && self.nobody_answered(&a, cause)
            {
                if let Some(w) = self.accounts.get_mut(&a) {
                    w.due = w.tries.forward(w.due, Instant::now());
                }
                looked.push(format!("{a} tries again"));
                continue;
            }
            let skip = if !matches!(w.state, SyncState::Idle | SyncState::Syncing { .. }) {
                Some("not syncing")
            // (A clock set back leaves the last look in the future: not fresh.)
            } else if (0..FRESH_FOR).contains(&(now - w.fresh_ms)) {
                Some("fresh")
            } else if self.heads.contains_key(&a) || (w.job.is_some() && !w.deep) {
                Some("looking")
            } else if w.writing {
                Some("writing")
            } else if asked_to_wait {
                Some("cooling down")
            } else {
                None
            };
            if let Some(skip) = skip {
                looked.push(format!("{a} {skip}"));
                continue;
            }
            let imap = self.google_config(&a).ok().flatten().is_none();
            let started = if imap && w.job.is_none() && w.fresh_ms != 0 && self.fetches(&a) {
                crate::log::ok_or_note("start_idle failed", self.start_idle(&a));
                self.look_inbox(&a, None, None)
            } else {
                self.check_head(&a, None)
            };
            match started {
                Ok(()) => looked.push(format!("{a} looks")),
                Err(Fault::Full) => looked.push(format!("{a} busy")),
                Err(f) => {
                    looked.push(format!("{a} {f:?}"));
                    self.sync_end(&a, Err(f));
                }
            }
        }
        if std::env::var_os("INBOX_METRICS").is_some() {
            eprintln!("inbox: freshen ({why}): {}", looked.join(", "));
        }
    }
    pub(super) fn set_foreground(&mut self, on: bool) {
        let came_forward = on && !self.foreground;
        self.foreground = on;
        if came_forward {
            self.freshen("window");
        }
        let now = Instant::now();
        for (a, w) in self.accounts.iter_mut() {
            if w.job.is_none() && w.state == SyncState::Idle {
                let idling = self.idlers.contains_key(a);
                let gmail = self.google_clients.contains_key(a);
                let next = now + interval(self.poll, on, idling, gmail);
                if next < w.due {
                    w.due = next;
                } else if !on && w.due > now {
                    // Back in the background: a check due 15 s after the last round now comes the
                    // background interval after it (the round ended at due minus the foreground one).
                    w.due += interval(self.poll, false, idling, gmail).saturating_sub(interval(self.poll, true, idling, gmail));
                }
            }
        }
    }
    /// Wait in IDLE on an IMAP inbox, if the server can and the account syncs by itself.
    pub(super) fn start_idle(&mut self, a: &str) -> Result<()> {
        if !self.fetches(a) || !self.auto || self.path == NetworkPath::Offline || self.idlers.contains_key(a) || self.google_config(a)?.is_some() || self.waits_out(a) {
            return Ok(());
        }
        let c = self.config(a)?;
        if !c.caps.split_whitespace().any(|v| v.eq_ignore_ascii_case("IDLE")) {
            return Ok(());
        }
        let dir = self.dir.clone();
        let fixture = self.fixture;
        let account = a.to_owned();
        let told = self.accounts.get(a).and_then(|w| w.stood);
        let job = self.jobs.spawn(async move {
            let result = caught("wait", async {
                let imap = connect(c, dir.clone(), fixture, vec![], false).await?;
                let seen = Store::open(&dir, false)?.progress(&account, imap.inbox_key().ok_or(Fault::Invalid)?)?;
                Ok(imap.idle_inbox(IDLE_MAX, &seen, told).await?)
            })
            .await;
            Done::Idle { a: account, result }
        });
        self.idlers.insert(a.into(), job);
        if let Some(w) = self.accounts.get_mut(a) {
            w.tries.listens(Instant::now());
        }
        Ok(())
    }
    /// Abort one account's IDLE task, or all of them (offline, sleep/wake).
    pub(super) fn stop_idlers(&mut self, account: Option<&str>) {
        match account {
            Some(a) => {
                if let Some(j) = self.idlers.remove(a) {
                    j.abort();
                }
            }
            None => {
                for (_, j) in std::mem::take(&mut self.idlers) {
                    j.abort();
                }
                source_imap::let_go();
            }
        }
    }
    pub(super) fn finish_idle(&mut self, a: String, result: Result<Option<source_imap::Stand>>) {
        if self.idlers.remove(&a).is_none() || !self.accounts.contains_key(&a) {
            return;
        }
        match result {
            // New mail (or a change), just told or come before anyone listened: fetch it now; the
            // round's end waits in IDLE again.
            Ok(before) => {
                if let Some(w) = self.accounts.get_mut(&a)
                    && before.is_some()
                {
                    w.stood = before;
                }
                match self.check_head(&a, None) {
                    Ok(()) => {}
                    // A change is being made: between it and the next.
                    Err(Fault::Full) => {
                        if let Some(w) = self.accounts.get_mut(&a) {
                            w.news = true;
                        }
                    }
                    Err(f) => self.sync_end(&a, Err(f)),
                }
            }
            // The next successful round tries IDLE again; polling covers the gap.
            // While foreground, shorten the next poll to the non-idling interval at once.
            // Where the connection only went, that round comes now (reconnect.rs).
            Err(f) => {
                let nobody = self.nobody_answered(&a, &f);
                let watched = self.watched(&a);
                let gmail = self.google_clients.contains_key(&a);
                if let Some(w) = self.accounts.get_mut(&a)
                    && w.job.is_none()
                    && w.state == SyncState::Idle
                {
                    let usual = interval(self.poll, self.foreground || watched, false, gmail);
                    let next = Instant::now() + if nobody { w.tries.lost(usual, reconnect::chance(&a), Instant::now()) } else { usual };
                    if next < w.due {
                        w.due = next;
                    }
                }
            }
        }
    }
}
