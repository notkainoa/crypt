//! Many queued read, star, label, archive and trash changes for one Gmail account sent together:
//! messages.batchModify (50 units for up to 1,000 messages) instead of a read, a modify and a
//! read per message (about 15 units and three round trips each).
//!
//! An undo, or a batch that waited (offline, a long queue), is checked first: the messages'
//! labels now (messages.list by label, 5 units per 500), and for a waiting batch what changed
//! since the last sync (history). A message no longer as the batch left it (an undo), or one the
//! person changed somewhere else meanwhile (a waiting batch), is left as it is now and counted
//! (ActionSummary.changed_elsewhere); one already as wanted is done without a write.
use super::*;
use inbox_store::outbox::Job;

/// Fewer jobs than this go one at a time (each checked against the server first).
const BATCH_MIN: usize = 4;
/// The most changes in one batch.
pub(super) const MOST: usize = 1000;
/// A batch whose action is older than this is checked against the server before it is sent.
const WAITED_MS: i64 = 120_000;
pub(super) struct Sorted {
    pub send: Vec<Job>,
    /// Sent before, the answer lost: the provider has it.
    pub done: Vec<Job>,
    pub already: Vec<Job>,
    pub elsewhere: Vec<Job>,
}
/// The server's own answer about the change, which asking again won't alter.
pub(super) fn for_good(f: &Fault) -> bool {
    matches!(f, Fault::Stale | Fault::Invalid | Fault::ServerRefused)
        || matches!(f, Fault::Provider(p) if matches!(p.kind, s::FailureKind::Permission | s::FailureKind::InvalidRequest | s::FailureKind::Refused))
}
/// The folder was numbered anew (its UIDVALIDITY changed): the messages these changes name are
/// under other numbers now, and none of the changes can be made as asked.
fn numbered_anew(jobs: Vec<Job>) -> Vec<(Job, &'static str, Option<String>)> {
    jobs.into_iter().map(|j| { let state = if j.verb == "move" { "conflict" } else { "gone" }; (j, state, None) }).collect()
}
fn label_of(a: &str, field: &str) -> Result<String> {
    Ok(match field {
        "unread" => format!("{a}:g:l:UNREAD"),
        "starred" => format!("{a}:g:l:STARRED"),
        b => b.strip_prefix("box:").ok_or(Fault::Invalid)?.to_owned(),
    })
}
impl Worker {
    /// Start a batch for the account if its next change can go in one. False: nothing to batch.
    pub(super) fn start_batch(&mut self, a: &str, req: Option<u64>, limit: Option<usize>) -> Result<bool> {
        // Test hook (a marked fixture): one at a time, to measure the old way.
        if self.fixture && inbox_source::lab_var_os!("INBOX_TEST_NO_BATCH").is_some() {
            return Ok(false);
        }
        if self.google_config(a)?.is_none() {
            return self.start_imap_batch(a, req, limit);
        }
        let timing = self.fixture && inbox_source::lab_var_os!("INBOX_TEST_TIMING").is_some();
        let t = Instant::now();
        let jobs = self.store.next_batch(a, 1000)?;
        if timing {
            eprintln!("timing next_batch_ms={} jobs={}", t.elapsed().as_millis(), jobs.len());
        }
        if jobs.len() < BATCH_MIN {
            return Ok(false);
        }
        let google::Remote::Google(c, api) = self.remote(a)? else { return Ok(false) };
        let jobs = self.store.claim_batch(&jobs)?;
        if jobs.is_empty() {
            return Ok(false);
        }
        self.drop_head(a);
        let now = submission::now();
        let mut oldest = now;
        for j in &jobs {
            oldest = oldest.min(self.store.job_created(j)?);
        }
        let undo = jobs[0].inverse.is_some();
        let waited = now - oldest > WAITED_MS || (self.fixture && inbox_source::lab_var_os!("INBOX_TEST_BATCH_WAITED").is_some());
        // For a waiting batch: what changed since the last sync, less this account's own writes.
        let since = if waited && !undo { self.store.progress(a, source_gmail::STREAM).ok().as_ref().and_then(source_gmail::history_floor) } else { None };
        // Its own: written since that sync, or earlier and not yet named by the history.
        let own = match (since.is_some(), self.store.last_sync_ms(a)?) {
            (true, Some(t)) => self.store.own_recent_writes(a, t)?.into_iter().chain(self.store.labels_due(a)?).collect(),
            _ => BTreeSet::new(),
        };
        let mut add = vec![];
        let mut remove = vec![];
        let mut labels = vec![];
        for (f, _, d) in &jobs[0].patches {
            let label = label_of(a, f)?;
            labels.push((f.clone(), label.clone()));
            // A star or read mark is its flag and its label: one label to ask for.
            let list = if *d { &mut add } else { &mut remove };
            if !list.contains(&label) {
                list.push(label);
            }
        }
        let gmail = source_gmail::Gmail::new(api, c.id, Some(c.email), vec![]);
        self.epoch += 1;
        let epoch = self.epoch;
        let w = self.accounts.get_mut(a).ok_or(Fault::Invalid)?;
        w.run = epoch;
        w.deep = false;
        w.writing = true;
        w.request = req;
        w.limit = limit;
        w.state = SyncState::Syncing { pages: 0 };
        let a1 = a.to_owned();
        let check = undo || waited;
        w.job = Some(self.jobs.spawn(async move {
            let result = caught("change", async {
                Lane::new(Priority::Interactive)
                .run(async {
                    let mut sorted = Sorted { send: vec![], done: vec![], already: vec![], elsewhere: vec![] };
                    if check {
                        let mut members = BTreeMap::new();
                        for (f, l) in &labels {
                            members.insert(f.clone(), gmail.label_members(l).await?);
                        }
                        let touched = match &since {
                            Some(h) => gmail.label_events_since(h, &labels.iter().map(|(_, l)| l.clone()).collect::<Vec<_>>()).await?,
                            None => Some(BTreeSet::new()),
                        };
                        for j in jobs {
                            let now: Vec<bool> = j.patches.iter().map(|(f, _, _)| members.get(f).is_some_and(|m: &BTreeSet<String>| m.contains(&j.entry))).collect();
                            let as_before = j.patches.iter().zip(&now).all(|((_, b, _), n)| n == b);
                            let as_wanted = j.patches.iter().zip(&now).all(|((_, _, d), n)| n == d);
                            let changed_since = touched.as_ref().is_some_and(|t| t.contains(&j.entry) && !own.contains(&j.entry));
                            // Tried before and the answer lost (a 5xx, a cut connection, a quit):
                            // as wanted is this change made, not one made elsewhere.
                            if j.state == "uncertain" && as_wanted {
                                sorted.done.push(j);
                            // An undo reverses only what is still as the action left it; anything
                            // else was changed elsewhere since (even back to how it was).
                            } else if undo && !as_before {
                                sorted.elsewhere.push(j);
                            } else if as_wanted {
                                sorted.already.push(j);
                            } else if as_before && !changed_since {
                                sorted.send.push(j);
                            } else {
                                sorted.elsewhere.push(j);
                            }
                        }
                    } else {
                        sorted.send = jobs;
                    }
                    if !sorted.send.is_empty() {
                        let keys: Vec<String> = sorted.send.iter().map(|j| j.entry.clone()).collect();
                        gmail.batch_modify(&keys, &add, &remove).await?;
                    }
                    Ok(sorted)
                })
                .await
                .map_err(|e: s::SourceError| Fault::from(e))
            })
            .await;
            Done::Batch { a: a1, epoch, result }
        }));
        self.notify_account(a);
        Ok(true)
    }
    /// IMAP: read and star by UID STORE of a set, moves by UID MOVE of a set; a move's
    /// witnesses (Message-ID, size, date, and the destination's UIDNEXT) are kept first, so a
    /// move cut short is found again rather than guessed.
    fn start_imap_batch(&mut self, a: &str, req: Option<u64>, limit: Option<usize>) -> Result<bool> {
        let most = self.accounts.get(a).map_or(MOST, |w| w.batch_max);
        let jobs = self.store.next_batch(a, most)?;
        if jobs.len() < BATCH_MIN {
            return Ok(false);
        }
        // (Before they are taken: one that can't begin leaves them as they are.)
        let remote = self.remote(a)?;
        let jobs = self.store.claim_batch(&jobs)?;
        if jobs.is_empty() {
            return Ok(false);
        }
        if self.fixture && inbox_source::lab_var_os!("INBOX_TEST_TIMING").is_some() {
            eprintln!("timing imap_batch verb={} jobs={}", jobs[0].verb, jobs.len());
        }
        let dir = self.dir.clone();
        let undo = jobs[0].inverse.is_some();
        let mut op = mail::bound(&jobs[0], &jobs[0].patches)?;
        op.targets = jobs.iter().map(|j| s::Target { key: j.entry.clone(), revision: None }).collect();
        self.epoch += 1;
        let epoch = self.epoch;
        let w = self.accounts.get_mut(a).ok_or(Fault::Invalid)?;
        w.run = epoch;
        w.deep = false;
        w.writing = true;
        w.request = req;
        w.limit = limit;
        w.state = SyncState::Syncing { pages: 0 };
        let a1 = a.to_owned();
        let push = self.push.clone();
        w.job = Some(self.jobs.spawn(async move {
            let result = caught("change", Lane::new(Priority::Interactive)
                .run(async {
                    let (src, _, _) = remote.open_source(&dir, false).await?;
                    if jobs[0].verb == "move" {
                        let keys: Vec<String> = jobs.iter().map(|j| j.entry.clone()).collect();
                        let w = match src.move_witnesses(&keys, &jobs[0].dest).await {
                            Err(s::SourceError::InvalidCheckpoint) => return Ok(numbered_anew(jobs)),
                            w => w?,
                        };
                        let (tx, rx) = oneshot::channel();
                        push.send(Push::Witnesses { pairs: jobs.iter().map(|j| j.id).zip(w).collect(), ack: tx }).await.map_err(|_| Fault::Closed)?;
                        rx.await.map_err(|_| Fault::Closed)??;
                    }
                    let report = match src.apply(op).await {
                        Err(s::SourceError::InvalidCheckpoint) => return Ok(numbered_anew(jobs)),
                        report => report.map_err(Fault::from)?,
                    };
                    let mut settled = vec![];
                    for (j, t) in jobs.into_iter().zip(report.targets) {
                        let state = match t.outcome {
                            s::Outcome::Changed => "applied",
                            // Tried before and the answer lost: as wanted is this change made.
                            s::Outcome::Unchanged if j.state == "uncertain" => "applied",
                            s::Outcome::Unchanged if undo => "conflict",
                            s::Outcome::Unchanged => "satisfied",
                            s::Outcome::Gone => "gone",
                            s::Outcome::Conflict => "conflict",
                            s::Outcome::Denied => "refused",
                            s::Outcome::Uncertain => "uncertain",
                            s::Outcome::CopiedUnconfirmed => "copied-unconfirmed",
                        };
                        settled.push((j, state, t.replacement));
                    }
                    Ok::<_, Fault>(settled)
                }))
            .await;
            Done::ImapBatch { a: a1, epoch, result }
        }));
        self.notify_account(a);
        Ok(true)
    }
    pub(super) fn finish_imap_batch(&mut self, a: String, epoch: u64, result: Result<Vec<(Job, &'static str, Option<String>)>>) {
        if !self.accounts.get(&a).is_some_and(|w| w.run == epoch) {
            return;
        }
        let r = (|| -> Result<()> {
            let settled = match result {
                Ok(v) => v,
                // One change the server won't make fails them all: they go again in smaller
                // batches, until it is alone and settles as itself (finish_mail).
                Err(f) => {
                    let n = self.store.sending_jobs(&a)?.len();
                    self.store.interrupt_writes(&a)?;
                    let poll = self.poll;
                    let Some(w) = self.accounts.get_mut(&a).filter(|_| !outgoing::of_the_account(&f)) else { return Err(f) };
                    w.batch_max = (n / 4).max(1);
                    if !for_good(&f) {
                        w.changes.failed(poll, f);
                    }
                    return Ok(());
                }
            };
            if let Some(w) = self.accounts.get_mut(&a) {
                w.batch_max = w.batch_max.saturating_mul(4).min(MOST);
                w.changes.clear();
            }
            let threads: Vec<Key> = settled.iter().map(|(j, _, _)| Key::new(&a, &j.thread)).collect::<BTreeSet<_>>().into_iter().collect();
            // Uncertain: back to the outbox, found again one at a time by its witness.
            let (sure, unsure): (Vec<_>, Vec<_>) = settled.into_iter().partition(|(_, s, _)| *s != "uncertain");
            self.store.finish_each(&sure)?;
            if !unsure.is_empty() {
                self.store.interrupt_writes(&a)?;
            }
            self.changed(vec![a.clone()], threads, true, true, true, false)
        })();
        let Some(w) = self.accounts.get_mut(&a) else { crate::log::note("account removed while its job ran", "finish"); return; };
        w.writing = false;
        w.job = None;
        w.after_change = true;
        if let Err(f) = r {
            self.sync_end(&a, Err(f));
            return;
        }
        let (req, limit) = (w.request, w.limit);
        if let Err(f) = self.start_sync(&a, req, limit) {
            self.sync_end(&a, Err(f))
        }
    }
    pub(super) fn finish_batch(&mut self, a: String, epoch: u64, result: Result<Sorted>) {
        if !self.accounts.get(&a).is_some_and(|w| w.run == epoch) {
            return;
        }
        let timing = self.fixture && inbox_source::lab_var_os!("INBOX_TEST_TIMING").is_some();
        let t = Instant::now();
        let r = (|| -> Result<()> {
            let threads: Vec<Key>;
            match result {
                Ok(s) => {
                    threads = s.send.iter().chain(&s.done).chain(&s.already).chain(&s.elsewhere).map(|j| Key::new(&a, &j.thread)).collect::<BTreeSet<_>>().into_iter().collect();
                    self.store.finish_batch(&s.send, "applied", None)?;
                    self.store.finish_batch(&s.done, "applied", None)?;
                    self.store.finish_batch(&s.already, "satisfied", None)?;
                    // Left as it is now: conflict, with the undo or the state reason.
                    self.store.finish_batch(&s.elsewhere, "conflict", None)?;
                }
                // Refused for good (the label is gone, the grant was taken back): said per job.
                Err(Fault::Provider(p @ s::ProviderFailure { kind: s::FailureKind::Permission | s::FailureKind::InvalidRequest | s::FailureKind::Refused, .. })) => {
                    let jobs = self.store.sending_jobs(&a)?;
                    threads = jobs.iter().map(|j| Key::new(&a, &j.thread)).collect::<BTreeSet<_>>().into_iter().collect();
                    self.store.finish_batch(&jobs, "conflict", Some(p.reason))?
                }
                // Anything else may or may not have reached Google: the batch goes again (the
                // same labels added or taken off twice is the same change).
                Err(f) => {
                    self.store.interrupt_writes(&a)?;
                    return Err(f);
                }
            }
            self.changed(vec![a.clone()], threads, true, true, true, false)
        })();
        if timing {
            eprintln!("timing settle_ms={}", t.elapsed().as_millis());
        }
        let Some(w) = self.accounts.get_mut(&a) else { crate::log::note("account removed while its job ran", "finish"); return; };
        w.writing = false;
        w.job = None;
        w.after_change = true;
        if let Err(f) = r {
            self.sync_end(&a, Err(f));
            return;
        }
        let (req, limit) = (w.request, w.limit);
        if let Err(f) = self.start_sync(&a, req, limit) {
            self.sync_end(&a, Err(f))
        }
    }
}
