use crate::{Error, Result, Store};
use inbox_mail::{Draft, Fields, Frozen, Origin};
use rusqlite::{OptionalExtension, params};
pub use inbox_api::mail::{DraftRow, Outgoing, OutgoingChange, Waiting};
pub struct Payload {
    pub status: Outgoing,
    pub draft: Draft,
    pub raw: Vec<u8>,
    pub envelope: Vec<String>,
    pub from: String,
    pub name: String,
    /// When the provider took it, once it has.
    pub sent_ms: Option<i64>,
}
/// Stored in the existing integer append_copy column: old false means unobserved,
/// old true means this client files a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SentFiling {
    Observe = 0,
    Append = 1,
    Provider = 2,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    pub starttls: bool,
    pub user: String,
    pub credential: Option<String>,
    pub sent: String,
    pub filing: SentFiling,
}
pub(crate) fn json<T: serde::Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| Error::Invalid("invalid compose data"))
}
fn parse<T: serde::de::DeserializeOwned>(v: String) -> Result<T> {
    serde_json::from_str(&v).map_err(|_| Error::Invalid("invalid compose data"))
}
/// Whether an earlier try of it may have gone: it is sent again ("Send again"), or all the same ("Send
/// anyway").
const TRIED_BEFORE: &str = "(coalesce(json_extract(draft,'$.lookAgain'),0) OR anyway)";
/// A send taken back is a draft again, and says it where an earlier try of it may have gone.
fn taken_back((data, tried): (String, bool)) -> Result<Draft> {
    let mut d: Draft = parse(data)?;
    if tried {
        d.went.get_or_insert_default();
    }
    Ok(d)
}

