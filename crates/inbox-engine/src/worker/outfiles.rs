//! Files going out: the engine's copies taken at attach time (inbox_store::blobs), a forward's
//! parts fetched once into a copy, the multipart message built at freeze, and a large send's
//! progress and cancel.
use super::*;
use inbox_mail::{AttachState, DraftAttachment};
use inbox_store::blobs;
use std::sync::atomic::AtomicBool;

/// A send being handed over: bytes the provider has, of the whole, and its cancel flag.
#[derive(Clone)]
pub(super) struct Sending {
    pub sent: u64,
    pub total: u64,
    pub cancel: Arc<AtomicBool>,
}
fn limit(reason: &'static str) -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::Limit, reason))
}
fn store_fault(e: inbox_store::Error) -> Fault {
    match e {
        inbox_store::Error::Invalid(r @ ("attachmentTooLarge" | "diskFull" | "tooManyAttachments")) => limit(r),
        inbox_store::Error::Invalid("fileUnreadable") => Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "fileUnreadable")),
        other => other.into(),
    }
}
/// The declared type, else one guessed from the name's extension.
fn mime_for(name: &str, given: Option<&str>) -> String {
    if let Some(m) = given.map(str::trim).filter(|m| m.contains('/') && !m.contains(['\r', '\n', ';'])) {
        return m.to_ascii_lowercase();
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "webp" => "image/webp",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "ics" => "text/calendar",
        "eml" => "message/rfc822",
        "zip" => "application/zip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        _ => "application/octet-stream",
    }
    .into()
}
/// SHA-256 for the store's copies, from the TLS stack.
pub(super) struct Sha(source_gmail::Sha256);
impl blobs::Digest for Sha {
    fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    fn hex(self: Box<Self>) -> String {
        self.0.hex()
    }
}
pub(super) fn sha() -> Box<dyn blobs::Digest> {
    Box::new(Sha(source_gmail::Sha256::default()))
}
pub(super) fn row(name: &str, mime: String, blob: String, size: u64, state: AttachState, source: Option<(String, String)>) -> DraftAttachment {
    DraftAttachment { id: inbox_mail::new_id(), name: inbox_mail::safe_filename(name), mime, size, blob, sha256: String::new(), taken_ms: submission::now(), state, source }
}
impl Worker {
    /// After a minute with nothing happening, once a launch: give back the free pages an older
    /// shape left (at least 64 MB and a fifth of the file), unless something is syncing,
    /// indexing or the disk is full. The worker waits meanwhile (3.3 s at 200,000 messages).
    pub(super) fn idle_compact(&mut self) {
        if self.compacted
            || self.accounts.values().any(|w| w.job.is_some())
            || self.store.search_backlog().unwrap_or(1) > 0
            || crate::api::DISK_FULL.load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        self.compacted = true;
        let Ok((free, size)) = self.store.free_space() else { return };
        if free < 64 * 1024 * 1024 || free * 5 < size {
            return;
        }
        crate::log::ok_or_note("store: compact failed", self.store.compact());
    }
    /// Before a write action: room for it on disk, probed at most every 10 seconds (every time
    /// while full). Refused up front, with disk_full set, rather than shown and taken back.
    pub(super) fn space_ok(&self) -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        let now = submission::now();
        if now - crate::api::SPACE_CHECKED_MS.load(Relaxed) >= 10_000 || crate::api::DISK_FULL.load(Relaxed) {
            crate::api::SPACE_CHECKED_MS.store(now, Relaxed);
            crate::api::DISK_FULL.store(!inbox_store::space_probe(&self.dir), Relaxed);
        }
        if crate::api::DISK_FULL.load(Relaxed) {
            return Err(Fault::Storage);
        }
        Ok(())
    }
    fn attachable(&self, draft: &str) -> Result<Draft> {
        let d = self.store.draft(draft)?;
        if d.attachments.len() >= blobs::FILES_PER_DRAFT {
            return Err(limit("tooManyAttachments"));
        }
        Ok(d)
    }
    /// AttachFile and AttachBytes: the copy is taken off the worker; the answer comes with it.
    pub(super) fn attach_copy(&mut self, id: u64, draft: String, name: String, mime: Option<String>, from: std::result::Result<std::path::PathBuf, Vec<u8>>) -> Result<()> {
        self.attachable(&draft)?;
        if name.trim().is_empty() || name.len() > 1024 {
            return Err(Fault::Invalid);
        }
        let size = match &from {
            Ok(p) => {
                let m = std::fs::metadata(p).map_err(|_| Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "fileUnreadable")))?;
                if !m.is_file() {
                    return Err(Fault::Invalid);
                }
                m.len()
            }
            Err(b) => b.len() as u64,
        };
        if size > blobs::FILE_LIMIT {
            return Err(limit("attachmentTooLarge"));
        }
        let dir = self.dir.clone();
        let mime = mime_for(&name, mime.as_deref());
        self.jobs.spawn(async move {
            let result = caught("draft", async {
                tokio::task::spawn_blocking(move || {
                let t = match from {
                    Ok(p) => blobs::take(&dir, std::fs::File::open(&p).map_err(|_| inbox_store::Error::Invalid("fileUnreadable"))?, Some(size), sha()),
                    Err(b) => blobs::take(&dir, b.as_slice(), Some(size), sha()),
                }?;
                let mut r = row(&name, mime, t.blob, t.size, AttachState::Ready, None);
                r.sha256 = t.sha256;
                Ok::<_, inbox_store::Error>(r)
            })
            .await
            .map_err(|_| Fault::Closed)
            .and_then(|r| r.map_err(store_fault))
            })
            .await;
            Done::Attached { id, draft, result }
        });
        Ok(())
    }
    pub(super) fn finish_attached(&mut self, id: u64, draft: String, result: Result<DraftAttachment>) {
        let r = result.and_then(|att| match self.store.add_attachment(&draft, att.clone()) {
            Ok(d) => {
                crate::log::ok_or_note("change not announced", self.changed(vec![d.account.clone()], vec![], true, false, false, false));
                Ok(Answer::Attached { attachment: att, draft: d })
            }
            Err(e) => {
                if let Some(p) = blobs::path(&self.dir, &att.blob) {
                    // Best effort: a file left behind is harmless and swept later.
                    let _gone = std::fs::remove_file(p);
                }
                Err(store_fault(e))
            }
        });
        self.reply(id, r);
    }
    /// AttachPart: a message's part, from the attachment cache or fetched once (as Attachment
    /// does), then copied. The row is added at once as Fetching; it turns Ready or Failed
    /// without a new revision.
    pub(super) fn attach_part(&mut self, draft: &str, key: Key, message: String, part: String) -> Result<(DraftAttachment, Draft)> {
        self.attachable(draft)?;
        let facts = self.store.part_facts(&key.account, &message)?.into_iter().find(|(p, _)| *p == part).map(|(_, f)| f).ok_or(Fault::Stale)?;
        let att = row(&facts.name, facts.mime.clone(), String::new(), facts.bytes, AttachState::Fetching { received: 0, total: Some(facts.bytes) }, Some((message.clone(), part.clone())));
        let rx = self.start_fetch(key, message, part)?;
        let d = self.store.add_attachment(draft, att.clone()).map_err(store_fault)?;
        self.copy_when_fetched(rx, draft.to_owned(), att.id.clone());
        Ok((att, d))
    }
    /// The same for a file that comes along with a message continued or forwarded: where it can't be
    /// had just now (offline) it stands on the draft all the same, as Failed. Left out, nobody would
    /// know, and a continued draft would go out without it and take the only copy with it. While it
    /// stands there the draft is neither sent nor saved over the one on the server.
    fn carry_part(&mut self, draft: &str, key: Key, message: String, part: String) -> Result<Draft> {
        match self.attach_part(draft, key.clone(), message.clone(), part.clone()) {
            Ok((_, d)) => Ok(d),
            Err(f) => {
                let facts = self.store.part_facts(&key.account, &message)?.into_iter().find(|(p, _)| *p == part).map(|(_, f)| f).ok_or(Fault::Stale)?;
                let att = row(&facts.name, facts.mime.clone(), String::new(), facts.bytes, AttachState::Failed { reason: f.to_string() }, Some((message, part)));
                self.store.add_attachment(draft, att).map_err(store_fault)
            }
        }
    }
    /// The files that couldn't be had, tried again: `draft`'s, or every draft's.
    pub(super) fn fetch_failed(&mut self, draft: Option<&str>) {
        let Ok(rows) = self.store.failed_attachments() else { return };
        for (id, att, account, message, part) in rows.into_iter().filter(|r| draft.is_none_or(|d| d == r.0)) {
            let Ok(Some(c)) = self.store.conversation_for(&account, &message) else { continue };
            let Ok(rx) = self.start_fetch(Key::new(&account, c), message, part) else { continue };
            crate::log::ok_or_note("store: settle_attachment failed", self.store.settle_attachment(&id, &att, AttachState::Fetching { received: 0, total: None }, None));
            self.copy_when_fetched(rx, id, att);
        }
    }
    /// AttachCopy: a file another draft holds, on this one too. Both name the same copy, which goes
    /// once neither does.
    pub(super) fn attach_held(&mut self, draft: &str, file: &str) -> Result<(DraftAttachment, Draft)> {
        let to = self.attachable(draft)?;
        let (account, mut att) = self.store.held_attachment(file)?.ok_or(Fault::Stale)?;
        if att.state != AttachState::Ready {
            // A forwarded file still on its way (or that failed) is fetched for this draft.
            let (message, part) = att.source.ok_or(Fault::Stale)?;
            let c = self.store.conversation_for(&account, &message)?.ok_or(Fault::Stale)?;
            return self.attach_part(draft, Key::new(&account, c), message, part);
        }
        if !blobs::path(&self.dir, &att.blob).is_some_and(|p| p.is_file()) {
            return Err(Fault::Stale);
        }
        att.id = inbox_mail::new_id();
        // The message it came from is the other account's.
        if to.account != account {
            att.source = None;
        }
        let d = self.store.add_attachment(draft, att.clone()).map_err(store_fault)?;
        Ok((att, d))
    }
    /// The part's fetch (or cache hit), answered on a channel of its own.
    fn start_fetch(&mut self, key: Key, message: String, part: String) -> Result<oneshot::Receiver<Result<Answer>>> {
        let (tx, rx) = oneshot::channel();
        let step = self.step_id;
        self.step_id += 1;
        self.check_steps.lock().unwrap_or_else(|p| p.into_inner()).insert(step, tx);
        if let Err(f) = self.attachment(step, key, message, part, None) {
            self.check_steps.lock().unwrap_or_else(|p| p.into_inner()).remove(&step);
            return Err(f);
        }
        Ok(rx)
    }
    /// At launch: a forwarded part still Fetching when the app last quit is fetched again (or
    /// marked Failed when it can't be now; the person can remove and add it).
    pub(super) fn resume_fetches(&mut self) {
        let Ok(rows) = self.store.fetching_attachments() else { return };
        for (draft, att, account, message, part) in rows {
            let started = self
                .store
                .conversation_for(&account, &message)
                .ok()
                .flatten()
                .ok_or(Fault::Stale)
                .and_then(|c| self.start_fetch(Key::new(&account, c), message, part));
            match started {
                Ok(rx) => self.copy_when_fetched(rx, draft, att),
                Err(f) => {
                    crate::log::ok_or_note("store: settle_attachment failed", self.store.settle_attachment(&draft, &att, AttachState::Failed { reason: f.to_string() }, None));
                }
            }
        }
    }
    fn copy_when_fetched(&mut self, rx: oneshot::Receiver<Result<Answer>>, draft: String, att_id: String) {
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            let result = caught("draft", async {
                match rx.await.unwrap_or(Err(Fault::Closed)) {
                Ok(Answer::Attachment(f)) => tokio::task::spawn_blocking(move || {
                    let file = std::fs::File::open(&f.path).map_err(|_| inbox_store::Error::Invalid("fileUnreadable"))?;
                    let t = blobs::take(&dir, file, Some(f.bytes), sha())?;
                    Ok::<_, inbox_store::Error>((t, f.detected.unwrap_or(f.mime)))
                })
                .await
                .map_err(|_| Fault::Closed)
                .and_then(|r| r.map_err(store_fault)),
                Ok(_) => Err(Fault::Invalid),
                Err(f) => Err(f),
            }
            })
            .await;
            Done::PartAttached { draft, att: att_id, result }
        });
    }
    pub(super) fn finish_part(&mut self, draft: String, att: String, result: Result<(blobs::Taken, String)>) {
        let (state, blob) = match result {
            Ok(b) => (AttachState::Ready, Some(b)),
            Err(f) => (AttachState::Failed { reason: f.to_string() }, None),
        };
        let kept = blob.as_ref().map(|b| b.0.clone());
        match self.store.settle_attachment(&draft, &att, state, blob) {
            Ok(Some(d)) => {
                crate::log::ok_or_note("change not announced", self.changed(vec![d.account.clone()], vec![], true, false, false, false));
            }
            // Gone meanwhile: the copy goes too.
            _ => {
                if let Some(p) = kept.and_then(|t| blobs::path(&self.dir, &t.blob)) {
                    // Best effort: a file left behind is harmless and swept later.
                    let _gone = std::fs::remove_file(p);
                }
            }
        }
    }
    /// A forward carries the original's files, then its inline pictures of 2 KB or more (the
    /// body is plain text, so a picture reaches the recipient only as a file), each as
    /// AttachPart. One that can't be had now (offline) stands there as Failed (carry_part).
    pub(super) fn forward_files(&mut self, d: Draft, a: &str, parent: &str) -> Result<Draft> {
        let Some(conversation) = self.store.conversation_for(a, parent)? else { return Ok(d) };
        let key = Key::new(a, conversation);
        let mut out = d;
        let facts = self.store.part_facts(a, parent)?;
        // Its own files in their order, then the pictures its HTML shows in place; under 2 KB
        // a picture is a spacer, a tracking pixel or an icon a forward shouldn't carry.
        let files = facts.iter().filter(|(_, f)| !f.inline);
        let pictures = facts.iter().filter(|(_, f)| f.inline && f.mime.to_ascii_lowercase().starts_with("image/") && f.bytes >= 2048);
        for (part, _) in files.chain(pictures) {
            if out.attachments.len() >= blobs::FILES_PER_DRAFT {
                continue;
            }
            out = self.carry_part(&out.id, key.clone(), parent.to_owned(), part.clone())?;
        }
        Ok(out)
    }
    /// The draft's files for freeze, in order. Every one must be Ready.
    pub(super) fn out_files(&self, d: &Draft) -> Result<Vec<inbox_mail::OutFile>> {
        let mut out = vec![];
        let mut total = 0u64;
        for a in &d.attachments {
            if a.state != AttachState::Ready {
                return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "attachmentsNotReady")));
            }
            total += a.size;
            out.push(inbox_mail::OutFile { name: a.name.clone(), mime: a.mime.clone(), bytes: blobs::read(&self.dir, a, sha()).map_err(|e| {
                // A copy changed on disk is said as such, not as a missing file.
                let reason = if matches!(e, inbox_store::Error::Invalid("attachmentDamaged")) { "attachmentDamaged" } else { "attachmentMissing" };
                Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, reason))
            })? });
        }
        if let Some((files, _)) = self.store.send_limits(&d.account)?
            && total > files
        {
            return Err(limit("messageTooLarge"));
        }
        Ok(out)
    }
    /// The whole message against the provider's limit.
    pub(super) fn check_raw(&self, a: &str, raw: usize) -> Result<()> {
        match self.store.send_limits(a)? {
            Some((_, r)) if raw as u64 > r => Err(limit("messageTooLarge")),
            _ => Ok(()),
        }
    }
    /// Progress for the app: an Outgoing change with the bytes handed over.
    pub(super) fn progress_fn(&self, op: i64, account: String, cancel: Arc<AtomicBool>) -> Arc<dyn Fn(u64, u64) + Send + Sync> {
        let tx = self.out_tx.clone();
        let wake = self.wake.clone();
        let map = self.sending.clone();
        map.lock().unwrap_or_else(|p| p.into_inner()).insert(op, Sending { sent: 0, total: 0, cancel });
        Arc::new(move |sent, total| {
            if let Some(s) = map.lock().unwrap_or_else(|p| p.into_inner()).get_mut(&op) {
                s.sent = sent;
                s.total = total;
            }
            let change = inbox_store::submission::OutgoingChange { id: op, account: account.clone(), state: "submitting".into(), filing: String::new(), progress: Some((sent, total)) };
            if tx.send(change).is_ok() {
                wake();
            }
        })
    }
    /// CancelSend: only while a large Gmail upload is under way.
    pub(super) fn cancel_send(&mut self, op: i64) -> Result<()> {
        let map = self.sending.lock().unwrap_or_else(|p| p.into_inner());
        let s = map.get(&op).ok_or(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "cancelTooLate")))?;
        if s.total == 0 || s.sent >= s.total {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, "cancelTooLate")));
        }
        s.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
}

