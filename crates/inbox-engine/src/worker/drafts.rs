//! Provider drafts continued here: start the local draft, and delete the provider's copy once
//! it was sent or discarded (store::continued decides when).
use super::*;
impl Worker {
    pub(super) fn continue_draft(&mut self, a: &str, entry: &str) -> Result<Draft> {
        self.require_mail_writes(a)?;
        if let Some(id) = self.store.continuation(a, entry)? {
            self.fetch_failed(Some(&id));
            return Ok(self.store.draft(&id)?);
        }
        let p = self.store.provider_draft(a, entry)?;
        // More files than a draft here can hold: opened as its conversation, for the next save would
        // put one without the rest in its place.
        if self.store.part_facts(a, entry)?.iter().filter(|(_, f)| !f.inline).count() > inbox_store::blobs::FILES_PER_DRAFT {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Limit, "tooManyAttachments")));
        }
        let owners = self.store.own_addresses(a)?;
        let mut d = inbox_mail::make_draft(a, &owners, ComposeMode::New, None).ok_or(Fault::Invalid)?;
        d.fields = p.fields;
        inbox_mail::normalize_recipients(&mut d.fields);
        if !inbox_mail::fields_fit(&d.fields) {
            return Err(Fault::Invalid);
        }
        d.parent_id = p.refs.last().cloned();
        if d.parent_id.is_some() {
            d.mode = ComposeMode::Reply;
        }
        // A new message stays its own conversation's draft, as a reply stays its thread's.
        d.thread = p.thread;
        d.refs = p.refs;
        // It goes out from the address it was written from. One that can't be sent from here stays too:
        // the app says so by From, and Send doesn't go until the person has chosen another.
        let written = p.from.as_deref().and_then(inbox_mail::email_of);
        d.from = Some(match written {
            Some(v) if !self.store.identities(a)?.iter().any(|i| i.verified && i.address.eq_ignore_ascii_case(&v)) => v,
            v => self.store.select_from(a, v.as_deref(), &[])?.address,
        });
        self.store.save_new_draft(&d)?;
        self.store.link_continuation(&d.id, a, entry)?;
        // The server draft's files come along, fetched once each into the engine's copies.
        let d = self.forward_files(d, a, entry)?;
        self.changed(vec![a.to_owned()], vec![], true, false, false, false)?;
        Ok(d)
    }
    /// Delete the provider copies that are due, a few at a time, after a sync round or an
    /// accepted send.
    pub(super) fn clean_drafts(&mut self, a: &str) -> Result<()> {
        self.clean_drafts_for(a, None).map(|_| ())
    }
    /// Start a cleanup round; with `id`, answer it when the round ends. False when there is
    /// nothing due or a round is already running.
    pub(super) fn clean_drafts_for(&mut self, a: &str, id: Option<u64>) -> Result<bool> {
        if id.is_none() && !self.clean_held.get(a).is_none_or(outgoing::Held::ready) {
            return Ok(false);
        }
        if self.cleaning.contains(a) || self.down.contains(a) || self.require_mail_writes(a).is_err() {
            return Ok(false);
        }
        let due = self.store.draft_cleanup_due(a, submission::now())?;
        if due.is_empty() {
            return Ok(false);
        }
        let remote = self.remote(a)?;
        let dir = self.dir.clone();
        let account = a.to_owned();
        self.cleaning.insert(account.clone());
        self.jobs.spawn(async move {
            let result = caught("draft", async {
                let (src, _, _) = remote.open_source(&dir, false).await?;
                let mut done = vec![];
                for e in due {
                    match src.delete_draft(&e).await {
                        Ok(()) => done.push(e),
                        Err(x) if x.not_found() => done.push(e),
                        Err(x) if done.is_empty() => return Err(Fault::from(x)),
                        Err(_) => break,
                    }
                }
                Ok(done)
            })
            .await;
            Done::DraftCleanup { a: account, id, result }
        });
        Ok(true)
    }
    pub(super) fn finish_draft_cleanup(&mut self, a: String, id: Option<u64>, result: Result<Vec<String>>) {
        self.cleaning.remove(&a);
        // A removal that fails (offline, a server that can't) waits longer each time.
        match &result {
            Ok(_) => { self.clean_held.remove(&a); }
            Err(f) => {
                let poll = self.poll;
                self.clean_held.entry(a.clone()).or_default().failed(poll, *f);
            }
        }
        let n = match result {
            Ok(done) => Ok(done.iter().filter(|e| self.store.finish_draft_cleanup(&a, e).is_ok()).count()),
            Err(f) => Err(f),
        };
        if let Some(id) = id {
            self.reply(id, n.map(|n| Answer::Action(n as i64)));
        }
        if n.is_ok_and(|n| n > 0) {
            crate::log::ok_or_note("change not announced", self.changed(vec![a.clone()], vec![], true, true, false, true));
            crate::log::ok_or_note("clean_drafts failed", self.clean_drafts(&a));
        }
    }
}
