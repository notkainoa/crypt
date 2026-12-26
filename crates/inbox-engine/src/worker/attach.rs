//! Attachments on demand: bytes fetched once through the source into the profile's cache,
//! progress on a broadcast channel, cancellation by request ID, saving to a host-chosen path.
//! Files are data only: the engine never opens or runs them.
use super::*;
use inbox_store::attach::{ATTACHMENT_LIMIT, sniff};
use std::io::Write;
pub(super) struct Job {
    key: Key,
    message: String,
    part: String,
    name: String,
    mime: String,
    total: u64,
    save: Option<(PathBuf, bool)>,
}
pub(super) struct Fetched {
    file: String,
    bytes: u64,
    detected: Option<String>,
}
fn refusal(kind: s::FailureKind, reason: &'static str) -> Fault {
    Fault::Provider(s::ProviderFailure::local(kind, reason))
}
/// Remove half-written files a crash or cancellation left behind.
pub(super) fn clean_partial(dir: &Path) {
    if let Ok(list) = std::fs::read_dir(dir.join("attachments")) {
        for e in list.flatten() {
            if e.file_name().to_string_lossy().starts_with("partial-") {
                // Best effort: a file left behind is harmless and swept later.
                let _gone = std::fs::remove_file(e.path());
            }
        }
    }
}
struct FileSink {
    file: std::fs::File,
    n: u64,
    head: Vec<u8>,
    request: u64,
    total: u64,
    tx: broadcast::Sender<TransferProgress>,
}
impl s::PartSink for FileSink {
    fn write<'a>(&'a mut self, b: &'a [u8]) -> s::Call<'a, ()> {
        Box::pin(async move {
            if self.n + b.len() as u64 > ATTACHMENT_LIMIT {
                return Err(s::SourceError::Limit);
            }
            self.file.write_all(b).map_err(|_| s::SourceError::Limit)?;
            if self.head.len() < 4096 {
                let take = (4096 - self.head.len()).min(b.len());
                self.head.extend_from_slice(&b[..take]);
            }
            self.n += b.len() as u64;
            // Nothing to do if the other side has gone: no one waits for this.
            let _unheard = self.tx.send(TransferProgress { request: self.request, received: self.n, total: Some(self.total.max(self.n)), stage: TransferStage::Fetching });
            Ok(())
        })
    }
}
/// Copy the cached file to where the host asked: beside the target, then renamed into place.
fn save_copy(from: &Path, to: &Path, overwrite: bool) -> Result<()> {
    let parent = to.parent().filter(|p| p.is_dir()).ok_or_else(|| refusal(s::FailureKind::InvalidRequest, "noSuchFolder"))?;
    let tmp = parent.join(format!(".inbox-save-{}", uuid::Uuid::new_v4()));
    std::fs::copy(from, &tmp).map_err(|_| Fault::Storage)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Without it the file keeps the folder's own permissions: still readable by its owner.
        let _kept = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
    }
    inbox_platform::mark_downloaded(&tmp);
    if !overwrite {
        // Publish the completed sibling only if the name is still free. A prior
        // exists check followed by rename could replace another caller's export.
        let linked = std::fs::hard_link(&tmp, to).or_else(|e| {
            if !matches!(e.kind(), std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied) {
                return Err(e);
            }
            // Volumes without hard links (e.g. FAT): reserve the final name
            // exclusively before copying, and remove an incomplete export.
            let mut input = std::fs::File::open(&tmp)?;
            let mut output = std::fs::File::create_new(to)?;
            let copy = std::io::copy(&mut input, &mut output).map(|_| ());
            drop(output);
            if copy.is_err() {
                let _gone = std::fs::remove_file(to);
            } else {
                inbox_platform::mark_downloaded(to);
            }
            copy
        });
        let _gone = std::fs::remove_file(&tmp);
        return linked.map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => refusal(s::FailureKind::InvalidRequest, "fileExists"),
            _ => Fault::Storage,
        });
    }
    // Windows replaces in place (MoveFileEx), retrying while a reader has the target open.
    #[cfg(windows)]
    let moved = inbox_platform::atomic_replace(&tmp, to);
    #[cfg(not(windows))]
    let moved = std::fs::rename(&tmp, to);
    moved.map_err(|_| {
        // Best effort: a file left behind is harmless and swept later.
        let _gone = std::fs::remove_file(&tmp);
        Fault::Storage
    })
}
impl Worker {
    fn progress(&self, request: u64, received: u64, total: Option<u64>, stage: TransferStage) {
        if self.transfers.send(TransferProgress { request, received, total, stage }).is_ok() {
            (self.wake)();
        }
    }
    pub(super) fn attachment(&mut self, id: u64, key: Key, message: String, part: String, save: Option<(PathBuf, bool)>) -> Result<()> {
        let (mime, size, _) = self.store.attachment_part(&key.account, &key.id, &message, &part).map_err(|e| match e {
            inbox_store::Error::Invalid(_) => Fault::Stale,
            other => Fault::from(other),
        })?;
        let facts = self.store.part_facts(&key.account, &message)?.into_iter().find(|(p, _)| *p == part).map(|(_, f)| f);
        // Sizes are decoded bytes (IMAP's estimated from the encoded size); the transfer itself
        // enforces the limit on decoded bytes.
        let estimated = facts.as_ref().is_some_and(|f| f.size_estimated);
        let size = facts.as_ref().map_or(size, |f| f.bytes);
        if inbox_store::attach::too_large(size, estimated) {
            return Err(refusal(s::FailureKind::Limit, "attachmentTooLarge"));
        }
        let name = facts.map(|f| f.name).unwrap_or_else(|| inbox_store::attach::safe_name(None, &mime, 1));
        let job = Job { key, message, part, name, mime, total: size, save };
        if let Some(c) = self.store.cached_attachment(&self.dir, &job.key.account, &job.message, &job.part)? {
            self.progress(id, c.bytes, Some(c.bytes), TransferStage::Cached);
            let r = self.deliver(id, job, c.path, c.bytes, c.detected);
            self.reply(id, r);
            return Ok(());
        }
        // The demo's accounts have no server: their files come from the demo's own source, as
        // their bodies do (hydrate), and only the few it has bytes for can be had.
        let demo = if self.accounts.contains_key(&job.key.account) || !self.store.synthetic_key(&job.key.account)? {
            None
        } else {
            let d = self.store.demo()?;
            Some(source_synthetic::account(d.seed, d.epoch_ms, d.offset_s, d.scale, &job.key.account).ok_or_else(|| refusal(s::FailureKind::Permission, "attachmentUnavailable"))?)
        };
        if demo.is_none() && !self.accounts.contains_key(&job.key.account) {
            return Err(refusal(s::FailureKind::Permission, "attachmentUnavailable"));
        }
        if demo.is_none() && self.path == NetworkPath::Offline {
            return Err(Fault::Offline);
        }
        let remote = if demo.is_some() { None } else { Some(self.remote(&job.key.account)?) };
        let folder = self.dir.join("attachments");
        std::fs::create_dir_all(&folder).map_err(|_| Fault::Storage)?;
        let file = format!("{}.bin", uuid::Uuid::new_v4());
        let partial = folder.join(format!("partial-{file}"));
        let partial_path = partial.clone();
        let dir = self.dir.clone();
        let (entry, p, total, mime) = (job.message.clone(), job.part.clone(), job.total, job.mime.clone());
        let tx = self.transfers.clone();
        self.progress(id, 0, Some(total), TransferStage::Fetching);
        let handle = self.jobs.spawn(async move {
            let result = caught("attachment", Lane::new(Priority::Interactive)
                .run(async {
                    let source: Box<dyn s::Source> = match (remote, demo) {
                        (Some(remote), _) => remote.open_source(&dir, false).await?.0,
                        (None, Some(demo)) => Box::new(demo),
                        (None, None) => return Err(refusal(s::FailureKind::Permission, "attachmentUnavailable")),
                    };
                    let mut sink = FileSink {
                        file: std::fs::OpenOptions::new().write(true).create_new(true).open(&partial).map_err(|_| Fault::Storage)?,
                        n: 0,
                        head: vec![],
                        request: id,
                        total,
                        tx,
                    };
                    let got = source
                        .fetch_part(s::PartRequest { entry: entry.clone(), part: p.clone(), max_bytes: ATTACHMENT_LIMIT as usize }, &mut sink)
                        .await;
                    let got = match got {
                        Ok(r) => r,
                        Err(s::SourceError::Limit) => {
                            // Best effort: a file left behind is harmless and swept later.
                            let _gone = std::fs::remove_file(&partial);
                            return Err(refusal(s::FailureKind::Limit, "attachmentTooLarge"));
                        }
                        Err(s::SourceError::Unsupported) => {
                            // Best effort: a file left behind is harmless and swept later.
                            let _gone = std::fs::remove_file(&partial);
                            return Err(refusal(s::FailureKind::Permission, "attachmentUnavailable"));
                        }
                        Err(e) => {
                            // Best effort: a file left behind is harmless and swept later.
                            let _gone = std::fs::remove_file(&partial);
                            return Err(Fault::from(e));
                        }
                    };
                    sink.file.sync_all().map_err(|_| Fault::Storage)?;
                    if got.bytes as u64 != sink.n {
                        // Best effort: a file left behind is harmless and swept later.
                        let _gone = std::fs::remove_file(&partial);
                        return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidResponse, "partLength")));
                    }
                    std::fs::rename(&partial, dir.join("attachments").join(&file)).map_err(|_| Fault::Storage)?;
                    Ok(Fetched { file, bytes: sink.n, detected: sniff(&sink.head, &mime).map(str::to_owned) })
                }))
            .await;
            Done::Attachment { id, job, result }
        });
        self.fetching.insert(id, (handle, partial_path));
        Ok(())
    }
    pub(super) fn finish_attachment(&mut self, id: u64, job: Job, result: Result<Fetched>) {
        if self.fetching.remove(&id).is_none() {
            return;
        }
        let r = result.and_then(|f| {
            self.store.remember_attachment(&self.dir, &job.key.account, &job.message, &job.part, &f.file, f.bytes, f.detected.as_deref())?;
            let file = self.dir.join("attachments").join(&f.file);
            crate::log::ok_or_note("store: remember_file_facts failed", self.store.remember_file_facts(&job.key.account, &job.message, &job.part, f.detected.as_deref().unwrap_or(&job.mime), &job.name, &file));
            crate::log::ok_or_note("change not announced", self.changed(vec![job.key.account.clone()], vec![job.key.clone()], false, false, true, false));
            let path = self.dir.join("attachments").join(&f.file);
            self.deliver(id, job, path, f.bytes, f.detected)
        });
        if r.is_err() {
            self.progress(id, 0, None, TransferStage::Failed);
        }
        self.reply(id, r);
    }
    fn deliver(&self, id: u64, job: Job, path: PathBuf, bytes: u64, detected: Option<String>) -> Result<Answer> {
        let saved_to = match job.save {
            Some((to, overwrite)) => {
                save_copy(&path, &to, overwrite)?;
                Some(to)
            }
            None => None,
        };
        self.progress(id, bytes, Some(bytes), TransferStage::Done);
        Ok(Answer::Attachment(AttachmentFile { name: job.name, mime: job.mime, detected, bytes, path, saved_to }))
    }
}