impl Worker {
    /// ExportMessages: each message's own bytes into dir, named by subject and date.
    pub(super) fn export_messages(&mut self, id: u64, key: Key, message: Option<String>, dir: PathBuf) -> Result<()> {
        if !dir.is_dir() {
            return Err(Fault::Invalid);
        }
        let all = self.store.member_ids(&key.account, &key.id)?;
        let entries: Vec<String> = match message {
            Some(m) if all.contains(&m) => vec![m],
            Some(_) => return Err(Fault::Stale),
            // The whole conversation: what was sent and received, never one's own unsent draft.
            None => self.store.letter_ids(&key.account, &key.id)?,
        };
        if entries.is_empty() || entries.len() > 500 {
            return Err(Fault::Invalid);
        }
        let clock = inbox_core::LocalClock::now();
        let title = self.store.conversation_title(&key.account, &key.id)?.unwrap_or_default();
        let mut names = vec![];
        for e in &entries {
            let t = self.store.entry_date(&key.account, e)?.unwrap_or(0);
            let c = clock.civil(t);
            let base = if title.trim().is_empty() { "Message".to_string() } else { title.clone() };
            names.push(inbox_mail::safe_filename(&format!("{} {:04}-{:02}-{:02} {:02}{:02}.eml", base.chars().take(120).collect::<String>(), c.year, c.month, c.day, c.hour, c.minute)));
        }
        let remote = self.remote(&key.account)?;
        let state_dir = self.dir.clone();
        self.jobs.spawn(async move {
            let result = caught("check", Lane::new(Priority::Interactive)
                .run(async {
                    let (src, _, _) = remote.open_source(&state_dir, false).await?;
                    let mut out = vec![];
                    for (e, name) in entries.iter().zip(names) {
                        let bytes = src.raw_message(e, crate::api::ATTACHMENT_LIMIT as usize).await?;
                        // Never over an existing file: "name 2.eml", "name 3.eml", ...
                        let (stem, ext) = name.rsplit_once('.').map(|(s, x)| (s.to_string(), format!(".{x}"))).unwrap_or((name.clone(), String::new()));
                        let mut n = 1;
                        let path = loop {
                            let p = dir.join(if n == 1 { name.clone() } else { format!("{stem} {n}{ext}") });
                            match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                                Ok(mut f) => {
                                    use std::io::Write;
                                    f.write_all(&bytes).map_err(|_| Fault::Storage)?;
                                    drop(f);
                                    inbox_platform::mark_downloaded(&p);
                                    break p;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
                                Err(_) => return Err(Fault::Storage),
                            }
                        };
                        out.push(path);
                    }
                    Ok(out)
                }))
            .await;
            Done::FinishedCheck { request: id, result: result.map(Answer::Files) }
        });
        Ok(())
    }
}