impl Store {
    pub fn init_submissions(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS compose_headers(a TEXT,entry TEXT,mid TEXT NOT NULL,refs TEXT NOT NULL,reply_to TEXT NOT NULL,subject TEXT NOT NULL,delivery_addresses TEXT NOT NULL DEFAULT '[]',PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE ON UPDATE CASCADE);
  CREATE INDEX IF NOT EXISTS compose_mid ON compose_headers(a,mid);
  CREATE TABLE IF NOT EXISTS compose_draft(id TEXT PRIMARY KEY,a TEXT REFERENCES accounts(id) ON DELETE CASCADE,revision INTEGER NOT NULL,data TEXT NOT NULL);
  CREATE TABLE IF NOT EXISTS discarded_draft(id TEXT PRIMARY KEY,a TEXT REFERENCES accounts(id) ON DELETE CASCADE,until_ms INTEGER NOT NULL,data TEXT NOT NULL);
  CREATE TABLE IF NOT EXISTS draft_migration(name TEXT PRIMARY KEY);
  CREATE TABLE IF NOT EXISTS smtp_settings(a TEXT PRIMARY KEY REFERENCES imap_accounts(a) ON DELETE CASCADE,host TEXT NOT NULL,port INTEGER NOT NULL,starttls INTEGER NOT NULL,username TEXT NOT NULL,credential TEXT,sent TEXT NOT NULL,append_copy INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS send_check_floor(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,last_id INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS send_verified(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE);
  CREATE TABLE IF NOT EXISTS submission(id INTEGER PRIMARY KEY AUTOINCREMENT,a TEXT REFERENCES accounts(id) ON DELETE CASCADE,state TEXT NOT NULL,due INTEGER NOT NULL,mid TEXT NOT NULL UNIQUE,draft TEXT NOT NULL,raw BLOB NOT NULL,envelope TEXT NOT NULL,sender TEXT NOT NULL,name TEXT NOT NULL,filing TEXT NOT NULL DEFAULT 'none',check_to TEXT,reply INTEGER NOT NULL,confirmed INTEGER NOT NULL DEFAULT 0,local_entry TEXT,remote_entry TEXT,thread TEXT);
  CREATE INDEX IF NOT EXISTS submission_due ON submission(a,state,due);
  CREATE TABLE IF NOT EXISTS mail_signals(a TEXT,entry TEXT,bits INTEGER NOT NULL,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE ON UPDATE CASCADE) WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS draft_saved(id TEXT PRIMARY KEY,saved_ms INTEGER NOT NULL) WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS draft_continues(id TEXT PRIMARY KEY,a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,entry TEXT NOT NULL);
  CREATE INDEX IF NOT EXISTS draft_continues_entry ON draft_continues(a,entry);
  CREATE TABLE IF NOT EXISTS draft_cleanup(a TEXT REFERENCES accounts(id) ON DELETE CASCADE,entry TEXT,due INTEGER NOT NULL,after_op INTEGER,PRIMARY KEY(a,entry)) WITHOUT ROWID;
  CREATE TRIGGER IF NOT EXISTS draft_saved_i AFTER INSERT ON compose_draft BEGIN INSERT OR REPLACE INTO draft_saved VALUES(new.id,CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)); END;
  CREATE TRIGGER IF NOT EXISTS draft_saved_u AFTER UPDATE OF data ON compose_draft BEGIN INSERT OR REPLACE INTO draft_saved VALUES(new.id,CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)); END;
  CREATE TRIGGER IF NOT EXISTS draft_saved_d AFTER DELETE ON compose_draft BEGIN DELETE FROM draft_saved WHERE id=old.id; END;
  INSERT OR IGNORE INTO draft_saved SELECT id,CAST((julianday('now')-2440587.5)*86400000 AS INTEGER) FROM compose_draft;
  UPDATE submission SET state='uncertain' WHERE state='submitting'; UPDATE submission SET filing='uncertain' WHERE filing='filing';")?;
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('compose_headers') WHERE name='unsub')", [], |r| r.get::<_, bool>(0))? {
            self.db.execute_batch("ALTER TABLE compose_headers ADD COLUMN unsub TEXT; ALTER TABLE compose_headers ADD COLUMN unsub_post INTEGER NOT NULL DEFAULT 0;")?;
        }
        // Messages and header evidence per account, kept by triggers: the directory reads them
        // on every call (full counts took 40 ms at 500,000 messages).
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='entry_tally')", [], |r| r.get::<_, bool>(0))? {
            self.db.execute_batch(
                "BEGIN;
                 CREATE TABLE entry_tally(a TEXT PRIMARY KEY,entries INTEGER NOT NULL DEFAULT 0,signals INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
                 INSERT INTO entry_tally SELECT a,count(*),(SELECT count(*) FROM mail_signals s WHERE s.a=e.a) FROM entries e GROUP BY a;
                 CREATE TRIGGER tally_entry_i AFTER INSERT ON entries BEGIN INSERT INTO entry_tally(a,entries) VALUES(new.a,1) ON CONFLICT(a) DO UPDATE SET entries=entries+1; END;
                 CREATE TRIGGER tally_entry_d AFTER DELETE ON entries BEGIN UPDATE entry_tally SET entries=entries-1 WHERE a=old.a; END;
                 CREATE TRIGGER tally_signal_i AFTER INSERT ON mail_signals BEGIN INSERT INTO entry_tally(a,signals) VALUES(new.a,1) ON CONFLICT(a) DO UPDATE SET signals=signals+1; END;
                 CREATE TRIGGER tally_signal_d AFTER DELETE ON mail_signals BEGIN UPDATE entry_tally SET signals=signals-1 WHERE a=old.a; END;
                 COMMIT;",
            )?;
        }
        // Bcc kept for drafts (round 3). NULL: read before Bcc was kept; header repair reads it again.
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('compose_headers') WHERE name='bcc')", [], |r| r.get::<_, bool>(0))? {
            self.db.execute_batch("ALTER TABLE compose_headers ADD COLUMN bcc TEXT")?;
        }
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('compose_headers') WHERE name='delivery_addresses')",[],|r|r.get::<_,bool>(0))?{
            self.db.execute_batch("ALTER TABLE compose_headers ADD COLUMN delivery_addresses TEXT NOT NULL DEFAULT '[]'")?;
        }
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('submission') WHERE name='failure')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            self.db
                .execute_batch("ALTER TABLE submission ADD COLUMN failure TEXT")?;
        }
        let tx = self.db.unchecked_transaction()?;
        if tx.execute(
            "INSERT OR IGNORE INTO draft_migration VALUES('structured-quote-v1')",
            [],
        )? != 0
        {
            for (table, col) in [("compose_draft", "data"), ("submission", "draft")] {
                let mut last = 0;
                loop {
                    let rows=tx.prepare(&format!("SELECT rowid,{col} FROM {table} WHERE rowid>?1 AND json_type({col},'$.quote') IS NULL ORDER BY rowid LIMIT 32"))?.query_map([last],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
                    if rows.is_empty() {
                        break;
                    }
                    for (id, v) in rows {
                        last = id;
                        let mut d: Draft = parse(v)?;
                        d.import_legacy_quote();
                        tx.execute(
                            &format!("UPDATE {table} SET {col}=?2 WHERE rowid=?1"),
                            params![id, json(&d)?],
                        )?;
                    }
                }
            }
        }
        tx.execute(
            "DELETE FROM discarded_draft WHERE until_ms<=unixepoch('subsec')*1000",
            [],
        )?;
        tx.commit()?;
        self.db.execute_batch("CREATE TEMP TABLE outgoing_delta(id INTEGER PRIMARY KEY,a TEXT,state TEXT,filing TEXT);
        CREATE TEMP TRIGGER outgoing_insert AFTER INSERT ON main.submission BEGIN INSERT OR REPLACE INTO outgoing_delta VALUES(new.id,new.a,new.state,new.filing); END;
        CREATE TEMP TRIGGER outgoing_update AFTER UPDATE OF state,filing,confirmed,thread ON main.submission WHEN old.state!=new.state OR old.filing!=new.filing OR old.confirmed!=new.confirmed OR old.thread IS NOT new.thread BEGIN INSERT OR REPLACE INTO outgoing_delta VALUES(new.id,new.a,new.state,new.filing); END;
        CREATE TEMP TRIGGER outgoing_delete AFTER DELETE ON main.submission BEGIN INSERT OR REPLACE INTO outgoing_delta VALUES(old.id,old.a,'removed',old.filing); END;")?;
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('draft_continues') WHERE name='look'")?.exists([])? {
            self.db.execute_batch("ALTER TABLE draft_continues ADD COLUMN look TEXT")?;
        }
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('submission') WHERE name='anyway'")?.exists([])? {
            self.db.execute_batch("ALTER TABLE submission ADD COLUMN anyway INTEGER NOT NULL DEFAULT 0")?;
        }
        // Round 11: how a message's copies on the account looked when it was frozen.
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('submission') WHERE name='copies'")?.exists([])? {
            self.db.execute_batch("ALTER TABLE submission ADD COLUMN copies TEXT")?;
        }
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('compose_headers') WHERE name='delivered_to'")?.exists([])? {
            self.db.execute_batch("ALTER TABLE compose_headers ADD COLUMN delivered_to TEXT")?;
        }
        self.init_watcher_events()?;
        self.init_schedule()?;
        Ok(())
    }
    pub fn take_outgoing_changes(&self) -> Result<Vec<OutgoingChange>> {
        let changes = self
            .db
            .prepare("SELECT id,a,state,filing FROM outgoing_delta ORDER BY id")?
            .query_map([], |r| {
                Ok(OutgoingChange {
                    id: r.get(0)?,
                    account: r.get(1)?,
                    state: r.get(2)?,
                    filing: r.get(3)?,
                    progress: None,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !changes.is_empty() {
            self.db.execute("DELETE FROM outgoing_delta", [])?;
        }
        Ok(changes)
    }
    /// Every address that is the person's on this account: its address, an IMAP sign-in that is
    /// an address, and every send-as identity.
    pub fn own_addresses(&self, a: &str) -> Result<Vec<String>> {
        let mut v: Vec<String> = self.identities(a)?.into_iter().map(|i| i.address).collect();
        if let Some(e) = self.db.prepare_cached("SELECT endpoint FROM accounts WHERE id=?1")?.query_row([a], |r| r.get::<_, Option<String>>(0)).optional()?.flatten() {
            v.push(e);
        }
        if let Some(u) = self.db.prepare_cached("SELECT username FROM imap_accounts WHERE a=?1")?.query_row([a], |r| r.get::<_, String>(0)).optional()?
            && u.contains('@')
        {
            v.push(u);
        }
        Ok(v)
    }
    pub fn save_new_draft(&self, d: &Draft) -> Result<()> {
        self.db.execute(
            "INSERT INTO compose_draft VALUES(?1,?2,1,?3)",
            params![d.id, d.account, json(d)?],
        )?;
        Ok(())
    }
    pub fn draft(&self, id: &str) -> Result<Draft> {
        parse(
            self.db
                .query_row("SELECT data FROM compose_draft WHERE id=?1", [id], |r| {
                    r.get(0)
                })?,
        )
    }
    pub fn drafts(&self, a: &str) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT id FROM compose_draft WHERE a=?1 ORDER BY rowid")?
            .query_map([a], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn save_draft(&self, id: &str, rev: i64, f: Fields, from: Option<&str>) -> Result<Draft> {
        self.save_draft_parts(id, rev, f, from, None)
    }
    pub fn save_draft_parts(
        &self,
        id: &str,
        rev: i64,
        f: Fields,
        from: Option<&str>,
        quote: Option<String>,
    ) -> Result<Draft> {
        if !inbox_mail::fields_fit(&f) {
            return Err(Error::Invalid("draft exceeds limits"));
        }
        // One recipient per address (a pasted bare address and the same person by name).
        let mut f = f;
        inbox_mail::normalize_recipients(&mut f);
        let mut d = self.draft(id)?;
        // The address it already has stands, also one it can't be sent from (a draft written in
        // another program): Send says so, and nothing is put in its place.
        if from.is_some_and(|v| !d.from.as_deref().is_some_and(|had| had.eq_ignore_ascii_case(v))) {
            d.from = Some(self.select_from(&d.account, from, &[])?.address);
        }
        if let Some(q) = quote {
            d.set_parts(f, q);
        } else {
            d.fields = f;
            if !d.quote.is_empty() && d.authored_body() == d.fields.body {
                d.import_legacy_quote();
            }
        }
        if !inbox_mail::fields_fit(&d.fields) {
            return Err(Error::Invalid("draft exceeds limits"));
        }
        d.revision = rev.checked_add(1).ok_or(Error::Invalid("revision"))?;
        if self.db.execute(
            "UPDATE compose_draft SET data=?3,revision=?4 WHERE id=?1 AND revision=?2",
            params![id, rev, json(&d)?, d.revision],
        )? != 1
        {
            return Err(Error::Invalid("stale draft"));
        }
        Ok(d)
    }
    pub fn discard_draft(&self, id: &str, rev: i64) -> Result<()> {
        let now = self.db.query_row(
            "SELECT CAST(unixepoch('subsec')*1000 AS INTEGER)",
            [],
            |r| r.get(0),
        )?;
        self.discard_draft_at(id, rev, now)
    }
    pub fn discard_draft_at(&self, id: &str, rev: i64, now: i64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM discarded_draft WHERE until_ms<=?1", [now])?;
        if tx.execute("INSERT OR REPLACE INTO discarded_draft SELECT id,a,?3,data FROM compose_draft WHERE id=?1 AND revision=?2",params![id,rev,now+10_000])?!=1{return Err(Error::Invalid("stale draft"))}
        tx.execute("DELETE FROM compose_draft WHERE id=?1", [id])?;
        // A continued provider draft loses its server copy once the undo window has passed.
        tx.execute("INSERT OR REPLACE INTO draft_cleanup SELECT a,entry,?2,NULL FROM draft_continues WHERE id=?1", params![id, now + 10_000])?;
        tx.commit()?;
        Ok(())
    }
    pub fn undo_discard(&mut self, id: &str, revision: i64, now: i64) -> Result<Draft> {
        let tx = self.db.transaction()?;
        let data: String = tx
            .query_row(
                "SELECT data FROM discarded_draft WHERE id=?1 AND until_ms>?2 AND json_extract(data,'$.revision')=?3",
                params![id, now,revision],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Invalid("discard undo expired"))?;
        let mut d: Draft = parse(data)?;
        d.revision += 1;
        tx.execute(
            "INSERT INTO compose_draft VALUES(?1,?2,?3,?4)",
            params![d.id, d.account, d.revision, json(&d)?],
        )?;
        tx.execute("DELETE FROM discarded_draft WHERE id=?1", [id])?;
        tx.execute("DELETE FROM draft_cleanup WHERE after_op IS NULL AND (a,entry) IN (SELECT a,entry FROM draft_continues WHERE id=?1)", [id])?;
        tx.commit()?;
        Ok(d)
    }
    pub fn identity(&self, a: &str) -> Result<(String, String)> {
        self.db
            .prepare_cached("SELECT identity_name,endpoint FROM accounts WHERE id=?1 AND endpoint IS NOT NULL")?
            .query_row([a], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or(Error::Invalid("account address required"))
    }
    /// The message a reply or forward of `entry` is about: `entry`, or when that is the person's own
    /// unsent draft (it stands in the conversation once the server has it), the newest real message
    /// beside it. None when there is none: what they haven't sent never goes out as somebody's mail.
    pub fn answerable(&self, a: &str, entry: &str) -> Result<Option<String>> {
        let is_draft = crate::projection::draft("e");
        let draft: bool = self.db.query_row(&format!("SELECT {is_draft} FROM entries e WHERE e.a=?1 AND e.id=?2"), params![a, entry], |r| r.get(0)).optional()?.unwrap_or(false);
        if !draft {
            return Ok(Some(entry.to_owned()));
        }
        Ok(self
            .db
            .query_row(
                &format!("SELECT e.id FROM entries e WHERE e.a=?1 AND e.conversation=(SELECT conversation FROM entries WHERE a=?1 AND id=?2) AND NOT {is_draft} ORDER BY e.date_ms DESC,e.id DESC LIMIT 1"),
                params![a, entry],
                |r| r.get(0),
            )
            .optional()?)
    }
    /// Whether what a reply or forward needs of a message's header is here. A message can come without a
    /// Message-ID of its own; it's answered all the same, only not threaded.
    pub fn knows_headers(&self, a: &str, e: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM compose_headers WHERE a=?1 AND entry=?2)", params![a, e], |r| r.get(0))?)
    }
    pub fn has_compose_headers(&self, a: &str, e: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM compose_headers WHERE a=?1 AND entry=?2 AND mid!='')",
            params![a, e],
            |r| r.get(0),
        )?)
    }
    pub fn origin(&self, a: &str, entry: &str) -> Result<Option<Origin>> {
        let row=self.db.query_row("SELECT e.conversation,h.mid,h.refs,h.reply_to,CASE WHEN e.endpoint IS NULL THEN '' WHEN e.author='' OR e.author=e.endpoint THEN e.endpoint ELSE replace(replace(replace(e.author,char(34),''),'<',''),'>','')||' <'||e.endpoint||'>' END,h.subject,(SELECT readable FROM parts p WHERE p.a=e.a AND p.entry=e.id AND readable IS NOT NULL ORDER BY mime='text/plain' DESC LIMIT 1),h.delivery_addresses,e.date_ms FROM entries e JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) WHERE e.a=?1 AND e.id=?2",params![a,entry],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get::<_,Option<String>>(6)?,r.get(7)?,r.get::<_,i64>(8)?))).optional()?;
        let Some((thread, mid, refs, reply_to, from, subject, text, delivery, date_ms)) = row else {
            return Ok(None);
        };
        let addr = |role: &str| -> Result<Vec<String>> {
            // "Name <address>" where there is a name, so a reply's people read as people.
            Ok(self.db.prepare("SELECT CASE WHEN name='' OR name=endpoint THEN endpoint ELSE replace(replace(replace(name,char(34),''),'<',''),'>','')||' <'||endpoint||'>' END FROM recipients WHERE a=?1 AND entry=?2 AND role=?3 AND endpoint IS NOT NULL ORDER BY ordinal")?.query_map(params![a,entry,role],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
        };
        Ok(Some(Origin {
            date_ms: Some(date_ms),
            delivery_addresses: parse(delivery)?,
            thread,
            mid,
            refs: parse(refs)?,
            reply_to: parse(reply_to)?,
            from,
            to: addr("to")?,
            cc: addr("cc")?,
            subject,
            text: {
                let mut text: String = match text {
                    Some(t) => t,
                    // Nothing but files (a scanner's): it has no text to fetch.
                    None if self.only_files(a, entry)? => String::new(),
                    None => return Err(Error::Invalid("hydrate original first")),
                };
                // A text kept only in part (over 8 MB) is never passed on as all of it.
                if self.has_table("part_cut")? && self.text_cut(a, entry)?.is_some() {
                    text.push_str("\n\n");
                    text.push_str(inbox_mail::TOO_LONG);
                }
                text
            },
        }))
    }
    /// Whether a message's parts are known and none of them is text to read. (Gmail's placeholder, a
    /// message/rfc822 without a name, stands for parts not known yet.)
    fn only_files(&self, a: &str, entry: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT count(*)>0 AND sum(filename IS NULL AND mime IN ('text/plain','text/html','message/rfc822'))=0 FROM parts WHERE a=?1 AND entry=?2",
            params![a, entry],
            |r| Ok(r.get::<_, Option<bool>>(0)?.unwrap_or(false)),
        )?)
    }
    pub fn remember_headers(&self, a: &str, e: &str, h: &inbox_source::MailHeaders) -> Result<()> {
        headers(&self.db, a, e, h)
    }
    /// `hold_ms`: how long it can still be taken back (10 s for the person's own; 0 for the
    /// explicit developer send check).
    #[allow(clippy::too_many_arguments, reason = "the frozen message's own parts")]
    pub fn hold(
        &mut self,
        d: &Draft,
        f: Frozen,
        name: &str,
        from: &str,
        now: i64,
        check: Option<(&str, bool)>,
        hold_ms: i64,
    ) -> Result<i64> {
        let tx = self.db.transaction()?;
        if check.is_none()
            && tx.execute(
                "DELETE FROM compose_draft WHERE id=?1 AND revision=?2",
                params![d.id, d.revision],
            )? != 1
        {
            return Err(Error::Invalid("stale draft"));
        }
        tx.execute("INSERT INTO submission(a,state,due,mid,draft,raw,envelope,sender,name,check_to,reply) VALUES(?1,'held',?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![d.account,now+hold_ms,f.mid,json(d)?,f.raw,json(&f.envelope)?,from,name,check.map(|v|v.0),check.is_some_and(|v|v.1)])?;
        let id = tx.last_insert_rowid();
        // A continued provider draft loses its server copy once the provider accepts this one.
        if check.is_none() {
            tx.execute("INSERT OR REPLACE INTO draft_cleanup SELECT a,entry,0,?2 FROM draft_continues WHERE id=?1", params![d.id, id])?;
            // Round 11: how its copies on the account look now (subject, To, date, Message-ID),
            // kept with it: a sync before the send may already have removed a copy sent from
            // another device, and the send's check still needs to recognise it in Sent.
            let mut looks = copy_looks(&tx, id)?;
            // The provider draft it began as (its look recorded when it was continued).
            if let Some(v) = tx.query_row("SELECT look FROM draft_continues WHERE id=?1", [&d.id], |r| r.get::<_, Option<String>>(0)).optional()?.flatten()
                && let Ok(l) = serde_json::from_str::<CopyLook>(&v)
                && !looks.contains(&l)
            {
                looks.push(l);
            }
            // The one saved from here, which may not have been seen there yet.
            if let Some((at, mid)) = tx.query_row("SELECT saved_ms,mid FROM draft_remote WHERE id=?1 AND saved_ms IS NOT NULL", [&d.id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).optional()? {
                looks.push((d.fields.subject.clone(), d.fields.to.iter().filter_map(|t| inbox_mail::email_of(t)).collect(), at, mid));
            }
            if !looks.is_empty() {
                tx.execute("UPDATE submission SET copies=?2 WHERE id=?1", params![id, json(&looks)?])?;
            }
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(id)
    }
    pub fn outgoing(&self, id: i64) -> Result<Outgoing> {
        Ok(self.db.query_row(
            &format!("SELECT {OUT_COLUMNS} FROM submission WHERE id=?1"),
            [id],
            out_row,
        )?)
    }
    pub fn outgoing_list(&self, a: &str) -> Result<Vec<Outgoing>> {
        Ok(self.db.prepare(&format!("SELECT {OUT_COLUMNS} FROM submission WHERE a=?1 AND (state IN ('held','submitting','uncertain','unconfirmed','scheduled','relayed') OR state='rejected' AND instr(coalesce(failure,''),'MaybeSentElsewhere')>0 OR id IN (SELECT id FROM submission WHERE a=?1 ORDER BY id DESC LIMIT 128)) ORDER BY id DESC"))?.query_map([a],out_row)?.collect::<rusqlite::Result<_>>()?)
    }
    /// Whether an account has unsent work or a recently accepted email whose copy is still being
    /// put into Sent. Stops at the first hit; never parses full draft JSON or scans accepted rows
    /// unless checking the one-hour Sent-filing window.
    pub fn join_unsent(&self, a: &str, now_ms: i64) -> Result<JoinUnsent> {
        let known: bool = self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1)")?
            .query_row([a], |r| r.get(0))?;
        if !known {
            return Ok(JoinUnsent::Work);
        }
        let has_draft_or_send: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM compose_draft WHERE a=?1)
                     OR EXISTS(SELECT 1 FROM submission WHERE a=?1 AND (
                            state IN ('held','submitting','uncertain','unconfirmed','scheduled','relayed')
                         OR (state='rejected' AND instr(coalesce(failure,''),'MaybeSentElsewhere')>0)
                     ))",
            )?
            .query_row([a], |r| r.get(0))?;
        if has_draft_or_send || self.pending_changes(a)? > 0 {
            return Ok(JoinUnsent::Work);
        }
        let cutoff = now_ms.saturating_sub(FILING_SENT_JOIN_GRACE_MS);
        let max_ts = now_ms.saturating_add(10_000);
        let filing_recent: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(
                     SELECT 1 FROM submission s
                     LEFT JOIN entries e ON (e.a, e.id) = (s.a, s.local_entry)
                     WHERE s.a=?1
                       AND s.state='accepted'
                       AND s.filing IN ('deciding','pending','filing','uncertain')
                       AND coalesce(e.date_ms, s.due) > ?2
                       AND coalesce(e.date_ms, s.due) <= ?3
                 )",
            )?
            .query_row(params![a, cutoff, max_ts], |r| r.get(0))?;
        Ok(if filing_recent { JoinUnsent::FilingSent } else { JoinUnsent::None })
    }
    pub fn undo_send(&mut self, id: i64, _now: i64) -> Result<Draft> {
        let tx = self.db.transaction()?;
        let d = taken_back(tx.query_row(&format!("SELECT draft,{TRIED_BEFORE} FROM submission WHERE id=?1"), [id], |r| Ok((r.get(0)?, r.get(1)?)))?)?;
        if tx.execute(
            // Still held: in its hold, or past it but not handed over yet (offline, waiting
            // for an owner to send it), which the person can take back to edit.
            "UPDATE submission SET state='canceled' WHERE id=?1 AND state IN ('held','scheduled') AND NOT EXISTS(SELECT 1 FROM relay_origin r WHERE r.mid=submission.mid AND r.a=submission.a)",
            params![id],
        )? != 1
        {
            return Err(Error::Invalid("hold ended"));
        }
        tx.execute("DELETE FROM draft_cleanup WHERE after_op=?1", [id])?;
        tx.execute(
            "INSERT INTO compose_draft VALUES(?1,?2,?3,?4)",
            params![d.id, d.account, d.revision, json(&d)?],
        )?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(d)
    }
    pub fn payload(&self, id: i64) -> Result<Payload> {
        let status = self.outgoing(id)?;
        let (d, raw, e, from, name, sent_ms) = self.db.query_row(
            "SELECT draft,raw,envelope,sender,name,(SELECT date_ms FROM entries e WHERE (e.a,e.id)=(s.a,s.local_entry)) FROM submission s WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;
        Ok(Payload {
            status,
            draft: parse(d)?,
            raw,
            envelope: parse(e)?,
            from,
            name,
            sent_ms,
        })
    }
    /// Keep the result of a real send, scoped to the current SMTP configuration.
    /// save_smtp cannot replace that configuration while a send or filing is pending.
    pub fn learned_filing(&self, op: i64, filing: SentFiling) -> Result<()> {
        self.db.execute("UPDATE smtp_settings SET append_copy=?2 WHERE a=(SELECT a FROM submission WHERE id=?1 AND check_to IS NULL AND json_extract(draft,'$.action') IS NOT 'DeliveryDiagnostic') AND append_copy=0", params![op, filing as i64])?;
        Ok(())
    }
    pub fn smtp(&self, a: &str) -> Result<Option<SmtpSettings>> {
        Ok(self.db.query_row("SELECT host,port,starttls,username,credential,sent,append_copy FROM smtp_settings WHERE a=?1",[a],|r|Ok(SmtpSettings{host:r.get(0)?,port:r.get(1)?,starttls:r.get(2)?,user:r.get(3)?,credential:r.get(4)?,sent:r.get(5)?,filing:match r.get::<_, i64>(6)? { 1 => SentFiling::Append, 2 => SentFiling::Provider, _ => SentFiling::Observe }})).optional()?)
    }
    pub fn transport_ready(&self, a: &str) -> Result<bool> {
        Ok(self.own_address(a)?.is_some()
            && if self.google_accounts()?.iter().any(|c| c.id == a) {
                self.google_writes_enabled(a)? && self.identities(a)?.iter().any(|i| i.verified)
            } else {
                self.smtp(a)?.is_some()
            })
    }
}
pub(super) fn headers(
    db: &rusqlite::Connection,
    a: &str,
    e: &str,
    h: &inbox_source::MailHeaders,
) -> Result<()> {
    db.execute("INSERT INTO compose_headers(a,entry,mid,refs,reply_to,subject,delivery_addresses,bcc,unsub,unsub_post,delivered_to) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(a,entry) DO UPDATE SET mid=excluded.mid,refs=excluded.refs,reply_to=excluded.reply_to,subject=excluded.subject,delivery_addresses=excluded.delivery_addresses,bcc=excluded.bcc,unsub=excluded.unsub,unsub_post=excluded.unsub_post,delivered_to=excluded.delivered_to",params![a,e,h.mid,json(&h.refs)?,json(&h.reply_to)?,h.subject,json(&h.delivery_addresses.addresses)?,json(&h.bcc)?,h.unsubscribe,h.unsubscribe_post,json(&h.delivery_addresses.delivered_to)?])?;
    if let Some(d) = &h.authenticated {
        db.execute("INSERT INTO mail_auth VALUES(?1,?2,?3) ON CONFLICT(a,entry) DO UPDATE SET domain=excluded.domain", params![a, e, d])?;
    }
    if h.signals.known {
        // New evidence files the conversation again.
        let bits = h.signals.bits();
        if db.execute("INSERT INTO mail_signals VALUES(?1,?2,?3) ON CONFLICT(a,entry) DO UPDATE SET bits=excluded.bits WHERE bits!=excluded.bits", params![a, e, bits])? != 0
            && db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='projection_dirty')", [], |r| r.get::<_, bool>(0))?
        {
            db.execute("INSERT INTO projection_dirty SELECT a,conversation FROM entries WHERE a=?1 AND id=?2 ON CONFLICT DO NOTHING", params![a, e])?;
        }
    }
    Ok(())
}