#[cfg(test)]
mod save_copy_tests {
    use super::*;

    #[test]
    fn save_copy_marks_saved_files_as_downloaded() {
        let dir = std::env::temp_dir().join(format!("aplos-save-copy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let src = dir.join("cached.bin");
        std::fs::write(&src, b"payload").expect("write src");

        for (name, overwrite) in [("first.dmg", false), ("second.dmg", true)] {
            let dest = dir.join(name);
            save_copy(&src, &dest, overwrite).expect("save_copy");
            assert_eq!(std::fs::read(&dest).expect("read dest"), b"payload");
            #[cfg(target_os = "windows")]
            {
                let mut ads = dest.as_os_str().to_os_string();
                ads.push(":Zone.Identifier");
                let text = std::fs::read_to_string(PathBuf::from(ads)).expect("Zone.Identifier");
                assert!(text.contains("ZoneId=3"), "{text}");
            }
            #[cfg(target_os = "macos")]
            {
                let out = std::process::Command::new("/usr/bin/xattr")
                    .arg("-p")
                    .arg("com.apple.quarantine")
                    .arg(&dest)
                    .output()
                    .expect("xattr");
                assert!(out.status.success(), "missing com.apple.quarantine");
                assert!(String::from_utf8_lossy(&out.stdout).contains("Aplos Mail"));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
