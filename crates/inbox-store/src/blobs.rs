//! The engine's own copies of files attached to drafts (<profile>/outgoing-blobs/<id>): taken
//! when the file is attached, never changed, kept while a draft, a discarded draft in its undo
//! window or a held message names them, and collected at launch and after a send.
use crate::{Error, Result, Store};
use inbox_mail::{AttachState, Draft, DraftAttachment};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
pub use inbox_api::mail::{FILES_PER_DRAFT, FILE_LIMIT};

/// All copies in a profile together.
pub const BLOBS_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

pub fn folder(dir: &Path) -> PathBuf {
    dir.join("outgoing-blobs")
}
/// A blob's path; None for a name that isn't one of ours.
pub fn path(dir: &Path, blob: &str) -> Option<PathBuf> {
    (blob.len() == 36 && blob.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then(|| folder(dir).join(blob))
}
/// Bytes held by every copy.
pub fn held(dir: &Path) -> u64 {
    std::fs::read_dir(folder(dir)).map_or(0, |d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
}
/// A hash over a copy's bytes (SHA-256): the store has no TLS stack, so the engine passes one
/// in (source_gmail::Sha256, from rustls).
pub trait Digest {
    fn update(&mut self, bytes: &[u8]);
    /// The digest as lowercase hex.
    fn hex(self: Box<Self>) -> String;
}
/// A copy taken: its name, size and SHA-256.
#[derive(Clone, Debug)]
pub struct Taken {
    pub blob: String,
    pub size: u64,
    pub sha256: String,
}
/// Copy a reader into a new blob, hashing it on the way: written beside it, flushed, then
/// renamed in. Refuses past FILE_LIMIT, or when the copies together would pass BLOBS_LIMIT.
pub fn take(dir: &Path, mut from: impl Read, expected: Option<u64>, mut digest: Box<dyn Digest>) -> Result<Taken> {
    let f = folder(dir);
    std::fs::create_dir_all(&f).map_err(|_| Error::Invalid("blob folder"))?;
    if held(dir) + expected.unwrap_or(0) > BLOBS_LIMIT {
        return Err(Error::Invalid("diskFull"));
    }
    let id = inbox_mail::new_id();
    let tmp = f.join(format!("tmp-{id}"));
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|_| Error::Invalid("diskFull"))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut n = 0u64;
    let r = (|| -> Result<()> {
        loop {
            let k = from.read(&mut buf).map_err(|_| Error::Invalid("fileUnreadable"))?;
            if k == 0 {
                break;
            }
            n += k as u64;
            if n > FILE_LIMIT {
                return Err(Error::Invalid("attachmentTooLarge"));
            }
            out.write_all(&buf[..k]).map_err(|_| Error::Invalid("diskFull"))?;
            digest.update(&buf[..k]);
        }
        out.sync_all().map_err(|_| Error::Invalid("diskFull"))?;
        if held(dir) > BLOBS_LIMIT {
            return Err(Error::Invalid("diskFull"));
        }
        #[cfg(windows)]
        return inbox_platform::atomic_replace(&tmp, &f.join(&id)).map_err(|_| Error::Invalid("diskFull"));
        #[cfg(not(windows))]
        std::fs::rename(&tmp, f.join(&id)).map_err(|_| Error::Invalid("diskFull"))
    })();
    if r.is_err() {
        // Best effort: a file left behind is harmless and swept later.
        let _gone = std::fs::remove_file(&tmp);
    }
    r.map(|()| Taken { blob: id, size: n, sha256: digest.hex() })
}
/// A blob's bytes, checked against the size and SHA-256 the draft recorded: "attachmentMissing"
/// when the copy is gone or its size changed, "attachmentDamaged" when its bytes did.
pub fn read(dir: &Path, a: &DraftAttachment, mut digest: Box<dyn Digest>) -> Result<Vec<u8>> {
    let p = path(dir, &a.blob).ok_or(Error::Invalid("attachmentMissing"))?;
    let v = std::fs::read(p).map_err(|_| Error::Invalid("attachmentMissing"))?;
    if v.len() as u64 != a.size {
        return Err(Error::Invalid("attachmentMissing"));
    }
    if !a.sha256.is_empty() {
        digest.update(&v);
        if digest.hex() != a.sha256 {
            return Err(Error::Invalid("attachmentDamaged"));
        }
    }
    Ok(v)
}
/// Gmail: a message is at most 25 MB as sent, encoding included (round 12: the file meter
/// allowed 25 MB of files, which base64 makes about 34 MB: a 20 MB file was a 28.7 MB message
/// that Google and most receiving servers refuse). Files: what fits once base64 (57 bytes in 78)
/// and 64 KB for the text and headers are taken off, about 18.2 MB, as for SMTP's SIZE.
/// (messages.send itself takes 35 MB raw; nothing over 25 MB is sent.)
pub const GMAIL_RAW: u64 = 25 * 1024 * 1024;
pub const GMAIL_FILES: u64 = (GMAIL_RAW - 64 * 1024) / 78 * 57;
/// Where drafts keep their files, as (table, column, which rows): drafts, discarded ones in their
/// undo window, and messages held, being handed over or uncertain (a refusal puts the draft back),
/// or refused because they may already have been sent, which the person may still edit.
const KEPT: [(&str, &str, &str); 3] = [
    ("compose_draft", "data", ""),
    ("discarded_draft", "data", ""),
    ("submission", "draft", "(t.state NOT IN ('accepted','canceled','rejected') OR t.state='rejected' AND instr(coalesce(t.failure,''),'MaybeSentElsewhere')>0)"),
];
impl Store {
    pub fn init_blobs(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS smtp_size(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,size INTEGER,at_ms INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS server_attachment(a TEXT,entry TEXT,PRIMARY KEY(a,entry)) WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS server_scan(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,done_ms INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS send_blocked(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,since_ms INTEGER NOT NULL,reason TEXT NOT NULL);")?;
        Ok(())
    }
    /// A Gmail account whose mail with files hasn't been asked for yet (mail synced before the
    /// headers that show a multipart/mixed were read has no other sign of its files).
    pub fn attachment_scan_due(&self, a: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1 AND kind='google') AND NOT EXISTS(SELECT 1 FROM server_scan WHERE a=?1)", [a], |r| r.get(0))?)
    }
    /// What Gmail's has:attachment found: those messages show the paperclip and match
    /// has:attachment, here or later when they are downloaded.
    pub fn save_server_attachments(&mut self, a: &str, keys: &[String], now: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM server_attachment WHERE a=?1", [a])?;
        {
            let mut ins = tx.prepare("INSERT OR IGNORE INTO server_attachment VALUES(?1,?2)")?;
            for k in keys {
                ins.execute(params![a, k])?;
            }
        }
        tx.execute("INSERT OR REPLACE INTO server_scan VALUES(?1,?2)", params![a, now])?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// The SIZE an SMTP server advertised when last tested (None: it named none).
    pub fn set_smtp_size(&self, a: &str, size: Option<u64>, now: i64) -> Result<()> {
        self.db.execute("INSERT OR REPLACE INTO smtp_size VALUES(?1,?2,?3)", params![a, size.map(|v| v as i64), now])?;
        Ok(())
    }
    /// (files, raw): what one message may carry in files (decoded bytes) and in all (encoded).
    /// Gmail: 25 MB / 35 MB. SMTP: the server's SIZE, files being what fits once base64 (57
    /// bytes in 78) and 64 KB for the text and headers are taken off. None until known.
    pub fn send_limits(&self, a: &str) -> Result<Option<(u64, u64)>> {
        let kind: Option<String> = self.db.query_row("SELECT kind FROM accounts WHERE id=?1", [a], |r| r.get(0)).optional()?;
        if kind.as_deref() == Some("google") {
            return Ok(Some((GMAIL_FILES, GMAIL_RAW)));
        }
        let size: Option<Option<i64>> = self.db.query_row("SELECT size FROM smtp_size WHERE a=?1", [a], |r| r.get(0)).optional()?;
        Ok(size.flatten().filter(|v| *v > 0).map(|s| {
            let s = s as u64;
            (s.saturating_sub(64 * 1024) / 78 * 57, s)
        }))
    }
    fn draft_tx(&self, id: &str, change: impl FnOnce(&mut Draft) -> Result<()>, bump: bool) -> Result<Draft> {
        // Read, change and write in one statement's worth of time on the worker; the revision
        // check keeps a concurrent save from being lost.
        let mut d = self.draft(id)?;
        let rev = d.revision;
        change(&mut d)?;
        if bump {
            d.revision = rev.checked_add(1).ok_or(Error::Invalid("revision"))?;
        }
        if self.db.execute("UPDATE compose_draft SET data=?3,revision=?4 WHERE id=?1 AND revision=?2", params![id, rev, crate::submission::json(&d)?, d.revision])? != 1 {
            return Err(Error::Invalid("stale draft"));
        }
        Ok(d)
    }
    /// Add a file to a draft (a new revision). Refuses past FILES_PER_DRAFT.
    pub fn add_attachment(&self, id: &str, a: DraftAttachment) -> Result<Draft> {
        self.draft_tx(id, |d| {
            if d.attachments.len() >= FILES_PER_DRAFT {
                return Err(Error::Invalid("tooManyAttachments"));
            }
            d.attachments.push(a);
            Ok(())
        }, true)
    }
    /// A file by its ID, wherever a draft still keeps it (as `referenced_blobs` counts them), with
    /// that draft's account.
    pub fn held_attachment(&self, att: &str) -> Result<Option<(String, DraftAttachment)>> {
        for (table, col, filter) in KEPT {
            let sql = format!("SELECT t.{col} FROM {table} t WHERE instr(t.{col},?1)>0{}{filter}", if filter.is_empty() { "" } else { " AND " });
            for d in self.db.prepare(&sql)?.query_map([att], |r| r.get::<_, String>(0))? {
                let Ok(d) = serde_json::from_str::<Draft>(&d?) else { continue };
                if let Some(a) = d.attachments.into_iter().find(|a| a.id == att) {
                    return Ok(Some((d.account, a)));
                }
            }
        }
        Ok(None)
    }
    pub fn remove_attachment(&self, id: &str, att: &str) -> Result<Draft> {
        self.draft_tx(id, |d| {
            let n = d.attachments.len();
            d.attachments.retain(|x| x.id != att);
            if d.attachments.len() == n { Err(Error::Invalid("no such attachment")) } else { Ok(()) }
        }, true)
    }
    /// The person's order: every id once.
    pub fn reorder_attachments(&self, id: &str, ids: &[String]) -> Result<Draft> {
        self.draft_tx(id, |d| {
            let mut out = vec![];
            for i in ids {
                let p = d.attachments.iter().position(|x| &x.id == i).ok_or(Error::Invalid("no such attachment"))?;
                out.push(d.attachments.remove(p));
            }
            if !d.attachments.is_empty() {
                return Err(Error::Invalid("every attachment once"));
            }
            d.attachments = out;
            Ok(())
        }, true)
    }
    /// A forwarded part finished fetching (or failed): its row changes, the revision doesn't, so
    /// the composer's next save still applies.
    pub fn settle_attachment(&self, id: &str, att: &str, state: AttachState, blob: Option<(Taken, String)>) -> Result<Option<Draft>> {
        let r = self.draft_tx(id, |d| {
            let x = d.attachments.iter_mut().find(|x| x.id == att).ok_or(Error::Invalid("no such attachment"))?;
            x.state = state;
            if let Some((t, mime)) = blob {
                x.blob = t.blob;
                x.size = t.size;
                x.sha256 = t.sha256;
                if x.mime.is_empty() || x.mime == "application/octet-stream" {
                    x.mime = mime;
                }
            }
            Ok(())
        }, false);
        match r {
            Ok(d) => Ok(Some(d)),
            // The draft was sent, discarded or the file removed meanwhile.
            Err(Error::Invalid(_) | Error::Sql(rusqlite::Error::QueryReturnedNoRows)) => Ok(None),
            Err(e) => Err(e),
        }
    }
    /// Forwarded parts not copied yet: (draft, attachment, account, message, part).
    #[allow(clippy::type_complexity, reason = "rows as SQLite returns them, read once")]
    pub fn fetching_attachments(&self) -> Result<Vec<(String, String, String, String, String)>> {
        self.parts_to_fetch("Fetching", |s| matches!(s, AttachState::Fetching { .. }))
    }
    /// The same for those that couldn't be had.
    #[allow(clippy::type_complexity, reason = "rows as SQLite returns them, read once")]
    pub fn failed_attachments(&self) -> Result<Vec<(String, String, String, String, String)>> {
        self.parts_to_fetch("Failed", |s| matches!(s, AttachState::Failed { .. }))
    }
    #[allow(clippy::type_complexity, reason = "rows as SQLite returns them, read once")]
    fn parts_to_fetch(&self, word: &str, state: impl Fn(&AttachState) -> bool) -> Result<Vec<(String, String, String, String, String)>> {
        let mut out = vec![];
        for d in self.db.prepare("SELECT data FROM compose_draft WHERE instr(data,?1)>0")?.query_map([word], |r| r.get::<_, String>(0))? {
            let Ok(d) = serde_json::from_str::<Draft>(&d?) else { continue };
            for a in &d.attachments {
                if let (true, Some((m, p))) = (state(&a.state), &a.source) {
                    out.push((d.id.clone(), a.id.clone(), d.account.clone(), m.clone(), p.clone()));
                }
            }
        }
        Ok(out)
    }
    /// Every blob a draft, a discarded draft (in its undo window) or a message not yet sent names
    /// (`KEPT`).
    pub fn referenced_blobs(&self) -> Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for (table, col, filter) in KEPT {
            let sql = format!("SELECT json_extract(a.value,'$.blob') FROM {table} t, json_each(t.{col}, '$.attachments') a{}{filter}", if filter.is_empty() { "" } else { " WHERE " });
            for b in self.db.prepare(&sql)?.query_map([], |r| r.get::<_, Option<String>>(0))? {
                if let Some(b) = b? {
                    out.insert(b);
                }
            }
        }
        Ok(out)
    }
    /// Remove copies nothing names (and half-written ones over an hour old). Returns bytes freed.
    pub fn collect_blobs(&self, dir: &Path) -> Result<u64> {
        let keep = self.referenced_blobs()?;
        let mut freed = 0;
        let Ok(rd) = std::fs::read_dir(folder(dir)) else { return Ok(0) };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(m) = e.metadata() else { continue };
            let old = m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 3600);
            let drop = if name.starts_with("tmp-") { old } else { !keep.contains(&name) };
            if drop && std::fs::remove_file(e.path()).is_ok() {
                freed += m.len();
            }
        }
        Ok(freed)
    }
}
