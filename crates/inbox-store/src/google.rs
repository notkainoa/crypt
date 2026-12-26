use crate::{Error, Result, Store};
use inbox_source::{self as s, FetchedPart};
use rusqlite::{OptionalExtension, params};
pub use inbox_api::mail::PartMeta;

/// The same Google account: case aside, and for gmail.com and googlemail.com dots and a
/// +tag in the name aside (Google ignores them there).
pub fn same_google_address(a: &str, b: &str) -> bool {
    let norm = |v: &str| -> String {
        let v = v.trim().to_ascii_lowercase();
        match v.rsplit_once('@') {
            Some((local, "gmail.com" | "googlemail.com")) => {
                let name = local.split('+').next().unwrap_or(local).replace('.', "");
                format!("{name}@gmail.com")
            }
            _ => v,
        }
    };
    norm(a) == norm(b)
}

/// needs_auth's codes: 0 fine, 1 sign in again, then the client refusals.
/// Round 12: "grantEnded" (Google's invalid_grant on a refresh: the grant expired or was
/// revoked) added last; an older build reads its code as sign-in needed, no reason.
const SIGN_IN_REASONS: &[Option<&str>] = &[None, None, Some("clientInvalid"), Some("clientDeleted"), Some("clientDisabled"), Some("clientNotFound"), Some("clientRemoved"), Some("grantEnded")];
#[derive(Clone)]
pub struct GoogleAccount {
    pub modify: bool,
    pub writes_enabled: bool,
    pub id: String,
    pub name: String,
    pub email: String,
    pub config: String,
    pub base: Option<String>,
    pub credential: String,
    pub needs_auth: bool,
    /// Why (round 8): the person's own client refused ("clientInvalid", "clientDeleted"…).
    pub sign_in_reason: Option<&'static str>,
    pub not_before: u64,
}
impl Store {
    pub fn init_google(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS google_accounts(a TEXT PRIMARY KEY REFERENCES accounts,config_path TEXT NOT NULL,api_base TEXT,credential TEXT NOT NULL UNIQUE,needs_auth INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE IF NOT EXISTS google_replica_migration(name TEXT PRIMARY KEY);
    CREATE TABLE IF NOT EXISTS send_as(a TEXT REFERENCES google_accounts ON DELETE CASCADE,address TEXT COLLATE NOCASE,name TEXT,preferred INTEGER,verified INTEGER,PRIMARY KEY(a,address));
    CREATE TABLE IF NOT EXISTS send_as_signature(a TEXT REFERENCES google_accounts ON DELETE CASCADE,address TEXT COLLATE NOCASE,html TEXT NOT NULL,PRIMARY KEY(a,address));
    CREATE TABLE IF NOT EXISTS send_as_refresh(a TEXT PRIMARY KEY REFERENCES google_accounts ON DELETE CASCADE,at_ms INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS retired_google_label(a TEXT,id TEXT,PRIMARY KEY(a,id),FOREIGN KEY(a,id) REFERENCES collections(a,id) ON DELETE CASCADE);
    CREATE TABLE IF NOT EXISTS modify_grant(a TEXT PRIMARY KEY REFERENCES google_accounts ON DELETE CASCADE,enabled INTEGER NOT NULL DEFAULT 0);CREATE TABLE IF NOT EXISTS google_budget(a TEXT PRIMARY KEY REFERENCES google_accounts ON DELETE CASCADE,until_ms INTEGER,units INTEGER NOT NULL CHECK(units BETWEEN 0 AND 100),full_ms INTEGER);
    CREATE TABLE IF NOT EXISTS google_cooldown(a TEXT PRIMARY KEY REFERENCES google_accounts ON DELETE CASCADE,until_s INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS google_warm_skip(a TEXT,entry TEXT,thread TEXT NOT NULL,cap INTEGER NOT NULL,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE);
    CREATE TABLE IF NOT EXISTS google_warm(a TEXT,entry TEXT,thread TEXT NOT NULL,hint TEXT NOT NULL,bytes INTEGER NOT NULL,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE);
    CREATE TABLE IF NOT EXISTS google_seen(a TEXT NOT NULL,entry TEXT NOT NULL,generation TEXT NOT NULL,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE);")?;
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('modify_grant') WHERE name='enabled')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            let tx = self.db.unchecked_transaction()?;
            tx.execute_batch("ALTER TABLE modify_grant ADD COLUMN enabled INTEGER NOT NULL DEFAULT 0; UPDATE modify_grant SET enabled=(SELECT fixture FROM profile)")?;
            tx.commit()?;
        }
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('google_budget') WHERE name='full_ms')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            self.db
                .execute_batch("ALTER TABLE google_budget ADD COLUMN full_ms INTEGER")?;
        }
        self.repair_gmail_snippets()
    }
    fn repair_gmail_snippets(&self) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "INSERT OR IGNORE INTO google_replica_migration VALUES('decode-snippets-v1')",
            [],
        )? == 0
        {
            return Ok(());
        }
        let mut last = 0;
        loop {
            let rows=tx.prepare("SELECT row_id,preview FROM entries WHERE row_id>?1 AND a IN(SELECT a FROM google_accounts) AND id NOT LIKE '%:out:%' AND instr(preview,'&')>0 ORDER BY row_id LIMIT 256")?.query_map([last],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            if rows.is_empty() {
                break;
            }
            for (id, text) in rows {
                last = id;
                let fixed = inbox_mail::gmail_snippet(&text);
                if fixed != text {
                    tx.execute(
                        "UPDATE entries SET preview=?2 WHERE row_id=?1",
                        params![id, fixed],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
    // The read-only CLI may inspect an existing replica before its next writer migrates it.
    fn grant_columns(&self) -> Result<(&'static str, &'static str)> {
        let cols: u32 = self.db.query_row(
            "SELECT count(*) FROM pragma_table_info('modify_grant')",
            [],
            |r| r.get(0),
        )?;
        let granted = "EXISTS(SELECT 1 FROM modify_grant g WHERE g.a=google_accounts.a)";
        Ok(match cols {
            0 => ("0", "0"),
            1 => (
                granted,
                "EXISTS(SELECT 1 FROM modify_grant g WHERE g.a=google_accounts.a AND (SELECT fixture FROM profile))",
            ),
            _ => (
                granted,
                "EXISTS(SELECT 1 FROM modify_grant g WHERE g.a=google_accounts.a AND g.enabled)",
            ),
        })
    }
    pub(super) fn google_writes_enabled(&self, a: &str) -> Result<bool> {
        let (_, enabled) = self.grant_columns()?;
        Ok(self.db.query_row(
            &format!("SELECT {enabled} FROM google_accounts WHERE a=?1"),
            [a],
            |r| r.get(0),
        )?)
    }
    pub fn google_accounts(&self) -> Result<Vec<GoogleAccount>> {
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='google_accounts')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(vec![]);
        }
        let (granted, enabled) = self.grant_columns()?;
        Ok(self.db.prepare(&format!("SELECT a,name,endpoint,config_path,api_base,credential,needs_auth,coalesce((SELECT until_s FROM google_cooldown r WHERE r.a=google_accounts.a),0),{granted},{enabled} FROM google_accounts JOIN accounts ON id=a ORDER BY a"))?
       .query_map([],|r|Ok(GoogleAccount{id:r.get(0)?,name:r.get(1)?,email:r.get(2)?,config:r.get(3)?,base:r.get(4)?,credential:r.get(5)?,needs_auth:r.get::<_,i64>(6)?!=0,sign_in_reason:SIGN_IN_REASONS.get(r.get::<_,i64>(6)?.clamp(0,64) as usize).copied().flatten(),not_before:r.get(7)?,modify:r.get(8)?,writes_enabled:r.get(9)?}))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn save_google(
        &mut self,
        c: &GoogleAccount,
        d: &s::Discovery,
        old: Option<&str>,
        aliases: &[s::SendAs],
        now: i64,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        let attach = old.is_none() && Self::unsigned_catalog(&tx, &c.id)?.is_some_and(|copy| {
            copy.kind == "google" && copy.endpoint.as_deref().is_some_and(|address| {
                !address.trim().is_empty() && same_google_address(address, &c.email)
            })
        });
        if let Some(old) = old {
            let before: Option<String> = tx.query_row("SELECT config_path FROM google_accounts WHERE a=?1", [&c.id], |r| r.get(0)).optional()?;
            let n=tx.execute("UPDATE google_accounts SET config_path=?2,credential=?3,needs_auth=0 WHERE a=?1 AND credential=?4",params![c.id,c.config,c.credential,old])?;
            if n != 1 {
                return Err(Error::Invalid("account changed during sign-in"));
            }
            if before.as_deref().is_some_and(|b| b != c.config) {
                // Round 10: another client. The previous client's sign-in is kept, not removed:
                // the person may revoke it at Google, or keep it to go back to an older build.
                // One kept at a time: an older one is removed at the next start.
                tx.execute("INSERT OR IGNORE INTO pending_credential SELECT credential,host,(SELECT fixture FROM profile) FROM google_revoke_offer WHERE a=?1", [&c.id])?;
                tx.execute(
                    "INSERT OR REPLACE INTO google_revoke_offer SELECT ?1,?2,host,?3,?4 FROM pending_credential WHERE handle=?5",
                    params![c.id, old, before.unwrap_or_default(), now, c.credential],
                )?;
            } else {
                tx.execute(
                    "INSERT INTO pending_credential SELECT ?1,host,fixture_file FROM pending_credential WHERE handle=?2",
                    params![old,c.credential],
                )?;
            }
        } else {
            if !attach {
                tx.execute(
                    "INSERT INTO accounts VALUES(?1,?2,'google',?2,?3,220,'labels',0)",
                    params![c.id, c.name, c.email],
                )?;
            }
            tx.execute(
                "INSERT INTO google_accounts VALUES(?1,?2,?3,?4,0)",
                params![c.id, c.config, c.base, c.credential],
            )?;
        }
        if c.modify {
            tx.execute("INSERT INTO modify_grant(a,enabled) VALUES(?1,1) ON CONFLICT(a) DO UPDATE SET enabled=1", [&c.id])?;
        } else {
            if old.is_some() {
                cancel_pending_google_writes(&tx, &c.id)?;
            }
            tx.execute("DELETE FROM modify_grant WHERE a=?1", [&c.id])?;
        }
        replace_aliases(&tx, &c.id, aliases, now)?;
        if !attach {
            super::register_collections(&tx, d)?;
            catalog_labels(&tx, d)?;
        }
        tx.execute(
            "DELETE FROM pending_credential WHERE handle=?1",
            [&c.credential],
        )?;
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn disable_google_writes(&mut self, a: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("UPDATE modify_grant SET enabled=0 WHERE a=?1", [a])?;
        cancel_pending_google_writes(&tx, a)?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// NULL expiry marks an active transport. If its process dies, the next exclusive owner
    /// assumes a full window, rather than issuing a second burst against the same account.
    pub fn claim_google_budget(&mut self, a: &str) -> Result<(Option<u64>, u32, Option<u64>)> {
        let tx = self.db.transaction()?;
        let old = tx
            .query_row(
                "SELECT until_ms,units,full_ms FROM google_budget WHERE a=?1",
                [a],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .unwrap_or((Some(0), 0, Some(0)));
        tx.execute("INSERT INTO google_budget VALUES(?1,NULL,100,NULL) ON CONFLICT(a) DO UPDATE SET until_ms=NULL,units=100,full_ms=NULL",[a])?;
        tx.commit()?;
        Ok(old)
    }
    pub fn release_google_budget(
        &self,
        a: &str,
        until_ms: u64,
        units: u32,
        full_ms: u64,
    ) -> Result<()> {
        self.db.execute("INSERT INTO google_budget VALUES(?1,?2,?3,?4) ON CONFLICT(a) DO UPDATE SET until_ms=excluded.until_ms,units=excluded.units,full_ms=excluded.full_ms",params![a,until_ms,units,full_ms])?;
        Ok(())
    }
    pub fn google_cooldown(&self, a: &str, until: u64) -> Result<()> {
        self.db.execute("INSERT INTO google_cooldown VALUES(?1,?2) ON CONFLICT(a) DO UPDATE SET until_s=max(until_s,excluded.until_s)",params![a,until])?;
        Ok(())
    }
    /// Sign-in needed, with why when the person's own client refused (kept in needs_auth as a
    /// code above 1; builds before round 8 read any non-zero as needed).
    pub fn require_google_signin(&self, a: &str, reason: Option<&str>) -> Result<()> {
        let code = reason.and_then(|r| SIGN_IN_REASONS.iter().position(|v| *v == Some(r))).unwrap_or(1) as i64;
        self.db.execute("UPDATE google_accounts SET needs_auth=?2 WHERE a=?1", params![a, code])?;
        Ok(())
    }
    pub fn remove_google(&mut self, a: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        // A previous client's sign-in kept for revoking (round 10) goes with the account.
        tx.execute("INSERT OR IGNORE INTO pending_credential SELECT credential,host,(SELECT fixture FROM profile) FROM google_revoke_offer WHERE a=?1", [a])?;
        if tx.execute("DELETE FROM google_accounts WHERE a=?1", [a])? != 1 {
            return Err(Error::Invalid("unknown Google account"));
        }
        for t in [
            "patches",
            "ops",
            "conversations",
            "collections",
            "checkpoints",
        ] {
            tx.execute(&format!("DELETE FROM {t} WHERE a=?1"), [a])?;
        }
        tx.execute("DELETE FROM accounts WHERE id=?1", [a])?;
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn google_known(&self, a: &str) -> Result<Vec<s::ReplicaEntry>> {
        let base = "SELECT e.id,e.unread,e.starred,s.generation,e.size_estimate,e.date_ms,l.h,e.row_id FROM entries e LEFT JOIN google_seen s ON (s.a,s.entry)=(e.a,e.id) LEFT JOIN label_seen l ON (l.a,l.entry)=(e.a,e.id) WHERE e.a=?1 AND e.id NOT LIKE '%:out:%'";
        let ordered;
        let query = if self.has_imports()? {
            ordered = base.replace("l.h,e.row_id","l.h,coalesce((SELECT ordinal FROM peer_entry_order WHERE (a,entry)=(e.a,e.id)),e.row_id)");
            &ordered
        } else { base };
        let mut known=self.db.prepare(query)?
        .query_map([a],|r|{let id=r.get::<_,String>(0)?;Ok((id.clone(),s::ReplicaEntry{id,unread:r.get(1)?,starred:r.get(2)?,generation:r.get(3)?,size_estimate:r.get(4)?,row:r.get(7)?,date_ms:r.get(5)?,at:r.get::<_,Option<i64>>(6)?.map_or(0,|h|h.max(0) as u64),boxes:vec![]}))})?.collect::<rusqlite::Result<std::collections::BTreeMap<_,_>>>()?;
        for p in self
            .db
            .prepare("SELECT entry,box FROM memberships WHERE a=?1 ORDER BY entry,box")?
            .query_map([a], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
        {
            let (k, b) = p?;
            if let Some(e) = known.get_mut(&k) {
                e.boxes.push(b);
            }
        }
        Ok(known.into_values().collect())
    }
    /// Resolve a batch with primary-key lookups (the conversations key is account, id).
    pub fn thread_owners(&self, ids: &[String]) -> Result<std::collections::BTreeMap<String, String>> {
        let ids = serde_json::to_string(ids).map_err(|_| Error::Invalid("conversation ids"))?;
        Ok(self.db.prepare_cached(
            "SELECT c.id,c.a FROM accounts a CROSS JOIN json_each(?1) k
             CROSS JOIN conversations c ON (c.a,c.id)=(a.id,k.value)"
        )?.query_map([ids], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn thread_owner(&self, id: &str) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT a FROM conversations WHERE id=?1", [id], |r| {
                r.get(0)
            })?)
    }
    pub fn conversation_title(&self, a: &str, c: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT title FROM conversations WHERE a=?1 AND id=?2", [a, c], |r| r.get(0)).optional()?)
    }
    pub fn entry_date(&self, a: &str, e: &str) -> Result<Option<i64>> {
        Ok(self.db.query_row("SELECT date_ms FROM entries WHERE a=?1 AND id=?2", [a, e], |r| r.get(0)).optional()?)
    }
    pub fn member_ids(&self, a: &str, c: &str) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT id FROM entries WHERE a=?1 AND conversation=?2 ORDER BY date_ms,id")?
            .query_map([a, c], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// A conversation's messages in order, without one's own drafts: what was sent and received
    /// (every message where it's only drafts).
    pub fn letter_ids(&self, a: &str, c: &str) -> Result<Vec<String>> {
        let is_draft = crate::projection::draft("e");
        let ids: Vec<String> = self
            .db
            .prepare(&format!("SELECT e.id FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND NOT {is_draft} ORDER BY e.date_ms,e.id"))?
            .query_map([a, c], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if ids.is_empty() { self.member_ids(a, c) } else { Ok(ids) }
    }
    /// A conversation's subject, how many messages were sent and received in it, and the last `limit` of
    /// those. What the person wrote and hasn't sent is no mail, nor is what is in Trash or Spam: whatever
    /// is sorted, or goes to an AI, is read from here. (Scheduled and held mail is in the outbox, never
    /// among the messages.) Where all of it was put away, what others wrote is still read: the person is
    /// looking at it there. Not their own words, which may be a draft they threw away. None of a
    /// conversation of nothing else.
    pub fn mail_page_tail(&self, a: &str, c: &str, limit: usize) -> Result<(String, usize, Vec<inbox_api::mail::Header>)> {
        let own = self.own_addresses(a)?;
        let (unsent, put_away) = (crate::projection::unsent(&self.db, "e")?, crate::projection::put_away(&self.db, "e")?);
        // Each message: whether it was sent or received, was put away, and is the person's own.
        let all: Vec<(String, bool, bool, bool)> = self
            .db
            .prepare_cached(&format!("SELECT e.id,NOT {unsent},{put_away},coalesce(e.author,''),coalesce(e.endpoint,'') FROM entries e WHERE e.a=?1 AND e.conversation=?2"))?
            .query_map([a, c], |r| {
                let (name, from): (String, String) = (r.get(3)?, r.get(4)?);
                let mine = !crate::text::relayed(&name) && own.iter().any(|o| o.trim().eq_ignore_ascii_case(from.trim()));
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, mine))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let here = all.iter().any(|(_, mail, away, _)| *mail && !away);
        let left_out: std::collections::BTreeSet<&str> = all.iter().filter(|(_, mail, away, mine)| !mail || *away && (here || *mine)).map(|(id, ..)| id.as_str()).collect();
        let (mut subject, _total, mut headers, _more) = self.message_page_tail(a, c, None, limit + left_out.len())?;
        headers.retain(|h| !left_out.contains(h.id.as_str()));
        headers.drain(..headers.len().saturating_sub(limit));
        // Its newest mail's own subject: the conversation may have a draft's, also of one that is gone.
        // None where there's no mail at all.
        if headers.is_empty() {
            subject = String::new();
        } else if let Some(newest) = headers.last()
            && let Some(own) = self.db.prepare_cached("SELECT subject FROM compose_headers WHERE a=?1 AND entry=?2")?.query_row([a, &newest.id], |r| r.get::<_, String>(0)).optional()?
        {
            subject = if own.trim().is_empty() { "(no subject)".into() } else { own };
        }
        Ok((subject, all.len() - left_out.len(), headers))
    }
    /// Whether a conversation has mail that was sent or received and is still there: without any, nothing
    /// of it goes to an AI unless the person asks about it by name.
    pub fn mail_is_here(&self, a: &str, c: &str) -> Result<bool> {
        let sql = format!("SELECT {}", crate::projection::mail_is_here(&self.db, "?1", "?2")?);
        Ok(self.db.prepare_cached(&sql)?.query_row([a, c], |r| r.get(0))?)
    }
    /// Whether the person wrote a message and hasn't sent it.
    pub fn is_unsent(&self, a: &str, entry: &str) -> Result<bool> {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM entries e WHERE e.a=?1 AND e.id=?2 AND {})", crate::projection::unsent(&self.db, "e")?);
        Ok(self.db.prepare_cached(&sql)?.query_row([a, entry], |r| r.get(0))?)
    }
    pub fn google_manifest(
        &mut self,
        a: &str,
        entry: &str,
        parts: Vec<FetchedPart>,
        warm: Option<(&str, &str, usize)>,
        keep: Option<(&str, &str)>,
    ) -> Result<Vec<(String, String)>> {
        self.google_manifest_with(a, entry, parts, warm, keep, super::body::CacheLimits::DEFAULT)
    }
    pub(crate) fn google_manifest_with(
        &mut self,
        a: &str,
        entry: &str,
        parts: Vec<FetchedPart>,
        warm: Option<(&str, &str, usize)>,
        keep: Option<(&str, &str)>,
        limits: super::body::CacheLimits,
    ) -> Result<Vec<(String, String)>> {
        let tx = self.db.transaction()?;
        let n = tx.execute(
            "DELETE FROM parts WHERE a=?1 AND entry=?2 AND id IN ('gmail-manifest','gmail-root-plain','gmail-root-html','gmail-complex')",
            [a, entry],
        )?;
        if n != 1 {
            let can_replace: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM parts p WHERE p.a=?1 AND p.entry=?2 AND (
                    (p.mime='text/html' AND p.original IS NOT NULL AND NOT EXISTS(SELECT 1 FROM mime_descriptor d WHERE (d.a,d.entry,d.part)=(p.a,p.entry,p.id)))
                    OR (substr(p.id,1,6)='gpart:' AND p.filename IS NULL AND p.downloadable AND p.original IS NULL)
                ))",
                params![a, entry],
                |r| r.get(0),
            )?;
            if !can_replace {
                return Err(Error::Invalid("manifest already resolved or entry gone"));
            }
            tx.execute(
                "DELETE FROM parts WHERE a=?1 AND entry=?2",
                params![a, entry],
            )?;
        }
        let bytes: usize = parts
            .iter()
            .map(|p| {
                p.text.as_ref().map_or(0, |(b, t)| b.len() + t.len())
                    + p.binary.as_ref().map_or(0, Vec::len)
            })
            .sum();
        if bytes > super::body::MESSAGE_BODY_LIMIT {
            return Err(Error::Invalid("body exceeds message limit"));
        }
        if let Some((_, _, cap)) = warm {
            let used: usize = tx.query_row(
                "SELECT coalesce(sum(bytes),0) FROM google_warm WHERE a=?1",
                [a],
                |r| r.get(0),
            )?;
            if used.saturating_add(bytes) > cap {
                return Err(Error::Invalid("speculative byte cap"));
            }
        }
        let Some(evicted) = super::body::make_body_cache_room(
            &tx,
            bytes,
            a,
            entry,
            keep,
            warm.is_some(),
            limits,
        )? else {
            return Err(Error::Invalid("body cache budget exceeded"));
        };
        if let Some((thread, hint, _)) = warm {
            let stored_hint = if matches!(
                hint,
                "gmail-manifest" | "gmail-root-plain" | "gmail-root-html" | "gmail-complex"
            ) {
                hint
            } else {
                "gmail-complex"
            };
            tx.execute(
                "INSERT INTO google_warm VALUES(?1,?2,?3,?4,?5)",
                params![a, entry, thread, stored_hint, bytes],
            )?;
        }
        tx.execute(
            "DELETE FROM google_warm_skip WHERE a=?1 AND entry=?2",
            [a, entry],
        )?;
        for p in parts {
            let (raw, text) = p.text.unzip();
            let raw = raw.or(p.binary);
            tx.execute(
                "INSERT INTO parts VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    a,
                    entry,
                    p.part.key,
                    p.part.media_type,
                    p.part.filename,
                    p.part.bytes,
                    p.part.downloadable,
                    raw,
                    text
                ],
            )?;
            super::body::descriptor(&tx, a, entry, &p.part)?;
        }
        if tx.table_exists(Some(c"main"), c"search_dirty")? {
            tx.execute(
                "INSERT OR IGNORE INTO search_dirty SELECT row_id FROM entries WHERE (a,id)=(?1,?2)",
                params![a, entry],
            )?;
        }
        // schema.org facts from the HTML just stored (Gmail bodies come this way).
        crate::markup::scan(&tx, a, entry)?;
        if self.indexed {
            // Defer FTS drain to the idle indexer when eviction dirtied many old rows.
            Self::publish_inner(&tx, true, evicted.is_empty())?;
        }
        tx.commit()?;
        Ok(evicted)
    }
    pub fn scope_count(&self, scope: &str) -> Result<usize> {
        Ok(self.db.query_row(
            "SELECT coalesce(sum(n),0) FROM scope_tally WHERE scope=?1",
            [scope],
            |r| r.get(0),
        )?)
    }
    pub fn part_metadata(&self, a: &str, e: &str) -> Result<Vec<PartMeta>> {
        Ok(self.db.prepare_cached("SELECT id,mime,size,filename IS NOT NULL,original IS NOT NULL FROM parts WHERE a=?1 AND entry=?2 ORDER BY id")?.query_map([a,e],|r|Ok(PartMeta{id:r.get(0)?,mime:r.get(1)?,bytes:r.get(2)?,attachment:r.get(3)?,cached:r.get(4)?}))?.collect::<rusqlite::Result<_>>()?)
    }
}

pub(super) fn catalog_labels(tx: &rusqlite::Transaction<'_>, d: &s::Discovery) -> Result<usize> {
    let live = d
        .collections
        .iter()
        .map(|b| b.key.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let ids = tx
        .prepare("SELECT id FROM collections WHERE a=?1")?
        .query_map([&d.account], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut changed = 0;
    for key in ids {
        if live.contains(key.as_str()) {
            changed += tx.execute(
                "DELETE FROM retired_google_label WHERE a=?1 AND id=?2",
                [&d.account, &key],
            )?;
        } else {
            changed += tx.execute(
                "INSERT OR IGNORE INTO retired_google_label VALUES(?1,?2)",
                [&d.account, &key],
            )?;
        }
    }
    Ok(changed)
}

/// The newest of the mailbox on screen (?2), then of the inboxes, then of starred mail. Asked list by
/// list, each by its whole key: in one go SQLite walks every row of the account, or every other
/// account's rows of these lists. A list that is on screen itself isn't read twice.
pub(crate) const WARM_THREADS: &str = "WITH listed AS (
        SELECT id,0 place,u,date FROM scope_slot WHERE scope=?2 AND a=?1
        UNION ALL SELECT id,1,u,date FROM scope_slot WHERE scope='@inboxes' AND a=?1 AND ?2!='@inboxes'
        UNION ALL SELECT id,2,u,date FROM scope_slot WHERE scope='@starred' AND a=?1 AND ?2!='@starred'),
    newest AS (SELECT id,min(place) priority,max(u) unread,max(date) latest FROM listed GROUP BY id ORDER BY priority,latest DESC,id LIMIT 20)
    SELECT id FROM newest ORDER BY priority,unread DESC,latest DESC,id";
impl Store {
    pub fn pin_google_thread(&self, a: &str, t: &str) -> Result<usize> {
        Ok(self
            .db
            .execute("DELETE FROM google_warm WHERE a=?1 AND thread=?2", [a, t])?)
    }
    pub fn next_google_body(&self, a: &str, t: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT e.id FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND EXISTS(SELECT 1 FROM parts p WHERE p.a=e.a AND p.entry=e.id AND p.downloadable AND p.original IS NULL) ORDER BY unread DESC,date_ms DESC,id DESC LIMIT 1",[a,t],|r|r.get(0)).optional()?)
    }
    pub fn warm_threads(&self, a: &str, scope: &str) -> Result<Vec<String>> {
        Ok(self.db.prepare(WARM_THREADS)?.query_map([a,scope],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn missing_google_bodies(&self, a: &str, t: &str, limit: usize) -> Result<Vec<String>> {
        Ok(self.db.prepare("SELECT e.id FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND EXISTS(SELECT 1 FROM parts p WHERE p.a=e.a AND p.entry=e.id AND p.downloadable AND p.original IS NULL) ORDER BY unread DESC,date_ms DESC,id DESC LIMIT ?3")?.query_map(params![a,t,limit],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn warm_usage(&self, a: &str) -> Result<(usize, usize)> {
        Ok(self.db.query_row(
            "SELECT count(*),coalesce(sum(bytes),0) FROM google_warm WHERE a=?1",
            [a],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
    /// Drop only speculative bodies that have left the working set. A person opening a
    /// conversation first removes its speculative marks, so their cache is never evicted here.
    pub fn trim_google_warm(&mut self, a: &str, keep: &[String]) -> Result<Vec<String>> {
        let old = self
            .db
            .prepare("SELECT entry,thread,hint FROM google_warm WHERE a=?1")?
            .query_map([a], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let old = old
            .into_iter()
            .filter(|(_, t, _)| !keep.contains(t))
            .collect::<Vec<_>>();
        let outdated = self
            .db
            .prepare("SELECT entry,thread FROM google_warm_skip WHERE a=?1")?
            .query_map([a], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, t)| !keep.contains(t))
            .collect::<Vec<_>>();
        if old.is_empty() && outdated.is_empty() {
            return Ok(vec![]);
        }
        let tx = self.db.transaction()?;
        for (id, _) in outdated {
            tx.execute(
                "DELETE FROM google_warm_skip WHERE a=?1 AND entry=?2",
                [a, &id],
            )?;
        }
        let mut changed = std::collections::BTreeSet::new();
        for (id, t, h) in old {
            tx.execute("DELETE FROM parts WHERE a=?1 AND entry=?2", [a, &id])?;
            tx.execute(
                "INSERT INTO parts VALUES(?1,?2,?3,'message/rfc822',NULL,0,1,NULL,NULL)",
                params![a, id, h],
            )?;
            tx.execute("DELETE FROM google_warm WHERE a=?1 AND entry=?2", [a, &id])?;
            changed.insert(t);
        }
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(changed.into_iter().collect())
    }
}
impl Store {
    pub fn google_focus(&self, a: &str, t: &str) -> Result<Option<(String, Option<String>)>> {
        let focus:Option<(String,i64)>=self.db.query_row("SELECT id,date_ms FROM entries WHERE a=?1 AND conversation=?2 ORDER BY unread DESC,date_ms DESC,id DESC LIMIT 1",[a,t],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((id, date)) = focus else {
            return Ok(None);
        };
        let after=self.db.query_row("SELECT id FROM entries WHERE a=?1 AND conversation=?2 AND (date_ms,id)<(?3,?4) ORDER BY date_ms DESC,id DESC LIMIT 1 OFFSET 15",params![a,t,date,id],|r|r.get(0)).optional()?;
        Ok(Some((id, after)))
    }
}
impl Store {
    pub fn reader_ready(&self, a: &str, t: &str) -> Result<usize> {
        Ok(self.db.prepare_cached("SELECT count(*) FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND NOT EXISTS(SELECT 1 FROM parts p WHERE p.a=e.a AND p.entry=e.id AND p.downloadable AND p.original IS NULL)")?.query_row([a,t],|r|r.get(0))?)
    }
    pub fn reading_target(&self, a: &str, uncached: bool) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT s.id FROM scope_slot s WHERE s.a=?1 AND s.scope='@inboxes' AND (NOT ?2 OR EXISTS(SELECT 1 FROM entries e JOIN parts p ON (p.a,p.entry)=(e.a,e.id) WHERE e.a=s.a AND e.conversation=s.id AND p.downloadable AND p.original IS NULL)) ORDER BY s.u DESC,s.date DESC,s.id LIMIT 1",params![a,uncached],|r|r.get(0)).optional()?)
    }
}
impl Store {
    pub fn visible_inbox_count(&self, a: &str) -> Result<usize> {
        Ok(self.db.query_row("SELECT count(*) FROM (SELECT 1 FROM scope_slot WHERE a=?1 AND scope='@inboxes' LIMIT 20)",[a],|r|r.get(0))?)
    }
}
impl Store {
    /// Live history reads only touched IDs. An empty history page never opens a replica reader.
    pub fn google_subset(&self, a: &str, ids: &[String]) -> Result<Vec<s::ReplicaEntry>> {
        let mut entity=self.db.prepare("SELECT e.unread,e.starred,g.generation,e.size_estimate,e.date_ms,l.h,e.row_id FROM entries e LEFT JOIN google_seen g ON g.a=e.a AND g.entry=e.id LEFT JOIN label_seen l ON l.a=e.a AND l.entry=e.id WHERE e.a=?1 AND e.id=?2")?;
        let mut boxes = self
            .db
            .prepare("SELECT box FROM memberships WHERE a=?1 AND entry=?2 ORDER BY box")?;
        let mut rows = vec![];
        for id in ids {
            if let Some((unread, starred, generation, size_estimate, date_ms, at, row)) = entity
                .query_row([a, id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get::<_, Option<i64>>(5)?.map_or(0, |h| h.max(0) as u64), r.get(6)?))
                })
                .optional()?
            {
                rows.push(s::ReplicaEntry {
                    row,
                    date_ms,
                    at,
                    id: id.clone(),
                    unread,
                    starred,
                    generation,
                    size_estimate,
                    boxes: boxes
                        .query_map([a, id], |r| r.get(0))?
                        .collect::<rusqlite::Result<_>>()?,
                });
            }
        }
        Ok(rows)
    }
}
impl Store {
    pub fn defer_warm_size(&self, a: &str, entry: &str, t: &str, cap: usize) -> Result<()> {
        self.db.execute("INSERT INTO google_warm_skip VALUES(?1,?2,?3,?4) ON CONFLICT(a,entry) DO UPDATE SET cap=max(cap,excluded.cap)",params![a,entry,t,cap])?;
        Ok(())
    }
    pub fn size_deferred(&self, a: &str, cap: usize) -> Result<std::collections::BTreeSet<String>> {
        Ok(self
            .db
            .prepare("SELECT entry FROM google_warm_skip WHERE a=?1 AND cap>=?2")?
            .query_map(params![a, cap], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
}

/// Release optimistic overlays in the same transaction as the local switch. A claimed
/// request may already have reached Gmail: keep evidence, but never replay it.
fn cancel_pending_google_writes(tx: &rusqlite::Transaction<'_>, a: &str) -> Result<()> {
    Store::stop_held(tx, a)?;
    tx.execute("INSERT OR IGNORE INTO projection_dirty SELECT ?1,j.thread FROM write_job j JOIN write_group g ON g.id=j.op WHERE g.a=?1 AND j.state IN ('queued','waiting','sending','uncertain','accepted')",[a])?;
    tx.execute("UPDATE write_job SET state=CASE state WHEN 'queued' THEN 'canceled' WHEN 'waiting' THEN 'canceled' WHEN 'accepted' THEN 'applied' ELSE 'disabled-unknown' END WHERE op IN (SELECT id FROM write_group WHERE a=?1) AND state IN ('queued','waiting','sending','uncertain','accepted')",[a])?;
    Ok(())
}

fn replace_aliases(
    tx: &rusqlite::Transaction<'_>,
    a: &str,
    aliases: &[s::SendAs],
    now: i64,
) -> Result<()> {
    tx.execute("DELETE FROM send_as WHERE a=?1", [a])?;
    // Signatures in a table of their own, so an older build that rewrites send_as still can.
    tx.execute("DELETE FROM send_as_signature WHERE a=?1", [a])?;
    for v in aliases {
        tx.execute(
            "INSERT INTO send_as VALUES(?1,?2,?3,?4,?5)",
            params![a, v.address, v.name, v.default, v.verified],
        )?;
        if !v.signature_html.is_empty() {
            tx.execute("INSERT OR REPLACE INTO send_as_signature VALUES(?1,?2,?3)", params![a, v.address, v.signature_html])?;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO send_as_refresh VALUES(?1,?2)",
        params![a, now],
    )?;
    Store::note_identities_seen(tx, a, now)?;
    Ok(())
}
/// Round 12: Gmail's send-as list is read again when a sync finds it older than this (was 6 h):
/// an address added, removed, renamed or made default reaches the app within 15 minutes.
pub const ALIASES_FRESH_MS: i64 = 900_000;
impl Store {
    pub fn aliases_due(&self, a: &str, now: i64) -> Result<bool> {
        Ok(!self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM send_as_refresh WHERE a=?1 AND at_ms BETWEEN ?2 AND ?3)",
            params![a, now - ALIASES_FRESH_MS, now],
            |r| r.get::<_, bool>(0),
        )?)
    }
    pub fn save_aliases(&mut self, a: &str, aliases: &[s::SendAs], now: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        replace_aliases(&tx, a, aliases, now)?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    pub fn identities(&self, a: &str) -> Result<Vec<s::SendAs>> {
        let (kind, name, primary): (String, String, Option<String>) = self.db.prepare_cached("SELECT kind,identity_name,endpoint FROM accounts WHERE id=?1")?
            .query_row([a], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        if kind == "google" {
            let mut list: Vec<s::SendAs> = if let Some(c)=Self::unsigned_catalog(&self.db, a)? {
                c.send_as.into_iter().map(|v|s::SendAs{address:v.address,name:v.name,default:v.preferred,verified:v.verified,signature_html:v.signature_html.unwrap_or_default(),signature:String::new()}).collect()
            } else {self.db.prepare_cached("SELECT s.address,s.name,s.preferred,s.verified,coalesce(g.html,'') FROM send_as s LEFT JOIN send_as_signature g ON (g.a,g.address)=(s.a,s.address) WHERE s.a=?1 ORDER BY s.preferred DESC,s.address")?.query_map([a],|r|Ok(s::SendAs{address:r.get(0)?,name:r.get(1)?,default:r.get(2)?,verified:r.get(3)?,signature_html:r.get(4)?,signature:String::new()}))?.collect::<rusqlite::Result<_>>()? };
            // Round 12: the person's own default in Inbox (SetDefaultFrom), over Gmail's, while it
            // is on the list and verified (else Gmail's stands).
            if let Some(mine) = self.default_from(a)?
                && list.iter().any(|i| i.verified && i.address.eq_ignore_ascii_case(&mine))
            {
                for i in &mut list {
                    i.default = i.address.eq_ignore_ascii_case(&mine);
                }
                list.sort_by_key(|i| !i.default);
            }
            return Ok(list);
        }
        let mut list: Vec<s::SendAs> = vec![];
        let mut add = |address: String, name: String, default: bool, verified: bool| {
            if !list.iter().any(|i| i.address.eq_ignore_ascii_case(&address)) {
                list.push(s::SendAs { address, name, default, verified, signature_html: String::new(), signature: String::new() });
            }
        };
        if let Some(address) = primary {
            add(address, name.clone(), false, true);
        }
        // An IMAP account's others are the person's word (addresses.rs), here or on the computer
        // that fetches the account.
        let others: Vec<(String, String, bool, bool)> = match Self::unsigned_catalog(&self.db, a)? {
            Some(c) => c.send_as.into_iter().map(|v| (v.address, v.name, v.preferred, v.verified)).collect(),
            None => {
                let held = self.confirmed_addresses(a)?;
                let goes = held.is_empty() || !self.rewrites_from(a)?;
                held.into_iter().map(|(v, n)| (v, n, false, goes)).collect()
            }
        };
        for (address, own, preferred, verified) in others {
            add(address, if own.trim().is_empty() { name.clone() } else { own }, preferred, verified);
        }
        // The default chosen here, else the fetching computer's, else the account's first address.
        let mine = self.default_from(a)?;
        let at = mine
            .and_then(|m| list.iter().position(|i| i.verified && i.address.eq_ignore_ascii_case(&m)))
            .or_else(|| list.iter().position(|i| i.default && i.verified))
            .unwrap_or(0);
        for (n, i) in list.iter_mut().enumerate() {
            i.default = n == at;
        }
        list.sort_by_key(|i| !i.default);
        Ok(list)
    }
    /// Round 12: the address new mail from this account starts from, chosen in Inbox (None:
    /// Gmail's own default, or the account's address).
    pub fn default_from(&self, a: &str) -> Result<Option<String>> {
        if !self.db.prepare("SELECT 1 FROM sqlite_master WHERE name='default_from'")?.exists([])? {
            return Ok(None);
        }
        Ok(self.db.query_row("SELECT address FROM default_from WHERE a=?1", [a], |r| r.get(0)).optional()?)
    }
    /// Round 12: choose it (Some: one of the account's verified addresses) or go back to the
    /// provider's (None).
    pub fn set_default_from(&self, a: &str, address: Option<&str>) -> Result<()> {
        match address {
            Some(v) => {
                if !self.identities(a)?.iter().any(|i| i.verified && i.address.eq_ignore_ascii_case(v)) {
                    return Err(Error::Invalid("from not verified"));
                }
                self.db.execute("INSERT OR REPLACE INTO default_from VALUES(?1,?2)", params![a, v])?;
            }
            None => {
                self.db.execute("DELETE FROM default_from WHERE a=?1", [a])?;
            }
        }
        Ok(())
    }
    pub fn select_from(
        &self,
        a: &str,
        want: Option<&str>,
        addressed: &[String],
    ) -> Result<s::SendAs> {
        let list = self.identities(a)?;
        let chosen = if let Some(w) = want {
            list.iter().find(|i| i.address.eq_ignore_ascii_case(w))
        } else {
            addressed
                .iter()
                .find_map(|v| {
                    // By address: a recipient reads "Name <address>" as often as it's bare.
                    let own: Vec<String> = list.iter().filter(|i| i.verified).map(|i| i.address.clone()).collect();
                    let v = inbox_mail::owned_as(&own, &inbox_mail::email_of(v)?)?;
                    list.iter().find(|i| i.address.eq_ignore_ascii_case(&v))
                })
                .or_else(|| list.iter().find(|i| i.default))
        };
        let mut id = chosen
            .filter(|i| i.verified)
            .cloned()
            .ok_or(if want.is_some() && self.imap_host(a)?.is_some() { Error::Invalid("from not confirmed") } else if want.is_some_and(|w| self.identity_gone(a, w).unwrap_or(false)) { Error::Invalid("from gone") } else { Error::Invalid("from not verified") })?;
        if id.name.is_empty() {
            let (name, primary) = self.identity(a)?;
            id.name = if primary.eq_ignore_ascii_case(&id.address) {
                name
            } else {
                id.address.clone()
            }
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{StatementStatus::VmStep, ToSql, types::Value};

    const AHEAD_BEFORE: &str = "WITH newest AS (SELECT id,min(CASE WHEN scope=?2 THEN 0 WHEN scope='@inboxes' THEN 1 ELSE 2 END) priority,max(u) unread,max(date) latest FROM scope_slot WHERE a=?1 AND scope IN (?2,'@inboxes','@starred') GROUP BY id ORDER BY priority,latest DESC,id LIMIT 20) SELECT id FROM newest ORDER BY priority,unread DESC,latest DESC,id";
    struct Profile(std::path::PathBuf);
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }
    fn store(name: &str) -> Result<(Profile, Store)> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = Profile(std::env::temp_dir().join(format!("inbox-ahead-{name}-{}-{stamp}", std::process::id())));
        let mut store = Store::create(&dir.0, None, true)?;
        store.init_credentials()?;
        store.init_google()?;
        store.init_outbox()?;
        store.init_submissions()?;
        store.init_attachments()?;
        store.init_search()?;
        store.init_wishlist()?;
        store.enable_projection(0)?;
        Ok((dir, store))
    }
    /// The same numbers each run, each below the one asked for.
    fn dice(mut seed: u64) -> impl FnMut(u64) -> u64 {
        move |n| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        }
    }
    /// What a question answers, in its order, and SQLite's own count of the steps it took.
    fn ask(store: &Store, sql: &str, args: &[&dyn ToSql]) -> Result<(Vec<Vec<Value>>, i32)> {
        let mut q = store.db.prepare(sql)?;
        let columns = q.column_count();
        let rows = q.query_map(args, |r| (0..columns).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Value>>>())?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((rows, q.get_status(VmStep)))
    }
    fn plan(store: &Store, sql: &str, args: &[&dyn ToSql]) -> Result<Vec<String>> {
        let mut q = store.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        Ok(q.query_map(args, |r| r.get(3))?.collect::<rusqlite::Result<_>>()?)
    }
    fn listed(store: &Store, scope: &str, a: &str, id: &str, unread: bool, date: i64) -> Result<()> {
        store.db.execute("INSERT INTO scope_slot VALUES(?1,?2,?3,'People',0,0,?4,0,?5)", params![scope, a, id, unread, date])?;
        Ok(())
    }

    #[test]
    fn read_ahead_picks_what_it_picked_before() -> Result<()> {
        let (_dir, store) = store("known")?;
        // The mailbox on screen first, then the inboxes, then starred; the unread of each first.
        for (scope, id, unread, date) in [("a:x", "c1", false, 1), ("a:x", "c2", true, 1), ("@inboxes", "c3", false, 9), ("@inboxes", "c4", false, 9), ("@inboxes", "c1", true, 8), ("@starred", "c5", true, 20), ("@live", "c6", true, 30)] {
            listed(&store, scope, "a", id, unread, date)?;
        }
        listed(&store, "@inboxes", "b", "c7", true, 40)?;
        assert_eq!(store.warm_threads("a", "a:x")?, ["c1", "c2", "c3", "c4", "c5"]);
        assert_eq!(store.warm_threads("a", "@inboxes")?, ["c1", "c3", "c4", "c5"]);
        assert_eq!(store.warm_threads("b", "@inboxes")?, ["c7"]);
        assert_eq!(store.warm_threads("empty", "@inboxes")?, [""; 0]);

        let mut roll = dice(0x9e37_79b9_7f4a_7c15);
        let accounts: Vec<String> = (0..60).map(|i| format!("m{i}")).collect();
        store.db.execute_batch("BEGIN")?;
        for (i, a) in accounts.iter().enumerate() {
            // One in ten is empty; few dates, so many are equal.
            for c in 0..if i % 10 == 0 { 0 } else { roll(60) } {
                for scope in ["@inboxes", "@starred", "@live", &format!("{a}:x")] {
                    if roll(2) == 0 {
                        listed(&store, scope, a, &format!("c{c}"), roll(2) == 0, roll(9) as i64)?;
                    }
                }
            }
        }
        store.db.execute_batch("COMMIT")?;
        let mut full = 0;
        for a in &accounts {
            for scope in ["@inboxes", "@starred", "@none", &format!("{a}:x")] {
                let args: [&dyn ToSql; 2] = [a, &scope];
                let old = ask(&store, AHEAD_BEFORE, &args)?.0;
                assert_eq!(ask(&store, WARM_THREADS, &args)?.0, old, "{a}, {scope}");
                assert_eq!(store.warm_threads(a, scope)?.len(), old.len());
                full += usize::from(old.len() == 20);
            }
        }
        assert!(full > 60, "the limit was met: {full}");
        Ok(())
    }

    #[test]
    fn read_ahead_uses_the_lists_own_rows() -> Result<()> {
        let (_dir, store) = store("plan")?;
        let now = plan(&store, WARM_THREADS, &[&"a", &"@inboxes"])?;
        let read: Vec<&String> = now.iter().filter(|p| p.contains("scope_slot")).collect();
        assert_eq!(read, ["SEARCH scope_slot USING PRIMARY KEY (scope=? AND a=?)"; 3], "{now:#?}");
        Ok(())
    }

    /// A small account beside a large one, on every list that shows all accounts: neither costs more
    /// than before, and the small one costs the same however large the other is.
    #[test]
    fn read_ahead_of_one_account_never_reads_anothers() -> Result<()> {
        const LISTS: [&str; 5] = ["@inboxes", "@live", "@archive", "@sent", "@starred"];
        let mut small = Vec::new();
        for large in [1_000_i64, 8_000] {
            let (_dir, store) = store(&format!("two-{large}"))?;
            store.db.execute_batch("BEGIN")?;
            for (a, many) in [("small", 100), ("large", large)] {
                store.db.execute("WITH RECURSIVE k(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM k WHERE i<?2)
                    INSERT INTO scope_slot SELECT s.value,?1,'c'||i,'People',0,0,i%3=0,0,i FROM k,json_each('[\"@live\",\"@home\",\"@inboxes\",\"@sent\",\"@starred\"]') s WHERE s.value!='@starred' OR i%50=0", params![a, many])?;
            }
            store.db.execute_batch("COMMIT")?;
            for list in LISTS {
                for a in ["small", "large"] {
                    let args: [&dyn ToSql; 2] = [&a, &list];
                    let (old, old_steps) = ask(&store, AHEAD_BEFORE, &args)?;
                    let (new, new_steps) = ask(&store, WARM_THREADS, &args)?;
                    println!("{a} beside {large}, {list}: {old_steps} steps before, {new_steps} now");
                    assert_eq!(new, old, "{a}, {list}");
                    assert!(new_steps < old_steps, "{a} beside {large}, {list}: {old_steps} before, {new_steps} now");
                    if a == "small" {
                        small.push(new_steps);
                    }
                }
            }
        }
        let (beside_few, beside_many) = small.split_at(LISTS.len());
        assert_eq!(beside_few, beside_many, "the other account's size shows");
        Ok(())
    }

    /// Steps before and now with so many messages, two to a conversation, each conversation in
    /// three lists and the last 100 in the inbox.
    fn settled(messages: i64) -> Result<(i32, i32)> {
        let (_dir, store) = store(&format!("steps-{messages}"))?;
        store.db.execute("WITH RECURSIVE k(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM k WHERE i<?1)
            INSERT INTO scope_slot SELECT s.value,'a','c'||i,'People',0,0,0,0,i FROM k,json_each('[\"@live\",\"@home\",\"a:x\",\"@inboxes\"]') s WHERE s.value!='@inboxes' OR i>?1-100", [messages / 2])?;
        let args: [&dyn ToSql; 2] = [&"a", &"@inboxes"];
        let clock = std::time::Instant::now();
        let (old, old_steps) = ask(&store, AHEAD_BEFORE, &args)?;
        let old_time = clock.elapsed();
        let clock = std::time::Instant::now();
        let (new, new_steps) = ask(&store, WARM_THREADS, &args)?;
        println!("{messages} messages, read-ahead: {old_steps} steps in {old_time:?} before, {new_steps} in {:?} now", clock.elapsed());
        assert_eq!(new, old);
        assert_eq!(new.len(), 20);
        Ok((old_steps, new_steps))
    }

    #[test]
    fn read_ahead_costs_the_same_in_a_large_mailbox() -> Result<()> {
        let ((old_small, small), (old_large, large)) = (settled(1_000)?, settled(4_000)?);
        assert!(large < 15_000 && large - small < 500, "{small}, {large}");
        assert!(old_large - old_small > 6_000, "it grew with the mailbox: {old_small}, {old_large}");
        Ok(())
    }

    #[test]
    #[ignore = "a measurement: run with --ignored --nocapture"]
    fn read_ahead_at_100_000_messages() -> Result<()> {
        assert!(settled(100_000)?.1 < 15_000);
        Ok(())
    }
}