impl Store {
    pub fn collection_role(&self, a: &str, role: &str) -> Result<String> {
        self.db
            .query_row(
                "SELECT min(id) FROM collections WHERE a=?1 AND role=?2 HAVING count(*)=1",
                params![a, role],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Invalid("unique mailbox role required"))
    }
    /// A server need not advertise a Sent folder. The authenticated SMTP
    /// transport is still usable; resolve a later folder assignment at filing time.
    pub fn imap_sent_box(&self, a: &str) -> Result<String> {
        Ok(self.db.query_row("SELECT CASE WHEN count(*)=1 THEN min(id) ELSE '' END FROM collections WHERE a=?1 AND role='sent'", [a], |row| row.get(0))?)
    }
    pub fn sent_box(&self, a: &str) -> Result<String> {
        if let Some(c) = self.smtp(a)? {
            if c.sent.is_empty() { self.imap_sent_box(a) } else { Ok(c.sent) }
        } else {
            self.collection_role(a, "sent")
        }
    }
    /// A hold never lasts more than 10 s; one due further ahead means the clock was set back,
    /// so it is due now rather than after the jump.
    pub fn next_submission(&self, a: &str, now: i64) -> Result<Option<i64>> {
        Ok(self.db.query_row("SELECT id FROM submission WHERE a=?1 AND ((state='held' AND (due<=?2 OR due>?2+10000)) OR state='uncertain' OR filing IN ('deciding','pending','uncertain')) ORDER BY state!='held',id LIMIT 1",params![a,now],|r|r.get(0)).optional()?)
    }
    pub fn next_hold(&self, a: &str) -> Result<Option<i64>> {
        Ok(self.db.query_row(
            "SELECT min(due) FROM submission WHERE a=?1 AND state='held'",
            [a],
            |r| r.get(0),
        )?)
    }
    pub fn claim_submission(&self, id: i64, now: i64) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE submission SET state='submitting' WHERE id=?1 AND state='held' AND (due<=?2 OR due>?2+10000)",
            params![id, now],
        )? == 1)
    }
    pub fn send_state(&self, id: i64, state: &str) -> Result<()> {
        self.db.execute(
            "UPDATE submission SET state=?2 WHERE id=?1",
            params![id, state],
        )?;
        Ok(())
    }
    /// Whether it went isn't known ("uncertain", "unconfirmed"). Kept with it: that there was a Sent
    /// folder to look in. Where that is gone later, not found there says nothing. (A key beside the
    /// draft's own, as in `rehold`: a version that doesn't know it passes over it.)
    pub fn doubt(&self, id: i64, state: &str) -> Result<()> {
        let a: String = self.db.query_row("SELECT a FROM submission WHERE id=?1", [id], |r| r.get(0))?;
        let had = self.sent_box(&a).is_ok_and(|sent| !sent.is_empty());
        self.db.execute("UPDATE submission SET state=?2,draft=CASE WHEN ?3 THEN json_set(draft,'$.hadSent',json('true')) ELSE draft END WHERE id=?1", params![id, state, had])?;
        Ok(())
    }
    pub fn filing_state(&self, id: i64, state: &str) -> Result<()> {
        self.db.execute(
            "UPDATE submission SET filing=?2 WHERE id=?1",
            params![id, state],
        )?;
        Ok(())
    }
    pub fn interrupt_submission(&self, a: &str) -> Result<()> {
        self.db.execute(
            "UPDATE submission SET state='uncertain' WHERE a=?1 AND state='submitting'",
            [a],
        )?;
        self.db.execute(
            "UPDATE submission SET filing='uncertain' WHERE a=?1 AND filing='filing'",
            [a],
        )?;
        Ok(())
    }
    pub fn accepted(
        &mut self,
        id: i64,
        remote: Option<&str>,
        thread: &str,
        sent: &str,
        filing: &str,
        now: i64,
    ) -> Result<()> {
        let p = self.payload(id)?;
        let a = &p.status.account;
        let f = &p.draft.fields;
        let local = format!("{a}:out:{id}");
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE submission SET state='accepted',failure=NULL,filing=?2,local_entry=?3,remote_entry=?4,thread=?5 WHERE id=?1 AND (state IN ('submitting','uncertain','unconfirmed') OR state='rejected' AND instr(coalesce(failure,''),'MaybeSentElsewhere')>0)",params![id,filing,local,remote,thread])?!=1{return Err(Error::Invalid("stale submission"))}
        tx.execute("INSERT INTO conversations VALUES(?1,?2,?3,?4,'People',0) ON CONFLICT(a,id) DO UPDATE SET last_ms=max(last_ms,excluded.last_ms)",params![a,thread,f.subject,now])?;
        let addr = |v: &String| {
            inbox_mail::actor(v).map(|(name, email)| inbox_source::Actor {
                name,
                endpoint: Some(email),
            })
        };
        super::people::blind(&tx, a, &f.bcc, now)?;
        super::insert_entry(
            &tx,
            a,
            &inbox_source::Entry {
                key: local.clone(),
                conversation: thread.into(),
                date_ms: now,
                author: inbox_source::Actor {
                    name: p.name,
                    endpoint: Some(p.from),
                },
                preview: f.body.chars().take(200).collect(),
                size_estimate: u32::try_from(p.raw.len()).ok(),
                unread: false,
                starred: false,
                to: f.to.iter().filter_map(addr).collect(),
                cc: f.cc.iter().filter_map(addr).collect(),
                collections: if sent.is_empty() { vec![] } else { vec![sent.into()] },
                // Round 13: its files too, so the row says "with attachments" from the moment
                // the provider takes it, not only once the synced copy replaces this one (they
                // can't be fetched from here: the synced copy's can).
                parts: std::iter::once(inbox_source::Part {
                    charset: None,
                    cid: None,
                    key: "sent-text".into(),
                    media_type: "text/plain".into(),
                    bytes: f.body.len() as u64,
                    filename: None,
                    size_estimated: false,
                    downloadable: true,
                })
                .chain(p.draft.attachments.iter().enumerate().map(|(i, x)| inbox_source::Part {
                    charset: None,
                    cid: None,
                    key: format!("sent-file-{i}"),
                    media_type: x.mime.clone(),
                    bytes: x.size,
                    filename: Some(x.name.clone()),
                    size_estimated: false,
                    downloadable: false,
                }))
                .collect(),
                quoted: None,
                invite: None,
            },
            false,
        )?;
        tx.execute(
            "UPDATE parts SET original=?3,readable=?4 WHERE a=?1 AND entry=?2 AND id='sent-text'",
            params![a, local, f.body.as_bytes(), f.body],
        )?;
        headers(
            &tx,
            a,
            &local,
            &inbox_source::MailHeaders {
                unsubscribe: None,
                unsubscribe_post: false,
                bcc: p.draft.fields.bcc.clone(),
                delivery_addresses: inbox_source::DeliveryHeaders { addresses: p.draft.fields.bcc.clone(), ..Default::default() },
                mid: p.status.mid.clone(),
                refs: p.draft.refs,
                reply_to: vec![],
                subject: f.subject.clone(),
                signals: Default::default(),
                authenticated: None,
            },
        )?;
        let existing:Option<String>=tx.query_row("SELECT h.entry FROM compose_headers h JOIN memberships m ON(m.a,m.entry)=(h.a,h.entry) WHERE h.a=?1 AND (h.mid=?2 OR h.entry=?5) AND m.box=?3 AND h.entry!=?4 ORDER BY h.entry=?5 DESC LIMIT 1",params![a,p.status.mid,sent,local,remote],|r|r.get(0)).optional()?;
        if let Some(e) = existing {
            reconcile_copy(&tx, a, &e, &p.status.mid)?
        }
        // Its server takes the address now. (At the send's own time: what its copy in Sent says of it
        // still counts after that.)
        tx.execute(
            "UPDATE identity_check SET at_ms=s.due,passed=1,why=NULL FROM submission s WHERE s.id=?1 AND identity_check.a=s.a AND identity_check.address=s.sender AND identity_check.why='refused' AND s.due>=identity_check.at_ms",
            [id],
        )?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    pub fn local_match(
        &self,
        a: &str,
        mid: &str,
        folder: &str,
    ) -> Result<Option<(String, String)>> {
        let rows=self.db.prepare("SELECT e.id,e.conversation FROM compose_headers h JOIN entries e ON (e.a,e.id)=(h.a,h.entry) JOIN memberships m ON(m.a,m.entry)=(e.a,e.id) WHERE h.a=?1 AND h.mid=?2 AND m.box=?3 AND e.id NOT LIKE '%:out:%' LIMIT 2")?.query_map(params![a,mid,folder],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if rows.len() > 1 {
            return Err(Error::Invalid("ambiguous sent copy"));
        }
        Ok(rows.into_iter().next())
    }
}
pub(super) fn reconcile_copy(
    tx: &rusqlite::Transaction<'_>,
    a: &str,
    entry: &str,
    mid: &str,
) -> Result<()> {
    if entry.contains(":out:") {
        return Ok(());
    }
    note_from(tx, a, entry, mid)?;
    // Round 12: by the ID the provider answered the send with as well as by Message-ID: Gmail
    // may give a sent message a Message-ID of its own, and the local copy then stayed beside
    // Gmail's for good (two in Sent, the local one refusing every action as unbound).
    // When a server rewrites From to another of the account's own addresses, note_from above keeps
    // the warning; reconciliation still replaces the local :out: copy, while refusing any copy
    // whose sender is not the account's own (unless matched by the provider's own remote_entry).
    let has = |table: &str| -> Result<bool> {
        Ok(tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1)", [table], |r| r.get(0))?)
    };
    let imap_own = if has("imap_accounts")? {
        " OR EXISTS(SELECT 1 FROM imap_accounts ia WHERE ia.a=s.a AND instr(ia.username,'@')>0 AND lower(ia.username)=lower(server.endpoint))"
    } else {
        ""
    };
    let send_as_own = if has("send_as")? {
        " OR EXISTS(SELECT 1 FROM send_as sa WHERE sa.a=s.a AND sa.verified AND lower(sa.address)=lower(server.endpoint))"
    } else {
        ""
    };
    let addr_own = if has("account_address")? {
        " OR EXISTS(SELECT 1 FROM account_address aa WHERE aa.a=s.a AND aa.confirmed AND lower(aa.address)=lower(server.endpoint))"
    } else {
        ""
    };
    let sql = format!(
        "SELECT s.id,s.local_entry,local.conversation
           FROM submission s
           JOIN entries local ON(local.a,local.id)=(s.a,s.local_entry)
           JOIN entries server ON server.a=s.a AND server.id=?2
          WHERE s.a=?1
            AND ((?3!='' AND s.mid=?3) OR s.remote_entry=?2)
            AND s.state='accepted'
            AND (
                lower(server.endpoint)=lower(s.sender)
                OR s.remote_entry=server.id
                OR EXISTS(SELECT 1 FROM accounts ac WHERE ac.id=s.a AND lower(ac.endpoint)=lower(server.endpoint))
                {imap_own}{send_as_own}{addr_own}
            )
            AND (s.remote_entry IS NULL OR s.remote_entry=server.id)
            AND EXISTS(SELECT 1 FROM memberships l JOIN memberships m ON(l.a,l.box)=(m.a,m.box) WHERE l.a=s.a AND l.entry=local.id AND m.entry=server.id)"
    );
    let row: Option<(i64, String, String)> = tx
        .query_row(&sql, params![a, entry, mid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    if let Some((id, local, old)) = row {
        // Round 12: a message sent with files keeps the provider's own root part, so reading it
        // gives its real structure, files included (the local copy holds only its text: bound
        // to Gmail's one message in Sent and Inbox, it showed no files until a resync).
        let files: bool = tx.query_row("SELECT coalesce(json_array_length(draft,'$.attachments'),0)>0 FROM submission WHERE id=?1", [id], |r| r.get(0))?;
        if !files {
        tx.execute("DELETE FROM parts WHERE a=?1 AND entry=?2 AND id IN ('gmail-complex','gmail-root-plain','gmail-root-html','gmail-manifest')",params![a,entry])?;
        tx.execute("INSERT INTO parts SELECT a,?2,id,mime,filename,size,downloadable,original,readable FROM parts WHERE a=?1 AND entry=?3 AND NOT EXISTS(SELECT 1 FROM parts WHERE a=?1 AND entry=?2)",params![a,entry,local])?;
        }
        tx.execute("UPDATE parts SET original=(SELECT original FROM parts WHERE a=?1 AND entry=?3 AND id='sent-text'),readable=(SELECT readable FROM parts WHERE a=?1 AND entry=?3 AND id='sent-text') WHERE a=?1 AND entry=?2 AND mime='text/plain' AND original IS NULL",params![a,entry,local])?;
        tx.execute("UPDATE submission SET remote_entry=?2,local_entry=NULL,thread=(SELECT conversation FROM entries WHERE a=?3 AND id=?2) WHERE id=?1",params![id,entry,a])?;
        tx.execute(
            "DELETE FROM entries WHERE a=?1 AND id=?2",
            params![a, local],
        )?;
        super::imap::refresh_group(tx, a, &old)?;
    }
    Ok(())
}
/// The server's copy of a message sent from an address the person confirmed: whether it is from that
/// one, or the server put its own in its place, and may have for whoever got it. The last message says
/// (by when it was sent: an older copy read again changes nothing), kept as what is known of the
/// address (`IdentityFact`), where the app says so.
fn note_from(tx: &rusqlite::Transaction<'_>, a: &str, entry: &str, mid: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO identity_check SELECT s.a,d.address,s.due,lower(e.endpoint)=lower(s.sender),iif(lower(e.endpoint)=lower(s.sender),NULL,'rewritten') FROM submission s
           JOIN account_address d ON d.a=s.a AND d.address=s.sender AND d.confirmed JOIN entries e ON e.a=s.a AND e.id=?2
         WHERE s.a=?1 AND ?3!='' AND s.mid=?3 AND s.state='accepted' AND s.check_to IS NULL AND e.endpoint IS NOT NULL
           AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='sent')
         ON CONFLICT(a,address) DO UPDATE SET at_ms=excluded.at_ms,passed=excluded.passed,why=excluded.why WHERE excluded.at_ms>=at_ms",
        params![a, entry, mid],
    )?;
    Ok(())
}

impl Store {
    /// The server turned a message down for the address it is from (one the person confirmed): kept
    /// with the address, as `note_from` keeps what it did to others, until a later one goes.
    pub fn note_refused_from(&mut self, id: i64) -> Result<()> {
        self.db.execute(
            "INSERT INTO identity_check SELECT s.a,d.address,s.due,0,'refused' FROM submission s
               JOIN account_address d ON d.a=s.a AND d.address=s.sender AND d.confirmed WHERE s.id=?1 AND s.check_to IS NULL
             ON CONFLICT(a,address) DO UPDATE SET at_ms=excluded.at_ms,passed=0,why=excluded.why WHERE excluded.at_ms>=at_ms",
            [id],
        )?;
        Ok(())
    }
    pub fn set_smtp(
        &mut self,
        a: &str,
        c: &SmtpSettings,
        old: Option<&SmtpSettings>,
    ) -> Result<()> {
        let fixture = self.fixture()?;
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO smtp_settings VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                a,
                c.host,
                c.port,
                c.starttls,
                c.user,
                c.credential,
                c.sent,
                c.filing as i64
            ],
        )?;
        if let Some(h) = &c.credential {
            tx.execute("DELETE FROM pending_credential WHERE handle=?1", [h])?;
        }
        if let Some(o) = old
            && let Some(h) = &o.credential
        {
            tx.execute(
                "INSERT OR IGNORE INTO pending_credential VALUES(?1,?2,?3)",
                params![h, o.host, fixture],
            )?;
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// Waiting again after a try that sent nothing: held, due now (the account's backoff
    /// decides when the next round runs).
    pub fn requeue_send(&self, id: i64, now: i64) -> Result<()> {
        self.db.execute("UPDATE submission SET state='held',due=?2 WHERE id=?1 AND state IN ('submitting','uncertain','unconfirmed')", params![id, now])?;
        Ok(())
    }
    /// "Send again": held once more, and looked for in Sent right before it goes.
    pub fn rehold(&self, id: i64, now: i64) -> Result<()> {
        if self.db.execute(
            "UPDATE submission SET state='held',due=?2,draft=json_set(draft,'$.lookAgain',json('true')) WHERE id=?1 AND state='unconfirmed'",
            params![id, now + 10000],
        )? != 1
        {
            return Err(Error::Invalid("retry unavailable"));
        }
        Ok(())
    }
}

impl Store {
    /// The sends the person is asked about, of those since `since`: whether they went isn't known.
    pub fn in_doubt(&self, since: i64) -> Result<Vec<(i64, String)>> {
        Ok(self.db.prepare_cached("SELECT id,a FROM submission WHERE due>?1 AND check_to IS NULL AND (state='unconfirmed' OR state='rejected' AND instr(coalesce(failure,''),'MaybeSentElsewhere')>0)")?.query_map([since], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    /// Whether another server gave this message here to be sent.
    pub fn relayed_here(&self, id: i64) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM relay_origin r JOIN submission s ON s.mid=r.mid AND s.a=r.a WHERE s.id=?1)", [id], |r| r.get(0))?)
    }
    /// The newest message that came to an account's Sent, by its number here.
    pub fn newest_sent(&self, a: &str) -> Result<i64> {
        Ok(self.db.query_row("SELECT coalesce(max(e.row_id),0) FROM memberships m JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE m.a=?1 AND m.box=?2 AND instr(e.id,':out:')=0", params![a, self.sent_box(a)?], |r| r.get(0))?)
    }
    pub fn sends_pending(&self, a: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM submission WHERE a=?1 AND (state IN ('held','submitting','uncertain') OR filing IN ('deciding','pending','filing','uncertain')))",[a],|r|r.get(0))?)
    }
    pub fn checked_root(&self, a: &str, b: &str) -> Result<Payload> {
        let id=self.db.query_row("SELECT id FROM submission WHERE a=?1 AND check_to=?2 AND confirmed AND NOT reply AND state='accepted' ORDER BY id DESC LIMIT 1",params![a,b],|r|r.get(0)).optional()?.ok_or(Error::Invalid("no confirmed check for these accounts"))?;
        self.payload(id)
    }
    pub fn confirm_check(&mut self, id: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE submission SET confirmed=1 WHERE id=?1 AND state='accepted' AND check_to IS NOT NULL",[id])?!=1{return Err(Error::Invalid("invalid send check"))}
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    pub fn stop_held(tx: &rusqlite::Transaction<'_>, a: &str) -> Result<()> {
        let drafts = tx
            .prepare(&format!("SELECT draft,{TRIED_BEFORE} FROM submission WHERE a=?1 AND state='held'"))?
            .query_map([a], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, bool)>>>()?;
        for held in drafts {
            let d = taken_back(held)?;
            tx.execute(
                "INSERT OR IGNORE INTO compose_draft VALUES(?1,?2,?3,?4)",
                params![d.id, a, d.revision, json(&d)?],
            )?;
        }
        tx.execute("UPDATE submission SET state=CASE state WHEN 'held' THEN 'canceled' ELSE 'uncertain' END WHERE a=?1 AND state IN ('held','submitting')",[a])?;
        Ok(())
    }
}

impl Store {
    pub fn reject_held(&mut self, id: i64) -> Result<()> {
        if self.outgoing(id)?.state != "held" {
            return Err(Error::Invalid("not held"));
        }
        self.reject_submission(id, &inbox_source::SendFailure::SenderNotAllowed)
    }
    /// A send cancelled while uploading: nothing was sent; the message is a draft again.
    pub fn cancel_submitting(&mut self, id: i64) -> Result<Draft> {
        let tx = self.db.transaction()?;
        let d = taken_back(tx.query_row(&format!("SELECT draft,{TRIED_BEFORE} FROM submission WHERE id=?1 AND state='submitting'"), [id], |r| Ok((r.get(0)?, r.get(1)?)))?)?;
        tx.execute("INSERT OR IGNORE INTO compose_draft VALUES(?1,?2,?3,?4)", params![d.id, d.account, d.revision, json(&d)?])?;
        tx.execute("UPDATE submission SET state='canceled' WHERE id=?1", [id])?;
        tx.execute("DELETE FROM draft_cleanup WHERE after_op=?1", [id])?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(d)
    }
    /// Already sent from another device (round 11): the submission ends rejected with that
    /// reason (and the sent message's entry); the draft isn't put back (it was sent: its local
    /// copy goes, as a draft found sent elsewhere does); its copy on the account is marked sent.
    /// Round 12: a sent message resembles it (no Message-ID to prove it): refused for the
    /// person to decide, the copies' cleanup kept for a send anyway. Also once a first look found
    /// nothing ("unconfirmed"): Sent can lag behind the send.
    pub fn refuse_maybe_sent(&mut self, id: i64, entry: Option<&str>) -> Result<()> {
        let reason = inbox_source::SendFailure::MaybeSentElsewhere { entry: entry.map(str::to_owned) };
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE submission SET state='rejected',failure=?2 WHERE id=?1 AND state IN ('held','submitting','uncertain','unconfirmed')", params![id, json(&reason)?])? != 1 {
            return Err(Error::Invalid("stale submission"));
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// How a Gmail message whose outcome is unknown looks in Sent, for when its Message-ID can't be
    /// found there: Gmail can file it under an ID of its own. None when nothing can be told by it:
    /// no one in To (every message sent to Bcc alone would match), a send check's own message, or
    /// one the person already chose to send anyway. Five minutes early, for a clock that is fast:
    /// one question too many is better than a second copy.
    pub fn unclear_look(&self, id: i64) -> Result<Option<inbox_source::SentLook>> {
        let row: Option<(String, i64)> = self.db.query_row("SELECT s.draft,s.due FROM submission s JOIN accounts a ON a.id=s.a WHERE s.id=?1 AND (s.state IN ('uncertain','unconfirmed') OR s.state='held' AND json_extract(s.draft,'$.lookAgain') IS 1) AND s.check_to IS NULL AND NOT s.anyway AND a.kind='google'", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((draft, due)) = row else { return Ok(None) };
        let d: Draft = parse(draft)?;
        let to: Vec<String> = d.fields.to.iter().filter_map(|t| inbox_mail::email_of(t)).collect();
        Ok((!to.is_empty()).then_some(inbox_source::SentLook { subject: d.fields.subject, to, after_ms: due - 300_000 }))
    }
    /// Round 12: the person sends it anyway: held again, due now, its resemblance check off (its
    /// exact checks stay: a copy still a draft, a sent message with its Message-ID).
    pub fn send_anyway(&mut self, id: i64, now: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE submission SET state='held',due=?2,failure=NULL,anyway=1,draft=json_remove(draft,'$.lookAgain') WHERE id=?1 AND state='rejected' AND instr(coalesce(failure,''),'MaybeSentElsewhere')>0", params![id, now])? != 1 {
            return Err(Error::Invalid("not waiting for send anyway"));
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// Answers the draft that keeps what was written here and never sent, if anything was. `whole`: the
    /// message was read, and says just the same.
    pub fn refuse_sent_elsewhere(&mut self, id: i64, entry: Option<&str>, whole: bool) -> Result<Option<String>> {
        let data: String = self.db.query_row("SELECT draft FROM submission WHERE id=?1 AND state IN ('held','submitting','uncertain')", [id], |r| r.get(0))?;
        let d: Draft = parse(data)?;
        let kept = if whole { None } else { self.own_words(&d, entry)? };
        let old = self.sent_draft(&d.id, entry)?;
        let tx = self.db.transaction()?;
        if let Some(k) = &kept {
            put_kept(&tx, k)?;
        }
        let kept = kept.map(|k| k.id);
        let reason = inbox_source::SendFailure::SentElsewhere { entry: entry.map(str::to_owned), kept: kept.clone() };
        tx.execute("UPDATE submission SET state='rejected',failure=?2 WHERE id=?1", params![id, json(&reason)?])?;
        tx.execute("DELETE FROM draft_cleanup WHERE after_op=?1", [id])?;
        tx.execute("DELETE FROM compose_draft WHERE id=?1", [&d.id])?;
        tx.execute("DELETE FROM draft_continues WHERE id=?1", [&d.id])?;
        tx.execute("UPDATE draft_remote SET state='sent' WHERE id=?1", [&d.id])?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        if let Some((a, old)) = old {
            self.ingest_target(&a, vec![inbox_source::Change::RemoveEntry(old)])?;
        }
        Ok(kept)
    }
    /// A submission's copies on the account as this app last knew them (the drafts it continues:
    /// its own saved copy, a provider draft begun elsewhere) and the Message-IDs they carried:
    /// what is checked before it is sent (round 11).
    pub fn submission_copies(&self, id: i64) -> Result<Copies> {
        let entries: Vec<String> = self.db.prepare("SELECT entry FROM draft_cleanup WHERE after_op=?1")?.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let (draft, kept, anyway, again, had_sent): (Option<String>, Option<String>, bool, bool, bool) = self.db.query_row("SELECT draft,copies,anyway,json_extract(draft,'$.lookAgain') IS 1,json_extract(draft,'$.hadSent') IS 1 FROM submission WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).optional()?.unwrap_or((None, None, false, false, false));
        let mut looks: Vec<CopyLook> = kept.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
        if looks.is_empty() {
            looks = copy_looks(&self.db, id)?;
        }
        let mids_of_looks: Vec<String> = looks.iter().filter_map(|l| l.3.clone()).collect();
        // Round 12: never by resemblance after the person chose to send anyway. (A copy's Message-ID
        // doesn't rule it out: many programs send a draft under a new one.)
        looks.retain(|l| !anyway && !l.0.trim().is_empty() && !l.1.is_empty());
        let mut mids: Vec<String> = mids_of_looks;
        let mut other = false;
        let draft = draft.and_then(|v| parse::<Draft>(v).ok());
        let went = draft.as_ref().and_then(|d| d.went.clone());
        if let Some(d) = draft
            && let Some((mid, seen)) = self.db.query_row("SELECT mid,other IS NOT NULL FROM draft_remote WHERE id=?1", [&d.id], |r| Ok((r.get::<_, Option<String>>(0)?, r.get(1)?))).optional()?
        {
            mids.extend(mid);
            other = seen;
        }
        mids.retain(|m| !m.trim().is_empty());
        mids.sort();
        mids.dedup();
        Ok(Copies { entries, mids, looks: looks.into_iter().map(|l| inbox_source::SentLook { subject: l.0, to: l.1, after_ms: l.2 }).collect(), anyway, again, had_sent, other, went })
    }
    /// The thread a draft may name when saved or sent (round 11): its own only when the
    /// conversation holds a message that isn't a draft (a reply). A draft begun elsewhere as a
    /// new message has a thread of its own draft only, which Google refuses ("Invalid
    /// thread_id") once that draft is replaced or gone.
    pub fn usable_thread(&self, a: &str, thread: Option<&str>) -> Result<Option<String>> {
        let Some(t) = thread else { return Ok(None) };
        let real: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='drafts') AND NOT EXISTS(SELECT 1 FROM draft_continues k WHERE k.a=e.a AND k.entry=e.id))", params![a, t], |r| r.get(0))?;
        Ok(real.then(|| t.to_owned()))
    }
    pub fn reject_submission(&mut self, id: i64, reason: &inbox_source::SendFailure) -> Result<()> {
        let tx = self.db.transaction()?;
        let data: String = tx.query_row(
            "SELECT draft FROM submission WHERE id=?1 AND state IN ('held','submitting')",
            [id],
            |r| r.get(0),
        )?;
        let d: Draft = parse(data.clone())?;
        // Another server's message, relayed here: its draft is that server's, where the reason goes
        // (relay_origin, by the feed). Never a draft here.
        let relayed = tx
            .prepare("SELECT 1 FROM relay_origin r JOIN submission s ON s.mid=r.mid AND s.a=r.a WHERE s.id=?1")?
            .exists([id])?;
        // Nor an invitation's answer, whose choices are offered again where it was given.
        if !relayed && !d.is_invitation_answer() {
            tx.execute(
                "INSERT OR IGNORE INTO compose_draft VALUES(?1,?2,?3,?4)",
                params![d.id, d.account, d.revision, data],
            )?;
        }
        tx.execute(
            "UPDATE submission SET state='rejected',failure=?2 WHERE id=?1",
            params![id, json(reason)?],
        )?;
        crate::identity::forget_answer(&tx, id)?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
}

/// What still stands in the way of replacing an account on this Mac when joining another Mac.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinUnsent {
    /// Nothing unsent or recently waiting to be filed into Sent.
    None,
    /// Drafts, unsent/scheduled/uncertain/questioned mail, or pending mailbox changes.
    Work,
    /// An accepted email is still being put into Sent within the first hour after acceptance.
    FilingSent,
}

/// How long an unfiled Sent copy blocks joining another Mac (one hour).
pub const FILING_SENT_JOIN_GRACE_MS: i64 = 3_600_000;

const OUT_COLUMNS: &str =
    "id,a,state,due,mid,filing,check_to,reply,confirmed,thread,draft,sender,failure,scheduled_ms,released_ms,remote_entry";
fn out_row(r: &rusqlite::Row) -> rusqlite::Result<Outgoing> {
    let draft: Draft = serde_json::from_str(&r.get::<_, String>(10)?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Outgoing {
        failure: r
            .get::<_, Option<String>>(12)?
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    12,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        waiting: None,
        progress: None,
        scheduled_ms: r.get(13)?,
        released_ms: r.get(14)?,
        remote_entry: r.get(15)?,
        id: r.get(0)?,
        account: r.get(1)?,
        state: r.get(2)?,
        due_ms: r.get(3)?,
        mid: r.get(4)?,
        filing: r.get(5)?,
        check_to: r.get(6)?,
        reply: r.get(7)?,
        confirmed: r.get(8)?,
        conversation: r
            .get::<_, Option<String>>(9)?
            .or_else(|| draft.thread.clone()),
        draft,
        sender: r.get(11)?,
    })
}
/// "Name <a@b>" → "Name"; a bare address → the address; quotes and spaces trimmed.
pub fn mailbox_display(v: &str) -> String {
    let v = v.trim();
    if let Some(open) = v.rfind('<') {
        let name = v[..open].trim().trim_matches('"').trim();
        if !name.is_empty() {
            return name.to_string();
        }
        return v[open + 1..].trim_end_matches('>').trim().to_string();
    }
    v.trim_matches('"').to_string()
}
const VISIBLE: &str = "SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')";
/// Provider drafts, from the Drafts folders instead of every message (CROSS JOIN keeps the order).
/// DISTINCT: one in two Drafts folders is one row. Equal dates by account and ID, so a limit always
/// keeps the same ones.
pub(crate) fn server_drafts_sql() -> String {
    format!("SELECT DISTINCT e.a,e.id,e.conversation,c.title,e.preview,e.date_ms FROM collections b CROSS JOIN memberships m ON (m.box,m.a)=(b.id,b.a)
            CROSS JOIN entries e ON (e.a,e.id)=(m.a,m.entry) JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation)
            WHERE b.role='drafts' AND (?1 IS NULL OR b.a=?1) AND b.a IN({VISIBLE})
            AND NOT EXISTS(SELECT 1 FROM draft_continues k WHERE k.a=e.a AND k.entry=e.id)
            ORDER BY e.date_ms DESC,e.a,e.id LIMIT ?2")
}
impl Store {
    /// Drafts kept here that no mailbox's own count has: one saved on its server is counted there.
    pub fn local_draft_counts(&self) -> Result<std::collections::HashMap<String, usize>> {
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='compose_draft')", [], |r| r.get::<_, bool>(0))? {
            return Ok(Default::default());
        }
        let continues = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='draft_continues')", [], |r| r.get::<_, bool>(0))?;
        Ok(self
            .db
            .prepare(if continues { "SELECT d.a,count(*) FROM compose_draft d WHERE NOT EXISTS(SELECT 1 FROM draft_continues k JOIN memberships m ON (m.a,m.entry)=(k.a,k.entry) JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE k.id=d.id AND b.role='drafts') GROUP BY d.a" } else { "SELECT a,count(*) FROM compose_draft GROUP BY a" })?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Local drafts and provider drafts, newest first, for one account or every visible one.
    pub fn draft_rows(&self, account: Option<&str>, limit: usize) -> Result<Vec<DraftRow>> {
        let mut out = vec![];
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='compose_draft')", [], |r| r.get::<_, bool>(0))? {
            let saved = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='draft_saved')", [], |r| r.get::<_, bool>(0))?;
            let sql = format!(
                "SELECT d.data,{} FROM compose_draft d WHERE (?1 IS NULL OR d.a=?1) AND d.a IN({VISIBLE})",
                if saved { "coalesce((SELECT saved_ms FROM draft_saved s WHERE s.id=d.id),0)" } else { "0" }
            );
            for row in self.db.prepare(&sql)?.query_map([account], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (data, date) = row?;
                let Ok(d) = serde_json::from_str::<Draft>(&data) else { continue };
                let names = d.fields.to.iter().chain(&d.fields.cc).map(|v| mailbox_display(v)).filter(|v| !v.is_empty()).collect();
                let on_server = self.db.query_row("SELECT EXISTS(SELECT 1 FROM draft_remote WHERE id=?1 AND state='saved' AND saved_rev=?2)", params![d.id, d.revision], |r| r.get::<_, bool>(0)).unwrap_or(false);
                out.push(DraftRow {
                    on_server,
                    went: d.went.is_some(),
                    account: d.account.clone(),
                    preview: crate::text::preview(d.authored_body(), 200),
                    id: d.id,
                    local: true,
                    revision: d.revision,
                    conversation: d.thread,
                    to: names,
                    subject: d.fields.subject,
                    date,
                });
            }
        }
        let sql = server_drafts_sql();
        let rows = self
            .db
            .prepare(&sql)?
            .query_map(params![account, limit as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, i64>(5)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (a, id, conversation, subject, preview, date) in rows {
            let to = self
                .db
                .prepare("SELECT name,endpoint FROM recipients WHERE a=?1 AND entry=?2 ORDER BY role DESC,ordinal LIMIT 32")?
                .query_map([&a, &id], |r| Ok(crate::text::best_name(&r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.as_deref())))?
                .collect::<rusqlite::Result<_>>()?;
            out.push(DraftRow { on_server: false, went: false, account: a, id, local: false, revision: 0, conversation: Some(conversation), to, subject, preview: crate::text::preview(&preview, 200), date });
        }
        out.sort_by(|x, y| y.date.cmp(&x.date).then_with(|| x.id.cmp(&y.id)));
        out.truncate(limit);
        Ok(out)
    }
}

/// How many messages have no header evidence, from the kept tally, without the copies of sent mail
/// that REPAIR_ALL leaves out: those a send here names. (Another device's come without their send, and
/// are looked up like any message.) They are counted among the messages, not the sends: a send can
/// still name a copy that has gone, and each of those would hide one message. A copy's name ends in
/// its send's number, which finds the send.
const REPAIR_LEFT: &str = "SELECT coalesce((SELECT entries-signals FROM entry_tally WHERE a=?1),0)
    -(SELECT count(*) FROM entries e WHERE e.a=?1 AND e.id>=?1||':out:' AND e.id<?1||':out;'
      AND NOT EXISTS(SELECT 1 FROM mail_signals s WHERE (s.a,s.entry)=(e.a,e.id))
      AND EXISTS(SELECT 1 FROM submission u WHERE u.id=CAST(substr(e.id,length(?1)+6) AS INTEGER) AND u.a=e.a AND u.local_entry=e.id))";
const REPAIR_ALL: &str = "SELECT e.id FROM entries e WHERE e.a=?1 AND (NOT EXISTS(SELECT 1 FROM mail_signals s WHERE (s.a,s.entry)=(e.a,e.id))
                  OR EXISTS(SELECT 1 FROM compose_headers h WHERE (h.a,h.entry)=(e.a,e.id) AND h.bcc IS NULL)
                     AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='drafts'))
                AND NOT EXISTS(SELECT 1 FROM submission u WHERE u.a=e.a AND u.local_entry=e.id) ORDER BY e.date_ms DESC,e.id LIMIT ?2";
