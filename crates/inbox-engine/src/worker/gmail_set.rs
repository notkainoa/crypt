//! Gmail over IMAP (an app password): many queued label, read and star changes that ask for the
//! same are made of all their messages at once, with one sign-in and a few commands, not each by
//! itself. Only messages that are where and as the change expects them are in it. Every other one
//! goes the old way (mail::perform), which looks it up wherever it is, and ends as it always did.
//! Mail put into Trash or Spam or taken out of them, or moved from one label to another, always goes
//! that way (Store::next_set).
use super::*;
use inbox_store::outbox::Job;

/// The most changes in a set: one command's worth, so that each is written down before the next is sent.
const MOST: usize = s::SET_PART;
/// So many sets in a row cut short, and the messages the next one would begin with go one at a time.
const TRIES: u8 = 3;

/// What this run of the engine has found of sets on one account.
#[derive(Default)]
pub(super) struct Sets {
    /// Jobs that go by themselves.
    alone: BTreeSet<i64>,
    /// Sets cut short since the last that wasn't, or that got somewhere.
    cut: u8,
    /// Mailboxes that don't take a change from a set, and which change (All Mail can't be written to,
    /// or a folder keeps no stars). The others go on having theirs.
    off: BTreeSet<(String, String)>,
    /// The mailbox and the change of the set under way.
    now: (String, String),
    /// Its jobs, and what it sent.
    under: Option<UnderWay>,
    /// How often in a row the server asked for a pause and nothing was done: each time the next set is
    /// half as large, should it be the size that it minds.
    fewer: u32,
}
struct UnderWay {
    /// Each with the state it had before.
    jobs: Vec<(i64, &'static str)>,
    progress: s::SetProgress,
}
impl UnderWay {
    fn new(jobs: &[Job], progress: s::SetProgress) -> Self {
        Self { jobs: jobs.iter().map(|j| (j.id, before(j))).collect(), progress }
    }
    /// Stopped from outside, with no answer to come: what it hadn't sent goes back into the outbox, or
    /// is canceled where it was undone meanwhile. The rest is in doubt. (Not one that was found as
    /// wanted: another device did that, and an undo here must not take it back.)
    fn stop(self, store: &mut Store) -> Result<()> {
        let sent = self.progress.stop();
        let back: Vec<_> = self.jobs.into_iter().enumerate().filter(|(i, _)| !sent.contains(i)).map(|(_, j)| j).collect();
        let undone = store.put_back(&back)?;
        let undone = undone.into_iter().map(|j| store.job(j)).collect::<std::result::Result<Vec<_>, _>>()?;
        if !undone.is_empty() {
            store.finish_batch(&undone, "canceled", None)?;
        }
        Ok(())
    }
}
fn before(j: &Job) -> &'static str {
    if j.state == "uncertain" { "uncertain" } else { "queued" }
}
impl Sets {
    /// The set under way sends nothing more, and what it holds isn't put back: the account goes, or the
    /// store is opened anew and says itself what is in doubt.
    pub(super) fn drop_under_way(&mut self) {
        if let Some(set) = self.under.take() {
            set.progress.stop();
        }
    }
    /// A set that was undone before it sent anything doesn't go on: what was undone is canceled, and the
    /// rest goes back into the outbox. True: it was stopped. (One that is only looked at, as it may have
    /// been made before, goes on.)
    pub(super) fn stop_undone(&mut self, store: &mut Store) -> Result<bool> {
        let Some(set) = &self.under else { return Ok(false) };
        let mut undone = false;
        for (j, before) in &set.jobs {
            undone = undone || *before == "queued" && store.job(*j)?.undo_requested;
        }
        if !undone || !set.progress.stop_unsent() {
            return Ok(false);
        }
        self.under.take().map_or(Ok(()), |set| set.stop(store))?;
        Ok(true)
    }
    /// The most changes the next set takes.
    fn most(&self) -> usize {
        (MOST >> self.fewer).max(2)
    }
    /// Whether what next_set found goes as a set.
    fn takes(&mut self, found: &[(Job, String)]) -> bool {
        let Some((j, at)) = found.first() else { return false };
        let what = if j.verb == "flag" { j.patches.first().map_or("", |p| p.0.as_str()) } else { j.verb.as_str() };
        self.now = (at.rsplitn(3, ':').nth(2).unwrap_or_default().to_owned(), what.to_owned());
        found.len() > 1 && !self.off.contains(&self.now)
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Next {
    Settled(&'static str),
    /// Into the outbox again: "uncertain" once it may have been made.
    Again { state: &'static str, alone: bool },
}
/// What becomes of a job, in the states mail::perform gives for the same findings. `cut`: the set
/// was cut short, so what it didn't get to is no fault of the message.
fn next(j: &Job, outcome: s::SetOutcome, refused: bool, cut: bool) -> Next {
    use s::SetOutcome::*;
    let before = before(j);
    let tried = before == "uncertain";
    match outcome {
        Changed => Next::Settled("applied"),
        // Tried before and the answer lost: as wanted is this change made.
        Already => Next::Settled(if tried { "applied" } else { "satisfied" }),
        // Its undo came while it was in doubt, and it was never made.
        Before => Next::Settled("canceled"),
        // An undo takes back only what is still as the action left it.
        Partly if j.inverse.is_some() => Next::Settled("conflict"),
        Partly | Elsewhere => Next::Again { state: before, alone: true },
        Untouched => Next::Again { state: before, alone: !cut },
        Unsure => Next::Again { state: "uncertain", alone: refused || !cut },
    }
}
/// The server's own answer, which asking again won't alter (as mail::finish_mail takes them).
fn for_good(f: &Fault) -> bool {
    matches!(f, Fault::Stale | Fault::Invalid | Fault::ServerRefused)
        || matches!(f, Fault::Provider(p) if matches!(p.kind, s::FailureKind::Permission | s::FailureKind::InvalidRequest | s::FailureKind::Refused))
}
/// Claim what next_set found: the change they all ask for, the jobs, and their messages.
fn take(store: &mut Store, found: Vec<(Job, String)>) -> Result<(s::BoundOperation, Vec<Job>, Vec<s::SetMember>)> {
    let (jobs, mut places): (Vec<Job>, BTreeMap<i64, String>) = found.into_iter().map(|(j, at)| { let id = j.id; (j, (id, at)) }).unzip();
    let first = jobs.first().ok_or(Fault::Invalid)?;
    let op = mail::bound(first, &first.patches)?;
    let jobs = store.claim_batch(&jobs)?;
    let members = jobs
        .iter()
        .map(|j| s::SetMember { key: j.entry.clone(), location: places.remove(&j.id).unwrap_or_default(), look: j.state == "uncertain" && j.undo_requested })
        .collect();
    Ok((op, jobs, members))
}
/// Keep what a set came to. Every job is settled or back in the outbox afterwards. The
/// conversations that were settled, and what cut the set short.
fn settle(store: &mut Store, sets: &mut Sets, jobs: Vec<Job>, result: Result<s::SetReport>) -> Result<(BTreeSet<String>, Option<Fault>)> {
    // An error: nothing was sent.
    let (mut outcomes, refused, failed, began) = match result {
        Ok(r) => (r.members, r.refused, r.failed.map(Fault::from), true),
        Err(f) if for_good(&f) => {
            if f == Fault::Invalid {
                sets.off.insert(sets.now.clone());
            }
            (vec![s::SetOutcome::Untouched; jobs.len()], true, None, false)
        }
        Err(f) => (vec![s::SetOutcome::Untouched; jobs.len()], false, Some(f), false),
    };
    outcomes.resize(jobs.len(), s::SetOutcome::Unsure);
    let mut settled: BTreeMap<&'static str, Vec<Job>> = BTreeMap::new();
    let mut back = vec![];
    for (j, outcome) in jobs.into_iter().zip(outcomes) {
        match next(&j, outcome, refused, failed.is_some()) {
            Next::Settled(state) => settled.entry(state).or_default().push(j),
            Next::Again { state, alone } => back.push((j, state, alone)),
        }
    }
    // As the store has them now, not as they were when the set began: undone meanwhile and nothing
    // sent, neither the change nor its undo ever is.
    let undone = store.put_back(&back.iter().map(|(j, state, _)| (j.id, *state)).collect::<Vec<_>>())?;
    let mut left = vec![];
    for (j, _, alone) in back {
        if undone.contains(&j.id) {
            settled.entry("canceled").or_default().push(j);
        } else if alone {
            sets.alone.insert(j.id);
        } else {
            left.push(j.id);
        }
    }
    // One at a time takes a sign-in each: not for a server that asks for fewer, nor while sets, though
    // cut short, still get somewhere.
    let slow_down = failed.as_ref().is_some_and(|f| matches!(f.trouble_kind(), TroubleKind::RateLimited));
    if failed.is_none() || !settled.is_empty() {
        sets.cut = 0;
        sets.fewer = sets.fewer.saturating_sub(1);
    } else if slow_down {
        sets.fewer = (sets.fewer + 1).min(9);
    } else if began {
        sets.cut += 1;
        if sets.cut >= TRIES {
            sets.cut = 0;
            sets.alone.extend(left.into_iter().take(s::SET_PART));
        }
    }
    let mut threads = BTreeSet::new();
    for (state, jobs) in settled {
        store.finish_batch(&jobs, state, None)?;
        threads.extend(jobs.into_iter().map(|j| j.thread));
    }
    Ok((threads, failed))
}

impl Worker {
    /// The account's change under way was cut off from outside (the network went, another computer leads,
    /// a new password), and no answer comes any more.
    pub(super) fn cut_off_writes(&mut self, a: &str) -> Result<()> {
        let stopped = self.stop_set(a);
        self.store.interrupt_writes(a)?;
        stopped
    }
    /// Only what a set hadn't sent (also as the app quits: the rest is in doubt at the next start).
    pub(super) fn stop_set(&mut self, a: &str) -> Result<()> {
        match self.accounts.get_mut(a).and_then(|w| w.sets.under.take()) {
            Some(set) => set.stop(&mut self.store),
            None => Ok(()),
        }
    }
    /// Some(false): the account's next change goes by itself. None: not a Gmail account over IMAP.
    pub(super) fn start_gmail_set(&mut self, a: &str, req: Option<u64>, limit: Option<usize>) -> Result<Option<bool>> {
        let sets = &mut self.accounts.get_mut(a).ok_or(Fault::Invalid)?.sets;
        let Some(found) = self.store.next_set(a, sets.most(), &sets.alone)? else { return Ok(None) };
        if !sets.takes(&found) {
            return Ok(Some(false));
        }
        let remote = self.remote(a)?;
        let (op, jobs, members) = take(&mut self.store, found)?;
        if jobs.is_empty() {
            return Ok(Some(false));
        }
        if self.fixture && inbox_source::lab_var_os!("INBOX_TEST_TIMING").is_some() {
            eprintln!("timing gmail_set verb={} jobs={}", jobs[0].verb, jobs.len());
        }
        let progress = s::SetProgress::default();
        if let Some(w) = self.accounts.get_mut(a) {
            w.sets.under = Some(UnderWay::new(&jobs, progress.clone()));
        }
        // What it read before this write must not be taken as after it.
        self.drop_head(a);
        let dir = self.dir.clone();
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
        w.job = Some(self.jobs.spawn(async move {
            let result = Lane::new(Priority::Interactive)
                .run(async {
                    let (src, _, _) = remote.open_source(&dir, false).await?;
                    src.apply_alike(op, members, progress).await.map_err(Fault::from)
                })
                .await;
            Done::GmailSet { a: a1, epoch, jobs, result }
        }));
        self.notify_account(a);
        Ok(Some(true))
    }
    pub(super) fn finish_gmail_set(&mut self, a: String, epoch: u64, jobs: Vec<Job>, result: Result<s::SetReport>) {
        let Some(w) = self.accounts.get_mut(&a).filter(|w| w.run == epoch) else { return };
        w.writing = false;
        w.job = None;
        w.sets.under = None;
        let (req, limit) = (w.request, w.limit);
        let kept = settle(&mut self.store, &mut w.sets, jobs, result);
        let r = (|| -> Result<()> {
            let (threads, failed) = match kept {
                Ok(v) => v,
                Err(f) => {
                    self.store.interrupt_writes(&a)?;
                    return Err(f);
                }
            };
            let threads = threads.iter().map(|t| Key::new(&a, t)).collect();
            self.changed(vec![a.clone()], threads, true, true, true, false)?;
            failed.map_or(Ok(()), Err)
        })();
        if let Err(f) = r.and_then(|()| self.start_sync(&a, req, limit)) {
            self.sync_end(&a, Err(f))
        }
    }
}

#[cfg(test)]
mod tests;
