//! Snooze and send later (round 11; docs/engine.md "Round 11: snooze" and "send later"):
//! the commands, and the tick that returns snoozed conversations and releases scheduled
//! messages when their time comes (at once at start for anything overdue).
use super::*;
use inbox_core::signin::Stops;
use inbox_store::later::SNOOZE_LABEL;

impl Worker {
    /// The label (Gmail) or folder (IMAP) of the app's own a snoozed conversation waits in.
    fn snooze_label(&self, a: &str) -> Result<Option<String>> {
        Ok(self.store.catalog()?.boxes.into_iter().find(|b| b.account == a && b.name == SNOOZE_LABEL).map(|b| b.id))
    }
    /// Snooze: out of the inbox (moved to the app's label, made first if missing) until `until_ms`.
    pub(super) fn snooze(&mut self, id: u64, key: Key, until_ms: i64, seen: Vec<inbox_api::Shown>) -> Result<()> {
        self.space_ok()?;
        self.require_mail_writes(&key.account)?;
        if until_ms <= submission::now() {
            return Err(Fault::Invalid);
        }
        let a = &key.account;
        let label = self.snooze_label(a)?;
        let imap_writes = self.store.policy_enabled(a)?;
        if let Some(label) = &label
            && (!imap_writes || self.store.write_rights(a)?.folders.contains(label))
        {
            let r = self.snooze_now(&key, until_ms, label, &seen);
            self.reply(id, r);
            return Ok(());
        }
        if !self.snooze_waiting.contains_key(a) {
            if imap_writes {
                self.prepare_imap_snooze(a, label.is_none())?;
            } else if self.google_config(a)?.is_some() {
                self.label_command(LABEL_FOR_SNOOZE, a.clone(), labels::LabelJob::Create { name: SNOOZE_LABEL.into() })?;
            } else {
                return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "snoozeFolderMissing")));
            }
        }
        self.snooze_waiting.entry(a.clone()).or_default().push((id, key, until_ms, seen));
        Ok(())
    }
    fn prepare_imap_snooze(&mut self, a: &str, create: bool) -> Result<()> {
        let google::Remote::Imap(c, fixture) = self.remote(a)? else { return Err(Fault::Invalid) };
        let epoch = self.accounts.get(a).ok_or(Fault::Stale)?.epoch;
        let a = a.to_owned();
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            let result = caught("folders", async {
                let mut src = connect(c, dir, fixture, vec![], false).await?;
                let catalog = if create {
                    src.ensure_snooze_folder().await?;
                    Some(src.discover().await?)
                } else {
                    None
                };
                // SELECT learns the actual rights, including folders added after setup.
                Ok((catalog, src.writable_folders().await?))
            })
            .await;
            Done::ImapSnoozeFolder { a, epoch, result }
        });
        Ok(())
    }
    fn snooze_now(&mut self, key: &Key, until_ms: i64, label: &str, seen: &[inbox_api::Shown]) -> Result<Answer> {
        if !self.store.came_since(seen)?.is_empty() {
            return Err(super::came_meanwhile());
        }
        let ids = self.store.scoped_targets("@inboxes", &key.account, &key.id)?;
        if ids.is_empty() {
            return Err(Fault::Stale);
        }
        let now = submission::now();
        let op = self.store.queue_mail(&key.account, &key.id, &ids, &MailAction::Move { collection: label.to_owned() }, now)?;
        self.store.snooze_add(&key.account, &key.id, until_ms, label, now)?;
        self.schedule_mail(&key.account)?;
        self.changed(vec![key.account.clone()], vec![key.clone()], true, true, true, false)?;
        Ok(op.map_or(Answer::NoChange, Answer::Action))
    }
    /// Done, Delete or Spam on conversations that wait in Later: out of there with whatever `op` did to
    /// their other mail, and they don't come back at their time. The action, one Undo for all of it,
    /// and those that nothing else was done to. Undone, they wait again.
    pub(super) fn end_waits(&mut self, op: Option<i64>, of: &[(String, String)], act: &MailAction, now: i64) -> Result<(Option<i64>, Vec<(String, String)>)> {
        let mut ended = vec![];
        let mut ops = match op {
            Some(op) => self.store.bundled_or_self(op)?,
            None => vec![],
        };
        for (a, conversation) in of {
            match self.end_wait(a, conversation, act, now) {
                Ok(None) => {}
                Ok(Some(more)) => {
                    ended.push((a.clone(), conversation.clone()));
                    ops.push(more);
                }
                // The rest of it is on its way: that is what is answered, not that nothing was done.
                Err(f) if !ops.is_empty() => crate::log::note("a wait in Later wasn't ended", f),
                Err(f) => return Err(f),
            }
        }
        if ended.is_empty() {
            return Ok((op, ended));
        }
        // (The first leads: undoing it undoes them all.)
        if ops.len() > 1 {
            self.store.bundle(&ops)?;
        }
        Ok((ops.first().copied(), ended))
    }
    fn end_wait(&mut self, a: &str, conversation: &str, act: &MailAction, now: i64) -> Result<Option<i64>> {
        if !matches!(act, MailAction::Archive | MailAction::Trash | MailAction::Spam(true)) {
            return Ok(None);
        }
        let Some(z) = self.store.snooze_of(a, conversation)? else { return Ok(None) };
        let ids = self.store.waiting_targets(&z)?;
        let op = if ids.is_empty() {
            None
        } else {
            // Gmail's Done takes mail out of the inbox, where this isn't: its label comes off. A folder
            // account's moves it to its Archive. (Gmail by IMAP files by labels all the same.)
            let folders = self.store.catalog()?.accounts.iter().any(|x| x.id == a && x.filing == "folders");
            let act = if matches!(act, MailAction::Archive) && !folders { MailAction::Label { collection: z.label.clone(), apply: false } } else { act.clone() };
            let op = self.store.queue_mail(a, conversation, &ids, &act, now)?;
            if op.is_none() {
                return Ok(None);
            }
            op
        };
        self.store.snooze_done(a, conversation, now)?;
        Ok(op)
    }
    /// The move a reminder began with was undone: the reminder goes too, or the conversation comes
    /// back at its time though it was dealt with since. Never stops the undo.
    pub(super) fn snooze_undone(&mut self, op: i64) {
        crate::log::ok_or_note("reminder not set aside with its undo", self.store.snoozes_set_aside(op));
        self.snoozes_settle();
    }
    /// After an undo, and as each round of an account's writes ends.
    pub(super) fn snoozes_settle(&mut self) {
        crate::log::ok_or_note("undone reminders not settled", self.store.snoozes_settle());
    }
    /// The snooze label was made (or making it failed): the snoozes waiting on it.
    pub(super) fn snooze_label_made(&mut self, a: &str, result: &Result<Answer>) {
        let waiting = self.snooze_waiting.remove(a).unwrap_or_default();
        for (id, key, until, seen) in waiting {
            let r = match (result, self.snooze_label(a)) {
                (Ok(_), Ok(Some(label))) => self.snooze_now(&key, until, &label, &seen),
                (Err(f), _) => Err(*f),
                _ => Err(Fault::Stale),
            };
            self.reply(id, r);
        }
    }
    pub(super) fn unsnooze(&mut self, key: &Key) -> Result<Answer> {
        let z = self.store.snooze_of(&key.account, &key.id)?.ok_or(Fault::Stale)?;
        self.return_snoozed(&z, false)?;
        Ok(Answer::Configured)
    }
    /// Back to the inbox: the label off, Inbox on, unread (when its time came), at the top.
    fn return_snoozed(&mut self, z: &inbox_store::later::Snooze, unread: bool) -> Result<()> {
        let now = submission::now();
        let catalog = self.store.catalog()?;
        let folders = catalog.accounts.iter().any(|a| a.id == z.a && a.filing == "folders");
        let inbox = catalog.boxes.into_iter().find(|b| b.account == z.a && b.role == "inbox").map(|b| b.id);
        let ids = self.store.waiting_targets(z)?;
        if let Some(inbox) = inbox.filter(|_| !ids.is_empty()) {
            if folders {
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Move { collection: inbox }, now)?;
            } else {
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Label { collection: inbox, apply: true }, now)?;
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Label { collection: z.label.clone(), apply: false }, now)?;
            }
            if unread {
                self.store.queue_mail(&z.a, &z.conversation, &ids, &MailAction::Read(false), now)?;
            }
            self.schedule_mail(&z.a)?;
        }
        if unread {
            self.store.snooze_returned(&z.a, &z.conversation, now)?;
        } else {
            self.store.snooze_cancel(&z.a, &z.conversation)?;
        }
        self.changed(vec![z.a.clone()], vec![Key::new(&z.a, &z.conversation)], true, true, true, false)?;
        Ok(())
    }
    /// Send later: hold a message in the outbox until `at_ms`.
    pub(super) fn send_later(&mut self, id: &str, revision: i64, at_ms: i64) -> Result<Answer> {
        if at_ms <= submission::now() + 10_000 {
            return Err(Fault::Invalid);
        }
        let d = self
            .store
            .draft(id)
            .map_err(|e| self.missing_draft_fault(id, e))?;
        if d.revision != revision {
            return Err(Fault::Stale);
        }
        let o = self.freeze_submission(&d, None)?;
        self.store.schedule_submission(o.id, at_ms)?;
        self.changed(vec![d.account.clone()], vec![], true, false, false, false)?;
        Ok(Answer::Submission(self.explained(self.store.outgoing(o.id)?)))
    }
    pub(super) fn reschedule(&mut self, op: i64, at_ms: i64) -> Result<Answer> {
        if at_ms <= submission::now() + 10_000 {
            return Err(Fault::Invalid);
        }
        self.store.schedule_submission(op, at_ms)?;
        let o = self.store.outgoing(op)?;
        self.changed(vec![o.account.clone()], vec![], true, false, false, false)?;
        Ok(Answer::Submission(self.explained(o)))
    }
    /// The next time something here is due (a snooze's return, a scheduled send, a follow-up, a
    /// quiet-hour release, or the soonest fresh sign-in code/link expiry).
    pub(super) fn next_later(&self) -> Option<i64> {
        // One that is due and can't come back yet is asked again in its own time.
        let a = self.store.next_snooze().ok().flatten().map(|t| match self.snooze_held.told() {
            Some((_, left)) if t <= submission::now() => submission::now() + left.as_millis() as i64,
            _ => t,
        });
        let b = self.store.next_scheduled().ok().flatten();
        let signin = self.next_signin_expiry();
        a.into_iter().chain(b).chain(self.next_followup()).chain(self.next_quiet()).chain(signin).min()
    }
    /// What is due now: scheduled messages into the ordinary send (sent at once: due now), snoozes
    /// back to the inbox, snoozes moved back elsewhere forgotten. Each at most once.
    pub(super) fn later_tick(&mut self) -> Result<usize> {
        // First, not in the sweep alone: with something failing before that, the time kept would stay
        // in the past, and the engine would try again at once, over and over.
        self.next_signin_cache.set(None);
        // What was due before this start waits until the others were listened for.
        if self.mesh_starting() {
            return Ok(0);
        }
        let clock = inbox_core::LocalClock::now();
        let now = clock.now_ms;
        let mut n = 0;
        let mut stuck = None;
        let mut accounts = BTreeSet::new();
        for op in self.store.scheduled_due(now)? {
            if self.store.release_scheduled(op, now, clock.offset_s)? {
                n += 1;
                accounts.insert(self.store.outgoing(op)?.account);
            }
        }
        for a in accounts {
            self.schedule_mail(&a)?;
        }
        for (a, c) in self.store.snoozes_ended_elsewhere()? {
            crate::log::note("snooze ended elsewhere", format!("{a} {c}"));
        }
        for z in self.store.snoozes(None)?.into_iter().filter(|z| z.until_ms <= now) {
            match self.require_mail_writes(&z.a).and_then(|()| self.return_snoozed(&z, true).map(|_| ())) {
                Ok(()) => n += 1,
                Err(f) => stuck = Some(f),
            }
        }
        match stuck {
            Some(f) => {
                crate::log::note("a snooze couldn't come back yet", f.code());
                self.snooze_held.failed(self.poll, f);
            }
            None => self.snooze_held.clear(),
        }
        // Follow-ups whose time came with no reply (worker/followup.rs).
        n += self.followup_tick(now)?;
        // New mail a mute or a block takes (worker/quiet.rs).
        n += self.quiet_tick(now)?;
        // Expired 2FA codes and magic sign-in links (when enabled).
        n += self.sweep_expired_signin()?;
        if n > 0 {
            self.changed(vec![], vec![], true, true, true, false)?;
        }
        Ok(n)
    }
}
/// `classify_ephemeral_signin_in`, under the net: one that can't be read holds none, and stays where it is.
fn signin_in(store: &Store, cand: &inbox_store::pins::ExpiredSigninCandidate) -> Result<Option<inbox_core::signin::Stops>> {
    inbox_core::caught::once(|| ("expiry", &cand.account, &cand.entry, &cand.preview, &cand.text), || classify_ephemeral_signin_in(store, cand)).unwrap_or(Ok(None))
}

/// Verify whether a candidate active inbox message holds a real ephemeral sign-in code (OTP or
/// device code) or a verified magic sign-in link (never a security alert, impostor, or self-sent
/// note), and what it says of when that stops working (`inbox_core::signin::life`).
pub(super) fn classify_ephemeral_signin_in(
    store: &Store,
    cand: &inbox_store::pins::ExpiredSigninCandidate,
) -> Result<Option<inbox_core::signin::Stops>> {
    const HTML_MAX: usize = 512 * 1024;
    let own: Vec<String> = store.own_addresses(&cand.account).unwrap_or_default();
    if let Some(addr) = cand.from_addr.as_deref() {
        let low = addr.trim().to_ascii_lowercase();
        if own.iter().any(|o| o.eq_ignore_ascii_case(&low)) {
            return Ok(None);
        }
    }
    let body = if cand.text.is_empty() {
        cand.preview.as_str()
    } else {
        cand.text.as_str()
    };
    crate::break_on_purpose("expiry", body);
    if !inbox_core::signin::intent(&cand.subject, body) {
        return Ok(None);
    }
    // Somebody the person writes to sends mail, not sign-ins.
    if let Some(addr) = cand.from_addr.as_deref()
        && store.has_written_to(&cand.account, addr)?
    {
        return Ok(None);
    }
    let has_code = inbox_core::signin::device_code(&cand.subject, body).is_some()
        || crate::ai::glance::written_code(&cand.subject, body).is_some();
    let original = || -> Option<(String, bool)> {
        match store.html_original(&cand.account, &cand.conversation, &cand.entry) {
            Ok(Some(b)) => Some((
                String::from_utf8_lossy(&b[..b.len().min(HTML_MAX)]).into_owned(),
                b.len() > HTML_MAX,
            )),
            Ok(None) => None,
            // HTML larger than the reader cap or unreadable for this email: treat as cut off
            // so this message stays in the inbox without stopping the sweep for other emails.
            Err(_) => Some((String::new(), true)),
        }
    };
    let mut html_read: Option<(String, bool)> = None;
    let has_link = if has_code {
        false
    } else if inbox_core::signin::is_security_alert(&cand.subject, body) {
        false
    } else {
        html_read = original();
        inbox_core::signin::link(html_read.as_ref().map(|(h, _)| h.as_str()), body, cand.from_addr.as_deref()).is_some()
    };
    if !has_code && !has_link {
        return Ok(None);
    }
    // Never auto-archive messages flagged by the impostor guard.
    if crate::read::newest_impostor(store, &cand.account, &cand.conversation, &own)?.is_some() {
        return Ok(None);
    }
    // Its HTML may hold a security warning or a longer lifetime that a short plain part left out.
    let html_read = match html_read {
        Some(h) => Some(h),
        None => original(),
    };
    let (html, clipped) = match &html_read {
        Some((h, c)) => (Some(h.as_str()), *c),
        None => (None, false),
    };
    let html_plain = html.map(inbox_core::html_to_text);
    if html_plain.as_deref().is_some_and(|t| inbox_core::signin::is_security_alert(&cand.subject, t)) {
        return Ok(None);
    }
    // Its text isn't here yet: it may say anything of when it stops working. (An IMAP mail has no
    // preview either until it is.)
    let mut stops = if cand.text.is_empty() { Stops::Unsaid } else { inbox_core::signin::life(&cand.text).stops };
    if stops != Stops::Unclear && let Some(plain) = html_plain.as_deref() {
        stops = stops.or_longer(inbox_core::signin::life(plain).stops);
    }
    let unread = cand.text.is_empty() && html.is_none();
    let incomplete = store.text_body_incomplete(&cand.account, &cand.entry).unwrap_or(true);
    // When part of the body hasn't come yet, cannot be downloaded, or was cut off, stay in the inbox rather than guess.
    if unread || clipped || incomplete {
        stops = Stops::Unclear;
    }
    // Mail that only asks to log in for something, or has a code for something else, stays.
    if !inbox_core::signin::only_signs_in(&cand.subject, body, has_code, stops) {
        return Ok(None);
    }
    Ok(Some(stops))
}

/// When the first of the sign-ins that came in the last hour expires (`inbox_core::signin::expires_at`),
/// for accounts where `can_archive(account)` is true. One that lasts longer is found by the sweep
/// each hour (`next_signin_expiry`): this is asked after every change to the mail.
pub(super) fn next_signin_expiry_in(
    store: &Store,
    clock_now: i64,
    mut can_archive: impl FnMut(&str) -> bool,
) -> Result<Option<i64>> {
    let oldest = clock_now.saturating_sub(inbox_core::signin::LONGEST_MS);
    let newest = clock_now.saturating_add(inbox_core::signin::AHEAD_MS);
    let candidates = store.expired_signin_candidates(newest, oldest)?;
    let mut soonest: Option<i64> = None;
    for cand in candidates {
        if !can_archive(&cand.account) {
            continue;
        }
        let Some(stops) = signin_in(store, &cand)? else {
            continue;
        };
        if let Some(at) = inbox_core::signin::expires_at(cand.date_ms, stops).filter(|at| *at > clock_now) {
            soonest = Some(soonest.map_or(at, |prev| prev.min(at)));
        }
    }
    Ok(soonest)
}

impl Worker {
    /// Persist and apply the "Expired sign-in codes & links" auto-archive setting.
    pub(super) fn set_auto_archive_signin(&mut self, on: bool) {
        self.auto_archive_signin = on;
        self.next_signin_cache.set(None);
        let path = self.dir.join("auto-archive-signin");
        let tmp = self.dir.join(".auto-archive-signin.tmp");
        let value = if on { "1" } else { "0" };
        if std::fs::write(&tmp, value).is_ok() {
            let _moved = std::fs::rename(&tmp, &path);
        }
    }

    fn can_archive_signin_account(&self, account: &str) -> bool {
        if !self.fetches(account) {
            return false;
        }
        if self.accounts.contains_key(account) {
            self.require_mail_writes(account).is_ok()
        } else {
            true
        }
    }

