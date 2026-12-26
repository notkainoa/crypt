use crate::{Error, Result, Store};
use inbox_source::Part;
use rusqlite::{OptionalExtension, Transaction, params};
pub use inbox_api::mail::{HtmlBody, InlineImage};
pub type CachedPart = (String, Vec<u8>, Option<String>);
/// The most bytes of a message's text, and of its HTML, that are read for what it says (its code).
pub const TEXT_READ: usize = 64 * 1024;
pub const HTML_READ: usize = 512 * 1024;
impl Store {
    pub(crate) fn init_body(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS part_cut(a TEXT,entry TEXT,part TEXT,PRIMARY KEY(a,entry,part),FOREIGN KEY(a,entry,part) REFERENCES parts(a,entry,id) ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;")?;
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS part_size_estimate(a TEXT,entry TEXT,part TEXT,PRIMARY KEY(a,entry,part),FOREIGN KEY(a,entry,part) REFERENCES parts(a,entry,id) ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;")?;
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS mime_descriptor(a TEXT,entry TEXT,part TEXT,charset TEXT,cid TEXT,PRIMARY KEY(a,entry,part),FOREIGN KEY(a,entry,part) REFERENCES parts(a,entry,id) ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;")?;
        Ok(())
    }
    pub fn legacy_html(&self, a: &str, m: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM parts p WHERE a=?1 AND entry=?2 AND mime='text/html' AND filename IS NULL AND original IS NOT NULL AND NOT EXISTS(SELECT 1 FROM mime_descriptor d WHERE(d.a,d.entry,d.part)=(p.a,p.entry,p.id)))",params![a,m],|r|r.get(0))?)
    }
    pub fn inline_candidates(&self, a: &str, m: &str) -> Result<Vec<(String, String, u64)>> {
        Ok(self.db.prepare("SELECT p.id,d.cid,p.size FROM mime_descriptor d JOIN parts p ON(p.a,p.entry,p.id)=(d.a,d.entry,d.part) WHERE d.a=?1 AND d.entry=?2 AND d.cid IS NOT NULL ORDER BY p.id LIMIT 512")?.query_map(params![a,m],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    /// Everything a message says that is here: its subject, the text of each of its parts that isn't a file, and an HTML
    /// part's own source too (`true`).
    pub fn all_it_says(&self, a: &str, m: &str) -> Result<Vec<(bool, String)>> {
        let mut st = self.db.prepare_cached("SELECT p.mime='text/html',p.readable,CASE WHEN p.mime='text/html' AND length(p.original)<=8388608 THEN p.original END,p.id,d.charset FROM parts p LEFT JOIN mime_descriptor d ON(d.a,d.entry,d.part)=(p.a,p.entry,p.id) WHERE p.a=?1 AND p.entry=?2 AND p.filename IS NULL AND p.mime LIKE 'text/%' ORDER BY p.id LIMIT 512")?;
        let mut rows = st.query(params![a, m])?;
        let subject: Option<String> = self.db.prepare_cached("SELECT subject FROM compose_headers WHERE a=?1 AND entry=?2")?.query_row(params![a, m], |r| r.get(0)).optional()?;
        let mut out: Vec<(bool, String)> = subject.into_iter().map(|s| (false, s)).collect();
        while let Some(r) = rows.next()? {
            if let Some(text) = r.get::<_, Option<String>>(1)? {
                out.push((false, text));
            }
            if let Some(raw) = r.get::<_, Option<Vec<u8>>>(2)? {
                let (key, charset): (String, Option<String>) = (r.get(3)?, r.get(4)?);
                let label = charset.as_deref().or_else(|| key.split(':').nth(3));
                out.push((true, if key.starts_with("gpart:") { inbox_mail::html_body::gmail_decode(&raw, label) } else { inbox_mail::html_body::decode(&raw, label) }));
            }
        }
        Ok(out)
    }
    pub fn html_bundle(
        &self,
        a: &str,
        thread: &str,
        m: &str,
        images: bool,
    ) -> Result<Option<HtmlBody>> {
        let row=self.db.query_row("SELECT p.original,p.id,d.charset,d.part IS NULL FROM parts p JOIN entries e ON(e.a,e.id)=(p.a,p.entry) LEFT JOIN mime_descriptor d ON(d.a,d.entry,d.part)=(p.a,p.entry,p.id) WHERE p.a=?1 AND e.conversation=?2 AND p.entry=?3 AND p.filename IS NULL AND p.mime='text/html' AND p.original IS NOT NULL ORDER BY p.id LIMIT 1",params![a,thread,m],|r|Ok((r.get::<_,Vec<u8>>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,bool>(3)?))).optional()?;
        let Some((raw, key, charset, legacy_metadata)) = row else {
            return Ok(None);
        };
        if raw.len() > 8 * 1024 * 1024 {
            return Err(Error::Invalid("HTML exceeds reader limit"));
        }
        let label = charset.as_deref().or_else(|| key.split(':').nth(3));
        let html = if key.starts_with("gpart:") {
            inbox_mail::html_body::gmail_decode(&raw, label)
        } else {
            inbox_mail::html_body::decode(&raw, label)
        };
        if html.len() > 8 * 1024 * 1024 {
            return Err(Error::Invalid("decoded HTML exceeds reader limit"));
        }
        let mut inline_images = vec![];
        if images {
            let mut size = html.len();
            let mut stmt=self.db.prepare_cached("SELECT d.cid,p.mime,p.original FROM mime_descriptor d JOIN parts p ON(d.a,d.entry,d.part)=(p.a,p.entry,p.id) WHERE d.a=?1 AND d.entry=?2 AND d.cid IS NOT NULL AND p.original IS NOT NULL LIMIT 32")?;
            let mut rows = stmt.query(params![a, m])?;
            let mut refs: Option<std::collections::BTreeSet<String>> = None;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let refs = refs.get_or_insert_with(|| inbox_mail::html_body::references(&html));
                if !refs.contains(&id) {
                    continue;
                }
                let bytes = r
                    .get_ref(2)?
                    .as_blob()
                    .map_err(|_| Error::Invalid("invalid image"))?;
                if bytes.len() > 8 * 1024 * 1024
                    || bytes.len() + size > 16 * 1024 * 1024
                    || !inbox_domain::pictures::is_picture(bytes)
                    || inbox_domain::pictures::too_large_to_serve(bytes)
                {
                    continue;
                }
                size += bytes.len();
                inline_images.push(InlineImage {
                    content_id: id,
                    mime: r.get(1)?,
                    bytes: bytes.to_vec(),
                });
            }
        }
        Ok(Some(HtmlBody {
            html,
            inline_images,
            legacy_metadata,
        }))
    }
    /// A successful bounded hydrate can still contain a clipped text part or omit a referenced
    /// inline part. Such a delivery must take the notification timeout, not the ready path.
    pub fn arrival_body_complete(&self, a: &str, thread: &str, m: &str) -> Result<bool> {
        let incomplete: bool = self.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM part_cut WHERE a=?1 AND entry=?2)
                 OR EXISTS(SELECT 1 FROM entry_problem WHERE a=?1 AND entry=?2)
                 OR EXISTS(SELECT 1 FROM parts WHERE a=?1 AND entry=?2 AND downloadable AND filename IS NULL AND original IS NULL)"
        )?.query_row([a, m], |r| r.get(0))?;
        if incomplete {
            return Ok(false);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT d.cid FROM mime_descriptor d JOIN parts p ON (p.a,p.entry,p.id)=(d.a,d.entry,d.part)
             WHERE d.a=?1 AND d.entry=?2 AND d.cid IS NOT NULL AND p.original IS NULL"
        )?;
        let missing = stmt.query_map([a, m], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if missing.is_empty() {
            return Ok(true);
        }
        let Some(body) = self.html_bundle(a, thread, m, false)? else { return Ok(true) };
        let references = inbox_mail::html_body::references(&body.html);
        Ok(!missing.iter().any(|cid| references.contains(cid)))
    }
    /// Whether all of a message's own words are here and are read whole: every part of its text and its
    /// HTML, none of them cut or longer than what is read of one (`TEXT_READ`, `HTML_READ`). (What
    /// `arrival_body_complete` asks besides, its pictures, says nothing.)
    pub fn words_are_here(&self, a: &str, m: &str) -> Result<bool> {
        Ok(self.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND mime LIKE 'text/%' AND original IS NOT NULL)
                 AND NOT EXISTS(SELECT 1 FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND mime LIKE 'text/%' AND downloadable AND original IS NULL)
                 AND NOT EXISTS(SELECT 1 FROM part_cut WHERE a=?1 AND entry=?2)
                 AND NOT EXISTS(SELECT 1 FROM entry_problem WHERE a=?1 AND entry=?2)
                 AND NOT EXISTS(SELECT 1 FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND mime LIKE 'text/%'
                     AND (length(CAST(readable AS BLOB))>?3 OR (mime='text/html' AND length(original)>?4)))"
        )?.query_row(params![a, m, TEXT_READ as i64, HTML_READ as i64], |r| r.get(0))?)
    }
    /// Whether any text or HTML body part of a message was not stored whole: still waiting to be
    /// fetched, not downloadable, cut off during fetch (`part_cut`), or hit a fetch problem.
    pub fn text_body_incomplete(&self, a: &str, m: &str) -> Result<bool> {
        Ok(self.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND mime LIKE 'text/%' AND original IS NULL)
                 OR EXISTS(SELECT 1 FROM part_cut WHERE a=?1 AND entry=?2)
                 OR EXISTS(SELECT 1 FROM entry_problem WHERE a=?1 AND entry=?2)"
        )?.query_row([a, m], |r| r.get(0))?)
    }
    pub fn cache_message_parts(
        &mut self,
        a: &str,
        m: &str,
        metadata: Option<Vec<Part>>,
        parts: Vec<CachedPart>,
        keep: Option<(&str, &str)>,
        speculative: bool,
    ) -> Result<Option<Vec<(String, String)>>> {
        self.cache_message_parts_cut(a, m, metadata, parts, keep, speculative, &[])
    }
    /// The same, with the parts of which only the beginning is here (`cut`). Text and mark are kept
    /// together or not at all: a beginning without its mark counts as the whole, and a draft
    /// continued from it would take the place of the whole one on the server.
    #[allow(clippy::too_many_arguments, reason = "what a fetch brings, kept in one step")]
    pub fn cache_message_parts_cut(
        &mut self,
        a: &str,
        m: &str,
        metadata: Option<Vec<Part>>,
        parts: Vec<CachedPart>,
        keep: Option<(&str, &str)>,
        speculative: bool,
        cut: &[String],
    ) -> Result<Option<Vec<(String, String)>>> {
        self.cache_message_parts_with(a, m, metadata, parts, keep, speculative, cut, CacheLimits::DEFAULT)
    }
    #[allow(clippy::too_many_arguments, reason = "internal test seam for small cache budgets")]
    fn cache_message_parts_with(
        &mut self,
        a: &str,
        m: &str,
        metadata: Option<Vec<Part>>,
        parts: Vec<CachedPart>,
        keep: Option<(&str, &str)>,
        speculative: bool,
        cut: &[String],
        limits: CacheLimits,
    ) -> Result<Option<Vec<(String, String)>>> {
        let tx = self.db.transaction()?;
        if let Some(meta) = metadata {
            tx.execute("DELETE FROM parts WHERE a=?1 AND entry=?2", params![a, m])?;
            for p in meta {
                tx.execute(
                    "INSERT INTO parts VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,NULL)",
                    params![
                        a,
                        m,
                        p.key,
                        p.media_type,
                        p.filename,
                        p.bytes,
                        p.downloadable
                    ],
                )?;
                descriptor(&tx, a, m, &p)?;
            }
        }
        let used: usize = parts
            .iter()
            .map(|(_, b, t)| b.len() + t.as_ref().map_or(0, String::len))
            .sum();
        if used > MESSAGE_BODY_LIMIT {
            return Err(Error::Invalid("body exceeds message limit"));
        }
        let Some(evicted) = make_body_cache_room(&tx, used, a, m, keep, speculative, limits)? else {
            return Ok(None);
        };
        for (p, b, t) in parts {
            if b.len() > 8 * 1024 * 1024 {
                return Err(Error::Invalid("body too large"));
            }
            let n=tx.execute("UPDATE parts SET original=?4,readable=?5 WHERE a=?1 AND entry=?2 AND id=?3 AND (size=?6 OR EXISTS(SELECT 1 FROM imap_accounts WHERE a=?1)) AND ((?5 IS NOT NULL AND downloadable AND filename IS NULL) OR (?5 IS NULL AND EXISTS(SELECT 1 FROM mime_descriptor d WHERE d.a=?1 AND d.entry=?2 AND d.part=?3 AND cid IS NOT NULL)))",params![a,m,p,b,t,b.len()])?;
            if n != 1 {
                return Err(Error::Invalid("body binding changed"));
            }
            if let Some(t) = t {
                let preview = t.split_whitespace().take(48).collect::<Vec<_>>().join(" ");
                tx.execute(
                    "UPDATE entries SET preview=?3 WHERE a=?1 AND id=?2 AND preview=''",
                    params![a, m, preview.chars().take(220).collect::<String>()],
                )?;
            }
        }
        for p in cut {
            tx.execute("INSERT OR IGNORE INTO part_cut VALUES(?1,?2,?3)", params![a, m, p])?;
        }
        // schema.org facts, once a message (its HTML is fixed once here).
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM markup_scan WHERE a=?1 AND entry=?2)", params![a, m], |r| r.get::<_, bool>(0))? {
            crate::markup::scan(&tx, a, m)?;
        }
        if self.indexed {
            // Defer FTS drain to the idle indexer when eviction dirtied many old rows.
            Self::publish_inner(&tx, true, evicted.is_empty())?;
        }
        tx.commit()?;
        Ok(Some(evicted))
    }
}
/// Maximum decoded bytes (original + readable + inline CID parts) stored for one message.
pub const MESSAGE_BODY_LIMIT: usize = 16 * 1024 * 1024;
/// Profile-wide cap on cached message bodies in `parts` (mirrors `attach::CACHE_BUDGET`).
pub const BODY_CACHE_BUDGET: usize = 512 * 1024 * 1024;
/// Low-water mark after eviction (64 MiB headroom) so subsequent writes stay on the O(1)
/// `body_cache_bytes` fast path without rescanning `parts` on every message.
pub const BODY_CACHE_TARGET: usize = 448 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct CacheLimits {
    pub budget: usize,
    pub target: usize,
}
impl CacheLimits {
    pub const DEFAULT: Self = Self {
        budget: BODY_CACHE_BUDGET,
        target: BODY_CACHE_TARGET,
    };
}

