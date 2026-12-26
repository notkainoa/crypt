//! Damage met in a session is repaired in that session (round 8, 6B1): the app's first reads
//! never meet an empty directory, and the report reaches it at once.
use super::*;
/// The start's per-connection setup again after a repair (temporary tables, the outbox's and
/// the journal's state), as worker::run does before Ready.
pub(super) fn setup(store: &Store) -> Result<()> {
    store.init_credentials()?;
    store.init_google()?;
    store.init_outbox()?;
    store.init_submissions()?;
    store.init_attachments()?;
    store.init_search()?;
    store.init_local_journal()?;
    Ok(())
}
impl Worker {
    /// Stop what reads or writes the store, close both connections (the queries thread's and
    /// this one, keeping the owner lock), repair the file (salvage::repair), open both again,
    /// and say so (a Changed notice: the directory has repaired, unseen until DismissRepair).
    /// Meanwhile the directory answers the last good page marked repairing. A repair that
    /// fails ends the engine with Fault::Invalid (the repair-failed marker says why).
    pub(super) fn repair_now(&mut self) -> Result<()> {
        if self.repaired_in_session {
            self.meta.store_repairing.store(false, std::sync::atomic::Ordering::Relaxed);
            return Ok(());
        }
        self.repaired_in_session = true;
        self.meta.store_repairing.store(true, std::sync::atomic::Ordering::Relaxed);
        self.repair_said(RepairProgress::Repairing);
        crate::log::ok_or_note("change not announced", self.changed(vec![], vec![], true, false, false, false));
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            if let Some(w) = self.accounts.get_mut(&a)
                && let Some(h) = w.job.take()
            {
                h.abort();
                w.run = 0;
                w.writing = false;
                w.state = SyncState::Idle;
            }
        }
        // Emails that were cut off with nothing of them gone wait again, once there is a sound store to
        // write that in.
        let unsent = self.stop_sends(None);
        for (_, h) in std::mem::take(&mut self.heads) {
            h.abort.abort();
            for id in h.wait {
                self.reply(id, Err(Fault::Storage));
            }
        }
        drop(self.meta.store.lock().unwrap_or_else(|p| p.into_inner()).take());
        drop(self.meta.store_ui.lock().unwrap_or_else(|p| p.into_inner()).take());
        // Connections jobs opened for themselves close as their tasks unwind.
        std::thread::sleep(Duration::from_millis(200));
        let started = Instant::now();
        let report = match self.store.repair_in_place(&self.dir) {
            Ok(r) => r,
            Err(_) => {
                self.repair_said(RepairProgress::Refused { kind: inbox_store::salvage::failed(&self.dir).unwrap_or_else(|| "check".into()) });
                return Err(Fault::Invalid);
            }
        };
        crate::api::clear_damage();
        setup(&self.store)?;
        for op in unsent {
            crate::log::ok_or_note("store: requeue_send failed", self.store.requeue_send(op, submission::now()));
        }
        *self.meta.store.lock().unwrap_or_else(|p| p.into_inner()) = Some(Store::open(&self.dir, false)?);
        *self.meta.store_ui.lock().unwrap_or_else(|p| p.into_inner()) = Some(Store::open(&self.dir, false)?);
        self.store.enable_projection(self.clock.offset_s)?;
        self.revision = self.store.version()?;
        // Accounts as the repaired store has them; each syncs again now (lost mail comes back).
        let mut kept: BTreeSet<String> = self.store.imap_accounts()?.into_iter().map(|c| c.name).collect();
        kept.extend(self.store.google_accounts()?.into_iter().map(|c| c.id));
        self.accounts.retain(|a, _| kept.contains(a));
        for a in &kept {
            if !self.accounts.contains_key(a) {
                self.track(a.clone());
            }
            if let Some(w) = self.accounts.get_mut(a) {
                w.due = Instant::now();
            }
        }
        *self.meta.last_directory.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.meta.store_repairing.store(false, std::sync::atomic::Ordering::Relaxed);
        if self.fixture && inbox_source::lab_var_os!("INBOX_TEST_TIMING").is_some() {
            eprintln!("timing repair_in_session ms={} kind={} tables={}", started.elapsed().as_millis(), report.kind, report.tables.len());
        }
        self.repair_said(RepairProgress::Repaired(report.clone()));
        let all: Vec<String> = self.accounts.keys().cloned().collect();
        self.changed(all, vec![], true, true, true, true)
    }
    fn repair_said(&self, p: RepairProgress) {
        if self.repair_tx.send(p).is_ok() {
            (self.wake)();
        }
    }
}