    /// When to look for expired sign-ins next: as the first of the last hour's expires, or at the
    /// next whole hour, for the ones that said they last longer (cached by store revision so idle
    /// loop turns stay O(1)).
    pub(super) fn next_signin_expiry(&self) -> Option<i64> {
        if !self.auto_archive_signin {
            return None;
        }
        if let Some((rev, cached)) = self.next_signin_cache.get()
            && rev == self.revision
        {
            return cached;
        }
        let now = LocalClock::now().now_ms;
        let next = next_signin_expiry_in(&self.store, now, |a| self.can_archive_signin_account(a))
            .ok()
            .flatten();
        const HOUR: i64 = 3_600_000;
        let hour = (now.div_euclid(HOUR) + 1) * HOUR;
        let next = Some(next.map_or(hour, |at| at.min(hour)));
        self.next_signin_cache.set(Some((self.revision, next)));
        next
    }

    /// Auto-archive expired ephemeral sign-in codes and magic sign-in links (when enabled).
    /// Records each archived entry in `signin_auto_archived` and logs a reversible `autopilot_run`
    /// entry so the user can undo it cleanly without it getting re-archived.
    pub(super) fn sweep_expired_signin(&mut self) -> Result<usize> {
        self.sweep_expired_signin_at(LocalClock::now().now_ms)
    }

    pub(super) fn sweep_expired_signin_at(&mut self, clock_now: i64) -> Result<usize> {
        self.next_signin_cache.set(None);
        if !self.auto_archive_signin {
            return Ok(0);
        }
        // Codes are put away as they run out. Older mail is never touched: clearing out what has been
        // lying in the inbox is the person's to ask for.
        let oldest = clock_now.saturating_sub(7 * 86_400_000);
        let candidates = self.store.expired_signin_candidates(clock_now, oldest)?;
        if candidates.is_empty() {
            return Ok(0);
        }
        let sub_now = submission::now();
        let mut archived = 0usize;
        let mut firing: i64 = 0;
        let mut touched_accounts = BTreeSet::new();
        let mut touched_keys = Vec::new();
        for cand in candidates {
            if !self.can_archive_signin_account(&cand.account) {
                continue;
            }
            let Some(stops) = signin_in(&self.store, &cand)? else {
                continue;
            };
            if !inbox_core::signin::expired(cand.date_ms, stops, clock_now) {
                continue;
            }
            let provider = self.accounts.contains_key(&cand.account);
            let run_op = if provider {
                let ids = self.store.scoped_targets(
                    inbox_store::projection::INBOXES,
                    &cand.account,
                    &cand.conversation,
                )?;
                if ids.is_empty() {
                    continue;
                }
                match self.store.queue_mail(
                    &cand.account,
                    &cand.conversation,
                    &ids,
                    &MailAction::Archive,
                    sub_now,
                ) {
                    Ok(Some(op)) => {
                        self.schedule_mail(&cand.account)?;
                        inbox_store::autopilot::RunOp::Mail(op)
                    }
                    Ok(None) => continue,
                    // One account without an archive folder doesn't hold up the others'.
                    Err(e) => {
                        crate::log::note("sign-in mail not put away", e);
                        continue;
                    }
                }
            } else {
                let targets = vec![(cand.account.clone(), cand.entry.clone())];
                match self.store.local_edit(
                    &targets,
                    inbox_store::projection::INBOXES,
                    Edit::Archive,
                )? {
                    Some(op) => inbox_store::autopilot::RunOp::Local(op),
                    None => continue,
                }
            };
            self.store
                .mark_signin_auto_archived(&cand.account, &cand.entry, sub_now)?;
            let key = Key::new(&cand.account, &cand.conversation);
            let run = inbox_store::autopilot::NewRun {
                rule: "builtin:auto-archive-signin".to_owned(),
                key: key.clone(),
                entry: cand.entry.clone(),
                subject: cand.subject.clone(),
                from: cand.from.clone(),
                at_ms: clock_now,
                did: vec![inbox_api::rules::Action::Done],
                ops: vec![run_op],
                firing,
            };
            let seq = self.store.note_rule_run(&run)?;
            if firing == 0 {
                firing = seq;
            }
            touched_accounts.insert(cand.account);
            touched_keys.push(key);
            archived += 1;
        }
        if archived > 0 {
            self.changed(
                touched_accounts.into_iter().collect(),
                touched_keys,
                true,
                true,
                true,
                false,
            )?;
        }
        Ok(archived)
    }
}

/// The label job a snooze started (its answer goes to the snoozes waiting, not to a request).
pub(super) const LABEL_FOR_SNOOZE: u64 = (1 << 62) + 11;

#[cfg(test)]
mod wishlist_tests {
    use crate::{Engine, Options};
    use inbox_api::{
        Answer, Command, Key, LocalClock, PresetId, Row, ViewQuery,
        rules::{Action, Condition, cold_sales_template},
    };
    use inbox_core::Route;
    use inbox_store::Store;
    use std::path::PathBuf;