/// Ensure `body_cache_bytes + needed <= limits.budget` by clearing cached `original`/`readable`
/// bytes on the lowest-priority recoverable entries down to `limits.target`, keeping `parts`
/// metadata rows, attachment filenames, and `mime_descriptor` rows intact so evicted entries
/// re-hydrate cleanly on open. Returns `Ok(None)` without mutating anything if `needed` still
/// cannot fit.
#[allow(clippy::too_many_arguments, reason = "internal helper taking explicit account/entry/pin keys")]
pub(crate) fn make_body_cache_room(
    tx: &Transaction<'_>,
    needed: usize,
    account: &str,
    entry: &str,
    keep_conversation: Option<(&str, &str)>,
    speculative: bool,
    limits: CacheLimits,
) -> Result<Option<Vec<(String, String)>>> {
    if needed > limits.budget {
        return Ok(None);
    }
    let cached: usize = tx.query_row(
        "SELECT bytes FROM body_cache_bytes WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    if cached.saturating_add(needed) <= limits.budget {
        return Ok(Some(Vec::new()));
    }
    let goal = limits.target.min(limits.budget.saturating_sub(needed));
    let has_scope = tx.table_exists(Some(c"main"), c"scope_slot")?;
    let has_sub = tx.table_exists(Some(c"main"), c"submission")?;
    let has_google = tx.table_exists(Some(c"main"), c"google_accounts")?;
    let has_warm = tx.table_exists(Some(c"main"), c"google_warm")?;
    let has_cut = tx.table_exists(Some(c"main"), c"part_cut")?;
    let entry_date: i64 = tx
        .query_row(
            "SELECT date_ms FROM entries WHERE a=?1 AND id=?2",
            params![account, entry],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(i64::MAX);
    let (pin_a, pin_c) = keep_conversation.unwrap_or(("", ""));
    let scope_expr = if has_scope {
        "EXISTS(SELECT 1 FROM scope_slot s WHERE (s.a,s.id)=(e.a,e.conversation) AND s.scope IN ('@inboxes','@starred'))"
    } else {
        "0"
    };
    let sub_guard = if has_sub {
        "AND NOT EXISTS(SELECT 1 FROM submission s WHERE (s.a,s.local_entry)=(e.a,e.id))"
    } else {
        ""
    };
    let google_guard = if has_google {
        "AND (NOT EXISTS(SELECT 1 FROM google_accounts ga WHERE ga.a=p.a) OR substr(pd.id,1,6)='gpart:')"
    } else {
        ""
    };
    let sql = format!(
        "SELECT p.a, p.entry, e.conversation, e.date_ms,
                (e.a=?3 AND e.conversation=?4) AS pinned,
                {scope_expr} AS kept_scope,
                sum(length(p.original)+coalesce(length(cast(p.readable AS blob)),0)) AS bytes
         FROM parts p
         JOIN entries e ON (e.a,e.id)=(p.a,p.entry)
         WHERE p.original IS NOT NULL
           AND NOT (p.a=?1 AND p.entry=?2)
           AND instr(e.id,':out:')=0
           {sub_guard}
           AND NOT EXISTS(SELECT 1 FROM parts ps WHERE (ps.a,ps.entry)=(p.a,p.entry) AND ps.id='sent-text')
           AND EXISTS(SELECT 1 FROM parts pd WHERE (pd.a,pd.entry)=(p.a,p.entry) AND pd.filename IS NULL AND pd.downloadable=1 {google_guard})
         GROUP BY p.a, p.entry
         HAVING bytes > 0
         ORDER BY pinned ASC, kept_scope ASC, e.unread ASC, e.date_ms ASC, p.a ASC, p.entry ASC"
    );
    let mut remaining = cached;
    let mut victims: Vec<(String, String, String)> = Vec::new();
    {
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query(params![account, entry, pin_a, pin_c])?;
        while let Some(r) = rows.next()? {
            let pinned: bool = r.get(4)?;
            let kept_scope: bool = r.get(5)?;
            let date_ms: i64 = r.get(3)?;
            if pinned {
                // Keep the currently open conversation unless strictly required for a demand write.
                if speculative || remaining.saturating_add(needed) <= limits.budget {
                    break;
                }
            } else if remaining <= goal {
                break;
            }
            if speculative && kept_scope && date_ms >= entry_date {
                // Speculative prefetch never displaces a newer or same-age inbox/starred message.
                continue;
            }
            let bytes = r.get::<_, i64>(6)?.max(0) as usize;
            victims.push((r.get(0)?, r.get(1)?, r.get(2)?));
            remaining = remaining.saturating_sub(bytes);
        }
    }
    if remaining.saturating_add(needed) > limits.budget {
        return Ok(None);
    }
    let mut clear_parts = tx.prepare_cached(
        "UPDATE parts SET original=NULL, readable=NULL WHERE a=?1 AND entry=?2 AND (original IS NOT NULL OR readable IS NOT NULL)",
    )?;
    let mut clear_cut = if has_cut {
        Some(tx.prepare_cached("DELETE FROM part_cut WHERE a=?1 AND entry=?2")?)
    } else {
        None
    };
    let mut clear_warm = if has_warm {
        Some(tx.prepare_cached("DELETE FROM google_warm WHERE a=?1 AND entry=?2")?)
    } else {
        None
    };
    let mut convs = std::collections::BTreeSet::new();
    for (va, ve, vc) in victims {
        clear_parts.execute(params![va, ve])?;
        if let Some(st) = clear_cut.as_mut() {
            st.execute(params![va, ve])?;
        }
        if let Some(st) = clear_warm.as_mut() {
            st.execute(params![va, ve])?;
        }
        convs.insert((va, vc));
    }
    let after: usize = tx.query_row(
        "SELECT bytes FROM body_cache_bytes WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    if after.saturating_add(needed) > limits.budget {
        return Ok(None);
    }
    Ok(Some(convs.into_iter().collect()))
}
pub(super) fn descriptor(tx: &Transaction, a: &str, m: &str, p: &Part) -> Result<()> {
    if p.charset.is_some() || p.cid.is_some() || p.media_type == "text/html" {
        tx.execute(
            "INSERT OR REPLACE INTO mime_descriptor VALUES(?1,?2,?3,?4,?5)",
            params![a, m, p.key, p.charset, p.cid],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::{FailureKind, Fault};
    use inbox_source::{self as s, FetchedPart};

    static NEXT_DIR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    struct TempProfile(std::path::PathBuf);
    impl TempProfile {
        fn new(label: &str) -> Self {
            let n = NEXT_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("inbox-body-test-{label}-{}-{n}", std::process::id()));
            let _gone = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
        fn open(&self) -> Result<Store> {
            std::fs::create_dir_all(&self.0)?;
            let mut store = Store::create(&self.0, None, true)?;
            store.init_credentials()?;
            store.init_google()?;
            store.init_outbox()?;
            store.init_submissions()?;
            store.init_attachments()?;
            store.init_search()?;
            store.enable_projection(0)?;
            Ok(store)
        }
    }
    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tracked_and_actual(store: &Store) -> Result<(usize, usize)> {
        let tracked: usize = store
            .db
            .query_row("SELECT bytes FROM body_cache_bytes WHERE singleton=1", [], |r| r.get(0))?;
        let actual: usize = store
            .db
            .query_row(
                "SELECT coalesce(sum(length(original)+coalesce(length(cast(readable AS blob)),0)),0) FROM parts WHERE original IS NOT NULL",
                [],
                |r| r.get(0),
            )?;
        Ok((tracked, actual))
    }

    fn add_google_account(store: &Store, a: &str) -> Result<()> {
        store.db.execute(
            "INSERT INTO accounts VALUES(?1,?1,'google',?1,'me@example.com',220,'labels',0)",
            params![a],
        )?;
        store.db.execute(
            "INSERT INTO google_accounts VALUES(?1,'client:test',NULL,?2,0)",
            params![a, format!("cred-{a}")],
        )?;
        store.db.execute(
            "INSERT INTO collections VALUES(?1,?2,'Inbox','inbox')",
            params![a, format!("{a}:inbox")],
        )?;
        store.db.execute(
            "INSERT INTO collections VALUES(?1,?2,'All','all')",
            params![a, format!("{a}:all")],
        )?;
        Ok(())
    }

    fn add_gmail_entry(
        store: &mut Store,
        a: &str,
        conv: &str,
        entry: &str,
        date_ms: i64,
        unread: bool,
        in_inbox: bool,
    ) -> Result<()> {
        let box_id = if in_inbox { format!("{a}:inbox") } else { format!("{a}:all") };
        store.ingest(
            a,
            "seed",
            s::ChangePage {
                changes: vec![
                    s::Change::Conversation(s::Conversation {
                        key: conv.into(),
                        title: format!("Title {conv}"),
                        last_ms: date_ms,
                        category: "People".into(),
                        team: false,
                    }),
                    s::Change::Entry(s::Entry {
                        key: entry.into(),
                        conversation: conv.into(),
                        author: s::Actor { name: "Ann".into(), endpoint: Some("ann@example.com".into()) },
                        to: vec![],
                        cc: vec![],
                        date_ms,
                        preview: "preview".into(),
                        unread,
                        starred: false,
                        size_estimate: Some(100),
                        collections: vec![box_id],
                        parts: vec![Part {
                            key: "gmail-complex".into(),
                            media_type: "message/rfc822".into(),
                            filename: None,
                            bytes: 0,
                            size_estimated: false,
                            downloadable: true,
                            charset: None,
                            cid: None,
                        }],
                        quoted: None,
                        invite: None,
                    }),
                ],
                end: s::PageEnd::Complete("done".into()),
            },
        )?;
        Ok(())
    }

    fn gmail_text_part(key: &str, body: &str) -> FetchedPart {
        FetchedPart {
            part: Part {
                key: key.into(),
                media_type: "text/plain".into(),
                filename: None,
                bytes: body.len() as u64,
                size_estimated: false,
                downloadable: true,
                charset: Some("UTF-8".into()),
                cid: None,
            },
            text: Some((body.as_bytes().to_vec(), body.to_owned())),
            binary: None,
        }
    }

    fn is_cached(store: &Store, a: &str, entry: &str) -> Result<bool> {
        Ok(store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM parts WHERE a=?1 AND entry=?2 AND original IS NOT NULL)",
            params![a, entry],
            |r| r.get(0),
        )?)
    }

    #[test]
    fn gmail_manifest_evicts_oldest_non_inbox_and_rehydrates() -> Result<()> {
        let p = TempProfile::new("gmail-evict");
        let mut store = p.open()?;
        add_google_account(&store, "g")?;

        // Each text part stores raw + readable = 2 * len bytes.
        // old_read: 50*2 + 60 (inline CID image) = 160 bytes, plus an uncached PDF attachment.
        add_gmail_entry(&mut store, "g", "c-old-read", "e-old-read", 1_000, false, false)?;
        add_gmail_entry(&mut store, "g", "c-old-unread", "e-old-unread", 2_000, true, false)?;
        add_gmail_entry(&mut store, "g", "c-inbox", "e-inbox", 3_000, false, true)?;
        add_gmail_entry(&mut store, "g", "c-new", "e-new", 4_000, true, true)?;

        let limits = CacheLimits { budget: 400, target: 220 };
        let old_html = format!("<img src=\"cid:img1\">{}", "a".repeat(30)); // 50 bytes -> 100 tracked
        store.google_manifest_with(
            "g",
            "e-old-read",
            vec![
                FetchedPart {
                    part: Part {
                        key: "gpart:0.1".into(),
                        media_type: "text/html".into(),
                        filename: None,
                        bytes: old_html.len() as u64,
                        size_estimated: false,
                        downloadable: true,
                        charset: Some("UTF-8".into()),
                        cid: None,
                    },
                    text: Some((old_html.as_bytes().to_vec(), "x".repeat(50))),
                    binary: None,
                },
                FetchedPart {
                    part: Part {
                        key: "gpart:1".into(),
                        media_type: "image/jpeg".into(),
                        filename: Some("sig.jpg".into()),
                        bytes: 60,
                        size_estimated: false,
                        downloadable: false,
                        charset: None,
                        cid: Some("img1".into()),
                    },
                    text: None,
                    binary: Some(vec![7u8; 60]),
                },
                FetchedPart {
                    part: Part {
                        key: "gpart:2".into(),
                        media_type: "application/pdf".into(),
                        filename: Some("doc.pdf".into()),
                        bytes: 999,
                        size_estimated: false,
                        downloadable: false,
                        charset: None,
                        cid: None,
                    },
                    text: None,
                    binary: None,
                },
            ],
            None,
            None,
            limits,
        )?;
        // 120 bytes each -> total 160 + 120 + 120 = 400 bytes (exact ceiling).
        store.google_manifest_with("g", "e-old-unread", vec![gmail_text_part("gpart:0", &"b".repeat(60))], None, None, limits)?;
        store.google_manifest_with("g", "e-inbox", vec![gmail_text_part("gpart:0", &"c".repeat(60))], None, None, limits)?;
        assert_eq!(tracked_and_actual(&store)?, (400, 400));

        // Hydrating a brand-new arrival (120 bytes) would previously return Err(Invalid("body cache budget exceeded")).
        let evicted = store.google_manifest_with(
            "g",
            "e-new",
            vec![gmail_text_part("gpart:0", &"d".repeat(60))],
            None,
            Some(("g", "c-new")),
            limits,
        )?;
        // Evicts e-old-read (160 -> remaining 240 > target 220), then e-old-unread (120 -> remaining 120 <= target 220).
        assert_eq!(evicted, vec![("g".into(), "c-old-read".into()), ("g".into(), "c-old-unread".into())]);
        assert!(!is_cached(&store, "g", "e-old-read")?);
        assert!(!is_cached(&store, "g", "e-old-unread")?);
        assert!(is_cached(&store, "g", "e-inbox")?);
        assert!(is_cached(&store, "g", "e-new")?);
        // 120 (e-inbox) + 120 (e-new) = 240 bytes.
        assert_eq!(tracked_and_actual(&store)?, (240, 240));

        // Structure rows, attachment filename, and mime_descriptor stayed intact on the evicted entry.
        let part_count: i64 = store.db.query_row("SELECT count(*) FROM parts WHERE a='g' AND entry='e-old-read'", [], |r| r.get(0))?;
        assert_eq!(part_count, 3);
        let has_pdf: bool = store.db.query_row("SELECT EXISTS(SELECT 1 FROM parts WHERE a='g' AND entry='e-old-read' AND filename='doc.pdf')", [], |r| r.get(0))?;
        assert!(has_pdf);
        let has_cid: bool = store.db.query_row("SELECT EXISTS(SELECT 1 FROM mime_descriptor WHERE a='g' AND entry='e-old-read' AND part='gpart:1' AND cid='img1')", [], |r| r.get(0))?;
        assert!(has_cid);
        assert_eq!(store.missing_parts("g", "c-old-read", "e-old-read")?, vec!["gpart:0.1"]);

        // Re-hydrating the evicted Gmail entry works cleanly and restores FTS indexing via search_dirty.
        store.index_some()?;
        store.google_manifest_with(
            "g",
            "e-old-read",
            vec![gmail_text_part("gpart:0.1", "restored_unique_token_xyz")],
            None,
            Some(("g", "c-old-read")),
            limits,
        )?;
        assert!(is_cached(&store, "g", "e-old-read")?);
        store.index_some()?;
        let fts_hits: i64 = store.db.query_row(
            "SELECT count(*) FROM mail_fts WHERE mail_fts MATCH 'restored_unique_token_xyz'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(fts_hits, 1);

        // Duplicate google_manifest on an already-cached Gmail entry is still refused.
        let dup = store.google_manifest_with(
            "g",
            "e-old-read",
            vec![gmail_text_part("gpart:0.1", "again")],
            None,
            None,
            limits,
        );
        assert!(matches!(dup, Err(Error::Invalid("manifest already resolved or entry gone"))));
        let (t, a) = tracked_and_actual(&store)?;
        assert_eq!(t, a);
        Ok(())
    }

    #[test]
    fn gmail_speculative_warm_normalizes_hint_and_avoids_thrashing() -> Result<()> {
        let p = TempProfile::new("gmail-warm");
        let mut store = p.open()?;
        add_google_account(&store, "g")?;

        add_gmail_entry(&mut store, "g", "c-arch", "e-arch", 1_000, false, false)?;
        add_gmail_entry(&mut store, "g", "c-in-old", "e-in-old", 2_000, true, true)?;
        add_gmail_entry(&mut store, "g", "c-in-new", "e-in-new", 3_000, true, true)?;

        let limits = CacheLimits { budget: 250, target: 150 };
        store.google_manifest_with("g", "e-arch", vec![gmail_text_part("gpart:0", &"a".repeat(60))], None, None, limits)?;
        store.google_manifest_with("g", "e-in-new", vec![gmail_text_part("gpart:0", &"n".repeat(60))], None, None, limits)?;
        assert_eq!(tracked_and_actual(&store)?, (240, 240));

        // Exceeding the per-account speculative cap must fail without evicting profile cache rows.
        let too_much_warm = store.google_manifest_with(
            "g",
            "e-in-old",
            vec![gmail_text_part("gpart:0", &"o".repeat(60))],
            Some(("c-in-old", "gpart:0", 100)),
            None,
            limits,
        );
        assert!(matches!(too_much_warm, Err(Error::Invalid("speculative byte cap"))));
        assert!(is_cached(&store, "g", "e-arch")?);

        // With room in the warm cap, speculative write evicts archived e-arch and normalizes hint.
        let evicted = store.google_manifest_with(
            "g",
            "e-in-old",
            vec![gmail_text_part("gpart:0", &"o".repeat(60))],
            Some(("c-in-old", "gpart:0", 500)),
            None,
            limits,
        )?;
        assert_eq!(evicted, vec![("g".into(), "c-arch".into())]);
        let hint: String = store.db.query_row("SELECT hint FROM google_warm WHERE a='g' AND entry='e-in-old'", [], |r| r.get(0))?;
        assert_eq!(hint, "gmail-complex");
        store.trim_google_warm("g", &[])?;
        let trimmed_id: String = store.db.query_row("SELECT id FROM parts WHERE a='g' AND entry='e-in-old'", [], |r| r.get(0))?;
        assert_eq!(trimmed_id, "gmail-complex");

        // Now fill cache purely with newer inbox mail: speculative warm of an older inbox entry must refuse rather than evict newer inbox mail.
        add_gmail_entry(&mut store, "g", "c-in-newer", "e-in-newer", 4_000, true, true)?;
        store.google_manifest_with("g", "e-in-newer", vec![gmail_text_part("gpart:0", &"m".repeat(60))], None, None, limits)?;
        assert_eq!(tracked_and_actual(&store)?, (240, 240));
        let thrash = store.google_manifest_with(
            "g",
            "e-in-old",
            vec![gmail_text_part("gpart:0", &"o".repeat(60))],
            Some(("c-in-old", "gmail-complex", 500)),
            None,
            limits,
        );
        assert!(matches!(thrash, Err(Error::Invalid("body cache budget exceeded"))));
        assert!(is_cached(&store, "g", "e-in-new")?);
        assert!(is_cached(&store, "g", "e-in-newer")?);
        Ok(())
    }

    /// The server's copy of a long draft is all there is of the words not kept here.
    #[test]
    fn a_server_draft_kept_as_its_start_is_never_continued() -> Result<()> {
        let p = TempProfile::new("cut-draft");
        let mut store = p.open()?;
        store.db.execute("INSERT INTO accounts VALUES('im','im','imap','im','im@example.com',180,'folders',1)", [])?;
        store.db.execute("INSERT INTO imap_accounts(a,host,port,tls,username,credential,fixture_file,server_caps) VALUES('im','imap.example.com',993,'implicit','im','cred-im',0,'')", [])?;
        store.db.execute("INSERT INTO collections VALUES('im','im:drafts','Drafts','drafts')", [])?;
        let part = "1:text/plain::UTF-8";
        store.ingest(
            "im",
            "seed",
            s::ChangePage {
                changes: vec![
                    s::Change::Conversation(s::Conversation { key: "dc".into(), title: "Minutes".into(), last_ms: 1_000, category: "People".into(), team: false }),
                    s::Change::Entry(s::Entry {
                        key: "de".into(),
                        conversation: "dc".into(),
                        author: s::Actor { name: "Me".into(), endpoint: Some("im@example.com".into()) },
                        to: vec![],
                        cc: vec![],
                        date_ms: 1_000,
                        preview: "p".into(),
                        unread: false,
                        starred: false,
                        size_estimate: Some(60),
                        collections: vec!["im:drafts".into()],
                        parts: vec![Part { key: part.into(), media_type: "text/plain".into(), filename: None, bytes: 900_000, size_estimated: false, downloadable: true, charset: Some("UTF-8".into()), cid: None }],
                        quoted: None,
                        invite: None,
                    }),
                ],
                end: s::PageEnd::Complete("done".into()),
            },
        )?;
        store.cache_message_parts("im", "de", None, vec![(part.into(), b"Its start".to_vec(), Some("Its start".into()))], None, false)?;
        store.mark_cut("im", "de", &[part.into()])?;
        assert!(matches!(store.provider_draft("im", "de"), Err(Error::Invalid("draft kept in part"))));
        // The text is never kept without its mark: where that can't be written, neither is.
        store.db.execute_batch("UPDATE parts SET original=NULL,readable=NULL; DELETE FROM part_cut; CREATE TRIGGER full BEFORE INSERT ON part_cut BEGIN SELECT RAISE(ABORT,'disk full'); END;")?;
        assert!(store.cache_message_parts_cut("im", "de", None, vec![(part.into(), b"Its start".to_vec(), Some("Its start".into()))], None, false, &[part.into()]).is_err());
        assert!(matches!(store.provider_draft("im", "de"), Err(Error::Invalid("hydrate original first"))), "a beginning passes for the whole");
        store.db.execute_batch("DROP TRIGGER full")?;
        store.cache_message_parts_cut("im", "de", None, vec![(part.into(), b"Its start".to_vec(), Some("Its start".into()))], None, false, &[part.into()])?;
        assert!(matches!(store.provider_draft("im", "de"), Err(Error::Invalid("draft kept in part"))));
        // Kept whole, it's continued as ever.
        store.db.execute("DELETE FROM part_cut", [])?;
        assert_eq!(store.provider_draft("im", "de")?.fields.body, "Its start");
        Ok(())
    }

    #[test]
    fn imap_cache_message_parts_evicts_and_rehydrates() -> Result<()> {
        let p = TempProfile::new("imap-evict");
        let mut store = p.open()?;
        store.db.execute("INSERT INTO accounts VALUES('im','im','imap','im','im@example.com',180,'folders',1)", [])?;
        store.db.execute(
            "INSERT INTO imap_accounts(a,host,port,tls,username,credential,fixture_file,server_caps) VALUES('im','imap.example.com',993,'implicit','im','cred-im',0,'')",
            [],
        )?;
        store.db.execute("INSERT INTO collections VALUES('im','im:inbox','Inbox','inbox')", [])?;
        store.db.execute("INSERT INTO collections VALUES('im','im:arch','Archive','archive')", [])?;
        for (conv, entry, date_ms, box_id) in [
            ("ic1", "ie1", 1_000i64, "im:arch"),
            ("ic2", "ie2", 2_000i64, "im:inbox"),
        ] {
            store.ingest(
                "im",
                "seed",
                s::ChangePage {
                    changes: vec![
                        s::Change::Conversation(s::Conversation { key: conv.into(), title: conv.into(), last_ms: date_ms, category: "People".into(), team: false }),
                        s::Change::Entry(s::Entry {
                            key: entry.into(),
                            conversation: conv.into(),
                            author: s::Actor { name: "Bo".into(), endpoint: Some("bo@example.com".into()) },
                            to: vec![],
                            cc: vec![],
                            date_ms,
                            preview: "p".into(),
                            unread: false,
                            starred: false,
                            size_estimate: Some(60),
                            collections: vec![box_id.into()],
                            parts: vec![
                                Part { key: "1:text/html::UTF-8".into(), media_type: "text/html".into(), filename: None, bytes: 50, size_estimated: false, downloadable: true, charset: Some("UTF-8".into()), cid: None },
                                Part { key: "2:image/png".into(), media_type: "image/png".into(), filename: Some("pic.png".into()), bytes: 40, size_estimated: false, downloadable: false, charset: None, cid: Some("pic".into()) },
                            ],
                            quoted: None,
                            invite: None,
                        }),
                    ],
                    end: s::PageEnd::Complete("done".into()),
                },
            )?;
        }
        let limits = CacheLimits { budget: 200, target: 100 };
        let body1 = "h".repeat(50);
        assert!(store.cache_message_parts_with(
            "im",
            "ie1",
            None,
            vec![
                ("1:text/html::UTF-8".into(), body1.as_bytes().to_vec(), Some(body1.clone())),
                ("2:image/png".into(), vec![9u8; 40], None),
            ],
            None,
            false,
            &[],
            limits,
        )?.is_some());
        store.mark_cut("im", "ie1", &["1:text/html::UTF-8".into()])?;
        assert_eq!(tracked_and_actual(&store)?, (140, 140));

        // Caching ie2 (100 bytes) exceeds 200 -> evicts ie1, clears part_cut, preserves mime_descriptor.
        let evicted = store.cache_message_parts_with(
            "im",
            "ie2",
            None,
            vec![("1:text/html::UTF-8".into(), body1.as_bytes().to_vec(), Some(body1.clone()))],
            Some(("im", "ic2")),
            false,
            &[],
            limits,
        )?.ok_or(Error::Invalid("expected eviction of ie1"))?;
        assert_eq!(evicted, vec![("im".into(), "ic1".into())]);
        assert!(!is_cached(&store, "im", "ie1")?);
        assert!(is_cached(&store, "im", "ie2")?);
        let cut_left: i64 = store.db.query_row("SELECT count(*) FROM part_cut WHERE a='im' AND entry='ie1'", [], |r| r.get(0))?;
        assert_eq!(cut_left, 0);
        assert_eq!(store.inline_candidates("im", "ie1")?.len(), 1);
        assert_eq!(tracked_and_actual(&store)?, (100, 100));

        // Re-hydrating ie1 works cleanly.
        let evicted2 = store.cache_message_parts_with(
            "im",
            "ie1",
            None,
            vec![
                ("1:text/html::UTF-8".into(), body1.as_bytes().to_vec(), Some(body1)),
                ("2:image/png".into(), vec![9u8; 40], None),
            ],
            Some(("im", "ic1")),
            false,
            &[],
            limits,
        )?.ok_or(Error::Invalid("expected eviction of ie2"))?;
        assert_eq!(evicted2, vec![("im".into(), "ic2".into())]);
        assert!(is_cached(&store, "im", "ie1")?);
        assert_eq!(tracked_and_actual(&store)?, (140, 140));
        Ok(())
    }

    #[test]
    fn protects_pinned_and_local_sent_and_maps_faults() -> Result<()> {
        let p = TempProfile::new("pin-fault");
        let mut store = p.open()?;
        add_google_account(&store, "g")?;

        add_gmail_entry(&mut store, "g", "c-pin", "e-pin", 1_000, false, false)?;
        add_gmail_entry(&mut store, "g", "c-other", "e-other", 2_000, false, false)?;
        add_gmail_entry(&mut store, "g", "c-new", "e-new", 3_000, false, true)?;
        let limits = CacheLimits { budget: 260, target: 120 };
        store.google_manifest_with("g", "e-pin", vec![gmail_text_part("gpart:0", &"p".repeat(60))], None, None, limits)?;
        store.google_manifest_with("g", "e-other", vec![gmail_text_part("gpart:0", &"o".repeat(60))], None, None, limits)?;
        assert_eq!(tracked_and_actual(&store)?, (240, 240));

        // e-pin is older than e-other, yet pinned -> e-other is evicted instead of e-pin.
        let evicted = store.google_manifest_with(
            "g",
            "e-new",
            vec![gmail_text_part("gpart:0", &"n".repeat(60))],
            None,
            Some(("g", "c-pin")),
            limits,
        )?;
        assert_eq!(evicted, vec![("g".into(), "c-other".into())]);
        assert!(is_cached(&store, "g", "e-pin")?);
        assert!(!is_cached(&store, "g", "e-other")?);

        // If the pinned conversation itself is all that remains, a demand write evicts only
        // enough of it to fit rather than failing the open.
        add_gmail_entry(&mut store, "g", "c-pin", "e-pin-2", 4_000, false, false)?;
        let evicted_last = store.google_manifest_with(
            "g",
            "e-pin-2",
            vec![gmail_text_part("gpart:0", &"q".repeat(120))], // 240 bytes -> must evict both e-new (120) and e-pin (120)
            None,
            Some(("g", "c-pin")),
            limits,
        )?;
        assert_eq!(evicted_last, vec![("g".into(), "c-new".into()), ("g".into(), "c-pin".into())]);
        assert!(!is_cached(&store, "g", "e-pin")?);
        assert!(!is_cached(&store, "g", "e-new")?);
        assert!(is_cached(&store, "g", "e-pin-2")?);
        assert_eq!(tracked_and_actual(&store)?, (240, 240));

        // Local sent-text copy is never evicted; when un-evictable bytes fill budget, returns Err mapped to Fault::Storage without mutating anything.
        let p2 = TempProfile::new("local-sent");
        let mut s2 = p2.open()?;
        add_google_account(&s2, "g")?;
        s2.db.execute("INSERT INTO conversations(a,id,title,last_ms,category,team) VALUES('g','c-out','Out',100,'People',0)", [])?;
        s2.db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred,size_estimate) VALUES('g','g:out:1','c-out','Me','me@example.com',100,'hi',0,0,100)", [])?;
        s2.db.execute("INSERT INTO parts VALUES('g','g:out:1','sent-text','text/plain',NULL,100,1,?1,?2)", params![vec![b's'; 100], "s".repeat(100)])?;
        add_gmail_entry(&mut s2, "g", "c-in", "e-in", 200, true, true)?;
        let Err(err) = s2.google_manifest_with(
            "g",
            "e-in",
            vec![gmail_text_part("gpart:0", &"x".repeat(40))],
            None,
            None,
            CacheLimits { budget: 220, target: 100 },
        ) else {
            return Err(Error::Invalid("expected budget error"));
        };
        assert!(matches!(err, Error::Invalid("body cache budget exceeded")));
        assert_eq!(Fault::from(err), Fault::Storage);
        assert!(is_cached(&s2, "g", "g:out:1")?);

        // Oversized single message maps to Provider(responseLimit), not Fault::Invalid.
        let big = Fault::from(Error::Invalid("body exceeds message limit"));
        assert!(matches!(big, Fault::Provider(pf) if pf.kind == FailureKind::Limit && pf.reason == "responseLimit"));
        Ok(())
    }

    #[test]
    fn html_bundle_keeps_attached_png_and_skips_text_called_a_picture() -> Result<()> {
        let p = TempProfile::new("bundle-pictures");
        let mut store = p.open()?;
        add_google_account(&store, "g")?;
        add_gmail_entry(&mut store, "g", "c-pic", "e-pic", 1_000, false, false)?;
        let html = b"<p><img src=\"cid:logo\"><img src=\"cid:note\"></p>";
        let png = [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".as_slice(), &16u32.to_be_bytes(), &16u32.to_be_bytes()].concat();
        let parts = vec![
            Part { key: "gpart:0".into(), media_type: "text/html".into(), filename: None, bytes: html.len() as u64, size_estimated: false, downloadable: true, charset: Some("UTF-8".into()), cid: None },
            Part { key: "gpart:1".into(), media_type: "image/png".into(), filename: Some("logo.png".into()), bytes: png.len() as u64, size_estimated: false, downloadable: true, charset: None, cid: Some("logo".into()) },
            Part { key: "gpart:2".into(), media_type: "image/png".into(), filename: Some("note.txt".into()), bytes: 11, size_estimated: false, downloadable: true, charset: None, cid: Some("note".into()) },
        ];
        store.cache_message_parts(
            "g",
            "e-pic",
            Some(parts),
            vec![
                ("gpart:0".into(), html.to_vec(), Some(String::from_utf8_lossy(html).into_owned())),
                ("gpart:1".into(), png.clone(), None),
                ("gpart:2".into(), b"plain words".to_vec(), None),
            ],
            None,
            false,
        )?;
        let bundle = store.html_bundle("g", "c-pic", "e-pic", true)?.ok_or(Error::Invalid("missing bundle"))?;
        assert_eq!(bundle.inline_images.len(), 1);
        assert_eq!(bundle.inline_images[0].content_id, "logo");
        assert_eq!(bundle.inline_images[0].bytes, png);
        Ok(())
    }

    #[test]
    fn html_bundle_keeps_phone_photo_and_skips_oversized_raster() -> Result<()> {
        let p = TempProfile::new("bundle-phone-photo");
        let mut store = p.open()?;
        add_google_account(&store, "g")?;
        add_gmail_entry(&mut store, "g", "c-photo", "e-photo", 1_000, false, false)?;
        let html = b"<p><img src=\"cid:phone\"><img src=\"cid:huge\"></p>";
        let header = |w: u32, h: u32| [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".as_slice(), &w.to_be_bytes(), &h.to_be_bytes()].concat();
        let phone = header(5712, 4284);
        let huge = header(9000, 9000);
        let parts = vec![
            Part { key: "gpart:0".into(), media_type: "text/html".into(), filename: None, bytes: html.len() as u64, size_estimated: false, downloadable: true, charset: Some("UTF-8".into()), cid: None },
            Part { key: "gpart:1".into(), media_type: "image/png".into(), filename: Some("phone.png".into()), bytes: phone.len() as u64, size_estimated: false, downloadable: true, charset: None, cid: Some("phone".into()) },
            Part { key: "gpart:2".into(), media_type: "image/png".into(), filename: Some("huge.png".into()), bytes: huge.len() as u64, size_estimated: false, downloadable: true, charset: None, cid: Some("huge".into()) },
        ];
        store.cache_message_parts(
            "g",
            "e-photo",
            Some(parts),
            vec![
                ("gpart:0".into(), html.to_vec(), Some(String::from_utf8_lossy(html).into_owned())),
                ("gpart:1".into(), phone.clone(), None),
                ("gpart:2".into(), huge, None),
            ],
            None,
            false,
        )?;
        let bundle = store.html_bundle("g", "c-photo", "e-photo", true)?.ok_or(Error::Invalid("missing bundle"))?;
        assert_eq!(bundle.inline_images.len(), 1);
        assert_eq!(bundle.inline_images[0].content_id, "phone");
        assert_eq!(bundle.inline_images[0].bytes, phone);
        Ok(())
    }
}