/// REPAIR_ALL when every message has its evidence: only drafts read before Bcc was kept are left.
/// CROSS JOIN keeps the order, from the Drafts folders on.
const REPAIR_DRAFTS: &str = "SELECT DISTINCT e.id FROM collections b CROSS JOIN memberships m ON (m.box,m.a)=(b.id,b.a)
    CROSS JOIN compose_headers h ON (h.a,h.entry)=(m.a,m.entry) CROSS JOIN entries e ON (e.a,e.id)=(m.a,m.entry)
    WHERE b.a=?1 AND b.role='drafts' AND h.bcc IS NULL
      AND NOT EXISTS(SELECT 1 FROM submission u WHERE u.a=e.a AND u.local_entry=e.id) ORDER BY e.date_ms DESC,e.id LIMIT ?2";
impl Store {
    /// Already-synced provider messages with no header evidence yet (synced before signals
    /// were read), newest first. Local copies of sent mail are left out.
    pub fn repair_targets(&self, a: &str, limit: usize) -> Result<Vec<String>> {
        // Asked after every sync round: messages are gone through only while one lacks evidence.
        let left: i64 = self
            .db
            .prepare_cached(REPAIR_LEFT)?
            .query_row([a], |r| r.get(0))?;
        Ok(self
            .db
            .prepare_cached(if left > 0 { REPAIR_ALL } else { REPAIR_DRAFTS })?
            .query_map(params![a, limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Messages held locally, and the provider's own count when it reported one.
    pub fn inventory(&self, a: &str) -> Result<(usize, Option<usize>)> {
        let n: usize = self.db.query_row("SELECT coalesce((SELECT entries FROM entry_tally WHERE a=?1),0)", [a], |r| r.get::<_, i64>(0))?.max(0) as usize;
        let est = if self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='inventory_estimate')", [], |r| r.get::<_, bool>(0))? {
            self.db.query_row("SELECT messages FROM inventory_estimate WHERE a=?1", [a], |r| r.get::<_, i64>(0)).optional()?.map(|v| v.max(0) as usize)
        } else {
            None
        };
        Ok((n, est))
    }
    /// Messages synced before header evidence was kept: all messages minus those with evidence,
    /// minus this app's own local copies of sent mail (from the triggered tally, not a scan).
    pub fn repair_pending(&self, a: &str) -> Result<usize> {
        let (n, k): (i64, i64) = self.db.query_row("SELECT coalesce((SELECT entries FROM entry_tally WHERE a=?1),0),coalesce((SELECT signals FROM entry_tally WHERE a=?1),0)", [a], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let local: i64 = self.db.query_row("SELECT count(*) FROM submission WHERE a=?1 AND local_entry IS NOT NULL", [a], |r| r.get(0))?;
        Ok((n - k - local).max(0) as usize)
    }
    /// The provider no longer has this message: record that its headers were looked for, so
    /// the repair does not ask again. Sync removes the message itself.
    pub fn signals_unavailable(&self, a: &str, entry: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO mail_signals SELECT a,id,1 FROM entries WHERE a=?1 AND id=?2 ON CONFLICT(a,entry) DO NOTHING",
            params![a, entry],
        )?;
        Ok(())
    }
}

/// The words of a draft that was sent from elsewhere, kept as a draft of their own.
pub(crate) fn put_kept(tx: &rusqlite::Transaction<'_>, d: &Draft) -> Result<()> {
    tx.execute("INSERT INTO compose_draft VALUES(?1,?2,?3,?4)", params![d.id, d.account, d.revision, json(d)?])?;
    Ok(())
}
/// A message's copies on the account, by which it is found out whether it was sent from elsewhere.
pub struct Copies {
    pub entries: Vec<String>,
    pub mids: Vec<String>,
    pub looks: Vec<inbox_source::SentLook>,
    /// The person was asked, and wants it sent.
    pub anyway: bool,
    /// It may have gone before ("Send again"): looked for once more right before it is sent.
    pub again: bool,
    /// There was a Sent folder when it was sent and its end wasn't known.
    pub had_sent: bool,
    /// There is, or was, another version of the draft than the one saved from here.
    pub other: bool,
    /// The draft says that it may have gone from elsewhere (`Draft::went`).
    pub went: Option<String>,
}
/// A copy's subject, To (lowercased), date and Message-ID (round 11).
pub(crate) type CopyLook = (String, Vec<String>, i64, Option<String>);
/// One message's look, from what the store has of it.
pub(crate) fn entry_look(db: &rusqlite::Connection, a: &str, entry: &str) -> Result<Option<CopyLook>> {
    let row: Option<(String, i64, Option<String>)> = db.query_row("SELECT coalesce(h.subject,''),e.date_ms,h.mid FROM entries e LEFT JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) WHERE e.a=?1 AND e.id=?2", params![a, entry], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((subject, date, mid)) = row else { return Ok(None) };
    let to: Vec<String> = db.prepare("SELECT lower(endpoint) FROM recipients WHERE a=?1 AND entry=?2 AND role='to' AND endpoint IS NOT NULL ORDER BY ordinal")?.query_map(params![a, entry], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(Some((subject, to, date, mid.filter(|m| !m.trim().is_empty()))))
}
/// How a submission's copies on the account look now, from what the store has of them.
fn copy_looks(db: &rusqlite::Connection, id: i64) -> Result<Vec<CopyLook>> {
    let rows: Vec<(String, String, String, i64, Option<String>)> = db.prepare("SELECT k.a,k.entry,coalesce(h.subject,''),e.date_ms,h.mid FROM draft_cleanup k JOIN entries e ON (e.a,e.id)=(k.a,k.entry) LEFT JOIN compose_headers h ON (h.a,h.entry)=(k.a,k.entry) WHERE k.after_op=?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut out = vec![];
    for (a, entry, subject, date, mid) in rows {
        let to: Vec<String> = db.prepare("SELECT lower(endpoint) FROM recipients WHERE a=?1 AND entry=?2 AND role='to' AND endpoint IS NOT NULL ORDER BY ordinal")?.query_map(params![a, entry], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        out.push((subject, to, date, mid.filter(|m| !m.trim().is_empty())));
    }
    Ok(out)
}
/// One accepted message of a delivery or identities check (round 12: its leftovers are found
/// by the check's token in the subject and the Message-ID kept here, nothing else).
#[derive(Clone, Debug)]
pub struct CheckSent {
    pub id: i64,
    pub a: String,
    pub mid: String,
    pub remote_entry: Option<String>,
    pub subject: String,
}
/// The bracketed token a check's subject carries ("[delivery check 18f4e62e]"), if any.
/// The send check's subject begins with it ("[Inbox test] Account-to-account delivery").
pub const SEND_CHECK_TAG: &str = "[Inbox test]";
pub fn check_token(subject: &str) -> Option<&str> {
    // Round 12: the send check's own messages (the test and its reply) carry one marker too, so
    // a cleanup covers every kind of test message a check sends.
    if let Some(i) = subject.find(SEND_CHECK_TAG) {
        return Some(&subject[i..i + SEND_CHECK_TAG.len()]);
    }
    for tag in ["[delivery check ", "[identity check "] {
        if let Some(i) = subject.find(tag) {
            let rest = &subject[i..];
            let end = rest.find(']')?;
            let token = &rest[tag.len()..end];
            if token.len() == 8 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(&rest[..=end]);
            }
        }
    }
    None
}
impl Store {
    /// Every accepted message of a check sent from these accounts (all accounts when empty).
    /// Round 12: a check's message still held or scheduled (the app quit inside its hold)
    /// canceled: a check never sends later on its own. How many.
    pub fn cancel_held_checks(&self) -> Result<usize> {
        Ok(self.db.execute("UPDATE submission SET state='canceled' WHERE state IN ('held','scheduled') AND (check_to IS NOT NULL OR json_extract(draft,'$.action')='DeliveryDiagnostic')", [])?)
    }
    /// Round 12: every check's test messages stored here and not in Trash, by account: the
    /// sender's copy by the ID the provider answered; received copies by the Message-ID sent
    /// with or the one the provider stored for the sender's copy; each carrying the check's
    /// marker in its subject. Local copies not yet matched are left (they go when matched).
    pub fn check_copies(&self) -> Result<Vec<(String, Vec<String>)>> {
        let mut out: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = Default::default();
        for c in self.check_sent(&[])? {
            let Some(token) = check_token(&c.subject).map(str::to_owned) else { continue };
            let mut mids = vec![c.mid.trim_matches(['<', '>']).to_ascii_lowercase()];
            if let Some(e) = &c.remote_entry
                && let Some(m) = self.db.query_row("SELECT mid FROM compose_headers WHERE a=?1 AND entry=?2", params![c.a, e], |r| r.get::<_, String>(0)).optional()?
            {
                mids.push(m.trim_matches(['<', '>']).to_ascii_lowercase());
            }
            let mut q = self.db.prepare("SELECT e.a,e.id FROM entries e JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) WHERE ((e.a=?1 AND e.id=?2) OR lower(trim(h.mid,'<>')) IN (?3,?4)) AND instr(h.subject,?5)>0 AND e.id NOT LIKE '%:out:%' AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE m.a=e.a AND m.entry=e.id AND b.role='trash')")?;
            let rows = q.query_map(params![c.a, c.remote_entry.clone().unwrap_or_default(), mids[0], mids.get(1).cloned().unwrap_or_else(|| mids[0].clone()), token], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for r in rows {
                let (a, e) = r?;
                out.entry(a).or_default().insert(e);
            }
        }
        Ok(out.into_iter().map(|(a, v)| (a, v.into_iter().collect())).collect())
    }
    pub fn check_sent(&self, accounts: &[String]) -> Result<Vec<CheckSent>> {
        let rows: Vec<(i64, String, String, Option<String>, String)> = self.db.prepare("SELECT id,a,mid,remote_entry,coalesce(json_extract(draft,'$.fields.subject'),'') FROM submission WHERE state='accepted' ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows.into_iter()
            .filter(|r| accounts.is_empty() || accounts.contains(&r.1))
            .filter(|r| check_token(&r.4).is_some())
            .map(|(id, a, mid, remote_entry, subject)| CheckSent { id, a, mid, remote_entry, subject })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_source as s;
    use rusqlite::{Connection, StatementStatus::VmStep};

    /// The repair search as it was, which went through every message each time.
    const BEFORE: &str = "SELECT e.id FROM entries e WHERE e.a=?1 AND (NOT EXISTS(SELECT 1 FROM mail_signals s WHERE (s.a,s.entry)=(e.a,e.id))
                  OR EXISTS(SELECT 1 FROM compose_headers h WHERE (h.a,h.entry)=(e.a,e.id) AND h.bcc IS NULL)
                     AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='drafts'))
                AND NOT EXISTS(SELECT 1 FROM submission u WHERE u.a=e.a AND u.local_entry=e.id) ORDER BY e.date_ms DESC,e.id LIMIT ?2";

    struct Profile(std::path::PathBuf);
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }
    fn store(name: &str) -> Result<(Profile, Store)> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = Profile(std::env::temp_dir().join(format!(
            "inbox-repair-{name}-{}-{stamp}",
            std::process::id()
        )));
        let store = Store::create(&dir.0, None, true)?;
        store.init_credentials()?;
        store.init_google()?;
        store.init_outbox()?;
        store.init_submissions()?;
        store.init_attachments()?;
        store.init_search()?;
        Ok((dir, store))
    }
    /// An account with an inbox, a Sent folder and two Drafts folders.
    fn account(db: &Connection, a: &str) -> Result<()> {
        db.execute(
            "INSERT INTO accounts VALUES(?1,?1,'imap',?1,?1,0,'labels',0)",
            [a],
        )?;
        for (id, role) in [
            ("i", "inbox"),
            ("s", "sent"),
            ("d", "drafts"),
            ("d2", "drafts"),
        ] {
            db.execute(
                "INSERT INTO collections VALUES(?1,?1||':'||?2,?2,?3)",
                params![a, id, role],
            )?;
        }
        Ok(())
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Bcc {
        /// Its headers were never kept.
        NoHeaders,
        /// Kept before Bcc was.
        Unread,
        Read,
    }
    fn message(
        db: &Connection,
        a: &str,
        id: &str,
        date: i64,
        boxes: &[&str],
        evidence: bool,
        bcc: Bcc,
    ) -> Result<()> {
        db.execute(
            "INSERT INTO conversations VALUES(?1,?2,'t',?3,'People',0)",
            params![a, id, date],
        )?;
        db.execute("INSERT INTO entries(a,id,conversation,author,date_ms,preview,unread,starred) VALUES(?1,?2,?2,'x',?3,'',0,0)", params![a, id, date])?;
        if evidence {
            db.execute("INSERT INTO mail_signals VALUES(?1,?2,1)", [a, id])?;
        }
        if bcc != Bcc::NoHeaders {
            db.execute("INSERT INTO compose_headers(a,entry,mid,refs,reply_to,subject,bcc) VALUES(?1,?2,'','[]','[]','',?3)", params![a, id, (bcc == Bcc::Read).then_some("[]")])?;
        }
        for b in boxes {
            db.execute(
                "INSERT INTO memberships VALUES(?1,?2,?1||':'||?3)",
                [a, id, b],
            )?;
        }
        Ok(())
    }
    /// An accepted send, 20 KB of it, and the copy of it kept here (or gone, the send still naming it).
    fn sent(
        db: &Connection,
        a: &str,
        date: i64,
        boxes: &[&str],
        bcc: Bcc,
        gone: bool,
    ) -> Result<()> {
        db.execute("INSERT INTO submission(a,state,due,mid,draft,raw,envelope,sender,name,reply) VALUES(?1,'accepted',?2,hex(randomblob(16)),'{}',zeroblob(20000),'[]','','',0)", params![a, date])?;
        let n = db.last_insert_rowid();
        let id = format!("{a}:out:{n}");
        db.execute(
            "UPDATE submission SET local_entry=?2 WHERE id=?1",
            params![n, id],
        )?;
        if !gone {
            message(db, a, &id, date, boxes, false, bcc)?;
        }
        Ok(())
    }
    fn before(store: &Store, a: &str, limit: usize) -> Result<(Vec<String>, i32)> {
        let mut q = store.db.prepare(BEFORE)?;
        let ids = q
            .query_map(params![a, limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok((ids, q.get_status(VmStep)))
    }
    /// repair_targets, and SQLite's own count of the steps its statements took.
    fn counted(store: &Store, a: &str, limit: usize) -> Result<(Vec<String>, i32)> {
        let all = [REPAIR_LEFT, REPAIR_ALL, REPAIR_DRAFTS];
        for sql in all {
            store.db.prepare_cached(sql)?.reset_status(VmStep);
        }
        let ids = store.repair_targets(a, limit)?;
        let mut steps = 0;
        for sql in all {
            steps += store.db.prepare_cached(sql)?.get_status(VmStep);
        }
        assert!(steps > 0, "its statements are not the ones counted");
        Ok((ids, steps))
    }

    /// A draft that went out from another device: its words are said to be in the sent message only if
    /// every one of them is.
    #[test]
    fn words_went_only_if_the_sent_message_has_them_all() -> Result<()> {
        let (_dir, mut st) = store("went-whole")?;
        account(&st.db, "a")?;
        message(&st.db, "a", "m1", 1, &["s"], true, Bcc::Read)?;
        st.db.execute_batch("UPDATE compose_headers SET subject='Lease' WHERE entry='m1'; DELETE FROM recipients WHERE entry='m1'; DELETE FROM parts WHERE entry='m1';
            INSERT INTO recipients(a,entry,role,ordinal,name,endpoint) VALUES('a','m1','to',0,'Kim','kim@example.com');
            INSERT INTO parts(a,entry,id,mime,size,downloadable,readable) VALUES('a','m1','1','text/plain',7,1,'Signed, and more.');")?;
        let mut d = inbox_mail::make_draft_at("a", &[], inbox_mail::Mode::New, None, 0).expect("a draft");
        d.fields = Fields { to: vec!["Kim <kim@example.com>".into()], subject: "Lease".into(), body: "Signed, and more.".into(), ..Fields::default() };
        st.save_new_draft(&d)?;
        st.draft_save_begin(&d.id, "a", "copy@example.com", None)?;
        assert!(st.went_whole(&d.id, &d)?.is_none(), "not sent yet");
        st.draft_sent_elsewhere(&d.id, Some("m1"), None)?;
        let went = |st: &Store, d: &Draft| st.went_whole(&d.id, d).map(|w| w.map(|(sent, files)| (sent, files.into_iter().map(|f| f.name).collect::<Vec<_>>())));
        assert_eq!(went(&st, &d)?, Some(("m1".to_owned(), vec![])));
        st.db.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable) VALUES('a','m1','2','application/pdf','lease.pdf',9,1)", [])?;
        assert_eq!(went(&st, &d)?, Some(("m1".to_owned(), vec!["lease.pdf".to_owned()])), "and which files it has");
        d.fields.body = "Signed, and more. And this, written later.".into();
        assert!(st.went_whole(&d.id, &d)?.is_none());
        // A reply carries what it quotes: that was sent too, and is no reason to doubt it.
        st.db.execute("UPDATE parts SET readable='Yes.\n\nOn Monday, Kim wrote:\n> Is it signed?' WHERE entry='m1'", [])?;
        let yes = |d: &mut Draft, body: &str| d.set_parts(Fields { to: vec!["Kim <kim@example.com>".into()], subject: "Lease".into(), body: body.into(), ..Fields::default() }, "On Monday, Kim wrote:\n> Is it signed?".into());
        yes(&mut d, "Yes.");
        assert_eq!(went(&st, &d)?.map(|w| w.0).as_deref(), Some("m1"));
        yes(&mut d, "Yes. And no.");
        assert!(st.went_whole(&d.id, &d)?.is_none());
        Ok(())
    }

    /// Sent from elsewhere, and the message there was read and has all of it: no second draft, and whoever
    /// still has those words is told that they went. Written on since it was compared, they stay.
    #[test]
    fn a_draft_that_went_whole_leaves_no_second_one() -> Result<()> {
        for typed_since in [false, true] {
            let (_dir, mut st) = store(if typed_since { "went-typed" } else { "went" })?;
            account(&st.db, "a")?;
            message(&st.db, "a", "m1", 1, &["s"], true, Bcc::Read)?;
            let mut d = inbox_mail::make_draft_at("a", &[], inbox_mail::Mode::New, None, 0).expect("a draft");
            d.set_parts(Fields { to: vec!["Kim <kim@example.com>".into()], subject: "Lease".into(), body: "Yes.".into(), ..Fields::default() }, "On Monday, Kim wrote:\n> Is it?".into());
            st.save_new_draft(&d)?;
            st.draft_save_begin(&d.id, "a", "copy@example.com", None)?;
            let compared = d.revision;
            if typed_since {
                let mut f = d.fields.clone();
                f.body = "Yes. And one more.".into();
                st.save_draft(&d.id, d.revision, f, None)?;
            }
            // (Its text isn't here, as with every message just sent from elsewhere.)
            let kept = st.draft_sent_elsewhere(&d.id, Some("m1"), Some(compared))?;
            assert_eq!(kept.is_some(), typed_since);
            assert_eq!(st.went_whole(&d.id, &d)?.is_some(), !typed_since, "as it was compared");
            d.fields.body.push_str(" Not that.");
            assert!(st.went_whole(&d.id, &d)?.is_none());
        }
        Ok(())
    }

    /// A scanner's mail is a file and no text: it's answered and forwarded as it is. One whose text isn't
    /// here yet, or whose parts aren't known, still has to be fetched.
    #[test]
    fn a_mail_that_is_only_a_file_can_be_forwarded() -> Result<()> {
        let (_dir, st) = store("only-file")?;
        account(&st.db, "a")?;
        let part = |entry: &str, id: &str, mime: &str, name: Option<&str>| {
            st.db.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable) VALUES('a',?1,?2,?3,?4,9,1)", params![entry, id, mime, name])
        };
        for id in ["scan", "text", "named", "gmail", "none"] {
            message(&st.db, "a", id, 1, &["i"], true, Bcc::Read)?;
        }
        part("scan", "1", "application/pdf", Some("scan.pdf"))?;
        part("text", "1", "text/plain", None)?;
        part("text", "2", "application/pdf", Some("scan.pdf"))?;
        part("named", "1", "text/plain", Some("notes.txt"))?;
        part("gmail", "1", "message/rfc822", None)?;
        let text = |id: &str| st.origin("a", id).map(|o| o.map(|o| o.text));
        assert_eq!(text("scan")?.as_deref(), Some(""));
        assert_eq!(text("named")?.as_deref(), Some(""));
        for id in ["text", "gmail", "none"] {
            assert!(matches!(text(id), Err(Error::Invalid("hydrate original first"))), "{id}");
        }
        Ok(())
    }

    #[test]
    fn repair_search_finds_what_it_found_before() -> Result<()> {
        use Bcc::{NoHeaders, Read, Unread};
        let (_dir, store) = store("same")?;
        let db = &store.db;
        for a in ["empty", "whole", "one", "gone", "drafts", "lead", "whole:out"] {
            account(db, a)?;
        }
        // Everything read. Its own copies never have evidence, wherever they are.
        message(db, "whole", "whole:m1", 1, &["i"], true, Read)?;
        message(db, "whole", "whole:m2", 2, &["d"], true, Read)?;
        message(db, "whole", "whole:m3", 3, &["i"], true, Unread)?;
        message(db, "whole", "whole:m4", 4, &["d"], true, NoHeaders)?;
        sent(db, "whole", 5, &["s"], Read, false)?;
        sent(db, "whole", 6, &["d"], Unread, false)?;
        message(db, "one", "one:m1", 1, &["i"], true, Read)?;
        message(db, "one", "one:m2", 2, &["i"], false, Read)?;
        sent(db, "one", 3, &["s"], Read, false)?;
        // Two sends name copies that have gone: neither may hide the message without evidence.
        message(db, "gone", "gone:m1", 1, &["i"], false, NoHeaders)?;
        message(db, "gone", "gone:m2", 2, &["i"], true, Read)?;
        sent(db, "gone", 3, &["s"], Read, true)?;
        sent(db, "gone", 4, &["s"], Read, true)?;
        // In both Drafts folders: once. Same date: by ID.
        message(db, "drafts", "drafts:m1", 1, &["d", "d2"], true, Unread)?;
        message(db, "drafts", "drafts:m3", 2, &["d2"], true, Unread)?;
        message(db, "drafts", "drafts:m2", 2, &["d", "i"], true, Unread)?;
        message(db, "drafts", "drafts:m4", 3, &["d"], true, Read)?;
        // Copies another device sent, without their sends: they are asked about, also where a send here
        // has the same number and names no copy.
        message(db, "lead", "lead:m1", 1, &["i"], true, Read)?;
        message(db, "lead", "lead:out:9000", 5, &["s"], false, Read)?;
        sent(db, "lead", 6, &["s"], Read, false)?;
        db.execute("INSERT INTO submission(id,a,state,due,mid,draft,raw,envelope,sender,name,reply) VALUES(9001,'lead','held',1,'<x@x.test>','{}',x'00','[]','','',0)", [])?;
        message(db, "lead", "lead:out:9001", 4, &["s"], false, Read)?;
        // Its name begins as another account's copies do.
        message(db, "whole:out", "whole:out:m1", 1, &["i"], false, Read)?;
        for (a, want) in [
            ("empty", vec![]),
            ("nobody", vec![]),
            ("whole", vec![]),
            ("one", vec!["one:m2"]),
            ("gone", vec!["gone:m1"]),
            ("drafts", vec!["drafts:m2", "drafts:m3", "drafts:m1"]),
            ("lead", vec!["lead:out:9000", "lead:out:9001"]),
            ("whole:out", vec!["whole:out:m1"]),
        ] {
            assert_eq!(store.repair_targets(a, 12)?, want, "{a}");
            assert_eq!(before(&store, a, 12)?.0, want, "{a}, as it was");
        }
        // The provider has neither: they are marked, and nothing is pending any more.
        assert_eq!(store.repair_pending("lead")?, 2);
        for copy in store.repair_targets("lead", 12)? {
            store.signals_unavailable("lead", &copy)?;
        }
        assert_eq!(store.repair_targets("lead", 12)?, [""; 0]);
        assert_eq!(store.repair_pending("lead")?, 0);
        Ok(())
    }

    #[test]
    fn repair_search_agrees_on_mixed_mailboxes() -> Result<()> {
        let (_dir, store) = store("mixed")?;
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut roll = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let accounts: Vec<String> = (0..300)
            .map(|i| format!("a{i}{}", ["", ":out", "%"][i % 3]))
            .collect();
        store.db.execute_batch("BEGIN")?;
        for a in &accounts {
            account(&store.db, a)?;
            // Two in three are read through, one in ten is empty.
            let (whole, empty) = (roll(3) > 0, roll(10) == 0);
            for m in 0..if empty { 0 } else { 1 + roll(25) } {
                let boxes: Vec<&str> = ["i", "s", "d", "d2"]
                    .into_iter()
                    .filter(|_| roll(3) == 0)
                    .collect();
                let bcc = [Bcc::NoHeaders, Bcc::Unread, Bcc::Read, Bcc::Read][roll(4) as usize];
                let evidence = whole || roll(3) > 0;
                message(
                    &store.db,
                    a,
                    &format!("{a}:m{m}"),
                    roll(8) as i64,
                    &boxes,
                    evidence,
                    bcc,
                )?;
            }
            for _ in 0..roll(5) {
                let bcc = if roll(4) == 0 { Bcc::Unread } else { Bcc::Read };
                sent(
                    &store.db,
                    a,
                    roll(8) as i64,
                    &[["s", "d"][roll(2) as usize]],
                    bcc,
                    roll(4) == 0,
                )?;
                if roll(6) == 0 {
                    // A copy that has evidence all the same.
                    store.db.execute("INSERT INTO mail_signals SELECT a,id,1 FROM entries WHERE a=?1 AND id>=?1||':out:' AND id<?1||':out;' ORDER BY id DESC LIMIT 1 ON CONFLICT DO NOTHING", [a])?;
                }
            }
            // One in eight has copies without their sends.
            for n in 0..if roll(8) == 0 { 1 + roll(3) } else { 0 } {
                message(&store.db, a, &format!("{a}:out:{}", 1_000_000 + n), roll(8) as i64, &["s"], roll(4) == 0, Bcc::Read)?;
            }
        }
        store.db.execute_batch("COMMIT")?;
        let (mut messages, mut drafts, mut nothing) = (0, 0, 0);
        for a in &accounts {
            for limit in [1, 12, 48] {
                assert_eq!(
                    store.repair_targets(a, limit)?,
                    before(&store, a, limit)?.0,
                    "{a}, at most {limit}"
                );
            }
            let left: i64 = store.db.query_row(REPAIR_LEFT, [a], |r| r.get(0))?;
            match store.repair_targets(a, 1)?.len() {
                0 => nothing += 1,
                _ if left > 0 => messages += 1,
                _ => drafts += 1,
            }
        }
        assert!(
            messages > 30 && drafts > 30 && nothing > 30,
            "each kind was asked about: {messages}, {drafts}, {nothing}"
        );
        Ok(())
    }

    #[test]
    fn repair_search_uses_its_indexes() -> Result<()> {
        let (_dir, store) = store("plan")?;
        for (sql, uses) in [
            (
                REPAIR_LEFT,
                &[
                    "SEARCH entry_tally USING PRIMARY KEY (a=?)",
                    "SEARCH e USING COVERING INDEX sqlite_autoindex_entries_1 (a=? AND id>? AND id<?)",
                    "SEARCH u EXISTS USING INTEGER PRIMARY KEY (rowid=?)",
                ][..],
            ),
            (
                REPAIR_DRAFTS,
                &[
                    "SEARCH b USING INDEX by_role (a=? AND role=?)",
                    "SEARCH m USING COVERING INDEX in_scope (box=? AND a=?)",
                    "SEARCH h USING INDEX sqlite_autoindex_compose_headers_1 (a=? AND entry=?)",
                    "SEARCH e USING INDEX sqlite_autoindex_entries_1 (a=? AND id=?)",
                ][..],
            ),
        ] {
            let mut q = store.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
            let n = q.parameter_count();
            let plan = q
                .query_map(
                    rusqlite::params_from_iter(["a", "1"].into_iter().take(n)),
                    |r| r.get::<_, String>(3),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for part in uses {
                assert!(plan.iter().any(|p| p == part), "{part}: {plan:#?}");
            }
            assert!(
                !plan
                    .iter()
                    .any(|p| p.starts_with("SCAN") && p != "SCAN CONSTANT ROW"),
                "{plan:#?}"
            );
        }
        Ok(())
    }

    /// Steps on a repaired mailbox of so many messages, with 20 drafts and 40 copies of sent
    /// mail: as it was, and now.
    fn repaired(messages: i64) -> Result<(i32, i32)> {
        let (_dir, store) = store(&format!("steps-{messages}"))?;
        let a = "me@x.test";
        store.db.execute_batch("BEGIN")?;
        account(&store.db, a)?;
        for sql in [
            "INSERT INTO conversations SELECT ?1,?1||':m'||i,'t',i,'People',0 FROM k",
            "INSERT INTO entries(a,id,conversation,author,date_ms,preview,unread,starred) SELECT ?1,?1||':m'||i,?1||':m'||i,'x',i,'',0,0 FROM k",
            "INSERT INTO mail_signals SELECT ?1,?1||':m'||i,1 FROM k",
            "INSERT INTO compose_headers(a,entry,mid,refs,reply_to,subject,bcc) SELECT ?1,?1||':m'||i,'','[]','[]','','[]' FROM k",
            "INSERT INTO memberships SELECT ?1,?1||':m'||i,?1||':i' FROM k",
        ] {
            store.db.execute(&format!("WITH RECURSIVE k(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM k WHERE i<?2) {sql}"), params![a, messages])?;
        }
        for i in 0..20 {
            message(
                &store.db,
                a,
                &format!("{a}:d{i}"),
                i,
                &["d"],
                true,
                Bcc::Read,
            )?;
        }
        for i in 0..40 {
            sent(&store.db, a, i, &["s"], Bcc::Read, false)?;
        }
        store.db.execute_batch("COMMIT")?;
        let clock = std::time::Instant::now();
        let (old, old_steps) = before(&store, a, 12)?;
        let old_time = clock.elapsed();
        let clock = std::time::Instant::now();
        let (new, new_steps) = counted(&store, a, 12)?;
        println!(
            "{messages} messages: {old_steps} steps in {old_time:?} before, {new_steps} in {:?} now",
            clock.elapsed()
        );
        assert!(old.is_empty() && new.is_empty());
        Ok((old_steps, new_steps))
    }

    #[test]
    fn repair_search_costs_the_same_in_a_large_mailbox() -> Result<()> {
        let (old_small, small) = repaired(1_000)?;
        let (old_large, large) = repaired(4_000)?;
        assert!(small < 2_000 && large < 2_000, "{small}, {large}");
        assert!(
            old_small > 10_000 && old_large > 3 * old_small,
            "it grew with the mailbox: {old_small}, {old_large}"
        );
        Ok(())
    }

    #[test]
    #[ignore = "a measurement: run with --ignored --nocapture"]
    fn repair_search_at_100_000_messages() -> Result<()> {
        assert!(repaired(100_000)?.1 < 2_000);
        Ok(())
    }

    #[test]
    fn first_repair_runs_to_its_end() -> Result<()> {
        let (_dir, mut store) = store("first")?;
        let a = "a";
        account(&store.db, a)?;
        // The drafts are the oldest: they are left when every message has its evidence.
        for i in 0..5 {
            message(
                &store.db,
                a,
                &format!("a:d{i}"),
                i,
                &["d", "d2"],
                true,
                Bcc::Unread,
            )?;
        }
        for i in 0..96 {
            message(
                &store.db,
                a,
                &format!("a:m{i}"),
                100 + i,
                &["i"],
                false,
                if i % 3 == 0 {
                    Bcc::Unread
                } else {
                    Bcc::NoHeaders
                },
            )?;
        }
        for i in 0..3 {
            sent(&store.db, a, 300 + i, &["s"], Bcc::Read, i == 0)?;
        }
        let mut batches = vec![];
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let ids = store.repair_targets(a, 12)?;
            assert_eq!(ids, before(&store, a, 12)?.0);
            if ids.is_empty() {
                break;
            }
            batches.push(ids.len());
            for id in ids {
                assert!(seen.insert(id.clone()), "{id} was asked for twice");
                // The provider no longer has this one.
                if id == "a:m50" {
                    store.signals_unavailable(a, &id)?;
                    continue;
                }
                let headers = s::MailHeaders {
                    unsubscribe: None,
                    unsubscribe_post: false,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: format!("<{id}@x.test>"),
                    refs: vec![],
                    reply_to: vec![],
                    subject: String::new(),
                    signals: s::Signals {
                        known: true,
                        ..Default::default()
                    },
                    authenticated: None,
                };
                store.ingest_target(a, vec![s::Change::MailHeaders { entry: id, headers }])?;
            }
        }
        assert_eq!(batches, [12, 12, 12, 12, 12, 12, 12, 12, 5]);
        assert_eq!(seen.len(), 101);
        assert_eq!(store.repair_pending(a)?, 0);
        Ok(())
    }

    /// "Send anyway" of one that may have gone, taken back before it goes: the draft still says so. It lost
    /// that, and Send didn't ask.
    #[test]
    fn a_send_anyway_taken_back_still_says_it_may_have_gone() -> Result<()> {
        let (_dir, mut store) = store("anyway-back")?;
        store.init_later()?;
        store.enable_projection(0)?;
        let a = "me@x.test";
        account(&store.db, a)?;
        for (n, anyway, way) in [(0, true, "undo"), (1, true, "cancel"), (2, true, "stop"), (3, false, "undo"), (4, false, "stop")] {
            let mut d = inbox_mail::make_draft(a, &[a.into()], inbox_mail::Mode::New, None).expect("draft");
            d.fields.to = vec!["alice@x.test".into()];
            d.fields.subject = format!("Msg {n}");
            d.from = Some(a.into());
            store.save_new_draft(&d)?;
            let f = inbox_mail::freeze_at(&d, "Me", a, 1000 + n, 0, &[]).expect("freeze");
            let id = store.hold(&d, f, "Me", a, 1000 + n, None, 10_000)?;
            if anyway {
                store.refuse_maybe_sent(id, None)?;
                store.send_anyway(id, 2_000)?;
            }
            match way {
                "undo" => drop(store.undo_send(id, 3_000)?),
                "cancel" => {
                    store.send_state(id, "submitting")?;
                    store.cancel_submitting(id)?;
                }
                _ => {
                    let tx = store.db.transaction()?;
                    Store::stop_held(&tx, a)?;
                    tx.commit()?;
                }
            }
            let went: Option<String> = store.db.query_row("SELECT json_extract(data,'$.went') FROM compose_draft WHERE id=?1", [&d.id], |r| r.get(0))?;
            assert_eq!(went.is_some(), anyway, "{n}, {way}");
        }
        Ok(())
    }

    #[test]
    fn scheduled_stays_in_outgoing_list_past_128_sends() -> Result<()> {
        let (_dir, mut store) = store("scheduled-limit")?;
        store.init_later()?;
        store.enable_projection(0)?;
        let a = "me@x.test";
        account(&store.db, a)?;
        let make = |store: &mut Store, n: usize| -> Result<i64> {
            let mut d = inbox_mail::make_draft(a, &[a.into()], inbox_mail::Mode::New, None)
                .expect("draft");
            d.fields.to = vec!["alice@x.test".into()];
            d.fields.subject = format!("Msg {n}");
            d.fields.body = format!("Body {n}");
            d.from = Some(a.into());
            store.save_new_draft(&d)?;
            let f = inbox_mail::freeze_at(&d, "Me", a, 1000 + n as i64, 0, &[]).expect("freeze");
            store.hold(&d, f, "Me", a, 1000 + n as i64, None, 10_000)
        };

        let scheduled = make(&mut store, 0)?;
        store.schedule_submission(scheduled, 9_000_000)?;
        let maybe = make(&mut store, 1)?;
        store.refuse_maybe_sent(maybe, None)?;

        for i in 2..135 {
            let id = make(&mut store, i)?;
            store.send_state(id, "accepted")?;
        }

        let listed: Vec<i64> = store.outgoing_list(a)?.into_iter().map(|o| o.id).collect();
        assert!(listed.contains(&scheduled), "scheduled send must remain in outgoing_list past 128 newer sends");
        assert!(listed.contains(&maybe), "unresolved MaybeSentElsewhere must remain in outgoing_list past 128 newer sends");
        assert_eq!(store.scheduled_due(9_000_000)?, vec![scheduled]);
        Ok(())
    }

    #[test]
    fn join_unsent_respects_one_hour_filing_grace_and_works_past_128_sends() -> Result<()> {
        let (_dir, mut store) = store("join-unsent-grace")?;
        store.init_later()?;
        store.enable_projection(0)?;
        let a = "me@x.test";
        account(&store.db, a)?;
        let now_ms: i64 = 10_000_000_000;
        let five_min_ago = now_ms - 5 * 60_000;
        let over_hour_ago = now_ms - 61 * 60_000;

        let make = |store: &mut Store, n: usize, at: i64| -> Result<i64> {
            let mut d = inbox_mail::make_draft(a, &[a.into()], inbox_mail::Mode::New, None).expect("draft");
            d.fields.to = vec!["alice@x.test".into()];
            d.fields.subject = format!("Msg {n}");
            d.fields.body = format!("Body {n}");
            d.from = Some(a.into());
            store.save_new_draft(&d)?;
            let f = inbox_mail::freeze_at(&d, "Me", a, at, 0, &[]).expect("freeze");
            store.hold(&d, f, "Me", a, at, None, 10_000)
        };

        // Unfiled Sent copy from 5 minutes ago blocks with FilingSent, even past 130 newer sends.
        let recent_filing = make(&mut store, 0, five_min_ago)?;
        store.send_state(recent_filing, "accepted")?;
        store.filing_state(recent_filing, "pending")?;
        for i in 1..=130 {
            let id = make(&mut store, i, now_ms - 10_000 + i as i64)?;
            store.send_state(id, "accepted")?;
        }
        assert_eq!(store.join_unsent(a, now_ms)?, JoinUnsent::FilingSent);

        // Once over an hour old, the unfiled Sent copy no longer blocks joining forever.
        store.db.execute("UPDATE submission SET due=?2 WHERE id=?1", params![recent_filing, over_hour_ago])?;
        assert_eq!(store.join_unsent(a, now_ms)?, JoinUnsent::None);

        // If the clock was set back so the timestamp is in the future (> now + 10 s), do not block past an hour.
        store.db.execute("UPDATE submission SET due=?2 WHERE id=?1", params![recent_filing, now_ms + 2 * 3_600_000])?;
        assert_eq!(store.join_unsent(a, now_ms)?, JoinUnsent::None);

        // A scheduled send and a MaybeSentElsewhere question still block with Work.
        let sched = make(&mut store, 200, five_min_ago)?;
        store.schedule_submission(sched, now_ms + 3_600_000)?;
        assert_eq!(store.join_unsent(a, now_ms)?, JoinUnsent::Work);
        store.send_state(sched, "canceled")?;
        assert_eq!(store.join_unsent(a, now_ms)?, JoinUnsent::None);

        let maybe = make(&mut store, 201, over_hour_ago)?;
        store.refuse_maybe_sent(maybe, None)?;
        assert_eq!(store.join_unsent(a, now_ms)?, JoinUnsent::Work);
        Ok(())
    }

    #[test]
    fn reconcile_copy_replaces_local_when_server_rewrites_from_to_own_address() -> Result<()> {
        let (_dir, mut store) = store("reconcile-rewritten")?;
        store.init_later()?;
        store.enable_projection(0)?;
        let a = "me@x.test";
        let sent_box = format!("{a}:s");
        let alias = "alias@custom.test";
        account(&store.db, a)?;
        store.db.execute(
            "INSERT INTO account_address VALUES(?1,?2,'Me',1,1000)",
            params![a, alias],
        )?;

        let make_accepted = |store: &mut Store, mid_hint: &str| -> Result<(i64, String)> {
            let mut d = inbox_mail::make_draft(a, &[a.into(), alias.into()], inbox_mail::Mode::New, None)
                .expect("draft");
            d.fields.to = vec!["alice@x.test".into()];
            d.fields.subject = format!("Subj {mid_hint}");
            d.fields.body = "Body".into();
            d.from = Some(alias.into());
            store.save_new_draft(&d)?;
            let f = inbox_mail::freeze_at(&d, "Me", alias, 2000, 0, &[]).expect("freeze");
            let mid = f.mid.clone();
            let id = store.hold(&d, f, "Me", alias, 2000, None, 10_000)?;
            store.send_state(id, "submitting")?;
            store.accepted(id, None, &format!("t:{mid_hint}"), &sent_box, "provider", 2000)?;
            Ok((id, mid))
        };

        // Case 1: Server rewrites From to the account's own primary address.
        let (sub_own, mid_own) = make_accepted(&mut store, "own")?;
        store.ingest_target(a, vec![
            s::Change::Entry(s::Entry {
                key: "srv:own".into(),
                conversation: "t:own".into(),
                date_ms: 2000,
                author: s::Actor { name: "Me".into(), endpoint: Some(a.into()) },
                preview: "Body".into(),
                size_estimate: None,
                unread: false,
                starred: false,
                to: vec![],
                cc: vec![],
                collections: vec![sent_box.clone()],
                parts: vec![],
                quoted: None,
                invite: None,
            }),
            s::Change::MailHeaders {
                entry: "srv:own".into(),
                headers: s::MailHeaders {
                    unsubscribe: None,
                    unsubscribe_post: false,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: mid_own,
                    refs: vec![],
                    reply_to: vec![],
                    subject: "Subj own".into(),
                    signals: Default::default(),
                    authenticated: None,
                },
            },
        ])?;

        // Rewritten-From check MUST still be recorded.
        let (passed, why): (i64, Option<String>) = store.db.query_row(
            "SELECT passed, why FROM identity_check WHERE a=?1 AND address=?2",
            params![a, alias],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((passed, why.as_deref()), (0, Some("rewritten")), "note_from warning must stay");

        // Local :out: placeholder MUST be reconciled and deleted (no duplicate in Sent).
        let local_left: Option<String> = store.db.query_row(
            "SELECT local_entry FROM submission WHERE id=?1",
            [sub_own],
            |r| r.get(0),
        )?;
        assert_eq!(local_left, None, "local_entry must be cleared after server copy arrives");
        let sent_count: i64 = store.db.query_row(
            "SELECT count(*) FROM entries WHERE a=?1 AND conversation='t:own'",
            [a],
            |r| r.get(0),
        )?;
        assert_eq!(sent_count, 1, "only the server Sent copy must remain");

        // Case 2: An unrelated third-party sender with the same Message-ID MUST NOT reconcile.
        let (sub_spoof, mid_spoof) = make_accepted(&mut store, "spoof")?;
        store.ingest_target(a, vec![
            s::Change::Entry(s::Entry {
                key: "srv:spoof".into(),
                conversation: "t:spoof".into(),
                date_ms: 2000,
                author: s::Actor { name: "Stranger".into(), endpoint: Some("stranger@evil.test".into()) },
                preview: "Body".into(),
                size_estimate: None,
                unread: false,
                starred: false,
                to: vec![],
                cc: vec![],
                collections: vec![sent_box],
                parts: vec![],
                quoted: None,
                invite: None,
            }),
            s::Change::MailHeaders {
                entry: "srv:spoof".into(),
                headers: s::MailHeaders {
                    unsubscribe: None,
                    unsubscribe_post: false,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: mid_spoof,
                    refs: vec![],
                    reply_to: vec![],
                    subject: "Subj spoof".into(),
                    signals: Default::default(),
                    authenticated: None,
                },
            },
        ])?;
        let spoof_local: Option<String> = store.db.query_row(
            "SELECT local_entry FROM submission WHERE id=?1",
            [sub_spoof],
            |r| r.get(0),
        )?;
        assert!(spoof_local.is_some(), "unrelated sender must NOT reconcile our local :out: copy");
        Ok(())
    }
}