    struct TempProfile(PathBuf);
    impl TempProfile {
        fn new(name: &str) -> Self {
            // Counted: a Mac's clock can give two threads the same number.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "crypt-wishlist-{name}-{}-{stamp}-{n}",
                std::process::id()
            )))
        }
    }
    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn seed_demo(dir: &std::path::Path) -> Store {
        let mut store = Store::create(dir, None, true).expect("create store");
        store.init_credentials().expect("creds");
        store.init_google().expect("google");
        store.init_outbox().expect("outbox");
        store.init_submissions().expect("subs");
        store.init_attachments().expect("att");
        store.init_search().expect("search");
        store.init_local_journal().expect("local");
        store.enable_projection(0).expect("proj");
        store
    }

    fn register_demo(store: &mut Store) {
        let d = inbox_source::Discovery {
            account: "demo".into(),
            name: "Demo".into(),
            source_kind: "synthetic".into(),
            identity: inbox_source::Actor {
                name: "Me".into(),
                endpoint: Some("me@demo.test".into()),
            },
            mark_hue: 200.0,
            filing: inbox_source::Filing::Folders,
            capabilities: vec![
                (inbox_source::Feature::Archive, inbox_source::Support::LocalOnly),
                (inbox_source::Feature::Read, inbox_source::Support::LocalOnly),
                (inbox_source::Feature::Star, inbox_source::Support::LocalOnly),
            ],
            stream: "seed".into(),
            collections: vec![
                inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                },
                inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                },
            ],
            label_colors: vec![],
        };
        store.register(&d).expect("register demo");
    }

    fn start_engine(dir: &std::path::Path) -> Engine {
        let mut opts = Options::new(dir.to_path_buf());
        opts.automatic_sync = false;
        opts.demo = false;
        opts.prefetch = false;
        let mut engine = Engine::start(opts, || {}).expect("start engine");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            while let Some(ev) = engine.try_event() {
                if matches!(ev, crate::api::Event::Ready) {
                    return engine;
                }
                if let crate::api::Event::StartupFailed(f) = ev {
                    panic!("engine startup failed: {f:?}");
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("engine did not become ready");
    }

    fn ask(engine: &mut Engine, cmd: Command) -> Result<Answer, inbox_api::Fault> {
        let req_id = engine.submit(cmd)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            while let Some(ev) = engine.try_event() {
                if let crate::api::Event::Reply { id, result } = ev
                    && id == req_id
                {
                    return result;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("timed out waiting for answer {req_id}");
    }

    fn make_entry(
        a: &str,
        conv: &str,
        entry: &str,
        from_name: &str,
        from_addr: &str,
        to_addr: &str,
        subject: &str,
        preview: &str,
        date_ms: i64,
        category: &str,
    ) -> Vec<inbox_source::Change> {
        vec![
            inbox_source::Change::Conversation(inbox_source::Conversation {
                key: conv.into(),
                title: subject.into(),
                last_ms: date_ms,
                category: category.into(),
                team: false,
            }),
            inbox_source::Change::Entry(inbox_source::Entry {
                size_estimate: None,
                key: entry.into(),
                conversation: conv.into(),
                author: inbox_source::Actor {
                    name: from_name.into(),
                    endpoint: Some(from_addr.into()),
                },
                to: vec![inbox_source::Actor {
                    name: "Me".into(),
                    endpoint: Some(to_addr.into()),
                }],
                cc: vec![],
                date_ms,
                preview: preview.into(),
                unread: true,
                starred: false,
                collections: vec![format!("{a}:INBOX")],
                parts: vec![inbox_source::Part {
                    charset: None,
                    cid: None,
                    key: "1".into(),
                    media_type: "text/plain".into(),
                    filename: None,
                    bytes: preview.len() as u64,
                    size_estimated: false,
                    downloadable: true,
                }],
                quoted: None,
                invite: None,
            }),
        ]
    }



    /// Mail with a day still to come stands first behind its sender's row and isn't among what is done
    /// to the rest, and Cleanup leaves it out; once the day is over it is one of the rest.
    #[test]
    fn what_is_still_to_come_is_nobodys_to_clear() {
        let tmp = TempProfile::new("ahead");
        let now = LocalClock::now().now_ms;
        let day = inbox_core::time::DAY_MS;
        let named = |ms: i64| jiff::Timestamp::from_millisecond(ms).expect("a time").to_zoned(inbox_core::time::zone()).strftime("%-d %B").to_string();
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![inbox_source::Change::Collection(inbox_source::Collection { key: "demo:INBOX".into(), name: "Inbox".into(), role: inbox_source::Role::Inbox })];
            let mail = [
                ("next", format!("Your tickets for {}", named(now + 5 * day)), "Doors open at 19:00."),
                ("past", format!("Your tickets for {}", named(now - 5 * day)), "Doors open at 19:00."),
                ("news", "What is on this month".to_owned(), "Three new shows."),
                ("more", "A new season".to_owned(), "Twelve evenings in the old theatre."),
            ];
            for (n, (id, name, from, subject, preview)) in [
                ("bill", "Harbor Power", "bills@harborpower.example", "Your bill for last month".to_owned(), format!("Amount due: $96.42. Please pay by {}.", named(now - 5 * day))),
                ("meter", "Harbor Power", "news@harborpower.example", "A new meter is on the way".to_owned(), "We are changing them street by street.".to_owned()),
                ("water", "City Water", "billing@citywater.example", "Your water bill".to_owned(), format!("Amount due: $40.10, due {}.", named(now - 5 * day))),
                ("thanks", "City Water", "billing@citywater.example", "Thank you for your payment".to_owned(), "We have received $40.10. There is nothing more to do.".to_owned()),
            ]
            .iter()
            .enumerate()
            {
                // (The thanks came after the bill.)
                let sent = now - (if *id == "thanks" { 2 } else { n as i64 + 12 }) * day;
                changes.extend(make_entry("demo", &format!("c-{id}"), &format!("e-{id}"), name, from, "me@demo.test", subject, preview, sent, "Promotions"));
            }
            for (n, (id, subject, preview)) in mail.iter().enumerate() {
                changes.extend(make_entry("demo", &format!("c-{id}"), &format!("e-{id}"), "Lantern Arts", "box@lanternarts.example", "me@demo.test", subject, preview, now - (n as i64 + 10) * day, "Promotions"));
            }
            store.ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
        }
        let mail_named = format!("Your tickets for {}", named(now + 5 * day));
        let mut engine = start_engine(&tmp.0);
        let query = ViewQuery {
            route: Route { scope: inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(inbox_api::BUCKET_EVERYTHING_ELSE)), ..Route::default() },
            fold: Some(inbox_api::Fold::default()),
            limit: 200,
            ..ViewQuery::new(PresetId::Column)
        };
        let rows = match ask(&mut engine, Command::View(query)) {
            Ok(Answer::View(v)) => v.rows,
            other => panic!("expected View, got {other:?}"),
        };
        let theirs = rows.iter().find_map(|r| if let Row::Sender(s) = r { (s.name == "Lantern Arts").then_some(s) } else { None }).expect("the theatre's row");
        let ids = |keys: Vec<Key>| keys.into_iter().map(|k| k.id).collect::<Vec<_>>();
        assert_eq!(ids(theirs.keys()), ["c-next", "c-past", "c-news", "c-more"]);
        assert_eq!(ids(theirs.rest()), ["c-past", "c-news", "c-more"]);
        let on = |days: i64| LocalClock { now_ms: now + days * day, ..LocalClock::now() }.today();
        let coming = theirs.next_ahead().expect("the tickets");
        assert_eq!((coming.when, coming.subject.as_str()), (inbox_api::Ahead::Day(on(5)), mail_named.as_str()), "the closed row shows them, not the newest");
        // A bill five days late stands, and is not cleared; one whose payment was thanked for doesn't.
        let of = |name: &str| rows.iter().find_map(|r| if let Row::Sender(s) = r { (s.name == name).then_some(s) } else { None }).expect("the sender's row");
        assert_eq!((of("Harbor Power").next_ahead().map(|c| c.when), ids(of("Harbor Power").rest())), (Some(inbox_api::Ahead::Due(on(-5))), vec!["c-meter".to_owned()]));
        assert_eq!((of("City Water").next_ahead(), of("City Water").rest().len()), (None, 2));
        let groups = match ask(&mut engine, Command::SenderGroups) {
            Ok(Answer::SenderGroups(g)) => g,
            other => panic!("expected SenderGroups, got {other:?}"),
        };
        let theirs = groups.iter().find(|g| g.sender == "box@lanternarts.example").expect("the theatre");
        assert_eq!(theirs.conversations, ["c-past", "c-news", "c-more"]);
    }

    /// Everything Else folded by sender, page by page: every conversation is behind exactly one row
    /// or is one, counts and unread are the unfolded list's, and an open sender's stand under it.
    #[test]
    fn a_folded_list_holds_what_the_unfolded_one_does() {
        let tmp = TempProfile::new("fold");
        let now = LocalClock::now().now_ms;
        let hour = 3_600_000;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![inbox_source::Change::Collection(inbox_source::Collection { key: "demo:INBOX".into(), name: "Inbox".into(), role: inbox_source::Role::Inbox })];
            for n in 0..132i64 {
                // A shop on three addresses, a sender who wrote twice, forty who wrote once, and
                // one who wrote twice pretending to be somebody else.
                let (name, from) = match n {
                    0..88 => ("Loud Shop".to_owned(), format!("n{}@loudshop.com", n % 3)),
                    88..90 => ("Quill Club".to_owned(), "club@quill.example".to_owned()),
                    130..132 => ("PayPal".to_owned(), "service@paypa1.com".to_owned()),
                    _ => (format!("Once {n}"), format!("hi@once{n}.example")),
                };
                changes.extend(make_entry("demo", &format!("c{n:03}"), &format!("e{n:03}"), &name, &from, "me@demo.test", &format!("Offer {n}"), "Half price until Friday.", now - (n + 1) * 5 * hour, "Promotions"));
            }
            // Three more of the shop's, which the person moved to Needs you.
            for n in 0..3i64 {
                changes.extend(make_entry("demo", &format!("moved{n}"), &format!("moved-e{n}"), "Loud Shop", "n0@loudshop.com", "me@demo.test", "About your order", "Which size did you want?", now - (n + 1) * hour, "Promotions"));
            }
            store.ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
            for n in 0..3 {
                let moved = inbox_api::TriageFeedback { thread_key: Key::new("demo", format!("moved{n}")), bucket: None, section: Some(inbox_api::HomeSection::NeedsYou), treatment: None, remember_sender: false };
                store.set_triage_override(&moved, now).expect("moved by hand");
            }
        }
        let mut engine = start_engine(&tmp.0);
        let query = |fold: Option<inbox_api::Fold>| ViewQuery {
            route: Route { scope: inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(inbox_api::BUCKET_EVERYTHING_ELSE)), ..Route::default() },
            fold,
            limit: 7,
            ..ViewQuery::new(PresetId::Column)
        };
        let mut whole = |fold: Option<inbox_api::Fold>| {
            let mut q = query(fold);
            let (mut rows, mut page) = (vec![], None);
            loop {
                let p = match ask(&mut engine, Command::View(q.clone())) {
                    Ok(Answer::View(v)) => v,
                    other => panic!("expected View, got {other:?}"),
                };
                rows.extend(p.rows.clone());
                q.after = p.next.clone();
                q.at_revision = Some(p.revision);
                let more = p.next.is_some();
                page.get_or_insert(p);
                if !more {
                    return (rows, page.expect("a page"));
                }
            }
        };
        let (flat, flat_page) = whole(None);
        let (rows, page) = whole(Some(inbox_api::Fold::default()));
        assert_eq!(rows.len(), page.rows_total);
        assert_eq!((page.count.total, page.count.unread), (flat_page.count.total, flat_page.count.unread), "folding changes no count");
        let ids = |rows: &[Row]| -> Vec<String> {
            let mut v: Vec<String> = rows
                .iter()
                .flat_map(|r| match r {
                    Row::Thread(t) | Row::Member { row: t, .. } => vec![t.key.id.clone()],
                    Row::Sender(s) if !s.open => s.keys().into_iter().map(|k| k.id).collect(),
                    _ => vec![],
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(ids(&rows), ids(&flat));
        assert_eq!(ids(&flat).len(), 132);
        let senders: Vec<(&str, usize, usize)> = rows.iter().filter_map(|r| if let Row::Sender(s) = r { Some((s.name.as_str(), s.count.total, s.count.unread)) } else { None }).collect();
        assert_eq!(senders, [("Loud Shop", 88, 88), ("Quill Club", 2, 2)]);
        // A scam's warning is on its row, so the row is there to carry it.
        let warned: Vec<&str> = rows.iter().filter_map(|r| if let Row::Thread(t) = r { t.warning.as_deref() } else { None }).collect();
        assert_eq!(warned, ["Pretends to be paypal.com"; 2]);
        // Never two headings of the same words, nor one with nothing under it.
        assert!(rows.windows(2).all(|w| !matches!((&w[0], &w[1]), (Row::Heading { .. }, Row::Heading { .. }))) && !matches!(rows.last(), Some(Row::Heading { .. })));
        // Open: the shop's 88 follow its row, newest first, the last one marked.
        let (open, _) = whole(Some(inbox_api::Fold { open: vec!["co:loudshop.com".into()], never: vec![] }));
        assert_eq!(open.len(), rows.len() + 88);
        assert_eq!(ids(&open), ids(&flat));
        let at = open.iter().position(|r| matches!(r, Row::Sender(s) if s.open)).expect("the shop's row");
        let under: Vec<(i64, bool)> = open[at + 1..].iter().map_while(|r| if let Row::Member { row, last, .. } = r { Some((row.facts.date, *last)) } else { None }).collect();
        assert_eq!(under.len(), 88);
        assert!(under.windows(2).all(|w| w[0].0 >= w[1].0) && under.iter().filter(|u| u.1).count() == 1 && under[87].1);
        // Never folded: all of its mail is back among the days.
        let (never, _) = whole(Some(inbox_api::Fold { open: vec![], never: vec!["co:loudshop.com".into()] }));
        assert_eq!(ids(&never), ids(&flat));
        assert!(!never.iter().any(|r| matches!(r, Row::Sender(s) if s.name == "Loud Shop")));
        // All of the shop's done at once, from its row: one change, gone from here, one Undo.
        let mut shown = || match ask(&mut engine, Command::View(ViewQuery { limit: 200, ..query(Some(inbox_api::Fold::default())) })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let before = shown();
        let shop = before.rows.iter().find_map(|r| if let Row::Sender(s) = r { (s.name == "Loud Shop").then(|| s.keys()) } else { None }).expect("the shop's row");
        assert_eq!(shop.len(), 88);
        // Asked of a list that has changed since, nothing is done: it is asked again, of the same ones.
        let old = Command::Act { target: inbox_api::Target::Threads(shop.clone()), view: query(None), revision: before.revision - 1, edit: inbox_api::Edit::Archive, seen: vec![] };
        assert!(matches!(ask(&mut engine, old), Err(inbox_api::Fault::Stale)));
        // Its newest came as the key was pressed: only what the row stood for then is done.
        let (late, seen) = shop.split_first().map(|(l, s)| (l.clone(), s.to_vec())).expect("88 of them");
        let act = Command::Act { target: inbox_api::Target::Threads(seen), view: query(None), revision: before.revision, edit: inbox_api::Edit::Archive, seen: vec![] };
        let op = match ask(&mut engine, act) {
            Ok(Answer::Action(op)) => op,
            other => panic!("expected Action, got {other:?}"),
        };
        let left = match ask(&mut engine, Command::View(ViewQuery { limit: 200, ..query(Some(inbox_api::Fold::default())) })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        assert_eq!(left.count.total, before.count.total - 87);
        assert!(left.rows.iter().any(|r| matches!(r, Row::Thread(t) if t.key == late)), "the one that had just come is still here");
        assert!(ask(&mut engine, Command::Undo(op)).is_ok());
        let before = match ask(&mut engine, Command::View(ViewQuery { limit: 200, ..query(Some(inbox_api::Fold::default())) })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        assert!(before.rows.iter().any(|r| matches!(r, Row::Sender(s) if s.keys() == shop)), "exactly those are back");
        let act = Command::Act { target: inbox_api::Target::Threads(shop), view: query(None), revision: before.revision, edit: inbox_api::Edit::Archive, seen: vec![] };
        let op = match ask(&mut engine, act) {
            Ok(Answer::Action(op)) => op,
            other => panic!("expected Action, got {other:?}"),
        };
        let mut shown = || match ask(&mut engine, Command::View(ViewQuery { limit: 200, ..query(Some(inbox_api::Fold::default())) })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let done = shown();
        assert_eq!((done.count.total, done.count.unread), (before.count.total - 88, before.count.unread - 88));
        assert!(!done.rows.iter().any(|r| matches!(r, Row::Sender(s) if s.name == "Loud Shop")));
        assert!(ask(&mut engine, Command::Undo(op)).is_ok());
        let back = match ask(&mut engine, Command::View(ViewQuery { limit: 200, ..query(Some(inbox_api::Fold::default())) })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        assert_eq!(back.count, before.count);
        assert_eq!(ids(&back.rows), ids(&before.rows));
        // Pinned, one of the shop's keeps a row of its own there too.
        assert!(matches!(ask(&mut engine, Command::Pin { keys: vec![Key::new("demo", "c005")], on: true }), Ok(Answer::Action(_))));
        let pinned = match ask(&mut engine, Command::View(ViewQuery { limit: 200, ..query(Some(inbox_api::Fold::default())) })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        assert!(pinned.rows.iter().any(|r| matches!(r, Row::Thread(t) if t.key.id == "c005")));
        assert!(pinned.rows.iter().any(|r| matches!(r, Row::Sender(s) if s.name == "Loud Shop" && s.count.total == 87)));
        // What needs the person never folds, whatever is asked.
        let needs = match ask(&mut engine, Command::View(ViewQuery { route: Route { tab: Some("needs_you"), ..Route::default() }, fold: Some(inbox_api::Fold::default()), ..ViewQuery::new(PresetId::Splits) })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        // A reply came to one of two since the person looked: that one stays, and so it does alone.
        let unread: Vec<&inbox_api::Summary> = flat.iter().filter_map(|r| if let Row::Thread(t) = r { t.facts.unread.then_some(t) } else { None }).take(2).collect();
        let saw = |t: &inbox_api::Summary, less: usize| inbox_api::Shown { key: t.key.clone(), messages: Some(t.facts.messages - less), date_ms: t.facts.date - less as i64, stays: false };
        let mut done = |of: Vec<(&inbox_api::Summary, usize)>| {
            let revision = match ask(&mut engine, Command::View(query(None))) {
                Ok(Answer::View(v)) => v.revision,
                other => panic!("expected View, got {other:?}"),
            };
            let target = inbox_api::Target::Threads(of.iter().map(|(t, _)| t.key.clone()).collect());
            ask(&mut engine, Command::Act { target, view: query(None), revision, edit: inbox_api::Edit::Archive, seen: of.iter().map(|(t, less)| saw(t, *less)).collect() })
        };
        assert!(matches!(done(vec![(unread[0], 1), (unread[1], 0)]), Ok(Answer::Bulk { conversations: 1, left, .. }) if left == [unread[0].key.clone()]));
        assert!(matches!(done(vec![(unread[0], 1)]), Err(inbox_api::Fault::Provider(p)) if p.reason == "cameMeanwhile"));
        assert!(matches!(done(vec![(unread[0], 0)]), Ok(Answer::Action(_))), "seen as it is, it goes");
        assert!(!needs.rows.iter().any(|r| matches!(r, Row::Sender(_))));
        assert_eq!(needs.rows.iter().filter(|r| matches!(r, Row::Thread(t) if t.key.id.starts_with("moved"))).count(), 3, "each its own row, moved there by hand");
    }

    #[test]
    fn pin_orders_above_today_and_undo_restores() {
        let tmp = TempProfile::new("pin");
        let seed_clock = LocalClock::now();
        let now = seed_clock.now_ms;
        // Clamp to local midnight so a run in the first minute after midnight still seeds `c_today`
        // on today's calendar day rather than yesterday.
        let today_ms = (now - 60_000).max(seed_clock.day_start(now, 0));
        assert_eq!(inbox_core::list::date_heading(&seed_clock, today_ms), "Today");
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];
            changes.extend(make_entry(
                "demo",
                "c_today",
                "e_today",
                "Alice",
                "alice@example.com",
                "me@demo.test",
                "Today thread",
                "Latest update",
                today_ms,
                "People",
            ));
            changes.extend(make_entry(
                "demo",
                "c_old",
                "e_old",
                "Bob",
                "bob@example.com",
                "me@demo.test",
                "Older pinned thread",
                "Important reference",
                now - 3 * 86_400_000,
                "People",
            ));
            store
                .ingest(
                    "demo",
                    "seed",
                    inbox_source::ChangePage {
                        changes,
                        end: inbox_source::PageEnd::Complete("1".into()),
                    },
                )
                .expect("ingest");
        }

        let mut engine = start_engine(&tmp.0);
        let pinned_key = Key::new("demo", "c_old");

        // Pin the older conversation
        let op = match ask(&mut engine, Command::Pin {
            keys: vec![pinned_key.clone()],
            on: true,
        }) {
            Ok(Answer::Action(op)) => op,
            other => panic!("expected Action, got {other:?}"),
        };

        // List page in Splits preset shows "Pinned" heading ABOVE the date heading with no duplicates
        let mut q = ViewQuery::new(PresetId::Splits);
        q.route = Route {
            tab: Some(inbox_domain::statics::Text::from("important")),
            ..Route::default()
        };
        let before_view = LocalClock::now();
        let page = match ask(&mut engine, Command::View(q.clone())) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let after_view = LocalClock::now();
        assert_eq!(page.count.total, 2);
        let labels: Vec<String> = page
            .rows
            .iter()
            .map(|r| match r {
                Row::Heading { label, count, .. } => format!("H:{label}({count})"),
                Row::Thread(t) => format!("T:{}:pinned={}", t.key.id, t.pinned),
                _ => "OTHER".into(),
            })
            .collect();
        // Normally "Today"; if local midnight crossed between seeding and View, `c_today` legitimately
        // moves into "Yesterday" while Pinned still orders above it.
        let valid_headings = [
            inbox_core::list::date_heading(&before_view, today_ms),
            inbox_core::list::date_heading(&after_view, today_ms),
        ];
        assert!(
            valid_headings.iter().any(|heading| {
                labels
                    == vec![
                        "H:Pinned(1)".to_owned(),
                        "T:c_old:pinned=true".to_owned(),
                        format!("H:{heading}(1)"),
                        "T:c_today:pinned=false".to_owned(),
                    ]
            }),
            "unexpected rows {labels:?}; expected date heading in {valid_headings:?}"
        );

        // Undo via UndoMail(op) (same path used by Z and MCP undo) restores normal order!
        assert!(matches!(ask(&mut engine, Command::UndoMail(op)), Ok(Answer::Configured)));
        let page2 = match ask(&mut engine, Command::View(q)) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        assert!(
            !page2
                .rows
                .iter()
                .any(|r| matches!(r, Row::Heading { label, .. } if label == "Pinned"))
        );
        let ids: Vec<String> = page2
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["c_today", "c_old"]);
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    #[test]
    fn watched_thread_in_other_emits_watched_arrival() {
        let tmp = TempProfile::new("watch");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            store.arrivals_from("demo", now - 60_000).expect("arrivals_from");
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
            ];
            changes.extend(make_entry(
                "demo",
                "c_promo",
                "e_1",
                "Promo Bot",
                "news@promo.example",
                "me@demo.test",
                "Weekly digest",
                "Digest item 1",
                now - 10_000,
                "Newsletters",
            ));
            store
                .ingest(
                    "demo",
                    "seed",
                    inbox_source::ChangePage {
                        changes,
                        end: inbox_source::PageEnd::Complete("1".into()),
                    },
                )
                .expect("ingest");
        }

        let mut engine = start_engine(&tmp.0);
        let key = Key::new("demo", "c_promo");
        assert!(matches!(
            ask(&mut engine, Command::WatchThread { key: key.clone(), on: true }),
            Ok(Answer::Configured)
        ));
        let watched = match ask(&mut engine, Command::WatchedThreads) {
            Ok(Answer::Watched(w)) => w,
            other => panic!("expected Watched, got {other:?}"),
        };
        assert_eq!(watched, vec![key.clone()]);

        let arrivals = match ask(&mut engine, Command::NewMail {
            after: 0,
            limit: 20,
            for_notification: false,
        }) {
            Ok(Answer::Arrivals(a)) => a,
            other => panic!("expected Arrivals, got {other:?}"),
        };
        assert_eq!(arrivals.items.len(), 1);
        assert_eq!(arrivals.items[0].key, key);
        assert!(arrivals.items[0].watched);
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    #[test]
    fn expired_signin_code_auto_archives_and_cold_sales_routes_to_other() {
        let tmp = TempProfile::new("tidy");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];
            // Expired 2FA code (25 min old, untouched) -> should auto-archive
            changes.extend(make_entry(
                "demo",
                "c_2fa_old",
                "e_2fa_old",
                "Harbor",
                "auth@harbor.example",
                "me@demo.test",
                "Your verification code is 482910",
                "Enter 482910 to sign in to Harbor.",
                now - 25 * 60 * 1000,
                "Notifications",
            ));
            // Fresh 2FA code (3 min old) -> must NOT auto-archive yet
            changes.extend(make_entry(
                "demo",
                "c_2fa_new",
                "e_2fa_new",
                "Harbor",
                "auth@harbor.example",
                "me@demo.test",
                "Your verification code is 991234",
                "Enter 991234 to sign in to Harbor.",
                now - 3 * 60 * 1000,
                "Notifications",
            ));
            // Cold sales outreach (first-time sender + opt-out phrase) -> should move to Other
            changes.extend(make_entry(
                "demo",
                "c_sales",
                "e_sales",
                "Sales Rep",
                "alex@outboundsales.example",
                "me@demo.test",
                "Quick question",
                "Hey, want 15 minutes? Reply stop to opt out of future emails.",
                now - 120_000,
                "People",
            ));
            // Normal human mail -> must stay in Important
            changes.extend(make_entry(
                "demo",
                "c_human",
                "e_human",
                "Dana",
                "dana@friend.example",
                "me@demo.test",
                "Coffee tomorrow?",
                "Are you free around 10am?",
                now - 60_000,
                "People",
            ));
            arrive(&mut store, changes);
        }

        let mut engine = start_engine(&tmp.0);

        // 1. Enable auto-archive sign-in codes -> sweeps the 25-min old code immediately, leaves fresh one
        assert!(matches!(
            ask(&mut engine, Command::SetAutoArchiveSignin(true)),
            Ok(Answer::Configured)
        ));
        let all_inbox = match ask(&mut engine, Command::View(ViewQuery {
            route: Route { all: true, ..Route::default() },
            ..ViewQuery::new(PresetId::Splits)
        })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let inbox_ids: Vec<String> = all_inbox
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert!(!inbox_ids.contains(&"c_2fa_old".to_owned()), "expired 2FA code must be archived");
        assert!(inbox_ids.contains(&"c_2fa_new".to_owned()), "fresh 2FA code must stay in inbox");

        // Reversible log entry exists in Autopilot runs and Undo restores it (without re-archiving!)
        let autopilot = match ask(&mut engine, Command::Rules) {
            Ok(Answer::Autopilot(a)) => a,
            other => panic!("expected Autopilot, got {other:?}"),
        };
        let signin_run = autopilot
            .runs
            .iter()
            .find(|r| r.rule == "builtin:auto-archive-signin")
            .expect("reversible log entry");
        assert_eq!(signin_run.key, Key::new("demo", "c_2fa_old"));
        assert!(matches!(
            ask(&mut engine, Command::UndoRuleRun(signin_run.seq)),
            Ok(Answer::Autopilot(_))
        ));
        // Running another sweep must NOT re-archive the undone code
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(0))
        ));

        // 2. Enable and run the built-in cold-sales quiet rule
        let mut tpl = cold_sales_template(true);
        assert_eq!(tpl.when, vec![Condition::Outreach]);
        assert_eq!(tpl.then, vec![Action::Quiet]);
        tpl.revision = 1;
        assert!(matches!(
            ask(&mut engine, Command::PutRule(tpl.clone())),
            Ok(Answer::Autopilot(_))
        ));
        assert!(matches!(
            ask(&mut engine, Command::RunRule(tpl.id.clone())),
            Ok(Answer::Autopilot(_))
        ));

        // Verify c_sales moved from Important to Other (and is NOT in Trash/Spam), while c_human stayed in Important!
        let important_page = match ask(&mut engine, Command::View(ViewQuery {
            route: Route {
                tab: Some(inbox_domain::statics::Text::from("important")),
                ..Route::default()
            },
            ..ViewQuery::new(PresetId::Splits)
        })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let imp_ids: Vec<String> = important_page
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert!(imp_ids.contains(&"c_human".to_owned()));
        assert!(!imp_ids.contains(&"c_sales".to_owned()), "cold sales must leave Important");

        // Quiet files it as Promotions: Aplos's Everything Else bucket, out of every Home tab.
        let other_page = match ask(&mut engine, Command::View(ViewQuery {
            route: Route {
                scope: inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(inbox_api::BUCKET_EVERYTHING_ELSE)),
                ..Route::default()
            },
            ..ViewQuery::new(PresetId::Column)
        })) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        let other_ids: Vec<String> = other_page
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect();
        assert!(other_ids.contains(&"c_sales".to_owned()), "cold sales must appear in Everything Else");

        engine.stop_within(std::time::Duration::from_secs(2));
    }

    fn make_html_entry(
        a: &str,
        conv: &str,
        entry: &str,
        from_name: &str,
        from_addr: &str,
        to_addr: &str,
        subject: &str,
        preview: &str,
        body_bytes: usize,
        date_ms: i64,
        category: &str,
        unread: bool,
        starred: bool,
    ) -> Vec<inbox_source::Change> {
        vec![
            inbox_source::Change::Conversation(inbox_source::Conversation {
                key: conv.into(),
                title: subject.into(),
                last_ms: date_ms,
                category: category.into(),
                team: false,
            }),
            inbox_source::Change::Entry(inbox_source::Entry {
                size_estimate: None,
                key: entry.into(),
                conversation: conv.into(),
                author: inbox_source::Actor {
                    name: from_name.into(),
                    endpoint: Some(from_addr.into()),
                },
                to: vec![inbox_source::Actor {
                    name: "Me".into(),
                    endpoint: Some(to_addr.into()),
                }],
                cc: vec![],
                date_ms,
                preview: preview.into(),
                unread,
                starred,
                collections: vec![format!("{a}:INBOX")],
                parts: vec![inbox_source::Part {
                    charset: Some("utf-8".into()),
                    cid: None,
                    key: "1".into(),
                    media_type: "text/html".into(),
                    filename: None,
                    bytes: body_bytes as u64,
                    size_estimated: false,
                    downloadable: true,
                }],
                quoted: None,
                invite: None,
            }),
        ]
    }

    /// A page of mail and then the text of each message, as its preview has it, where that is the whole
    /// of its first part.
    fn arrive(store: &mut Store, changes: Vec<inbox_source::Change>) {
        let texts: Vec<(String, String)> = changes
            .iter()
            .filter_map(|c| match c {
                inbox_source::Change::Entry(e) if e.parts.first().is_some_and(|p| p.bytes == e.preview.len() as u64) => Some((e.key.clone(), e.preview.clone())),
                _ => None,
            })
            .collect();
        store
            .ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) })
            .expect("ingest");
        for (entry, text) in texts {
            store.cache_message_parts("demo", &entry, None, vec![("1".into(), text.clone().into_bytes(), Some(text))], None, false).expect("its text");
        }
    }

    fn inbox_thread_ids(engine: &mut Engine) -> Vec<String> {
        let page = match ask(
            engine,
            Command::View(ViewQuery {
                route: Route {
                    all: true,
                    ..Route::default()
                },
                ..ViewQuery::new(PresetId::Splits)
            }),
        ) {
            Ok(Answer::View(v)) => v,
            other => panic!("expected View, got {other:?}"),
        };
        page.rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(t) => Some(t.key.id.clone()),
                _ => None,
            })
            .collect()
    }

    /// A preview can end in the middle of a code, and a mail's HTML can say another one than its text. So
    /// neither the row, the open mail, the notification nor the sorting offers one until all of it is here.
    #[test]
    fn a_code_waits_until_all_of_the_mail_is_here() {
        let tmp = TempProfile::new("code-half");
        let now = LocalClock::now().now_ms;
        let filler = "We take care of your account. ".repeat(5);
        let text = format!("{filler}Your login code is 482913.");
        let html = format!("<p>{text}</p>");
        let preview = &text.clone()[..text.len() - 3];
        let start = text.clone();
        let part = |key: &str, media_type: &str, bytes: usize| inbox_source::Part { charset: Some("utf-8".into()), cid: None, key: key.into(), media_type: media_type.into(), filename: None, bytes: bytes as u64, size_estimated: false, downloadable: true };
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        store.arrivals_from("demo", now - 3_600_000).expect("caught up");
        let mut mail = make_entry("demo", "c_code", "e_code", "Harbor", "login@harbor.example", "me@demo.test", "Your login code", preview, now - 60_000, "Notifications");
        for change in &mut mail {
            if let inbox_source::Change::Entry(e) = change {
                e.parts = vec![part("1", "text/plain", text.len()), part("2", "text/html", html.len())];
            }
        }
        arrive(&mut store, mail);
        let headers = inbox_source::MailHeaders { unsubscribe: None, unsubscribe_post: false, bcc: vec![], delivery_addresses: Default::default(), mid: String::new(), refs: vec![], reply_to: vec![], subject: "Your login code".into(), signals: Default::default(), authenticated: Some("harbor.example".into()) };
        store.refresh_headers("demo", "e_code", &headers).expect("headers");
        // The row's, the open mail's, the notification's, the sorting's
        // button; and whether that knows it's about a code.
        let codes = |store: &Store| {
            let row = crate::read::newest_signin(store, "demo", "c_code", "Your login code", preview, now - 60_000).expect("read").and_then(|f| f.code_to_copy);
            let new = crate::read::new_mail(store, 0, 10).expect("new mail").items.remove(0);
            let told = new.code_to_copy;
            let open = crate::read::reader(store, 1, &Default::default(), Key::new("demo", "c_code"), None).expect("read").messages.remove(0).code_to_copy;
            let snap = crate::ai::heuristic::snapshot_thread(store, "demo", "c_code").expect("read").expect("there");
            let sorted = crate::ai::heuristic::classify(&snap, now).record;
            let button = sorted.row_actions.iter().chain(&sorted.reader_actions).find_map(|a| a.code.clone());
            (row, open, told, button, sorted.why)
        };
        let why = "Sign-in verification code";
        let none = (None, None, None, None, Some(why.to_owned()));
        assert_eq!(codes(&store), none, "only the preview is here");
        store.cache_message_parts("demo", "e_code", None, vec![("1".into(), text.clone().into_bytes(), Some(text.clone()))], None, false).expect("its text");
        assert_eq!(codes(&store), none, "its HTML isn't here");
        store.cache_message_parts("demo", "e_code", None, vec![("2".into(), html.into_bytes(), Some(text))], None, false).expect("its HTML");
        let whole = || Some("482913".to_owned());
        assert_eq!(codes(&store), (whole(), whole(), whole(), whole(), Some(why.to_owned())));
        // Only its beginning, for being too large.
        store.cache_message_parts_cut("demo", "e_code", None, vec![("1".into(), start.clone().into_bytes(), Some(start))], None, false, &["1".into()]).expect("cut");
        assert_eq!(codes(&store), none, "a part of it was cut");
    }

    /// A mail's text of one part, all of it here, or not yet (None).
    fn arrive_with(store: &mut Store, conv: &str, entry: &str, subject: &str, preview: &str, text: Option<&str>, date_ms: i64) {
        arrive(store, make_html_entry("demo", conv, entry, "Harbor", "login@harbor.example", "me@demo.test", subject, preview, 7, date_ms, "Notifications", true, false));
        if let Some(text) = text {
            store.cache_message_parts("demo", entry, None, vec![("1".into(), b"<p></p>".to_vec(), Some(text.into()))], None, false).expect("its text");
        }
    }

    /// The notification's code is the one the row has, and each mail's own where a conversation has two. Old
    /// mail isn't read for one, and a number below the preview is none: it can be anything.
    #[test]
    fn a_notification_reads_what_the_row_reads() {
        let tmp = TempProfile::new("code-told");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        store.arrivals_from("demo", now - 86_400_000).expect("caught up");
        let hello = "Hello, and thank you for being with Harbor. ".repeat(6);
        let below = format!("{hello}\n\nYour verification code is 482913.");
        arrive_with(&mut store, "c_below", "e_below", "Sign in to Harbor", &hello, Some(&below), now - 60_000);
        arrive_with(&mut store, "c_old", "e_old", "Your login code", "Your login code is 111111.", Some("Your login code is 111111."), now - 7_200_000);
        let device = format!("{hello}\n\nOn your device, enter W3K9-QT2F.");
        arrive_with(&mut store, "c_device", "e_device", "Your sign-in code", &hello, Some(&device), now - 60_000);
        arrive_with(&mut store, "c_two", "e_one", "Your login code", "Your login code is 333333.", Some("Your login code is 333333."), now - 120_000);
        arrive_with(&mut store, "c_two", "e_two", "Your login code", "Your login code is 444444.", None, now - 60_000);
        let told = |store: &Store, entry: &str| {
            let a = crate::read::new_mail(store, 0, 20).expect("new mail").items.into_iter().find(|a| a.message == entry).unwrap_or_else(|| panic!("{entry} is new"));
            a.code_to_copy
        };
        let row = |store: &Store, conv: &str, subject: &str, preview: &str| crate::read::newest_signin(store, "demo", conv, subject, preview, now - 60_000).expect("read").and_then(|f| f.code_to_copy);
        assert_eq!(told(&store, "e_below"), None, "below the preview");
        for (n, (subject, preview, text)) in [
            ("[harbor/app] Login page: split the code", "Nadia asked for your review.", "I moved the code for the redirect into its own file; it now starts on line 1482."),
            ("News from Harbor", "Log in to see your statement.", "For your file at the front desk the code is 77120."),
        ].into_iter().enumerate() {
            let (conv, entry) = (format!("c_far{n}"), format!("e_far{n}"));
            assert!(crate::ai::glance::code_to_copy(subject, &format!("{preview}\n\n{text}"), None).is_some(), "the whole text gives one, or this tests nothing: {subject}");
            arrive_with(&mut store, &conv, &entry, subject, preview, Some(&format!("{preview}\n\n{text}")), now - 60_000);
            assert_eq!((told(&store, &entry), row(&store, &conv, subject, preview)), (None, None), "{subject}");
        }
        assert_eq!(told(&store, "e_old"), None, "two hours old");
        assert_eq!(told(&store, "e_device"), None, "read, and it has none to offer");
        assert_eq!((told(&store, "e_one"), told(&store, "e_two")), (Some("333333".into()), None));
        assert_eq!(row(&store, "c_two", "Your login code", "Your login code is 444444."), None, "not the last mail's");
        store.cache_message_parts("demo", "e_two", None, vec![("1".into(), b"<p></p>".to_vec(), Some("Your login code is 444444.".into()))], None, false).expect("its text");
        assert_eq!((told(&store, "e_two"), row(&store, "c_two", "Your login code", "Your login code is 444444.")), (Some("444444".into()), Some("444444".into())));
    }

    /// The open mail offers the code its row has, where only the title says that it's one, or the HTML; and
    /// neither does where all of it has two.
    #[test]
    fn an_open_mail_offers_what_its_row_does() {
        let tmp = TempProfile::new("code-open");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        let two = format!("Your login code is 482913. It expires in 10 minutes.\n\n{}\n\nIf you contact us, give this support code: 77120.", "We take care of your account. ".repeat(20));
        for (n, (subject, text, code)) in [
            ("482913 is your Harbor login code", "Enter it to finish signing in. It expires in 10 minutes.", Some("482913")),
            ("Your Harbor verification code: 482913", "Enter 482913 to continue. Expires in 10 minutes.", Some("482913")),
            ("Your Harbor login code", two.as_str(), None),
        ].into_iter().enumerate() {
            let (conv, entry) = (format!("c_open{n}"), format!("e_open{n}"));
            let preview = &text[..text.len().min(50)];
            arrive_with(&mut store, &conv, &entry, subject, preview, Some(text), now - 60_000);
            let row = crate::read::newest_signin(&store, "demo", &conv, subject, preview, now - 60_000).expect("read").and_then(|f| f.code_to_copy);
            let open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", &conv), None).expect("read").messages.remove(0).code_to_copy;
            assert_eq!((row.as_deref(), open.as_deref()), (code, code), "{subject}");
        }
        // Its plain part is there and empty.
        let html = "<p>Your verification code is 482913.</p>";
        arrive(&mut store, make_html_entry("demo", "c_html", "e_html", "Harbor", "login@harbor.example", "me@demo.test", "Sign in to Harbor", "Hello", html.len(), now - 60_000, "Notifications", true, false));
        store.cache_message_parts("demo", "e_html", None, vec![("1".into(), html.as_bytes().to_vec(), Some(" ".into()))], None, false).expect("its HTML");
        let open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", "c_html"), None).expect("read").messages.remove(0).code_to_copy;
        assert_eq!(open.as_deref(), Some("482913"));
    }

    /// Its lines are the preview's one line: every one of these had its Copy from there, and keeps it.
    #[test]
    fn a_code_on_a_line_of_its_own_keeps_its_copy() {
        let tmp = TempProfile::new("code-lines");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        store.arrivals_from("demo", now - 3_600_000).expect("caught up");
        for (n, (subject, text, code)) in [
            ("Ihr Bestätigungscode für Harbor", "Hallo,\n\nIhr Bestätigungscode zum Anmelden lautet:\n\n482913\n\nDer Code ist 10 Minuten gültig.", Some("482913")),
            ("Your Harbor login code", "Your login code is 738\u{a0}291. Valid for 10 minutes.", Some("738291")),
            ("Your Harbor sign-in code", "Sign in to Harbor\n\n731948\n\nEnter this code in your open browser tab within 10 minutes.", Some("731948")),
            ("Verify your Harbor sign-in", "Hello David,\n\nYour single-use verification code is:\n\n847 305\n\nEnter this code in your browser. It expires in 10 minutes.", Some("847305")),
            // Whole in the preview: a longer number that begins the same is another's.
            ("Your Harbor login code", "482913 is your Harbor login code. It expires in 10 minutes. Our support team is there for you day and night, and all of us wish you a good time with Harbor, wherever you are, today and tomorrow and every day.\n\nSupport code: 4829-1300", None),
            // Two lines' numbers never grow into one: the preview's own line has them so.
            ("Your Harbor login code", "Your verification code is:\n\nEnter 4829\n2026 Harbor Inc.", None),
            // Two of them further down.
            ("Your Harbor login code", "Your login code is 482913. It expires in 10 minutes. Our support team is there for you day and night, and all of us wish you a good time with Harbor, wherever you are, today and tomorrow and every day.\n\nWrite to us with the code 77120.", None),
        ].into_iter().enumerate() {
            let (conv, entry) = (format!("c_line{n}"), format!("e_line{n}"));
            let preview = inbox_store::text::preview(text, 200);
            arrive_with(&mut store, &conv, &entry, subject, &preview, Some(text), now - 60_000);
            assert!(crate::ai::glance::code(subject, &preview).is_some(), "the preview has one: {subject}");
            let row = crate::read::newest_signin(&store, "demo", &conv, subject, &preview, now - 60_000).expect("read").and_then(|f| f.code_to_copy);
            let told = crate::read::new_mail(&store, 0, 20).expect("new mail").items.into_iter().find(|a| a.message == entry).expect("it's new");
            assert_eq!(row.as_deref(), code, "{text}");
            assert_eq!(told.code_to_copy.as_deref(), code, "{text}");
        }
    }

    /// Card, Copy button (row and open reader), and notification all agree on common sign-in
    /// sentences and reject discount codes and permanent IDs.
    #[test]
    fn card_copy_and_notification_agree_on_common_sentences() {
        let tmp = TempProfile::new("code-shared");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        store.arrivals_from("demo", now - 3_600_000).expect("caught up");
        for (n, &(subject, text, expected)) in inbox_core::login_code::COMMON_SENTENCES.iter().enumerate() {
            let (conv, entry) = (format!("c_shared{n}"), format!("e_shared{n}"));
            let preview = inbox_store::text::preview(text, 200);
            arrive_with(&mut store, &conv, &entry, subject, &preview, Some(text), now - 60_000);
            let headers = inbox_source::MailHeaders {
                unsubscribe: None,
                unsubscribe_post: false,
                bcc: vec![],
                delivery_addresses: Default::default(),
                mid: String::new(),
                refs: vec![],
                reply_to: vec![],
                subject: subject.into(),
                signals: Default::default(),
                authenticated: Some("harbor.example".into()),
            };
            store.refresh_headers("demo", &entry, &headers).expect("headers");
            let facts = crate::read::newest_signin(&store, "demo", &conv, subject, &preview, now - 60_000).expect("read");
            let card = facts.as_ref().and_then(|f| f.code.as_deref());
            let row_copy = facts.as_ref().and_then(|f| f.code_to_copy.as_deref());
            let open_copy = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", &conv), None)
                .expect("read")
                .messages
                .remove(0)
                .code_to_copy;
            let arrival = crate::read::new_mail(&store, 0, 50)
                .expect("new mail")
                .items
                .into_iter()
                .find(|a| a.message == entry)
                .expect("arrival");
            assert_eq!(card, expected, "card: {subject} / {text}");
            assert_eq!(row_copy, expected, "row copy: {subject} / {text}");
            assert_eq!(open_copy.as_deref(), expected, "open copy: {subject} / {text}");
            assert_eq!(arrival.code_to_copy.as_deref(), expected, "notification copy: {subject} / {text}");
        }
    }

    /// Security warnings, replies/forwards inside a thread, unauthenticated forwards, missing
    /// message subjects, own/impostor mail, device codes, and reward/backup promos must never
    /// leak a Copy button, arrival code, or unread auto-archive.
    #[test]
    fn guards_block_leaks_across_row_reader_arrival_and_auto_archive() {
        let tmp = TempProfile::new("code-guards");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            store.arrivals_from("demo", now - 3_600_000).expect("caught up");

            let refresh = |store: &mut Store, entry: &str, subj: &str, auth: Option<&str>| {
                let headers = inbox_source::MailHeaders {
                    unsubscribe: None,
                    unsubscribe_post: false,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: String::new(),
                    refs: vec![],
                    reply_to: vec![],
                    subject: subj.into(),
                    signals: Default::default(),
                    authenticated: auth.map(str::to_owned),
                };
                store.refresh_headers("demo", entry, &headers).expect("headers");
            };

            // 1. Reply/forward/security-alert inside a thread whose title is "Sign in to Harbor".
            for (tag, msg_subj) in [
                ("re", "Re: Sign in to Harbor"),
                ("fwd", "Fwd: Sign in to Harbor"),
                ("sec", "Security alert: New sign-in"),
            ] {
                let (c, e) = (format!("c_{tag}"), format!("e_{tag}"));
                let body = "Use 482 913 to sign in to Harbor.";
                arrive_with(&mut store, &c, &e, "Sign in to Harbor", body, Some(body), now - 60_000);
                refresh(&mut store, &e, msg_subj, Some("harbor.example"));
                let facts = crate::read::newest_signin(&store, "demo", &c, "Sign in to Harbor", body, now - 60_000).expect("read");
                assert_eq!(facts.as_ref().and_then(|f| f.code.as_deref()), None, "{tag} card");
                assert_eq!(facts.as_ref().and_then(|f| f.code_to_copy.as_deref()), None, "{tag} row");
                let open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", &c), None)
                    .expect("reader")
                    .messages
                    .remove(0);
                assert_eq!(open.code_to_copy, None, "{tag} open");
                let arr = crate::read::new_mail(&store, 0, 100).expect("arrivals").items.into_iter().find(|a| a.message == e).expect("arrival");
                assert_eq!(arr.code_to_copy, None, "{tag} arrival");
            }

            // 2. Security warning email mentioning a used code: no code, security_alert = true.
            let sec_subj = "Security alert: New sign-in on Linux";
            let sec_body = "The verification code 482917 was used on a new device.";
            arrive_with(&mut store, "c_sec_used", "e_sec_used", sec_subj, sec_body, Some(sec_body), now - 60_000);
            refresh(&mut store, "e_sec_used", sec_subj, Some("harbor.example"));
            let sec_facts = crate::read::newest_signin(&store, "demo", "c_sec_used", sec_subj, sec_body, now - 60_000)
                .expect("read")
                .expect("facts");
            assert_eq!(sec_facts.code, None);
            assert_eq!(sec_facts.code_to_copy, None);
            assert!(sec_facts.security_alert, "security warning must keep security_alert = true");
            let sec_open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", "c_sec_used"), None)
                .expect("reader")
                .messages
                .remove(0);
            assert_eq!(sec_open.code_to_copy, None);
            let sec_arr = crate::read::new_mail(&store, 0, 100).expect("arrivals").items.into_iter().find(|a| a.message == "e_sec_used").expect("arrival");
            assert_eq!(sec_arr.code_to_copy, None);

            // 3. Unauthenticated forwarded plain sentence with quote.
            let fwd_subj = "Fwd: Sign in to Harbor";
            let fwd_body = "> Use 482 913 to sign in to Harbor.";
            arrive_with(&mut store, "c_unauth_fwd", "e_unauth_fwd", fwd_subj, fwd_body, Some(fwd_body), now - 60_000);
            refresh(&mut store, "e_unauth_fwd", fwd_subj, None);
            let fwd_facts = crate::read::newest_signin(&store, "demo", "c_unauth_fwd", fwd_subj, fwd_body, now - 60_000).expect("read");
            assert_eq!(fwd_facts.as_ref().and_then(|f| f.code_to_copy.as_deref()), None);
            let fwd_open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", "c_unauth_fwd"), None)
                .expect("reader")
                .messages
                .remove(0);
            assert_eq!(fwd_open.code_to_copy, None);
            let fwd_arr = crate::read::new_mail(&store, 0, 100).expect("arrivals").items.into_iter().find(|a| a.message == "e_unauth_fwd").expect("arrival");
            assert_eq!(fwd_arr.code_to_copy, None);

            // 4. Missing message subject (older profile) under a TV device-code thread subject.
            let tv_subj = "Sign in on your TV";
            let tv_body = "Use 482913 to sign in to Harbor.";
            arrive_with(&mut store, "c_tv_missing", "e_tv_missing", tv_subj, tv_body, Some(tv_body), now - 60_000);
            let tv_facts = crate::read::newest_signin(&store, "demo", "c_tv_missing", tv_subj, tv_body, now - 60_000).expect("read");
            assert_eq!(tv_facts.as_ref().and_then(|f| f.code.as_deref()), None);
            assert_eq!(tv_facts.as_ref().and_then(|f| f.code_to_copy.as_deref()), None);
            let tv_open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", "c_tv_missing"), None)
                .expect("reader")
                .messages
                .remove(0);
            assert_eq!(tv_open.code_to_copy, None);
            let tv_arr = crate::read::new_mail(&store, 0, 100).expect("arrivals").items.into_iter().find(|a| a.message == "e_tv_missing").expect("arrival");
            assert_eq!(tv_arr.code_to_copy, None);

            // 5. Own sent message (`from_me`) must never get `open_code`.
            let own_body = "Your sign-in code is 482917.";
            let mut own_mail = make_entry("demo", "c_from_me", "e_from_me", "Me", "me@demo.test", "other@harbor.example", "Your Harbor login code", own_body, now - 60_000, "Notifications");
            for ch in &mut own_mail {
                if let inbox_source::Change::Entry(e) = ch {
                    e.parts = vec![inbox_source::Part { charset: Some("utf-8".into()), cid: None, key: "1".into(), media_type: "text/plain".into(), filename: None, bytes: own_body.len() as u64, size_estimated: false, downloadable: true }];
                }
            }
            arrive(&mut store, own_mail);
            store.cache_message_parts("demo", "e_from_me", None, vec![("1".into(), own_body.as_bytes().to_vec(), Some(own_body.into()))], None, false).expect("cache");
            let own_open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", "c_from_me"), None)
                .expect("reader")
                .messages
                .remove(0);
            assert!(own_open.from_me);
            assert_eq!(own_open.code_to_copy, None);

            // 6. Impostor message must not leak `open_code` even when glance would match.
            let mut sent = make_entry("demo", "c_known", "e_known", "Me", "me@demo.test", "ana@northwind.example", "Lunch", "Friday?", now - 86_400_000, "People");
            for ch in &mut sent {
                if let inbox_source::Change::Entry(e) = ch {
                    e.to[0].name = "Ana Ruiz".into();
                }
            }
            let imp_body = "Your sign-in code is 482917.";
            sent.extend(make_entry("demo", "c_imp_open", "e_imp_open", "Ana Ruiz", "ana@quietpost.example", "me@demo.test", "Your Harbor login code", imp_body, now - 60_000, "Notifications"));
            arrive(&mut store, sent);
            store.cache_message_parts("demo", "e_imp_open", None, vec![("1".into(), imp_body.as_bytes().to_vec(), Some(imp_body.into()))], None, false).expect("cache");
            refresh(&mut store, "e_imp_open", "Your Harbor login code", Some("quietpost.example"));
            let imp_open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", "c_imp_open"), None)
                .expect("reader")
                .messages
                .remove(0);
            assert!(imp_open.impostor.is_some());
            assert_eq!(imp_open.code_to_copy, None);

            // 7. Reward promos and backup recovery codes older than 15 minutes must never auto-archive.
            for (tag, subj, body) in [
                ("reward", "Your Harbor rewards code", "Log in and use code BONUS25 to claim $25 credit."),
                ("backup", "Your Harbor backup", "482917 is your backup recovery code. Keep it safe for when you sign in."),
                ("promo", "Enjoy $20 on us", "Use code SPRING25 for $20 off any item."),
            ] {
                let (c, e) = (format!("c_keep_{tag}"), format!("e_keep_{tag}"));
                arrive_with(&mut store, &c, &e, subj, body, Some(body), now - 25 * 60_000);
                refresh(&mut store, &e, subj, Some("harbor.example"));
                let open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", &c), None)
                    .expect("reader")
                    .messages
                    .remove(0);
                assert_eq!(open.code_to_copy, None, "{tag} open");
            }

            // 8. Unauthenticated non-sign-in emails with generic "code" phrases must never be
            // marked `code_verified` or announce as sign-ins (so they cannot bypass quiet hours).
            for (tag, subj, body) in [
                ("member", "Your Harbor membership", "Your access code is 482917."),
                ("badge", "Your conference badge", "Your code is 482917."),
                ("checkin", "Check-in instructions", "Access code: 482917"),
            ] {
                let (c, e) = (format!("c_nonsignin_{tag}"), format!("e_nonsignin_{tag}"));
                arrive_with(&mut store, &c, &e, subj, body, Some(body), now - 60_000);
                let arr = crate::read::new_mail(&store, 0, 100)
                    .expect("arrivals")
                    .items
                    .into_iter()
                    .find(|a| a.message == e)
                    .expect("arrival");
                assert!(!arr.code_verified, "{tag} arrival must not be code_verified");
                assert_eq!(
                    crate::announced::sign_in(&arr, None, now, crate::ai::glance::code),
                    None,
                    "{tag} must not announce as sign-in"
                );
            }
        }
        let mut engine = start_engine(&tmp.0);
        let _ = ask(&mut engine, Command::SweepExpiredSignin);
        let query = ViewQuery { route: Route { all: true, ..Route::default() }, ..ViewQuery::new(PresetId::Splits) };
        let Ok(Answer::View(page)) = ask(&mut engine, Command::View(query)) else { panic!("no list") };
        let ids: Vec<&str> = page.rows.iter().filter_map(|r| match r { Row::Thread(t) => Some(t.key.id.as_str()), _ => None }).collect();
        for keep in ["c_keep_reward", "c_keep_backup", "c_keep_promo"] {
            assert!(ids.contains(&keep), "{keep} must stay in inbox and never auto-archive");
        }
    }

    /// Authenticated `popup_code` runs before heuristic `glance` so postal codes cannot shadow
    /// verified login codes, while unverified heuristic fallbacks stay `code_verified = false`
    /// and never announce as sign-ins on release notes, expired non-English codes, or speaker pairing.
    #[test]
    fn verified_popup_code_precedes_glance_and_unverified_heuristics_do_not_announce() {
        let tmp = TempProfile::new("code-order-verified");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        store.arrivals_from("demo", now - 3_600_000).expect("caught up");

        let ingest_full = |store: &mut Store,
                           conv: &str,
                           entry: &str,
                           from_name: &str,
                           from_addr: &str,
                           auth: &str,
                           subject: &str,
                           text: &str,
                           html: &str| {
            let preview = inbox_store::text::preview(text, 200);
            arrive(
                store,
                make_html_entry(
                    "demo",
                    conv,
                    entry,
                    from_name,
                    from_addr,
                    "me@demo.test",
                    subject,
                    &preview,
                    html.len().max(7),
                    now - 60_000,
                    "Notifications",
                    true,
                    false,
                ),
            );
            store
                .cache_message_parts("demo", entry, None, vec![("1".into(), html.as_bytes().to_vec(), Some(text.into()))], None, false)
                .expect("cache parts");
            let headers = inbox_source::MailHeaders {
                unsubscribe: None,
                unsubscribe_post: false,
                bcc: vec![],
                delivery_addresses: Default::default(),
                mid: String::new(),
                refs: vec![],
                reply_to: vec![],
                subject: subject.into(),
                signals: Default::default(),
                authenticated: Some(auth.into()),
            };
            store.refresh_headers("demo", entry, &headers).expect("headers");
            preview
        };

        // 1. Authenticated German login code with a Berlin postal code distractor (10117):
        //    verified popup_code must extract 529408 across arrival, row, and reader.
        let de_subj = "Ihr Einmalcode für Nordlicht Cloud";
        let de_text = "Bitte geben Sie folgenden Bestätigungscode ein, um sich bei Nordlicht Cloud anzumelden:\n\n529-408\n\nDer Code ist 10 Minuten gültig.\n\nNordlicht Cloud GmbH, Lindenstraße 24, 10117 Berlin | Kundennummer 774910";
        let de_html = "<p>Bitte geben Sie folgenden Bestätigungscode ein, um sich bei Nordlicht Cloud anzumelden:</p><p>529-408</p><p>Der Code ist 10 Minuten gültig.</p><p>Nordlicht Cloud GmbH, Lindenstraße 24, 10117 Berlin | Kundennummer 774910</p>";
        let de_prev = ingest_full(&mut store, "c_de_postal", "e_de_postal", "Nordlicht Cloud", "login@nordlicht.example", "nordlicht.example", de_subj, de_text, de_html);
        let de_facts = crate::read::newest_signin(&store, "demo", "c_de_postal", de_subj, &de_prev, now - 60_000).expect("row").expect("facts");
        assert_eq!(de_facts.code.as_deref(), Some("529408"));
        assert_eq!(de_facts.code_to_copy.as_deref(), Some("529408"), "verified code must precede glance postal code");
        let de_open = crate::read::reader(&store, 1, &Default::default(), Key::new("demo", "c_de_postal"), None).expect("reader").messages.remove(0);
        assert_eq!(de_open.code_to_copy.as_deref(), Some("529408"));

        // 2. Release notes mentioning authentication code and TLS13.
        let rel_subj = "Release notes v4.2";
        let rel_text = "Improved authentication code reliability on TLS13 connections in 2026.";
        let rel_html = "<p>Improved authentication code reliability on TLS13 connections in 2026.</p>";
        let rel_prev = ingest_full(&mut store, "c_release", "e_release", "Harbor", "release@harbor.example", "harbor.example", rel_subj, rel_text, rel_html);
        let rel_facts = crate::read::newest_signin(&store, "demo", "c_release", rel_subj, &rel_prev, now - 60_000).expect("row");
        assert_eq!(rel_facts.as_ref().and_then(|f| f.code.as_deref()), None);

        // 3. German expired verification code.
        let exp_subj = "Ihr Bestätigungscode für Birkenwald Cloud";
        let exp_text = "Hallo Lukas,\n\nBestätigungscode: 482916\n\nAus Sicherheitsgründen ist dieser Code bereits um 09:15 Uhr abgelaufen und wurde ungültig gemacht.";
        let exp_html = "<p>Hallo Lukas,</p><p>Bestätigungscode: 482916</p><p>Aus Sicherheitsgründen ist dieser Code bereits um 09:15 Uhr abgelaufen und wurde ungültig gemacht.</p>";
        let exp_prev = ingest_full(&mut store, "c_de_exp", "e_de_exp", "Birkenwald Cloud", "login@birkenwald.example", "birkenwald.example", exp_subj, exp_text, exp_html);
        let exp_facts = crate::read::newest_signin(&store, "demo", "c_de_exp", exp_subj, &exp_prev, now - 60_000).expect("row");
        assert_eq!(exp_facts.as_ref().and_then(|f| f.code.as_deref()), None);

        // 4. German smart-speaker pairing with HTML-only pairing cue.
        let spk_subj = "Bestätigungscode: 5920481";
        let spk_text = "Dein Bestätigungscode lautet 5920481. Er läuft in 10 Minuten ab.";
        let spk_html = "<h3>Lautsprecher koppeln</h3><p>Dein Bestätigungscode lautet 5920481 für deinen Wohnzimmer-Lautsprecher. Er läuft in 10 Minuten ab.</p>";
        let spk_prev = ingest_full(&mut store, "c_de_spk", "e_de_spk", "Klanghaus", "login@klanghaus.example", "klanghaus.example", spk_subj, spk_text, spk_html);
        let spk_facts = crate::read::newest_signin(&store, "demo", "c_de_spk", spk_subj, &spk_prev, now - 60_000).expect("row");
        assert_eq!(spk_facts.as_ref().and_then(|f| f.code.as_deref()), None);

        let arrivals = crate::read::new_mail(&store, 0, 50).expect("arrivals").items;
        let find = |entry: &str| arrivals.iter().find(|a| a.message == entry).unwrap_or_else(|| panic!("missing arrival {entry}"));

        let de_arr = find("e_de_postal");
        assert_eq!(de_arr.code_to_copy.as_deref(), Some("529408"));
        assert!(de_arr.code_verified);
        assert!(matches!(
            crate::announced::sign_in(de_arr, None, now, crate::ai::glance::code),
            Some(crate::announced::SignIn { offer: crate::announced::Offer::Code(ref c), .. }) if c == "529408"
        ));

        for entry in ["e_release", "e_de_exp", "e_de_spk"] {
            let arr = find(entry);
            assert!(!arr.code_verified, "{entry} must not set code_verified");
            assert_eq!(
                crate::announced::sign_in(arr, None, now, crate::ai::glance::code),
                None,
                "{entry} must not announce as sign-in"
            );
        }
    }

    /// Only so many bytes of a text are read, and in a long mail that end can fall inside the number.
    #[test]
    fn a_code_at_the_end_of_what_is_read_is_none() {
        let tmp = TempProfile::new("code-long");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        let text = format!("{}.\n\nYour login code is 482913.", "ж".repeat(32_755));
        assert_eq!(text.find("2913").map(|at| at + 2), Some(64 * 1024), "four of its digits are read, or this tests nothing");
        // A preview that has it all the same, as another part's can.
        let preview = "Your login code is 4829";
        arrive_with(&mut store, "c_long", "e_long", "Your login code", preview, Some(&text), now - 60_000);
        assert_eq!(crate::read::newest_signin(&store, "demo", "c_long", "Your login code", preview, now - 60_000).expect("read").and_then(|f| f.code_to_copy), None);
    }

    /// A preview can end in the middle of a code, and a mail's HTML can say another one than its text.
    #[test]
    fn a_login_code_waits_until_all_of_the_mail_is_here() {
        let tmp = TempProfile::new("card-half");
        let now = LocalClock::now().now_ms;
        let text = "Your login code is 482913.".to_owned();
        let html = format!("<p>{text}</p>");
        let part = |key: &str, media_type: &str, bytes: usize| inbox_source::Part { charset: Some("utf-8".into()), cid: None, key: key.into(), media_type: media_type.into(), filename: None, bytes: bytes as u64, size_estimated: false, downloadable: true };
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        let mut mail = make_entry("demo", "c_code", "e_code", "Harbor", "login@harbor.example", "me@demo.test", "Your login code", "Your login code is 4829", now - 60_000, "Notifications");
        for change in &mut mail {
            if let inbox_source::Change::Entry(e) = change {
                e.parts = vec![part("1", "text/plain", text.len()), part("2", "text/html", html.len())];
            }
        }
        arrive(&mut store, mail);
        let headers = inbox_source::MailHeaders { unsubscribe: None, unsubscribe_post: false, bcc: vec![], delivery_addresses: Default::default(), mid: String::new(), refs: vec![], reply_to: vec![], subject: "Your login code".into(), signals: Default::default(), authenticated: Some("harbor.example".into()) };
        store.refresh_headers("demo", "e_code", &headers).expect("headers");
        let code = |store: &Store| crate::read::newest_signin(store, "demo", "c_code", "Your login code", "Your login code is 4829", now - 60_000).expect("read").and_then(|f| f.code);
        assert_eq!(code(&store), None, "only the preview is here");
        store.cache_message_parts("demo", "e_code", None, vec![("1".into(), text.clone().into_bytes(), Some(text.clone()))], None, false).expect("its text");
        assert_eq!(code(&store), None, "its HTML isn't here");
        store.cache_message_parts("demo", "e_code", None, vec![("2".into(), html.into_bytes(), Some(text))], None, false).expect("its HTML");
        assert_eq!(code(&store), Some("482913".into()));
    }

    /// A name the person writes to, at an address they never wrote to, is only a weak sign, and the row
    /// says "código", not "code". Its domain proves itself, as anybody's can.
    #[test]
    fn a_login_code_goes_at_any_sign_of_an_impostor() {
        let tmp = TempProfile::new("code-impostor");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut sent = make_entry("demo", "c_sent", "e_sent", "Me", "me@demo.test", "ana@northwind.example", "Lunch", "Friday at one?", now - 86_400_000, "People");
            for change in &mut sent {
                if let inbox_source::Change::Entry(e) = change {
                    e.to[0].name = "Ana Ruiz".into();
                }
            }
            let text = "Tu código de acceso es 482913.";
            let title = "Tu código de verificación";
            sent.extend(make_entry("demo", "c_weak", "e_weak", "Ana Ruiz", "ana@quietpost.example", "me@demo.test", "Tu código de verificación", text, now - 60_000, "Notifications"));
            sent.extend(make_entry("demo", "c_fine", "e_fine", "Harbor", "login@harbor.example", "me@demo.test", "Tu código de verificación", text, now - 60_000, "Notifications"));
            sent.extend(make_entry("demo", "c_warns", "e_warns", "Harbor", "login@harbor.example", "me@demo.test", "New sign-in to Harbor", "We noticed a new sign-in from Chrome. Your verification code is 482913.", now - 60_000, "Notifications"));
            sent.extend(make_entry("demo", "c_blank", "e_blank", "Harbor", "login@harbor.example", "me@demo.test", "Tu código de verificación", text, now - 60_000, "Notifications"));
            // A shop's code is no sign-in, whatever it says of when it ends.
            sent.extend(make_entry("demo", "c_shop", "e_shop", "Alder & Co", "hello@alder.example", "me@demo.test", "A code for you", "Your code SPRING20 is valid for 10 minutes. Shop at https://alder.example/spring", now - 60_000, "Promotions"));
            // An answer to such a mail. The conversation can still have the first one's subject as its title.
            sent.extend(make_entry("demo", "c_reply", "e_reply", "Harbor", "login@harbor.example", "me@demo.test", "Tu código de verificación", text, now - 60_000, "Notifications"));
            // Only its first words are here, and they end inside the number.
            sent.extend(make_html_entry("demo", "c_half", "e_half", "Harbor", "login@harbor.example", "me@demo.test", "Tu código de verificación", "Tu código de acceso es 4829", 9_000, now - 60_000, "Notifications", true, false));
            arrive(&mut store, sent);
            for (entry, domain, subject) in [("e_half", "harbor.example", title), ("e_weak", "quietpost.example", title), ("e_fine", "harbor.example", title), ("e_warns", "harbor.example", "New sign-in to Harbor"), ("e_blank", "harbor.example", ""), ("e_shop", "alder.example", "A code for you"), ("e_reply", "harbor.example", "Re: Tu código de verificación")] {
                let headers = inbox_source::MailHeaders { unsubscribe: None, unsubscribe_post: false, bcc: vec![], delivery_addresses: Default::default(), mid: String::new(), refs: vec![], reply_to: vec![], subject: subject.into(), signals: Default::default(), authenticated: Some(domain.into()) };
                store.refresh_headers("demo", entry, &headers).expect("headers");
            }
            let own = ["me@demo.test".to_owned()];
            let weak = crate::read::newest_impostor(&store, "demo", "c_weak", &own).expect("read");
            assert!(weak.is_some_and(|i| !i.warns()), "a weak sign, or this tests nothing");
        }
        let mut engine = start_engine(&tmp.0);
        let query = ViewQuery { route: Route { all: true, ..Route::default() }, ..ViewQuery::new(PresetId::Splits) };
        let Ok(Answer::View(page)) = ask(&mut engine, Command::View(query)) else { panic!("no list") };
        let code = |id: &str| page.rows.iter().find_map(|r| match r {
            Row::Thread(t) if t.key.id == id => Some(t.signin.as_ref().and_then(|s| s.code.clone())),
            _ => None,
        });
        assert_eq!(code("c_fine"), Some(Some("482913".into())));
        assert_eq!(code("c_weak"), Some(None));
        assert_eq!(code("c_warns"), Some(None), "a warning brings no card, whatever number is in it");
        assert_eq!(code("c_half"), Some(None), "never from a preview");
        assert_eq!(code("c_blank"), Some(None), "with no subject of its own, not by the title either");
        assert_eq!(code("c_reply"), Some(None), "judged by its own subject, not by the title");
        let facts = |id: &str| page.rows.iter().any(|r| matches!(r, Row::Thread(t) if t.key.id == id && t.signin.is_some()));
        assert!(page.rows.iter().any(|r| matches!(r, Row::Thread(t) if t.key.id == "c_shop")), "the shop's email is in the list");
        assert!(!facts("c_weak"), "nothing of it is offered");
        // Its code may be copied, as any is that a mail calls one; that is all.
        let shop = page.rows.iter().find_map(|r| if let Row::Thread(t) = r && t.key.id == "c_shop" { t.signin.clone() } else { None });
        assert!(shop.as_ref().is_none_or(|s| s.code.is_none() && s.link.is_none() && s.expires.is_none()), "no sign-in: {shop:?}");
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    /// The list shows an email's first words; the engine has read the rest.
    #[test]
    fn a_device_code_further_down_is_no_sign_in_either() {
        let tmp = TempProfile::new("device-below");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let preview = "Your verification code is 482913. Sign in to Harbor with it.";
            let mut sent = vec![];
            for id in ["below", "plain"] {
                sent.extend(make_html_entry("demo", &format!("c_{id}"), &format!("e_{id}"), "Harbor", "login@harbor.example", "me@demo.test", "Sign in to Harbor", preview, 7, now - 60_000, "Notifications", true, false));
            }
            arrive(&mut store, sent);
            let filler = "We take care of your account. ".repeat(40);
            for (id, end) in [("e_below", "On your device, enter W3K9-QT2F."), ("e_plain", "You're signing in on a new device. \u{a9} 2019-2026 Harbor")] {
                let text = format!("{preview} Use this link to sign in: https://harbor.example/go {filler}\n\n{end}");
                store.cache_message_parts("demo", id, None, vec![("1".into(), b"<p></p>".to_vec(), Some(text))], None, false).expect("its text");
            }
        }
        let mut engine = start_engine(&tmp.0);
        let query = ViewQuery { route: Route { all: true, ..Route::default() }, ..ViewQuery::new(PresetId::Splits) };
        let Ok(Answer::View(page)) = ask(&mut engine, Command::View(query)) else { panic!("no list") };
        let facts = |id: &str| page.rows.iter().find_map(|r| match r {
            Row::Thread(t) if t.key.id == id => t.signin.clone(),
            _ => None,
        });
        assert_eq!(facts("c_below"), Some(inbox_api::SignInFacts { device_code: true, ..Default::default() }));
        assert!(facts("c_plain").is_some_and(|f| !f.device_code && f.link.is_some()));
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    #[test]
    fn expired_signin_sweep_respects_expiry_magic_links_and_safety_guards() {
        let tmp = TempProfile::new("signin-guards");
        let now = LocalClock::now().now_ms;
        let min = 60_000_i64;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];

            // 1. Fresh 2FA code (< 10m stated expiry) -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_code_fresh", "e_code_fresh",
                "Kestrel Bank", "security@kestrelbank.example", "me@demo.test",
                "Your Kestrel Bank verification code",
                "Your Kestrel Bank verification code is 705218. It expires in 10 minutes.",
                now - 4 * min, "Notifications",
            ));

            // 2. Fresh 2FA code with 30m stated expiry at 20m old (>15m default, <30m stated) -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_code_30m_fresh", "e_code_30m_fresh",
                "Vault", "auth@vault.example", "me@demo.test",
                "Your Vault verification code",
                "Your verification code is 554433. Valid for 30 minutes.",
                now - 20 * min, "Notifications",
            ));

            let harbor_html = br#"<div><p>Use the button below to sign in. This link expires in 15 minutes.</p><a href="https://harbor.example/auth/magic?token=abc123">Sign in to Harbor</a></div>"#;

            // 3. Fresh HTML magic login link (2m old, expires in 15m) -> MUST STAY
            changes.extend(make_html_entry(
                "demo", "c_link_fresh", "e_link_fresh",
                "Harbor", "no-reply@harbor.example", "me@demo.test",
                "Sign in to Harbor",
                "Use the button below to sign in. This link expires in 15 minutes.",
                harbor_html.len(),
                now - 2 * min, "Notifications", true, false,
            ));

            // 4. Expired 2FA code past shorter stated expiry (11m old, expires in 10m) -> MUST ARCHIVE
            changes.extend(make_entry(
                "demo", "c_code_10m_exp", "e_code_10m_exp",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 482913. It expires in 10 minutes.",
                now - 11 * min, "Notifications",
            ));

            // 5. 2FA code that says it works for 2 hours, 65m old -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_code_2h", "e_code_2h",
                "Atlas", "auth@atlas.example", "me@demo.test",
                "Your Atlas security code",
                "Your security code is 612390. Expires in 2 hours.",
                now - 65 * min, "Notifications",
            ));

            // 6. Expired HTML magic login link (read, 20m old, expires in 15m) -> MUST ARCHIVE
            changes.extend(make_html_entry(
                "demo", "c_link_exp", "e_link_exp",
                "Harbor", "no-reply@harbor.example", "me@demo.test",
                "Sign in to Harbor",
                "Use the button below to sign in. This link expires in 15 minutes.",
                harbor_html.len(),
                now - 20 * min, "Notifications", false, false,
            ));

            // 7. Expired device code (read, 18m old, expires in 15m) -> MUST ARCHIVE
            changes.extend(make_html_entry(
                "demo", "c_device_exp", "e_device_exp",
                "Forgeline", "noreply@forgeline.example", "me@demo.test",
                "Your Forgeline device code",
                "Someone is signing in on another device. Code: W3K9-QT2F. The code expires in 15 minutes.",
                89,
                now - 18 * min, "Notifications", false, false,
            ));

            // 8. Starred expired 2FA code -> MUST STAY
            changes.extend(make_html_entry(
                "demo", "c_starred", "e_starred",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 112233. It expires in 10 minutes.",
                54,
                now - 30 * min, "Notifications", true, true,
            ));

            // 9. Pinned expired 2FA code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_pinned", "e_pinned",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 223344. It expires in 10 minutes.",
                now - 30 * min, "Notifications",
            ));

            // 10. Snoozed expired 2FA code -> MUST STAY (snoozed, never auto-archived)
            changes.extend(make_entry(
                "demo", "c_snoozed", "e_snoozed",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 334455. It expires in 10 minutes.",
                now - 30 * min, "Notifications",
            ));

            // 11. Manually filing-overridden expired 2FA code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_override", "e_override",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your Lumen sign-in code",
                "Your sign-in code is 445566. It expires in 10 minutes.",
                now - 30 * min, "Notifications",
            ));

            // 12. Multi-turn human thread mentioning a code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_multiturn", "e_mt1",
                "Lumen", "no-reply@lumen.example", "me@demo.test",
                "Your verification code is 778899",
                "Your verification code is 778899. It expires in 10 minutes.",
                now - 40 * min, "People",
            ));
            changes.push(inbox_source::Change::Entry(inbox_source::Entry {
                size_estimate: None,
                key: "e_mt2".into(),
                conversation: "c_multiturn".into(),
                author: inbox_source::Actor {
                    name: "Sam".into(),
                    endpoint: Some("sam@teammate.example".into()),
                },
                to: vec![inbox_source::Actor {
                    name: "Me".into(),
                    endpoint: Some("me@demo.test".into()),
                }],
                cc: vec![],
                date_ms: now - 35 * min,
                preview: "Hey did you get that working?".into(),
                unread: true,
                starred: false,
                collections: vec!["demo:INBOX".into()],
                parts: vec![],
                quoted: None,
                invite: None,
            }));

            // 13. Security alert / new sign-in / password changed (NO ephemeral code/link) -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_sec_alert", "e_sec_alert",
                "Harbor Security", "security@harbor.example", "me@demo.test",
                "New sign in to Harbor from Chrome on macOS",
                "Security alert: we noticed a new sign-in to your account. If this wasn't you, review activity: https://harbor.example/security",
                now - 30 * min, "Notifications",
            ));
            changes.extend(make_entry(
                "demo", "c_pw_changed", "e_pw_changed",
                "Harbor Security", "security@harbor.example", "me@demo.test",
                "Your password was changed",
                "Your Harbor password was changed. If you didn't do this, sign in to secure your account: https://harbor.example/reset",
                now - 30 * min, "Notifications",
            ));

            // 14. Self-sent note containing a code -> MUST STAY
            changes.extend(make_entry(
                "demo", "c_self", "e_self",
                "Me", "me@demo.test", "me@demo.test",
                "Your verification code is 998877",
                "Backup verification code is 998877",
                now - 30 * min, "People",
            ));

            arrive(&mut store, changes);

            // Cache HTML originals for the two Harbor magic-link messages.
            store
                .cache_message_parts(
                    "demo",
                    "e_link_fresh",
                    None,
                    vec![("1".into(), harbor_html.to_vec(), Some("Use the button below to sign in. This link expires in 15 minutes.".into()))],
                    None,
                    false,
                )
                .expect("cache fresh html");
            store
                .cache_message_parts(
                    "demo",
                    "e_link_exp",
                    None,
                    vec![("1".into(), harbor_html.to_vec(), Some("Use the button below to sign in. This link expires in 15 minutes.".into()))],
                    None,
                    false,
                )
                .expect("cache expired html");

            // Apply pin, snooze, and manual filing override guards.
            store
                .pin_set(&[("demo".into(), "c_pinned".into())], true, now)
                .expect("pin");
            store
                .snooze_add("demo", "c_snoozed", now + 60 * min, "demo:SNOOZE", now)
                .expect("snooze");
            store
                .set_filing_override("demo", "c_override", Some("People"), now)
                .expect("filing override");

            // Verify exact next wake-up timer BEFORE sweeping:
            // Fresh candidates are:
            // - c_code_fresh: (now - 4m) + 10m = now + 6m  <-- SOONEST!
            // - c_code_30m_fresh: (now - 20m) + 30m = now + 10m
            // - c_link_fresh: (now - 2m) + 15m = now + 13m
            let expected_soonest = inbox_core::signin::ends(
                now - 4 * min,
                Some((now - 4 * min) + 10 * min),
            );
            let actual_soonest = super::next_signin_expiry_in(&store, now, |_| true)
                .expect("next_signin_expiry_in");
            assert_eq!(
                actual_soonest,
                Some(expected_soonest),
                "next wake-up timer must equal when the soonest fresh sign-in expires"
            );
        }

        let mut engine = start_engine(&tmp.0);

        // When disabled, sweep archives NOTHING.
        assert!(matches!(
            ask(&mut engine, Command::SetAutoArchiveSignin(false)),
            Ok(Answer::Configured)
        ));
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(0))
        ));
        let before = inbox_thread_ids(&mut engine);
        assert!(before.contains(&"c_code_10m_exp".to_owned()));
        assert!(before.contains(&"c_link_exp".to_owned()));

        // Re-enable -> sweeps the 3 truly expired sign-in emails immediately, leaves all others!
        assert!(matches!(
            ask(&mut engine, Command::SetAutoArchiveSignin(true)),
            Ok(Answer::Configured)
        ));
        let after = inbox_thread_ids(&mut engine);

        // Expired codes & magic links MUST be archived:
        assert!(!after.contains(&"c_code_10m_exp".to_owned()), "10m stated-expiry code must be archived");
        assert!(!after.contains(&"c_link_exp".to_owned()), "expired read HTML magic link must be archived");
        assert!(!after.contains(&"c_device_exp".to_owned()), "expired read device code must be archived");

        // Fresh sign-ins MUST remain in inbox:
        assert!(after.contains(&"c_code_fresh".to_owned()), "fresh 10m code must stay");
        assert!(after.contains(&"c_code_30m_fresh".to_owned()), "fresh 30m-expiry code at 20m must stay");
        assert!(after.contains(&"c_code_2h".to_owned()), "a code good for 2 hours must stay after one");
        assert!(after.contains(&"c_link_fresh".to_owned()), "fresh HTML magic link must stay");

        // Protected / non-ephemeral mail MUST remain in inbox:
        assert!(after.contains(&"c_starred".to_owned()), "starred expired code must stay");
        assert!(after.contains(&"c_pinned".to_owned()), "pinned expired code must stay");
        assert!(after.contains(&"c_snoozed".to_owned()), "snoozed expired code must stay");
        assert!(after.contains(&"c_override".to_owned()), "manually overridden expired code must stay");
        assert!(after.contains(&"c_multiturn".to_owned()), "multi-turn thread must stay");
        assert!(after.contains(&"c_sec_alert".to_owned()), "security alert must stay");
        assert!(after.contains(&"c_pw_changed".to_owned()), "password-changed alert must stay");
        assert!(after.contains(&"c_self".to_owned()), "self-sent code note must stay");

        // Idempotency: sweeping again archives 0.
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(0))
        ));

        engine.stop_within(std::time::Duration::from_secs(2));
    }

    #[test]
    fn expired_signin_auto_archive_enabled_by_default_and_wakes_when_the_stated_time_is_over() {
        let tmp = TempProfile::new("signin-default");
        let now = LocalClock::now().now_ms;
        let min = 60_000_i64;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:ARCHIVE".into(),
                    name: "Archive".into(),
                    role: inbox_source::Role::Archive,
                }),
            ];
            // Expired default-15m code (16m old)
            changes.extend(make_entry(
                "demo", "c_default_exp", "e_default_exp",
                "Harbor", "auth@harbor.example", "me@demo.test",
                "Your verification code is 123456",
                "Enter 123456 to sign in.",
                now - 16 * min, "Notifications",
            ));
            // Fresh code with 2h stated expiry (10m old) -> over at now + 110m
            changes.extend(make_entry(
                "demo", "c_long", "e_long",
                "Harbor", "auth@harbor.example", "me@demo.test",
                "Your verification code is 654321",
                "Your verification code is 654321. Valid for 2 hours.",
                now - 10 * min, "Notifications",
            ));
            arrive(&mut store, changes);

            // Woken when its own time is over, not an hour after it came.
            assert_eq!(
                super::next_signin_expiry_in(&store, now, |_| true).expect("next"),
                Some(now + 110 * min),
            );
        }

        // Fresh profile starts with auto_archive_signin == true by default!
        let mut engine = start_engine(&tmp.0);
        assert!(matches!(
            ask(&mut engine, Command::SweepExpiredSignin),
            Ok(Answer::Count(1))
        ));
        let ids = inbox_thread_ids(&mut engine);
        assert!(!ids.contains(&"c_default_exp".to_owned()), "default-on must archive expired code");
        assert!(ids.contains(&"c_long".to_owned()), "a code good for 2 hours must stay");
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    /// A sign-in leaves the inbox once the time it says is over, and not before: a link that still
    /// works is never put away, nor one whose time can't be read.
    #[test]
    fn a_sign_in_that_still_works_is_never_archived() {
        const HOUR: i64 = 3_600_000;
        const DAY: i64 = 24 * HOUR;
        // What it says, how old it is, whether it goes.
        let cases: &[(&str, &str, i64, bool)] = &[
            ("day_new", "Valid for 24 hours.", 2 * HOUR, false),
            ("day_nearly", "Valid for 24 hours.", 23 * HOUR, false),
            ("day_over", "Valid for 24 hours.", 25 * HOUR, true),
            ("days_new", "Good for 3 days.", 2 * DAY, false),
            ("days_over", "Good for 3 days.", 3 * DAY + HOUR, true),
            ("days_six", "Good for 6 days.", 6 * DAY + HOUR, true),
            ("month", "Good for 30 days.", 6 * DAY, false),
            ("tomorrow", "It expires tomorrow at 9 AM.", 6 * DAY, false),
            ("two_new", "The code expires in 10 minutes. The link is valid for 24 hours.", 5 * HOUR, false),
            ("two_over", "The code expires in 10 minutes. The link is valid for 24 hours.", 25 * HOUR, true),
            ("two_odd", "The code expires in 10 minutes. The link expires on Friday.", 5 * HOUR, false),
            ("nothing", "Enter it to sign in.", HOUR, true),
        ];
        let tmp = TempProfile::new("signin-stated");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = Vec::new();
            for (id, says, age, _) in cases {
                changes.extend(make_entry(
                    "demo", &format!("c_{id}"), &format!("e_{id}"), "Harbor", "auth@harbor.example", "me@demo.test",
                    "Your verification code is 482913", &format!("Your verification code is 482913. {says}"), now - age, "Notifications",
                ));
            }
            arrive(&mut store, changes);
        }
        let mut engine = start_engine(&tmp.0);
        // Switched off, all of it stays.
        assert!(matches!(ask(&mut engine, Command::SetAutoArchiveSignin(false)), Ok(Answer::Configured)));
        assert!(matches!(ask(&mut engine, Command::SweepExpiredSignin), Ok(Answer::Count(0))));
        assert_eq!(inbox_thread_ids(&mut engine).len(), cases.len());
        assert!(matches!(ask(&mut engine, Command::SetAutoArchiveSignin(true)), Ok(Answer::Configured)));
        let _swept = ask(&mut engine, Command::SweepExpiredSignin);
        let left = inbox_thread_ids(&mut engine);
        for (id, says, age, goes) in cases {
            assert_eq!(left.contains(&format!("c_{id}")), !goes, "{id}: {says:?} after {} h", age / HOUR);
        }
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    /// Mail that only asks the person to log in for something is no sign-in mail: it never leaves the
    /// inbox by itself, however old it is.
    #[test]
    fn mail_that_asks_to_log_in_for_something_stays() {
        const HOUR: i64 = 3_600_000;
        let cases: &[(&str, &str, &str, &str, bool)] = &[
            ("lab", "results@harbor.example", "New lab results are ready", "Your results from Tuesday are ready. Log in to view them: https://portal.harbor.example/results", false),
            ("pay", "hr@harbor.example", "Your payslip for December", "Your payslip is ready. Log in to download it: https://harbor.example/pay", false),
            ("school", "office@harbor.example", "Message from Mr. Hall about Friday", "Mr. Hall has sent you a message about Friday's trip. Sign in to read it: https://harbor.example/m/1", false),
            ("visit", "care@harbor.example", "Please confirm your visit on Monday", "We have you down for Monday at 9. Log in to confirm or change it: https://harbor.example/visits/7", false),
            ("colleague", "ben@harbor.example", "Can you help me?", "Hi, I can't log in since Monday, the page just stays empty. It's this one: https://harbor.example/status Could you look at it today?", false),
            ("alert", "no-reply@harbor.example", "Security alert", "The verification code 482913 was used on a new device in Oslo. If this wasn't you, change your password now.", false),
            ("activate", "hello@harbor.example", "Welcome to Harbor", "Please verify your email to keep your account: https://harbor.example/verify/abc", false),
            ("meeting", "ben@harbor.example", "Planning on Friday", "Join us on Friday at 10: https://meet.harbor.example/j/88122 Meeting ID: 881 2245 9012 Passcode: 482913", false),
            ("door", "stay@harbor.example", "Your stay from Friday", "Check-in is from 4 PM. The passcode for the front door is 482913. We look forward to seeing you.", false),
            ("person", "ben@harbor.example", "Shared calendar", "Hi, the login is ana and the passcode is 482913. Tell me if it works.", false),
            ("view", "care@harbor.example", "Log in to view your results", "Log in here: https://harbor.example/results", false),
            ("wiki", "ben@harbor.example", "How do I sign in to the wiki?", "I tried to sign in here: https://harbor.example/wiki", false),
            ("link", "auth@harbor.example", "Sign in to Harbor", "Use this link to sign in: https://harbor.example/magic/abc", true),
            ("code", "auth@harbor.example", "Your verification code is 482913", "Enter 482913 to sign in.", true),
        ];
        let tmp = TempProfile::new("signin-not");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = Vec::new();
            for (id, from, subject, text, _) in cases {
                changes.extend(make_entry("demo", &format!("c_{id}"), &format!("e_{id}"), "Harbor", from, "me@demo.test", subject, text, now - HOUR, "Notifications"));
            }
            arrive(&mut store, changes);
        }
        let mut engine = start_engine(&tmp.0);
        let _swept = ask(&mut engine, Command::SweepExpiredSignin);
        let left = inbox_thread_ids(&mut engine);
        let wrong: Vec<String> = cases.iter().filter(|(id, _, _, _, goes)| left.contains(&format!("c_{id}")) == *goes).map(|(id, _, s, _, goes)| format!("{id} ({s}): {}", if *goes { "stayed" } else { "PUT AWAY" })).collect();
        engine.stop_within(std::time::Duration::from_secs(2));
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// What a mail's text would say isn't known until it's here: until then it stays, whatever its
    /// subject and preview say.
    #[test]
    fn a_sign_in_whose_text_has_not_come_is_not_archived() {
        use inbox_core::signin::Stops;
        const HOUR: i64 = 3_600_000;
        let tmp = TempProfile::new("signin-unread");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);
        let text = "Enter it to sign in. It expires in 10 minutes.";
        let html = "<p>Enter it to sign in, or use this link. It is valid for 24 hours.</p>";
        let mut changes = Vec::new();
        for id in ["imap", "gmail", "html"] {
            let mut made = make_entry("demo", &format!("c_{id}"), &format!("e_{id}"), "Harbor", "auth@harbor.example", "me@demo.test", "Your sign-in code is 482913", "Enter it to sign in.", now - HOUR, "Notifications");
            let Some(inbox_source::Change::Entry(e)) = made.last_mut() else { panic!("an entry") };
            // Mail read over IMAP has no preview until its text is here.
            if id == "imap" {
                e.preview = String::new();
            }
            e.parts[0].bytes = text.len() as u64;
            if id == "html" {
                e.parts[0].bytes = "Enter it to sign in.".len() as u64;
                e.parts.push(inbox_source::Part {
                    charset: None,
                    cid: None,
                    key: "2".into(),
                    media_type: "text/html".into(),
                    filename: None,
                    bytes: html.len() as u64,
                    size_estimated: false,
                    downloadable: true,
                });
            }
            changes.extend(made);
        }
        store.ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
        let says = |store: &Store, id: &str| {
            let found = store.expired_signin_candidates(now, now - 2 * HOUR).expect("candidates");
            let cand = found.iter().find(|c| c.conversation == format!("c_{id}")).expect("in the inbox");
            super::classify_ephemeral_signin_in(store, cand).expect("read").expect("a sign-in")
        };
        for id in ["imap", "gmail", "html"] {
            assert_eq!(says(&store, id), Stops::Unclear, "{id}: only its subject is here");
        }
        let mut comes = |id: &str, part: &str, bytes: &str, text: &str| {
            store.cache_message_parts("demo", &format!("e_{id}"), None, vec![(part.into(), bytes.as_bytes().to_vec(), Some(text.into()))], None, false).expect("its text");
            says(&store, id)
        };
        assert_eq!(comes("imap", "1", text, text), Stops::After(600_000));
        assert_eq!(comes("gmail", "1", text, text), Stops::After(600_000));
        // The text says nothing of it, and there is HTML still to come, which says a day.
        assert_eq!(comes("html", "1", "Enter it to sign in.", "Enter it to sign in."), Stops::Unclear);
        assert_eq!(comes("html", "2", html, "Enter it to sign in, or use this link. It is valid for 24 hours."), Stops::After(24 * HOUR));
        drop(store);
        // So the two whose ten minutes are over go, and the one good for a day stays.
        let mut engine = start_engine(&tmp.0);
        let _swept = ask(&mut engine, Command::SweepExpiredSignin);
        assert_eq!(inbox_thread_ids(&mut engine), ["c_html"]);
        engine.stop_within(std::time::Duration::from_secs(2));
    }

    /// Mail older than a week is never touched, in a new account or one that has been here for years:
    /// not a code from last year, whatever it says and whether its text is here or not.
    #[test]
    fn a_mailbox_with_old_codes_opens_unchanged() {
        const HOUR: i64 = 3_600_000;
        const DAY: i64 = 24 * HOUR;
        let tmp = TempProfile::new("signin-old");
        let now = LocalClock::now().now_ms;
        let texts = [None, Some("Enter it to sign in."), Some("Enter it to sign in. It expires in 10 minutes."), Some("Enter it to sign in. Good for 3 days.")];
        let mut ids = Vec::new();
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = Vec::new();
            let mut here = Vec::new();
            for (n, age) in [7 * DAY + HOUR, 8 * DAY, 30 * DAY, 366 * DAY, 4_000 * DAY].into_iter().enumerate() {
                for (m, text) in texts.iter().enumerate() {
                    let (id, entry) = (format!("c_{n}_{m}"), format!("e_{n}_{m}"));
                    let mut made = make_entry("demo", &id, &entry, "Harbor", "auth@harbor.example", "me@demo.test", "Your verification code is 482913", "", now - age, "Notifications");
                    let Some(inbox_source::Change::Entry(e)) = made.last_mut() else { panic!("an entry") };
                    e.parts[0].bytes = text.map_or(900, str::len) as u64;
                    changes.extend(made);
                    here.extend(text.map(|text| (entry, text)));
                    ids.push(id);
                }
            }
            store.ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
            for (entry, text) in here {
                store.cache_message_parts("demo", &entry, None, vec![("1".into(), text.as_bytes().to_vec(), Some(text.into()))], None, false).expect("its text");
            }
        }
        ids.sort();
        // What is in the inbox and hasn't been put away, as stored: the list leaves out what is older
        // than a month.
        let in_inbox = || {
            let store = Store::open(&tmp.0, false).expect("the mailbox");
            let mut there: Vec<String> = store.expired_signin_candidates(now, 0).expect("its inbox").into_iter().map(|c| c.conversation).collect();
            there.sort();
            there
        };
        assert_eq!(in_inbox(), ids);
        // Opened, looked through, switched off and on, and opened again.
        for _ in 0..2 {
            let mut engine = start_engine(&tmp.0);
            for _ in 0..2 {
                assert!(matches!(ask(&mut engine, Command::SweepExpiredSignin), Ok(Answer::Count(0))));
                assert!(matches!(ask(&mut engine, Command::SetAutoArchiveSignin(false)), Ok(Answer::Configured)));
                assert!(matches!(ask(&mut engine, Command::SetAutoArchiveSignin(true)), Ok(Answer::Configured)));
            }
            assert_eq!(inbox_thread_ids(&mut engine).len(), 8, "this month's are listed");
            let Ok(Answer::Autopilot(autopilot)) = ask(&mut engine, Command::Rules) else { panic!("what was done") };
            assert!(autopilot.runs.is_empty(), "nothing was done to any");
            engine.stop_within(std::time::Duration::from_secs(2));
            assert_eq!(in_inbox(), ids, "every one is still in the inbox");
        }
    }

    /// A security warning whose short plain part says only "Sign in" (or whose HTML has not arrived
    /// yet, or begins with a long header before the warning) stays in the inbox.
    #[test]
    fn security_alert_in_html_is_not_auto_archived() {
        use inbox_core::signin::Stops;
        const HOUR: i64 = 3_600_000;
        let tmp = TempProfile::new("signin-html-alert");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);

        let stub = "Sign in to Acme to review.";
        let alert_html = "<p>WARNING: New sign-in from Moscow, Russia. Your password was changed.</p><p><a href=\"https://acme.example/login?t=1\">Sign in</a></p>";
        let code_plain = "Your sign-in code is 482913. It expires in 10 minutes.";
        let code_alert_html = format!("<p>{}</p><p>Unauthorized access was detected on your account.</p>", "Header boilerplate. ".repeat(140));

        let mut changes = Vec::new();
        for (id, subj, plain, html_len) in [
            ("link", "Sign in to Acme", stub, alert_html.len()),
            ("code", "Your Acme verification code", code_plain, code_alert_html.len()),
        ] {
            let mut made = make_entry("demo", &format!("c_{id}"), &format!("e_{id}"), "Acme", "security@acme.example", "me@demo.test", subj, plain, now - HOUR, "Notifications");
            let Some(inbox_source::Change::Entry(e)) = made.last_mut() else { panic!("an entry") };
            e.parts[0].bytes = plain.len() as u64;
            e.parts.push(inbox_source::Part {
                charset: None,
                cid: None,
                key: "2".into(),
                media_type: "text/html".into(),
                filename: None,
                bytes: html_len as u64,
                size_estimated: false,
                downloadable: true,
            });
            changes.extend(made);
        }
        store.ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
        let classify = |store: &Store, id: &str| {
            let found = store.expired_signin_candidates(now, now - 2 * HOUR).expect("candidates");
            let cand = found.iter().find(|c| c.conversation == format!("c_{id}")).expect("in inbox");
            super::classify_ephemeral_signin_in(store, cand).expect("read")
        };

        // Plain part arrived with a 10-minute expiry, but HTML has not arrived yet: must stay (Unclear).
        store.cache_message_parts("demo", "e_code", None, vec![("1".into(), code_plain.as_bytes().to_vec(), Some(code_plain.into()))], None, false).expect("plain");
        assert_eq!(classify(&store, "code"), Some(Stops::Unclear), "missing HTML must prevent auto-archive");

        // Once HTML arrives with a security warning past 2 KiB of header text, it is not a sign-in at all.
        store.cache_message_parts("demo", "e_code", None, vec![("2".into(), code_alert_html.as_bytes().to_vec(), Some(inbox_core::html_to_text(&code_alert_html)))], None, false).expect("html");
        assert_eq!(classify(&store, "code"), None, "security warning deep in HTML must not auto-archive");

        // Multipart/alternative with short plain stub and security warning in HTML: must not auto-archive.
        store.cache_message_parts("demo", "e_link", None, vec![
            ("1".into(), stub.as_bytes().to_vec(), Some(stub.into())),
            ("2".into(), alert_html.as_bytes().to_vec(), Some(inbox_core::html_to_text(alert_html))),
        ], None, false).expect("parts");
        assert_eq!(classify(&store, "link"), None, "security warning in HTML must override plain stub");

        drop(store);
        let mut engine = start_engine(&tmp.0);
        let _swept = ask(&mut engine, Command::SweepExpiredSignin);
        let left = inbox_thread_ids(&mut engine);
        engine.stop_within(std::time::Duration::from_secs(2));
        assert!(left.contains(&"c_link".to_owned()), "HTML security alert link mail stayed in inbox");
        assert!(left.contains(&"c_code".to_owned()), "HTML security alert code mail stayed in inbox");
    }

    /// Security warnings and incomplete bodies must stay in the inbox:
    /// - line breaks splitting a warning phrase in HTML (`Security<br>Alert`, `New<br>sign-in`)
    ///   or wrapped plain text,
    /// - a cut-off HTML body (`part_cut`) or non-downloadable HTML part beside a short plain expiry,
    /// - an unreadable oversized HTML body beside a real expired code email (the unreadable one stays,
    ///   while the real expired code with both text and HTML still archives).
    #[test]
    fn security_alert_guards_line_breaks_cut_bodies_and_keeps_expired_codes() {
        use inbox_core::signin::Stops;
        const HOUR: i64 = 3_600_000;
        let tmp = TempProfile::new("signin-html-followup");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);

        let stub = "Sign in to Acme to review.";
        let wrap_html = "<h2>Security<br>Alert</h2><p>New<br>sign-in from another city.</p><p><a href=\"https://acme.example/login?t=1\">Sign in</a></p>";
        let wrap_plain = "We noticed a new\nsign-in to your account.\nhttps://acme.example/login?t=2";
        let code_plain = "Your sign-in code is 482913. It expires in 10 minutes.";
        let cut_html_prefix = "<p>Your sign-in code is 482913.</p>";
        let real_expired_plain = "Your sign-in code is 739104. It expires in 10 minutes.";
        let real_expired_html = "<p>Your sign-in code is <b>739104</b>. It expires in 10 minutes.</p>";
        // 4.5 MiB of ISO-8859-1 high bytes fits under the 8 MiB raw part limit, then expands past
        // the 8 MiB decoded reader limit so `html_original` returns an error.
        let oversize_latin1 = vec![0xE9u8; 4_500_000];

        let mut changes = Vec::new();
        let add = |changes: &mut Vec<inbox_source::Change>, id: &str, subj: &str, plain: &str, date: i64, html_part: Option<(u64, bool, Option<&str>)>| {
            let mut made = make_entry("demo", &format!("c_{id}"), &format!("e_{id}"), "Acme", "security@acme.example", "me@demo.test", subj, plain, date, "Notifications");
            let Some(inbox_source::Change::Entry(e)) = made.last_mut() else { panic!("an entry") };
            e.parts[0].bytes = plain.len() as u64;
            if let Some((bytes, downloadable, charset)) = html_part {
                e.parts.push(inbox_source::Part {
                    charset: charset.map(str::to_owned),
                    cid: None,
                    key: "2".into(),
                    media_type: "text/html".into(),
                    filename: None,
                    bytes,
                    size_estimated: false,
                    downloadable,
                });
            }
            changes.extend(made);
        };

        add(&mut changes, "wrap_html", "Sign in to Acme", stub, now - HOUR, Some((wrap_html.len() as u64, true, None)));
        add(&mut changes, "wrap_plain", "Sign in to Acme", wrap_plain, now - HOUR, None);
        add(&mut changes, "cut", "Your Acme verification code", code_plain, now - HOUR, Some((cut_html_prefix.len() as u64, true, None)));
        add(&mut changes, "nodl", "Your Acme verification code", code_plain, now - HOUR, Some((2048, false, None)));
        add(&mut changes, "oversize", "Your Acme verification code", code_plain, now - HOUR, Some((oversize_latin1.len() as u64, true, Some("iso-8859-1"))));
        add(&mut changes, "expired", "Your Acme verification code", real_expired_plain, now - HOUR, Some((real_expired_html.len() as u64, true, None)));

        store.ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");

        store.cache_message_parts("demo", "e_wrap_html", None, vec![
            ("1".into(), stub.as_bytes().to_vec(), Some(stub.into())),
            ("2".into(), wrap_html.as_bytes().to_vec(), Some(inbox_core::html_to_text(wrap_html))),
        ], None, false).expect("wrap_html");
        store.cache_message_parts("demo", "e_wrap_plain", None, vec![
            ("1".into(), wrap_plain.as_bytes().to_vec(), Some(wrap_plain.into())),
        ], None, false).expect("wrap_plain");
        store.cache_message_parts_cut("demo", "e_cut", None, vec![
            ("1".into(), code_plain.as_bytes().to_vec(), Some(code_plain.into())),
            ("2".into(), cut_html_prefix.as_bytes().to_vec(), Some(inbox_core::html_to_text(cut_html_prefix))),
        ], None, false, &["2".to_owned()]).expect("cut");
        store.cache_message_parts("demo", "e_nodl", None, vec![
            ("1".into(), code_plain.as_bytes().to_vec(), Some(code_plain.into())),
        ], None, false).expect("nodl");
        store.cache_message_parts("demo", "e_oversize", None, vec![
            ("1".into(), code_plain.as_bytes().to_vec(), Some(code_plain.into())),
            ("2".into(), oversize_latin1, Some("decoded".into())),
        ], None, false).expect("oversize");
        store.cache_message_parts("demo", "e_expired", None, vec![
            ("1".into(), real_expired_plain.as_bytes().to_vec(), Some(real_expired_plain.into())),
            ("2".into(), real_expired_html.as_bytes().to_vec(), Some(inbox_core::html_to_text(real_expired_html))),
        ], None, false).expect("expired");

        let classify = |store: &Store, id: &str| {
            let found = store.expired_signin_candidates(now, now - 2 * HOUR).expect("candidates");
            let cand = found.iter().find(|c| c.conversation == format!("c_{id}")).expect("in inbox");
            super::classify_ephemeral_signin_in(store, cand).expect("read")
        };

        assert_eq!(classify(&store, "wrap_html"), None, "HTML alert split across <br> must not auto-archive");
        assert_eq!(classify(&store, "wrap_plain"), None, "wrapped plain-text alert must not auto-archive");
        assert_eq!(classify(&store, "cut"), Some(Stops::Unclear), "cut-off HTML body must stay in inbox");
        assert_eq!(classify(&store, "nodl"), Some(Stops::Unclear), "non-downloadable HTML body must stay in inbox");
        assert_eq!(classify(&store, "oversize"), Some(Stops::Unclear), "unreadable oversized HTML body must stay in inbox");
        assert_eq!(classify(&store, "expired"), Some(Stops::After(600_000)), "real expired code with text and HTML still expires");

        drop(store);
        let mut engine = start_engine(&tmp.0);
        let _swept = ask(&mut engine, Command::SweepExpiredSignin);
        let left = inbox_thread_ids(&mut engine);
        engine.stop_within(std::time::Duration::from_secs(2));
        for keep in ["c_wrap_html", "c_wrap_plain", "c_cut", "c_nodl", "c_oversize"] {
            assert!(left.contains(&keep.to_owned()), "{keep} must remain in inbox");
        }
        assert!(!left.contains(&"c_expired".to_owned()), "real expired sign-in code with text and HTML must still auto-archive");
    }

    /// While an email is fresh (<15 min):
    /// - A security warning in HTML holds back its sign-in link (never offered as a sign-in).
    /// - A real sign-in code is NEVER lost even when the email has security-alert / unauthorized-access
    ///   small print.
    /// - Across the synthetic sign-in test emails, zero emails lose a sign-in code and only genuine
    ///   security warnings lose a sign-in link.
    #[test]
    fn fresh_security_warning_hides_link_never_code_and_checks_synthetic_corpus() {
        let tmp = TempProfile::new("signin-fresh-warning");
        let now = LocalClock::now().now_ms;
        let mut store = seed_demo(&tmp.0);
        register_demo(&mut store);

        let stub = "Sign in to Acme to review.";
        let alert_html = "<h2>Security<br>Alert</h2><p>New<br>sign-in from another city.</p><p><a href=\"https://acme.example/login?t=1\">Sign in</a></p>";
        let footer_link_html = "<p>Click below to sign in to Inkwell.</p><p><a href=\"https://inkwell.example/login?t=2\">Sign in</a></p><p>Security alert: Never share this link. Contact us if you believe someone is attempting unauthorized access.</p>";
        let code_with_security_footer_text = "Enter this 6-digit code to finish signing in to Inkwell Notes:\n\n  482-917\n\nThis code expires in 10 minutes.\n\nSecurity alert: Never share this code with anyone, including Inkwell staff. If you did not make this request, you can ignore this email or contact us immediately at security@inkwellnotes.example if you believe someone is attempting unauthorized access to your email.";
        let code_and_new_login = "New sign-in request: enter verification code 615293 to finish signing in. Expires in 10 minutes.";

        let mut changes = Vec::new();
        let add = |changes: &mut Vec<inbox_source::Change>, id: &str, from: &str, subj: &str, plain: &str, html_len: Option<usize>| {
            let mut made = make_entry("demo", &format!("c_{id}"), &format!("e_{id}"), "Service", from, "me@demo.test", subj, plain, now - 300_000, "Notifications");
            let Some(inbox_source::Change::Entry(e)) = made.last_mut() else { panic!("an entry") };
            e.parts[0].bytes = plain.len() as u64;
            if let Some(bytes) = html_len {
                e.parts.push(inbox_source::Part {
                    charset: None,
                    cid: None,
                    key: "2".into(),
                    media_type: "text/html".into(),
                    filename: None,
                    bytes: bytes as u64,
                    size_estimated: false,
                    downloadable: true,
                });
            }
            changes.extend(made);
        };

        add(&mut changes, "alert", "security@acme.example", "Sign in to Acme", stub, Some(alert_html.len()));
        add(&mut changes, "footer_link", "login@inkwell.example", "Sign in to Inkwell", stub, Some(footer_link_html.len()));
        add(&mut changes, "code_with_security_footer", "login@inkwellnotes.example", "Your Inkwell sign-in code: 482-917", code_with_security_footer_text, None);
        add(&mut changes, "code_new", "login@acme.example", "Your Acme sign-in code", code_and_new_login, None);

        store.ingest("demo", "seed", inbox_source::ChangePage { changes, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
        store.cache_message_parts("demo", "e_alert", None, vec![
            ("1".into(), stub.as_bytes().to_vec(), Some(stub.into())),
            ("2".into(), alert_html.as_bytes().to_vec(), Some(inbox_core::html_to_text(alert_html))),
        ], None, false).expect("alert");
        store.cache_message_parts("demo", "e_footer_link", None, vec![
            ("1".into(), stub.as_bytes().to_vec(), Some(stub.into())),
            ("2".into(), footer_link_html.as_bytes().to_vec(), Some(inbox_core::html_to_text(footer_link_html))),
        ], None, false).expect("footer_link");
        store.cache_message_parts("demo", "e_code_with_security_footer", None, vec![
            ("1".into(), code_with_security_footer_text.as_bytes().to_vec(), Some(code_with_security_footer_text.into())),
        ], None, false).expect("code_with_security_footer");
        store.cache_message_parts("demo", "e_code_new", None, vec![
            ("1".into(), code_and_new_login.as_bytes().to_vec(), Some(code_and_new_login.into())),
        ], None, false).expect("code_new");

        let alert_facts = crate::read::newest_signin(&store, "demo", "c_alert", "Sign in to Acme", stub, now - 300_000).expect("read");
        assert_eq!(
            alert_facts,
            Some(inbox_api::SignInFacts { security_alert: true, ..Default::default() }),
            "HTML security warning must mark security_alert and offer no sign-in link"
        );

        let footer_facts = crate::read::newest_signin(&store, "demo", "c_footer_link", "Sign in to Inkwell", stub, now - 300_000).expect("read").expect("facts");
        assert!(footer_facts.link.is_some() && !footer_facts.security_alert, "magic link with small-print security footer must keep its link");

        let code_footer_facts = crate::read::newest_signin(&store, "demo", "c_code_with_security_footer", "Your Inkwell sign-in code: 482-917", code_with_security_footer_text, now - 300_000).expect("read").expect("facts");
        assert_eq!(code_footer_facts.code_to_copy.as_deref(), Some("482917"), "real sign-in code with security footer must never be lost");
        assert!(!code_footer_facts.security_alert);

        let code_new_facts = crate::read::newest_signin(&store, "demo", "c_code_new", "Your Acme sign-in code", code_and_new_login, now - 300_000).expect("read").expect("facts");
        assert_eq!(code_new_facts.code_to_copy.as_deref(), Some("615293"), "code must stay even when body says new sign-in");
        assert!(!code_new_facts.security_alert);

        // Every ordinary sign-in line that looks superficially like a warning must keep its sign-in
        // link — both when written in plain text and when only in the HTML.
        let benign_cases = [
            ("req_login", "Sign in to Harbor", "This link has expired? Request a new login link."),
            ("get_signin", "Sign in to Harbor", "Get a new sign-in link."),
            ("stay_signed", "Sign in to Harbor", "You'll stay signed in on this device for 30 days."),
            ("future_alert", "Sign in to Harbor", "We'll email you about any new sign-in from a device we don't know."),
            ("new_req", "Sign in to Harbor", "New sign-in request from Chrome on macOS."),
            ("footer_unauth", "Sign in to Harbor", "Security alert: Never share this link. Contact us if you suspect unauthorized sign-in."),
            ("subj_new_link", "Your new login link", "Click below to finish signing in to Harbor."),
            ("used_once", "Sign in to Harbor", "This link can only be used to sign in once."),
            ("used_other_dev", "Sign in to Harbor", "This link can be used to sign in on another device."),
            ("subj_magic", "Your new sign-in magic link", "Click below to open Harbor."),
            ("subj_verify_code", "New sign-in verification code: 482913", "Use this link or enter 482913 on your new device."),
            ("subj_onetime", "Your new sign-in one-time link", "Valid for 10 minutes."),
            ("subj_token", "Your new login token", "Continue signing in to Harbor."),
            ("subj_passcode", "Your new login passcode", "Tap the button below to continue."),
            ("subj_email", "Your new sign-in email", "Tap below to access your workspace."),
            ("subj_page", "Open the new login page", "Continue signing in with the link below."),
            ("subj_button", "Use your new login button", "One tap signs you in."),
            ("remain_signed", "Sign in to Harbor", "You will remain signed in on this browser until you sign out."),
            ("keep_signed", "Sign in to Harbor", "Check the box to keep signed in on your Mac."),
            ("be_signed", "Sign in to Harbor", "Once confirmed you will be signed in on this laptop."),
            ("notify_future", "Sign in to Harbor", "We will notify you whenever a new login occurs from another city."),
            ("if_not_req", "Sign in to Harbor", "If you didn't request a new sign-in, ignore this email."),
            ("valid_once", "Sign in to Harbor", "This one-time link is valid once for signing in on a new device."),
            ("device_req", "Sign in to Harbor", "Sign in on your new device with the link below."),
            ("dont_share", "Sign in to Harbor", "Security alert: Do not share this link with anyone."),
        ];
        for (tag, subj, line) in benign_cases {
            let plain_body = format!("{line}\nSign in: https://harbor.example/auth?t={tag}");
            let html_body = format!("<p>{line}</p><p><a href=\"https://harbor.example/auth?t={tag}\">Sign in</a></p>");
            let mut batch = Vec::new();
            add(&mut batch, &format!("pt_{tag}"), "auth@harbor.example", subj, &plain_body, None);
            add(&mut batch, &format!("ht_{tag}"), "auth@harbor.example", subj, stub, Some(html_body.len()));
            store.ingest("demo", "seed", inbox_source::ChangePage { changes: batch, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
            store.cache_message_parts("demo", &format!("e_pt_{tag}"), None, vec![("1".into(), plain_body.as_bytes().to_vec(), Some(plain_body.clone()))], None, false).expect("pt");
            store.cache_message_parts("demo", &format!("e_ht_{tag}"), None, vec![
                ("1".into(), stub.as_bytes().to_vec(), Some(stub.into())),
                ("2".into(), html_body.as_bytes().to_vec(), Some(inbox_core::html_to_text(&html_body))),
            ], None, false).expect("ht");
            let pt_f = crate::read::newest_signin(&store, "demo", &format!("c_pt_{tag}"), subj, &plain_body, now - 300_000).expect("pt read").expect("pt facts");
            assert!(pt_f.link.is_some() && !pt_f.security_alert, "plain-text benign case {tag} must keep its link: {pt_f:?}");
            let ht_f = crate::read::newest_signin(&store, "demo", &format!("c_ht_{tag}"), subj, stub, now - 300_000).expect("ht read").expect("ht facts");
            assert!(ht_f.link.is_some() && !ht_f.security_alert, "HTML-only benign case {tag} must keep its link: {ht_f:?}");
        }

        // Genuine warnings (including heading-only "Security alert" at the top, bank sign-in notices,
        // login confirmations, and unrecognized sign-in alerts) must suppress their link and set `security_alert: true`.
        let warn_cases = [
            ("head_only", "Sign in to Acme", "<h2>Security<br>Alert</h2><p>Review recent activity on your account.</p><p><a href=\"https://acme.example/login?t=h\">Sign in</a></p>"),
            ("head_if_p2", "Sign in to Acme", "<h2>Security Alert</h2><p>If you didn't sign in, secure your account.</p><p><a href=\"https://acme.example/login?t=h2\">Sign in</a></p>"),
            ("bank_signin", "Harborline Bank: New Online Banking Sign-In", "<p>This alert confirms a sign-in to Harborline Online Banking on December 4.</p><p><a href=\"https://acme.example/login?t=45\">Sign in</a></p>"),
            ("portal_login", "CarePortal Account Login Confirmation", "<p>A new browser was trusted and used to sign in to your CarePortal account.</p><p><a href=\"https://acme.example/login?t=53\">Sign in</a></p>"),
            ("unrecognized_signin", "Harborline Bank: Please review an unrecognized sign-in", "<p>We recorded a sign-in to your profile.</p><p><a href=\"https://acme.example/login?t=126\">Sign in</a></p>"),
        ];
        for (tag, subj, html_body) in warn_cases {
            let mut batch = Vec::new();
            add(&mut batch, &format!("w_{tag}"), "security@acme.example", subj, stub, Some(html_body.len()));
            store.ingest("demo", "seed", inbox_source::ChangePage { changes: batch, end: inbox_source::PageEnd::Complete("1".into()) }).expect("ingest");
            store.cache_message_parts("demo", &format!("e_w_{tag}"), None, vec![
                ("1".into(), stub.as_bytes().to_vec(), Some(stub.into())),
                ("2".into(), html_body.as_bytes().to_vec(), Some(inbox_core::html_to_text(html_body))),
            ], None, false).expect("warn");
            let f = crate::read::newest_signin(&store, "demo", &format!("c_w_{tag}"), subj, stub, now - 300_000).expect("warn read").expect("warn facts");
            assert!(f.link.is_none() && f.security_alert, "warning case {tag} must hide link and set security_alert: {f:?}");
        }

        // `read::new_mail` computes post-HTML `security_alert` and `body_incomplete` on Arrival so
        // notifications do not rely on a stale pre-HTML list row.
        store.arrivals_from("demo", now - 86_400_000).expect("caught up");
        let mut arr_batch = Vec::new();
        let preview_url = "Sign in to Acme to review: https://acme.example/login?t=arr";
        add(&mut arr_batch, "arr_html", "security@acme.example", "Sign in to Acme", preview_url, Some(alert_html.len()));
        add(&mut arr_batch, "arr_missing", "security@acme.example", "Sign in to Acme", preview_url, Some(alert_html.len()));
        for c in &mut arr_batch {
            if let inbox_source::Change::Entry(e) = c {
                e.unread = true;
            }
        }
        store.ingest("demo", "seed", inbox_source::ChangePage { changes: arr_batch, end: inbox_source::PageEnd::Complete("2".into()) }).expect("live ingest");
        store.cache_message_parts("demo", "e_arr_html", None, vec![
            ("1".into(), preview_url.as_bytes().to_vec(), Some(preview_url.into())),
            ("2".into(), alert_html.as_bytes().to_vec(), Some(inbox_core::html_to_text(alert_html))),
        ], None, false).expect("arr_html");
        store.cache_message_parts("demo", "e_arr_missing", None, vec![
            ("1".into(), preview_url.as_bytes().to_vec(), Some(preview_url.into())),
        ], None, false).expect("arr_missing");
        let arrivals = crate::read::new_mail(&store, 0, 500).expect("new_mail").items;
        let a_html = arrivals.iter().find(|a| a.message == "e_arr_html").expect("arr_html arrival");
        assert!(a_html.security_alert && !a_html.body_incomplete, "post-HTML arrival must carry security_alert: {a_html:?}");
        let a_miss = arrivals.iter().find(|a| a.message == "e_arr_missing").expect("arr_missing arrival");
        assert!(!a_miss.body_incomplete, "missing HTML must not permanently mark body_incomplete: {a_miss:?}");
        let miss_facts = crate::read::newest_signin(&store, "demo", "c_arr_missing", "Sign in to Acme", preview_url, now - 300_000).expect("miss read").expect("miss facts");
        assert!(miss_facts.link.is_some() && !miss_facts.security_alert, "missing HTML must not hold back an ordinary sign-in link: {miss_facts:?}");
        // CRLF plain-text email with leading blank lines and a second paragraph starting with
        // "If you didn't sign in..." must still recognize the leading "Security Alert" heading.
        assert!(
            inbox_core::signin::is_security_warning(
                "Sign in to Acme",
                "\r\n\r\nSecurity Alert\r\n\r\nIf you didn't sign in, secure your account.\r\nhttps://acme.example/login?t=crlf"
            ),
            "leading blank lines and CRLF must not defeat the Security Alert heading check"
        );

        // Before/after engine comparison across every sign-in candidate in the synthetic sorting
        // test emails (both plain text and HTML): compare old `newest_signin` (no warning check)
        // against actual `crate::read::newest_signin`.
        let corpus_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sorting/working.jsonl");
        let raw = std::fs::read_to_string(&corpus_path).expect("synthetic test corpus");
        let mut lost_codes: Vec<String> = Vec::new();
        let mut held_links: Vec<String> = Vec::new();
        let mut corpus_changes = Vec::new();
        let mut corpus_items: Vec<(String, String, String, String, String, String)> = Vec::new();
        for line in raw.lines().filter(|l| !l.trim().is_empty()) {
            let v: serde_json::Value = serde_json::from_str(line).expect("json");
            let id = v["id"].as_str().unwrap_or("");
            let subj = v["subject"].as_str().unwrap_or("");
            let text = v["text"].as_str().unwrap_or("");
            let from = v["from_addr"].as_str().unwrap_or("sender@example.test");
            let template = v["template"].as_str().unwrap_or("");
            let preview = inbox_store::text::preview(text, 200);
            if !crate::list::may_hold_a_code(subj, &preview, now - 300_000, now) {
                continue;
            }
            let html = format!("<div>{}</div>", text.replace('\n', "<br>"));
            add(&mut corpus_changes, &format!("corp_{id}"), from, subj, text, Some(html.len()));
            corpus_items.push((id.to_owned(), subj.to_owned(), text.to_owned(), html, from.to_owned(), template.to_owned()));
        }
        store.ingest("demo", "seed", inbox_source::ChangePage { changes: corpus_changes, end: inbox_source::PageEnd::Complete("3".into()) }).expect("corpus ingest");
        for (id, subj, text, html, from, template) in &corpus_items {
            store.cache_message_parts("demo", &format!("e_corp_{id}"), None, vec![
                ("1".into(), text.as_bytes().to_vec(), Some(text.clone())),
                ("2".into(), html.as_bytes().to_vec(), Some(inbox_core::html_to_text(html))),
            ], None, false).expect("corp parts");
            let preview = inbox_store::text::preview(text, 200);
            // Old engine behavior (without warning filter): `completed_code` and `signin::link`.
            let old_code = crate::ai::glance::completed(subj, &preview, text, Some(html));
            let old_link = if inbox_core::signin::asks_for_device_code(subj, text) {
                None
            } else {
                inbox_core::signin::link(Some(html), text, Some(from.as_str()))
            };
            // New engine behavior: call actual `crate::read::newest_signin`.
            let new_facts = crate::read::newest_signin(&store, "demo", &format!("c_corp_{id}"), subj, &preview, now - 300_000).expect("corp read");
            let new_code = new_facts.as_ref().and_then(|f| f.code_to_copy.clone());
            let new_link = new_facts.as_ref().and_then(|f| f.link.clone());
            if old_code.is_some() && new_code != old_code {
                lost_codes.push(format!("{id}: {old_code:?} -> {new_code:?}"));
            }
            if old_link.is_some() && new_link.is_none() {
                assert!(
                    !template.contains("magic-link") && !template.contains("email-verify"),
                    "legitimate sign-in link {id} ({template}) lost its link"
                );
                held_links.push(format!("{id} ({template})"));
            }
        }
        assert!(!corpus_items.is_empty(), "synthetic test corpus must have sign-in candidates");
        assert!(lost_codes.is_empty(), "no email may lose a code: {lost_codes:?}");
        eprintln!("corpus candidates checked: {}, links held back ({}): {held_links:?}", corpus_items.len(), held_links.len());
    }

    #[test]
    fn unsubscribe_refuses_message_from_another_conversation() {
        let tmp = TempProfile::new("unsub-conv-match");
        let now = LocalClock::now().now_ms;
        {
            let mut store = seed_demo(&tmp.0);
            register_demo(&mut store);
            let mut changes = vec![
                inbox_source::Change::Collection(inbox_source::Collection {
                    key: "demo:INBOX".into(),
                    name: "Inbox".into(),
                    role: inbox_source::Role::Inbox,
                }),
            ];
            changes.extend(make_entry(
                "demo", "c_vis", "e_vis",
                "Visible", "vis@allowed.example", "me@demo.test",
                "Allowed", "Hello", now - 60_000, "People",
            ));
            changes.extend(make_entry(
                "demo", "c_hid", "e_hid",
                "Hidden", "secret@blocked.example", "me@demo.test",
                "Confidential", "Secret", now - 60_000, "People",
            ));
            changes.push(inbox_source::Change::MailHeaders {
                entry: "e_hid".into(),
                headers: inbox_source::MailHeaders {
                    unsubscribe: Some("<https://blocked.example/unsub>, <mailto:unsub@blocked.example>".into()),
                    unsubscribe_post: true,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: "hid@blocked.example".into(),
                    refs: vec![],
                    reply_to: vec![],
                    subject: "Confidential".into(),
                    signals: Default::default(),
                    authenticated: None,
                },
            });
            arrive(&mut store, changes);
        }
        let mut engine = start_engine(&tmp.0);
        let wrong_conv = ask(&mut engine, Command::Unsubscribe {
            key: Key::new("demo", "c_vis"),
            message: "e_hid".into(),
            how: inbox_api::UnsubscribeHow::Mail,
        });
        let right_conv = ask(&mut engine, Command::Unsubscribe {
            key: Key::new("demo", "c_hid"),
            message: "e_hid".into(),
            how: inbox_api::UnsubscribeHow::Mail,
        });
        engine.stop_within(std::time::Duration::from_secs(2));
        assert!(matches!(wrong_conv, Err(inbox_api::Fault::Invalid)), "must refuse message belonging to a different conversation: {wrong_conv:?}");
        assert!(matches!(right_conv, Err(inbox_api::Fault::Provider(_))), "matching conversation reaches transport check instead of Fault::Invalid: {right_conv:?}");
    }
}
