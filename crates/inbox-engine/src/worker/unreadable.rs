//! Messages that couldn't be read (round 12; docs/engine.md "Round 12: one message never stops
//! a sync"): each is an entry with its reason in entry_problem, read again on a schedule
//! (1 min, 10 min, 1 h, 6 h, then daily) until it can be read or is gone from the account.
use super::*;

/// What a reread job brings back: each message's outcome.
pub(super) type Reread = Vec<(String, std::result::Result<Vec<s::Change>, s::SourceError>)>;

impl Worker {
    /// When the next unreadable message is due to be read again.
    pub(super) fn next_problem_due(&self) -> Option<i64> {
        self.store.next_problem_due().ok().flatten()
    }
    /// Read again the unreadable messages due now, one job per account (each entry leased for
    /// 5 minutes so the timer doesn't take it again meanwhile). How many were started.
    pub(super) fn problems_tick(&mut self) -> Result<usize> {
        let now = submission::now();
        let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for p in self.store.problems_due(now, 64)? {
            by.entry(p.a).or_default().push(p.entry);
        }
        let mut n = 0;
        for (a, list) in by {
            for e in &list {
                self.store.problem_postpone(&a, e, now)?;
            }
            // Another server's to read again, where it fetches the account.
            if self.rereading.contains(&a) || !self.accounts.contains_key(&a) || !self.fetches(&a) {
                continue;
            }
            let Ok(remote) = self.remote(&a) else { continue };
            self.rereading.insert(a.clone());
            let dir = self.dir.clone();
            n += list.len();
            self.jobs.spawn(async move {
                let entries = list.clone();
                let result = caught("mail", Lane::new(Priority::Prefetch)
                    .run(async move {
                        let (src, _, _) = remote.open_source(&dir, false).await?;
                        let mut out: Reread = vec![];
                        for entry in list {
                            let r = src.reread(&entry).await;
                            out.push((entry, r));
                        }
                        let _closed = src.close().await;
                        Ok::<_, Fault>(out)
                    }))
                .await;
                Done::Reread { a, entries, result }
            });
        }
        Ok(n)
    }
    pub(super) fn finish_reread(&mut self, a: String, entries: Vec<String>, result: Result<Reread>) {
        self.rereading.remove(&a);
        let now = submission::now();
        let r = (|| -> Result<usize> {
            let list = match result {
                Ok(l) => l,
                // The account couldn't be reached: each stays leased (tried again in 5 min).
                Err(f) => {
                    crate::log::note("reread: account not reachable", format!("{a} {f:?} ({} messages)", entries.len()));
                    return Ok(0);
                }
            };
            let mut fixed = 0;
            for (entry, r) in list {
                match r {
                    Ok(c) => {
                        self.store.ingest_target(&a, c)?;
                        fixed += 1;
                    }
                    Err(e) if e.not_found() => {
                        self.store.ingest_target(&a, vec![s::Change::RemoveEntry(entry)])?;
                        fixed += 1;
                    }
                    Err(e) => match s::unreadable(&e) {
                        Some(why) => self.store.problem_retry_failed(&a, &entry, why, now)?,
                        None => self.store.problem_postpone(&a, &entry, now)?,
                    },
                }
            }
            if fixed > 0 {
                self.changed(vec![a.clone()], vec![], true, true, true, false)?;
            }
            Ok(fixed)
        })();
        let fixed = r.as_ref().copied().unwrap_or(0);
        self.reread_fixed += fixed;
        crate::log::ok_or_note("reread failed", r.map(|_| ()));
        if self.rereading.is_empty() {
            let n = std::mem::take(&mut self.reread_fixed);
            for id in std::mem::take(&mut self.reread_waiting) {
                self.reply(id, Ok(Answer::Count(n)));
            }
        }
    }
    /// RetryUnreadable: every unreadable message (one account, or all) read again now; answers
    /// when the reads end, with how many could be read or were gone.
    pub(super) fn retry_unreadable(&mut self, id: u64, account: Option<String>) -> Result<()> {
        let a = account.map(|n| self.account_id(&n)).transpose()?;
        self.store.problems_retry_now(a.as_deref(), submission::now())?;
        self.problems_tick()?;
        if self.rereading.is_empty() {
            self.reply(id, Ok(Answer::Count(0)));
        } else {
            self.reread_waiting.push(id);
        }
        Ok(())
    }
}
