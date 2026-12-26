//! Repair of mail synced before header evidence was read: re-read only the headers (Gmail
//! metadata, IMAP header fields), never bodies, at the lowest priority, in small batches, only
//! on an unmetered path, while the account has no sync or person-initiated read running.
use super::*;
/// Messages per batch: Gmail spends 20 units each (one metadata GET); IMAP one header FETCH.
const GMAIL_BATCH: usize = 12;
const IMAP_BATCH: usize = 48;
pub(super) type Repaired = (Vec<s::Change>, Vec<String>);
impl Worker {
    pub(super) fn cancel_repair(&mut self, a: &str) {
        if let Some((_, job)) = self.repairs.remove(a) {
            job.abort();
            self.meta.repairing.write().unwrap_or_else(|p| p.into_inner()).remove(a);
        }
    }
    /// Start the next batch when nothing a person asked for is waiting on this account.
    pub(super) fn repair(&mut self, a: &str) -> Result<()> {
        let idle = self.accounts.get(a).is_some_and(|w| {
            w.job.is_none() && w.request.is_none() && !w.writing && matches!(w.state, SyncState::Idle)
        });
        if !self.auto
            || self.path != NetworkPath::Unmetered
            || self.down.contains(a)
            || self.waits_out(a)
            || !idle
            || self.repairs.contains_key(a)
            || self.hydrating.iter().any(|((k, _), j)| k.account == a && !j.spec)
            || self.opened.as_ref().is_some_and(|k| k.account == a && self.hydrating.keys().any(|(h, _)| h == k))
        {
            return Ok(());
        }
        let google = self.google_config(a)?.is_some();
        let ids = self.store.repair_targets(a, if google { GMAIL_BATCH } else { IMAP_BATCH })?;
        if ids.is_empty() {
            return Ok(());
        }
        let remote = self.remote(a)?;
        let dir = self.dir.clone();
        self.epoch += 1;
        let serial = self.epoch;
        let account = a.to_owned();
        let job = self.jobs.spawn(async move {
            let result = caught("repair", Lane::new(Priority::Backfill)
                .run(async {
                    let (source, _, _) = remote.open_source(&dir, false).await?;
                    let mut changes = vec![];
                    let mut gone = vec![];
                    for id in ids {
                        match source.compose_headers(&id).await {
                            Ok(headers) => changes.push(s::Change::MailHeaders { entry: id, headers }),
                            Err(e) if e.not_found() => gone.push(id),
                            // What was read stays; the rest waits for the next round.
                            Err(e) if changes.is_empty() && gone.is_empty() => return Err(Fault::from(e)),
                            Err(_) => break,
                        }
                    }
                    let _closed = source.close().await;
                    Ok((changes, gone))
                }))
            .await;
            Done::Repair { a: account, serial, result }
        });
        self.repairs.insert(a.into(), (serial, job));
        self.meta.repairing.write().unwrap_or_else(|p| p.into_inner()).insert(a.into());
        self.notify_account(a);
        Ok(())
    }
    pub(super) fn finish_repair(&mut self, a: String, serial: u64, result: Result<Repaired>) {
        if !self.repairs.get(&a).is_some_and(|(n, _)| *n == serial) {
            return;
        }
        self.repairs.remove(&a);
        self.meta.repairing.write().unwrap_or_else(|p| p.into_inner()).remove(&a);
        let saved = result.and_then(|(changes, gone)| {
            let n = changes.len() + gone.len();
            for id in &gone {
                self.store.signals_unavailable(&a, id)?;
            }
            if !changes.is_empty() {
                self.store.ingest_target(&a, changes)?;
            }
            Ok(n)
        });
        match saved {
            Ok(n) => {
                crate::log::ok_or_note("change not announced", self.changed(vec![a.clone()], vec![], true, true, false, true));
                if n > 0 {
                    crate::log::ok_or_note("repair failed", self.repair(&a));
                }
            }
            Err(f) if f.unavailable() || f == Fault::AuthRequired => self.pause_warm(&a),
            // Rate limits and refusals: try again after the next successful sync round.
            Err(_) => {}
        }
        self.notify_account(&a);
    }
}
