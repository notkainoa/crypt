//! Portable draft and attachment ids are data; only locally generated blob names reach disk.
use super::*;
use inbox_store::blobs;

impl Worker {
    fn carried_origin(
        &self,
        account: &str,
        mode: ComposeMode,
        parent: Option<&str>,
        from: Option<&str>,
        id: &str,
    ) -> Result<Draft> {
        uuid::Uuid::parse_str(id).map_err(|_| Fault::Invalid)?;
        let owners = self.store.own_addresses(account)?;
        let origin = parent
            .map(|p| self.store.origin(account, p))
            .transpose()?
            .flatten();
        let primary = self.store.identity(account).ok().map(|v| v.1);
        let addressed = origin.as_ref().map(|o| inbox_mail::answer_from(&owners, primary.as_deref(), o)).unwrap_or_default();
        let selected = self.store.select_from(account, from, &addressed)?;
        let clock = inbox_core::LocalClock::now();
        let mut d = inbox_mail::make_draft_dated(account, &owners, mode, origin, |t| clock.mail_date(t))
            .ok_or(Fault::Invalid)?;
        d.id = id.to_owned();
        d.from = Some(selected.address);
        Ok(d)
    }
    #[allow(clippy::too_many_arguments, reason = "the command's fields")]
    pub(super) fn put_draft(
        &mut self,
        id: &str,
        account: &str,
        mode: ComposeMode,
        parent: Option<&str>,
        from: Option<&str>,
        revision: i64,
        mut fields: DraftFields,
        quote: String,
        went: bool,
    ) -> Result<Draft> {
        uuid::Uuid::parse_str(id).map_err(|_| Fault::Invalid)?;
        if revision < 1 || !inbox_mail::fields_fit(&fields) || quote.len() > inbox_mail::BODY_MOST {
            return Err(Fault::Invalid);
        }
        // Held or scheduled on another device: not gone out yet, so never declare SentElsewhere.
        if self.store.draft_sending(id)? {
            return Err(Fault::Provider(s::ProviderFailure::local(
                s::FailureKind::NotFound,
                "draftSending",
            )));
        }
        // Gone out already: the answer is where it is, never the draft brought back as unsent
        // (made anew here, it would be sent a second time). The draft channel says so too, so
        // words written only here are kept as a new draft.
        if self.store.draft_gone_out(id)? {
            self.draft_notify(id, account, DraftServer::SentElsewhere);
            let mut d = match self.carried_origin(account, mode, parent, from, id) {
                Ok(d) => d,
                Err(_) => self.carried_origin(account, ComposeMode::New, None, None, id)?,
            };
            d.set_parts(fields, quote);
            d.revision = revision;
            // Named, with its files, only if all of these words are in it: else they are nowhere but here.
            if let Some((sent, files)) = self.store.went_whole(id, &d)? {
                (d.other_version, d.attachments) = (Some(sent), files);
            }
            d.server = DraftServer::SentElsewhere;
            return Ok(d);
        }
        let mut d = match self.store.carried_draft(id)? {
            Some(d) if d.account != account || d.mode != mode => return Err(Fault::Stale),
            Some(d) if d.revision > revision => return Ok(d),
            Some(d) => d,
            None => {
                let d = self.carried_origin(account, mode, parent, from, id)?;
                self.draft_anew(id)?;
                d
            }
        };
        if let Some(addr) = from.filter(|v| !d.from.as_deref().is_some_and(|had| had.eq_ignore_ascii_case(v))) {
            d.from = Some(self.store.select_from(account, Some(addr), &[])?.address);
        }
        inbox_mail::normalize_recipients(&mut fields);
        d.set_parts(fields, quote);
        if !inbox_mail::fields_fit(&d.fields) {
            return Err(Fault::Invalid);
        }
        d.revision = revision;
        // What a server knew of it isn't lost with the move to another: Send goes on asking.
        if went && d.went.is_none() {
            d.went = Some(String::new());
        }
        let stored = self.store.put_carried_draft(&d)?;
        self.changed(vec![account.into()], vec![], true, false, false, false)?;
        Ok(stored)
    }
    #[allow(clippy::too_many_arguments, reason = "the command's fields")]
    pub(super) fn begin_draft_as(
        &mut self,
        request: u64,
        id: &str,
        account: &str,
        mode: ComposeMode,
        parent: Option<&str>,
        from: Option<&str>,
        went: bool,
    ) -> Result<()> {
        uuid::Uuid::parse_str(id).map_err(|_| Fault::Invalid)?;
        if self.store.draft_sending(id)? {
            return Err(Fault::Provider(s::ProviderFailure::local(
                s::FailureKind::NotFound,
                "draftSending",
            )));
        }
        let draft = if self.store.draft_gone_out(id)? {
            // Gone out already: nothing made here; the answer is where it is.
            let mut d = self.carried_origin(account, mode, parent, from, id)?;
            d.server = DraftServer::SentElsewhere;
            d
        } else if let Some(d) = self.store.carried_draft(id)? {
            if d.account != account || d.mode != mode {
                return Err(Fault::Stale);
            }
            d
        } else {
            if let Some(p) = parent
                && !self.store.knows_headers(account, p)?
            {
                return Err(Fault::Stale);
            }
            let mut d = self.carried_origin(account, mode, parent, from, id)?;
            d.went = went.then(String::new);
            self.store.save_new_draft(&d)?;
            if let (ComposeMode::Forward, Some(parent)) = (mode, parent) {
                self.forward_files(d, account, parent)?
            } else {
                d
            }
        };
        self.reply(request, Ok(Answer::Draft(draft)));
        Ok(())
    }
    pub(super) fn attach_bytes_as(
        &mut self,
        request: u64,
        file: &str,
        draft: &str,
        name: String,
        mime: String,
        bytes: Vec<u8>,
    ) -> Result<()> {
        uuid::Uuid::parse_str(file).map_err(|_| Fault::Invalid)?;
        let d = self.store.draft(draft)?;
        if let Some(att) = d.attachments.iter().find(|att| att.id == file) {
            self.reply(
                request,
                Ok(Answer::Attached {
                    attachment: att.clone(),
                    draft: d,
                }),
            );
            return Ok(());
        }
        if name.trim().is_empty()
            || name.len() > 1024
            || !mime.contains('/')
            || mime.contains(['\r', '\n', ';'])
            || bytes.len() as u64 > blobs::FILE_LIMIT
            || d.attachments.len() >= blobs::FILES_PER_DRAFT
        {
            return Err(Fault::Invalid);
        }
        self.space_ok()?;
        let taken = blobs::take(
            &self.dir,
            bytes.as_slice(),
            Some(bytes.len() as u64),
            outfiles::sha(),
        )?;
        let mut att = outfiles::row(
            &name,
            mime,
            taken.blob,
            taken.size,
            inbox_mail::AttachState::Ready,
            None,
        );
        att.id = file.into();
        att.sha256 = taken.sha256;
        self.finish_attached(request, draft.into(), Ok(att));
        Ok(())
    }
}
