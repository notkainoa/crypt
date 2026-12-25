//! Attachment bytes fetched on demand: a file cache inside the profile with a size budget,
//! safe display names and type detection by content. Files are data only: nothing here opens,
//! runs or interprets them.
use crate::{Error, Result, Store};
use rusqlite::{OptionalExtension, params};
use std::path::{Path, PathBuf};
pub use inbox_api::mail::ATTACHMENT_LIMIT;

/// Fetched attachments kept per profile; least recently used go first.
pub const CACHE_BUDGET: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedFile {
    pub path: PathBuf,
    pub bytes: u64,
    pub detected: Option<String>,
}
/// A part's facts as the reader lists it.
#[derive(Clone, Debug)]
pub struct PartFacts {
    /// A safe file name: the sender's, cleaned, else one made from the type.
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    /// The message's HTML shows it in place (referenced by Content-ID): leave it out of the
    /// attachment list.
    pub inline: bool,
    /// Already fetched: opens offline.
    pub cached: bool,
    /// `bytes` is estimated from the encoded size (IMAP, not fetched yet).
    pub size_estimated: bool,
    /// A fetched calendar file's event, or a fetched message file's headers.
    pub calendar: Option<inbox_mail::facts::CalendarFacts>,
    pub message: Option<inbox_mail::facts::MessageFacts>,
    /// The type its bytes say, once fetched, when the declared type was generic or wrong.
    pub detected: Option<String>,
    /// The sender's own file name, when the safe one differs from it.
    pub original: Option<String>,
}
impl Store {
    pub fn init_attachments(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS attachment_cache(a TEXT,entry TEXT,part TEXT,file TEXT NOT NULL,bytes INTEGER NOT NULL,detected TEXT,used_ms INTEGER NOT NULL,
             PRIMARY KEY(a,entry,part),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE) WITHOUT ROWID;",
        )?;
        Ok(())
    }
    fn attachment_table(&self) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='attachment_cache')")?.query_row([], |r| r.get(0))?)
    }
    /// The part as a fetchable attachment: (mime, declared size, sender's filename). Refuses a
    /// part that is not one of the message's attachments or inline resources.
    pub fn attachment_part(&self, a: &str, c: &str, m: &str, part: &str) -> Result<(String, u64, Option<String>)> {
        self.db
            .query_row(
                "SELECT p.mime,p.size,p.filename FROM parts p JOIN entries e ON (e.a,e.id)=(p.a,p.entry) WHERE p.a=?1 AND e.conversation=?2 AND p.entry=?3 AND p.id=?4
                 AND (p.filename IS NOT NULL OR EXISTS(SELECT 1 FROM mime_descriptor d WHERE (d.a,d.entry,d.part)=(p.a,p.entry,p.id) AND d.cid IS NOT NULL)
                      OR EXISTS(SELECT 1 FROM part_cut k WHERE (k.a,k.entry,k.part)=(p.a,p.entry,p.id)))",
                params![a, c, m, part],
                |r| Ok((r.get(0)?, r.get::<_, i64>(1)?.max(0) as u64, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::Invalid("not an attachment"))
    }
    pub fn cached_attachment(&self, dir: &Path, a: &str, m: &str, part: &str) -> Result<Option<CachedFile>> {
        if !self.attachment_table()? {
            return Ok(None);
        }
        let row: Option<(String, i64, Option<String>)> = self
            .db
            .query_row("SELECT file,bytes,detected FROM attachment_cache WHERE a=?1 AND entry=?2 AND part=?3", params![a, m, part], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((file, bytes, detected)) = row else { return Ok(None) };
        let path = dir.join("attachments").join(&file);
        if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(bytes as u64) {
            self.db.execute("DELETE FROM attachment_cache WHERE a=?1 AND entry=?2 AND part=?3", params![a, m, part])?;
            return Ok(None);
        }
        // The last-used time only orders eviction: a miss here costs nothing.
        let _touched = self.db.execute("UPDATE attachment_cache SET used_ms=?4 WHERE a=?1 AND entry=?2 AND part=?3", params![a, m, part, now_ms()]);
        Ok(Some(CachedFile { path, bytes: bytes as u64, detected }))
    }
    /// Record a fetched file (already written under the profile's attachments folder) and evict
    /// the least recently used files beyond the budget.
    #[allow(clippy::too_many_arguments, reason = "one row's columns, written as given")]
    pub fn remember_attachment(&self, dir: &Path, a: &str, m: &str, part: &str, file: &str, bytes: u64, detected: Option<&str>) -> Result<()> {
        self.db.execute(
            "INSERT INTO attachment_cache VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(a,entry,part) DO UPDATE SET file=excluded.file,bytes=excluded.bytes,detected=excluded.detected,used_ms=excluded.used_ms",
            params![a, m, part, file, bytes as i64, detected, now_ms()],
        )?;
        let mut total: i64 = self.db.query_row("SELECT coalesce(sum(bytes),0) FROM attachment_cache", [], |r| r.get(0))?;
        if total as u64 <= CACHE_BUDGET {
            return Ok(());
        }
        let old = self
            .db
            .prepare("SELECT a,entry,part,file,bytes FROM attachment_cache ORDER BY used_ms,file")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (oa, oe, op, of, ob) in old {
            if total as u64 <= CACHE_BUDGET {
                break;
            }
            if (oa.as_str(), oe.as_str(), op.as_str()) == (a, m, part) {
                continue;
            }
            // Best effort: a file left behind is harmless and swept later.
            let _gone = std::fs::remove_file(dir.join("attachments").join(&of));
            self.db.execute("DELETE FROM attachment_cache WHERE a=?1 AND entry=?2 AND part=?3", params![oa, oe, op])?;
            total -= ob;
        }
        Ok(())
    }
    /// Facts for every listed part of a message, for the reader.
    pub fn part_facts(&self, a: &str, m: &str) -> Result<Vec<(String, PartFacts)>> {
        let cache = self.attachment_table()?;
        let sql = format!(
            "SELECT p.id,p.mime,p.size,p.filename,(SELECT cid FROM mime_descriptor d WHERE (d.a,d.entry,d.part)=(p.a,p.entry,p.id)),{} FROM parts p WHERE p.a=?1 AND p.entry=?2 AND (p.filename IS NOT NULL OR EXISTS(SELECT 1 FROM mime_descriptor d WHERE (d.a,d.entry,d.part)=(p.a,p.entry,p.id) AND d.cid IS NOT NULL)) ORDER BY p.id LIMIT 512",
            if cache { "(SELECT detected FROM attachment_cache c WHERE (c.a,c.entry,c.part)=(p.a,p.entry,p.id)),EXISTS(SELECT 1 FROM attachment_cache c WHERE (c.a,c.entry,c.part)=(p.a,p.entry,p.id)),coalesce((SELECT bytes FROM attachment_cache c WHERE (c.a,c.entry,c.part)=(p.a,p.entry,p.id)),p.size),EXISTS(SELECT 1 FROM part_size_estimate e WHERE (e.a,e.entry,e.part)=(p.a,p.entry,p.id))" } else { "NULL,0,p.size,EXISTS(SELECT 1 FROM part_size_estimate e WHERE (e.a,e.entry,e.part)=(p.a,p.entry,p.id))" }
        );
        let rows = self
            .db
            .prepare_cached(&sql)?
            .query_map(params![a, m], |r| {
                let cached = r.get::<_, bool>(6)?;
                // A fetched file's size is exact; before that IMAP's may be an estimate.
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(7)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, Option<String>>(5)?, cached, !cached && r.get::<_, bool>(8)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // Only read and lowercase the message's HTML when a part actually carries a Content-ID.
        let html: Option<String> = if rows.iter().any(|r| r.4.is_some()) {
            let raw_html: Option<Vec<u8>> = self
                .db
                .prepare_cached("SELECT original FROM parts WHERE a=?1 AND entry=?2 AND mime='text/html' AND filename IS NULL AND original IS NOT NULL LIMIT 1")?
                .query_row(params![a, m], |r| r.get(0))
                .optional()?;
            match raw_html {
                Some(b) => Some(String::from_utf8_lossy(&b).to_lowercase()),
                None => self
                    .db
                    .prepare_cached("SELECT readable FROM parts WHERE a=?1 AND entry=?2 AND mime='text/html' AND filename IS NULL AND original IS NOT NULL LIMIT 1")?
                    .query_row(params![a, m], |r| r.get::<_, Option<String>>(0))
                    .optional()?
                    .flatten()
                    .map(|h| h.to_lowercase()),
            }
        } else {
            None
        };
        // The message's own order: "2" before "10", "1.2" before "1.10".
        let mut rows = rows;
        rows.sort_by_key(|x| natural(&x.0));
        let mut used = std::collections::BTreeSet::new();
        Ok(rows
            .into_iter()
            .enumerate()
            .map(|(i, (id, mime, size, filename, cid, detected, cached, size_estimated))| {
                // Inline: the HTML refers to it by Content-ID. Without the HTML yet, an image
                // with a Content-ID is taken as inline.
                let inline = cid.as_deref().is_some_and(|c| match &html {
                    Some(h) => h.contains(&format!("cid:{}", c.to_lowercase())),
                    None => mime.starts_with("image/"),
                });
                let mut name = safe_name(filename.as_deref(), detected.as_deref().unwrap_or(&mime), i + 1);
                if !used.insert(name.to_lowercase()) {
                    let (stem, ext) = split_ext(&name);
                    let mut n = 2;
                    while !used.insert(format!("{stem} ({n}){ext}").to_lowercase()) {
                        n += 1;
                    }
                    name = format!("{stem} ({n}){ext}");
                }
                let (calendar, message) = self.file_facts(a, m, &id).unwrap_or_default();
                let original = filename.filter(|f| *f != name && !f.is_empty() && f.len() <= 1024);
                (id, PartFacts { name, mime, bytes: size.max(0) as u64, inline, cached, size_estimated, detected, calendar, message, original })
            })
            .collect())
    }
}
/// A part ID as numbers for ordering ("1.10" -> [1, 10]); other IDs sort after, by text.
fn natural(id: &str) -> (Vec<u64>, String) {
    let nums: Option<Vec<u64>> = id.split('.').map(|p| p.parse().ok()).collect();
    match nums {
        Some(v) => (v, String::new()),
        None => (vec![u64::MAX], id.to_string()),
    }
}
impl Store {
    /// Text parts shown only in part (their first 256 KB).
    #[cfg(test)]
    pub(crate) fn mark_cut(&self, a: &str, entry: &str, parts: &[String]) -> Result<()> {
        for p in parts {
            self.db.execute("INSERT OR IGNORE INTO part_cut VALUES(?1,?2,?3)", params![a, entry, p])?;
        }
        Ok(())
    }
    /// A message's text shown only in part: the part (fetch it whole with Attachment), the
    /// bytes shown and the part's size.
    pub fn text_cut(&self, a: &str, entry: &str) -> Result<Option<(String, u64, u64)>> {
        Ok(self
            .db
            .prepare_cached("SELECT p.id,length(cast(p.readable AS blob)),p.size FROM part_cut k JOIN parts p ON (p.a,p.entry,p.id)=(k.a,k.entry,k.part) WHERE k.a=?1 AND k.entry=?2 LIMIT 1")?
            .query_row([a, entry], |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0).max(0) as u64, r.get::<_, i64>(2)?.max(0) as u64)))
            .optional()?)
    }
    /// Read a fetched calendar or message file once and keep what the reader shows of it.
    pub fn remember_file_facts(&self, a: &str, entry: &str, part: &str, mime: &str, name: &str, path: &std::path::Path) -> Result<()> {
        let lower = name.to_ascii_lowercase();
        let calendar = matches!(mime, "text/calendar" | "application/ics") || lower.ends_with(".ics");
        let message = mime == "message/rfc822" || lower.ends_with(".eml");
        if !calendar && !message {
            return Ok(());
        }
        let mut head = vec![];
        use std::io::Read;
        std::fs::File::open(path)?.take(1 << 20).read_to_end(&mut head)?;
        let json = if calendar {
            inbox_mail::facts::calendar(&head).and_then(|f| serde_json::to_string(&f).ok()).map(|j| ("calendar", j))
        } else {
            inbox_mail::facts::message(&head).and_then(|f| serde_json::to_string(&f).ok()).map(|j| ("message", j))
        };
        self.db.execute("CREATE TABLE IF NOT EXISTS file_facts(a TEXT,entry TEXT,part TEXT,kind TEXT NOT NULL,facts TEXT NOT NULL,PRIMARY KEY(a,entry,part),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE) WITHOUT ROWID", [])?;
        if let Some((kind, j)) = json {
            self.db.execute("INSERT OR REPLACE INTO file_facts VALUES(?1,?2,?3,?4,?5)", params![a, entry, part, kind, j])?;
        }
        Ok(())
    }
    fn file_facts(&self, a: &str, entry: &str, part: &str) -> Result<(Option<inbox_mail::facts::CalendarFacts>, Option<inbox_mail::facts::MessageFacts>)> {
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='file_facts')", [], |r| r.get::<_, bool>(0))? {
            return Ok((None, None));
        }
        let row: Option<(String, String)> = self.db.query_row("SELECT kind,facts FROM file_facts WHERE a=?1 AND entry=?2 AND part=?3", [a, entry, part], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        Ok(match row {
            Some((k, j)) if k == "calendar" => (serde_json::from_str(&j).ok(), None),
            Some((_, j)) => (None, serde_json::from_str(&j).ok()),
            None => (None, None),
        })
    }
}
/// Whether a part is over the attachment limit. An estimate gets 2% of grace, so a file that
/// turns out just under the limit is still offered.
pub fn too_large(bytes: u64, estimated: bool) -> bool {
    if estimated { bytes > ATTACHMENT_LIMIT + ATTACHMENT_LIMIT / 50 } else { bytes > ATTACHMENT_LIMIT }
}
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 10 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}
/// The usual extension for a type, for naming a part that has no name.
pub fn extension(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().split(';').next().unwrap_or("").trim() {
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "image/svg+xml" => "svg",
        "text/calendar" | "application/ics" => "ics",
        "text/plain" => "txt",
        "text/html" => "html",
        "text/csv" => "csv",
        "message/rfc822" => "eml",
        "message/delivery-status" => "txt",
        "application/zip" => "zip",
        "application/gzip" => "gz",
        "application/ms-tnef" | "application/vnd.ms-tnef" => "dat",
        "application/pkcs7-signature" | "application/x-pkcs7-signature" => "p7s",
        "application/pkcs7-mime" | "application/x-pkcs7-mime" => "p7m",
        "application/pgp-signature" => "asc",
        "application/pgp-encrypted" => "pgp",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "audio/mpeg" => "mp3",
        "video/mp4" => "mp4",
        _ => "bin",
    }
}
/// A file name safe on every platform: the sender's name without folders, control or reserved
/// characters, quotes or leading dots, at most 120 characters keeping its extension; else
/// "attachment-N.ext" from the type. Never empty, never "." or "..".
pub fn safe_name(sender: Option<&str>, mime: &str, index: usize) -> String {
    let raw = sender.unwrap_or("").trim();
    let raw = if raw.eq_ignore_ascii_case("unnamed part") { "" } else { raw };
    // A slash is part of the name the sender chose ("a/b sheet.xlsx"), never a folder: it
    // becomes a dash, and leading dots and dashes go, so "../x" cannot climb out.
    let mut v: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        .map(|c| match c {
            '/' | '\\' => '-',
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c => c,
        })
        .collect();
    v = v.trim().trim_start_matches(['.', '-']).trim().to_string();
    let reserved = ["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "lpt1", "lpt2", "lpt3"];
    if reserved.contains(&split_ext(&v).0.to_ascii_lowercase().as_str()) {
        v = format!("_{v}");
    }
    if v.chars().count() > 120 {
        let (stem, ext) = split_ext(&v);
        let keep = 120usize.saturating_sub(ext.chars().count());
        v = stem.chars().take(keep).collect::<String>() + ext;
    }
    if v.is_empty() || v.chars().all(|c| c == '.' || c == '_') {
        let ext = extension(mime);
        let stem = match mime.split('/').next().unwrap_or("") {
            "image" => "image",
            _ if ext == "ics" => "invitation",
            _ if ext == "eml" => "message",
            _ => "attachment",
        };
        v = format!("{stem}-{index}.{ext}");
    }
    v
}
/// The type the bytes say, for a part declared generic (octet-stream, empty) or one whose bytes
/// contradict its declared type. None when the content does not say.
pub fn sniff(bytes: &[u8], declared: &str) -> Option<&'static str> {
    let b = bytes;
    // A program is one whatever it was sent as: "Statement.pdf", application/pdf, opened like a letter.
    if inbox_api::program::runs(b) {
        return Some("application/x-executable");
    }
    let t = if b.starts_with(b"%PDF-") {
        "application/pdf"
    } else if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        "image/png"
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        "image/gif"
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        "image/webp"
    } else if b.len() > 12 && &b[4..8] == b"ftyp" && (&b[8..12] == b"heic" || &b[8..12] == b"heix" || &b[8..12] == b"mif1") {
        "image/heic"
    } else if b.starts_with(&[0x78, 0x9F, 0x3E, 0x22]) {
        "application/ms-tnef"
    } else if b.starts_with(b"PK\x03\x04") {
        "application/zip"
    } else if b.starts_with(&[0x1F, 0x8B]) {
        "application/gzip"
    } else if b.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        "application/x-ole-storage"
    } else if b.len() > 3 && b.starts_with(b"ID3") || b.starts_with(&[0xFF, 0xFB]) {
        "audio/mpeg"
    } else if b.len() > 12 && &b[4..8] == b"ftyp" {
        "video/mp4"
    } else {
        let head = &b[..b.len().min(512)];
        let text = std::str::from_utf8(head).map(|s| s.trim_start_matches('\u{FEFF}').trim_start()).ok();
        match text {
            Some(s) if s.starts_with("BEGIN:VCALENDAR") => "text/calendar",
            Some(s) if s.starts_with("BEGIN:VCARD") => "text/vcard",
            Some(s) if s.starts_with("-----BEGIN PGP") => "application/pgp-encrypted",
            Some(s) if s.to_ascii_lowercase().starts_with("<!doctype html") || s.to_ascii_lowercase().starts_with("<html") => "text/html",
            Some(s) if !s.is_empty() && s.chars().all(|c| !c.is_control() || c.is_whitespace()) => "text/plain",
            _ => return None,
        }
    };
    let declared = declared.to_ascii_lowercase();
    let generic = declared.is_empty() || declared.starts_with("application/octet-stream") || declared == "application/unknown" || declared == "binary/octet-stream";
    // Office files are zips; trust a declared Office or zip type over "zip".
    if t == "application/zip" && (declared.contains("openxmlformats") || declared.contains("zip") || declared.contains("epub")) {
        return None;
    }
    if t == "text/plain" && !generic {
        return None;
    }
    (generic || !declared.starts_with(t.split('/').next().unwrap_or(""))).then_some(t).filter(|t| *t != declared)
}

#[cfg(test)]
mod sniff_tests {
    use super::sniff;

    #[test]
    fn a_program_is_known_whatever_it_was_sent_as() {
        for sent in ["application/pdf", "application/octet-stream", "image/png", "text/plain", ""] {
            assert_eq!(sniff(b"MZ\x90\0\x03\0\0\0", sent), Some("application/x-executable"), "{sent}");
        }
        assert_eq!(sniff(b"%PDF-1.7", "application/pdf"), None);
    }
}
