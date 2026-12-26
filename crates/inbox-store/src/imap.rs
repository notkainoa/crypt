use crate::{Error, Result, Store};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::BTreeSet;

#[derive(Clone)]
pub struct ImapAccount {
    pub name: String,
    pub display: String,
    pub host: String,
    pub port: u16,
    pub tls: String,
    pub user: String,
    pub ca: Option<String>,
    pub credential: String,
    pub file: bool,
    pub caps: String,
    /// Round 12: an OAuth account's client (JSON: Microsoft's application ID, tenant, test
    /// base); None for a password account.
    pub oauth: Option<String>,
    /// Round 12: the person let Inbox change mail on this server (ConfigureImapWrites: a write
    /// policy is kept); read only otherwise.
    pub writes: bool,
    /// Another device named its mail server, or its sending server: those are reached at public
    /// addresses only, looked up as each connection is made.
    pub imap_public: bool,
    pub smtp_public: bool,
}

/// Compare mailbox identities without putting the IMAP host or login name in a feed page.
pub(crate) fn mailbox_digest(host: &str, port: u16, user: &str) -> [u8; 32] {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let key = format!("imap:{host}\0{port}\0{user}");
    let mut hash = [0; 32];
    hash.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, key.as_bytes()).as_ref());
    hash
}

/// imap_accounts.public_only: the mail server, the sending server.
const PUBLIC_IMAP: i64 = 1;
const PUBLIC_SMTP: i64 = 2;
/// And, in the same flags: the person gave the account no outgoing server.
const RECEIVE_ONLY: i64 = 4;
impl Store {
    pub fn fixture(&self) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT fixture FROM profile", [], |r| r.get(0))?)
    }
    /// An IMAP account's folders the server no longer lists (`keep`: those it does): each goes
    /// with its messages (removed as a sync removes one, so conversations and lists follow),
    /// its sync position and its memberships. Returns how many went.
    pub fn forget_folders(&mut self, a: &str, keep: &[String]) -> Result<usize> {
        let prefix = format!("{a}:box:");
        let gone: Vec<String> = self.db.prepare("SELECT id FROM collections WHERE a=?1 AND substr(id,1,length(?2))=?2")?.query_map(params![a, prefix], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter(|b| !keep.contains(b)).collect();
        for b in &gone {
            let entries: Vec<String> = self.db.prepare("SELECT id FROM entries WHERE a=?1 AND substr(id,1,length(?2)+1)=?2||':'")?.query_map(params![a, b], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            self.ingest_target(a, entries.into_iter().map(inbox_source::Change::RemoveEntry).collect())?;
            let tx = self.db.transaction()?;
            tx.execute("DELETE FROM imap_location WHERE a=?1 AND folder=?2", params![a,b])?;
            tx.execute("DELETE FROM memberships WHERE a=?1 AND box=?2", params![a, b])?;
            tx.execute("DELETE FROM checkpoints WHERE a=?1 AND stream=?2", params![a, b])?;
            tx.execute("DELETE FROM collections WHERE a=?1 AND id=?2", params![a, b])?;
            Self::publish(&tx, true)?;
            tx.commit()?;
        }
        Ok(gone.len())
    }
    pub fn imap_accounts(&self) -> Result<Vec<ImapAccount>> {
        // (A profile from before round 12, opened to read, has no oauth column.)
        let oauth = if self.db.prepare("SELECT 1 FROM pragma_table_info('imap_accounts') WHERE name='oauth'")?.exists([])? { "oauth" } else { "NULL" };
        let public = if self.db.prepare("SELECT 1 FROM pragma_table_info('imap_accounts') WHERE name='public_only'")?.exists([])? { "coalesce(public_only,0)" } else { "0" };
        let writes = if self.db.prepare("SELECT 1 FROM sqlite_master WHERE name='write_policy'")?.exists([])? { "EXISTS(SELECT 1 FROM write_policy w WHERE w.a=imap_accounts.a)" } else { "0" };
        Ok(self.db.prepare(&format!("SELECT a,host,port,tls,username,test_ca,credential,fixture_file,server_caps,accounts.name,{oauth},{writes},{public} FROM imap_accounts JOIN accounts ON accounts.id=a ORDER BY a"))?
            .query_map([],|r|{let public:i64=r.get(12)?;Ok(ImapAccount{name:r.get(0)?,host:r.get(1)?,port:r.get(2)?,tls:r.get(3)?,user:r.get(4)?,ca:r.get(5)?,
                credential:r.get(6)?,file:r.get(7)?,caps:r.get(8)?,display:r.get(9)?,oauth:r.get(10)?,writes:r.get(11)?,imap_public:public&PUBLIC_IMAP!=0,smtp_public:public&PUBLIC_SMTP!=0})})?.collect::<rusqlite::Result<_>>()?)
    }
    /// The person gave the account no outgoing server as they added it: none is looked up for it.
    pub fn set_receive_only(&self, a: &str) -> Result<()> {
        self.db.execute("UPDATE imap_accounts SET public_only=coalesce(public_only,0)|?2 WHERE a=?1", params![a, RECEIVE_ONLY])?;
        Ok(())
    }
    pub fn receive_only(&self, a: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT coalesce(public_only,0)&?2 FROM imap_accounts WHERE a=?1", params![a, RECEIVE_ONLY], |r| r.get::<_, i64>(0)).optional()?.is_some_and(|v| v != 0))
    }
    /// Whether another device named the account's sending server.
    pub fn set_smtp_public(&self, a: &str, public: bool) -> Result<()> {
        let smtp = if public { PUBLIC_SMTP } else { 0 };
        self.db.execute("UPDATE imap_accounts SET public_only=(coalesce(public_only,0)&~?2)|?3 WHERE a=?1", params![a, PUBLIC_SMTP, smtp])?;
        Ok(())
    }
    pub fn synthetic_key(&self, name: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM accounts WHERE kind='synthetic' AND id=?1)",
            [name],
            |r| r.get(0),
        )?)
    }
    /// Reserve a credential handle without making an account visible. Crash recovery retries deletion.
    pub fn init_credentials(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS imap_signin_needed(a TEXT PRIMARY KEY REFERENCES imap_accounts(a) ON DELETE CASCADE);CREATE TABLE IF NOT EXISTS account_check_time(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,at_ms INTEGER NOT NULL);CREATE TABLE IF NOT EXISTS account_sync_time(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,at_ms INTEGER NOT NULL);CREATE TABLE IF NOT EXISTS pending_credential(handle TEXT PRIMARY KEY,host TEXT NOT NULL,fixture_file INTEGER NOT NULL)")?;
        // A pre-identity profile may have used its email address as its login. Do not
        // invent an address for a short username; SetImapIdentity supplies those.
        let legacy=self.db.prepare("SELECT i.a,i.username FROM imap_accounts i JOIN accounts a ON a.id=i.a WHERE a.endpoint IS NULL AND instr(i.username,'@')>0")?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, address) in legacy {
            if address
                .split_once('@')
                .is_some_and(|(l, r)| !l.is_empty() && !r.is_empty() && !r.contains('@'))
                && !address.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                self.db.execute(
                    "UPDATE accounts SET endpoint=?2 WHERE id=?1 AND endpoint IS NULL",
                    params![id, address],
                )?;
            }
        }
        Ok(())
    }
    /// The IMAP server an account reads from; None for one that isn't IMAP.
    pub fn imap_host(&self, a: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT host FROM imap_accounts WHERE a=?1", [a], |r| r.get(0)).optional()?)
    }
    /// Each folder is compared whole at its next round, once: by count and change number alone a mail
    /// that is missing here is never noticed when another is here too many. Not where the server names
    /// what was deleted (QRESYNC), nor Gmail, whose mail has an ID of its own.
    pub fn compare_folders_whole(&self) -> Result<usize> {
        Ok(self.db.execute(
            "UPDATE checkpoints SET checkpoint=rtrim(rtrim(checkpoint,'0123456789'),':') WHERE checkpoint GLOB '[0-9]*:[0-9]*:[0-9]*' AND continuation IS NULL AND a IN (SELECT a FROM imap_accounts WHERE instr(' '||upper(server_caps)||' ',' QRESYNC ')=0 AND instr(' '||upper(server_caps)||' ',' X-GM-EXT-1 ')=0)",
            [],
        )?)
    }
    pub fn imap_signin_needed(&self, a: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM imap_signin_needed WHERE a=?1)",
            [a],
            |r| r.get(0),
        )?)
    }
    pub fn reset_linked_submission(&mut self, a: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        if tx.execute(
            "DELETE FROM smtp_settings WHERE a=?1 AND credential IS NULL",
            [a],
        )? != 0
        {
            Self::stop_held(&tx, a)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn set_imap_signin_needed(&self, a: &str, needed: bool) -> Result<()> {
        self.db.execute(
            if needed {
                "INSERT OR IGNORE INTO imap_signin_needed VALUES(?1)"
            } else {
                "DELETE FROM imap_signin_needed WHERE a=?1"
            },
            [a],
        )?;
        Ok(())
    }
    pub fn pending_credentials(&self) -> Result<Vec<(String, String, bool)>> {
        Ok(self
            .db
            .prepare("SELECT handle,host,fixture_file FROM pending_credential")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Unfinished sign-ins' handles no table references (round 11): the only items the app's
    /// start may remove without the person asking. A referenced one (a crash between a table's
    /// write and the reservation's removal) is forgotten as a reservation, never removed.
    pub fn pending_credentials_unreferenced(&self) -> Result<Vec<(String, String, bool)>> {
        let mut out = vec![];
        for (h, host, file) in self.pending_credentials()? {
            if self.handle_referenced(&h)? {
                self.forget_reservation(&h)?;
            } else {
                out.push((h, host, file));
            }
        }
        Ok(out)
    }
    /// Whether any table of this profile names a credential handle.
    pub fn handle_referenced(&self, h: &str) -> Result<bool> {
        Ok(self.referenced_handles()?.iter().any(|x| x == h))
    }
    /// Every credential handle a table of this profile names (accounts' sign-ins, IMAP and SMTP
    /// passwords, named clients, a previous client's kept sign-in), and unfinished sign-ins.
    pub fn referenced_handles(&self) -> Result<Vec<String>> {
        let mut out = vec![];
        for (t, c) in [("google_accounts", "credential"), ("imap_accounts", "credential"), ("smtp_settings", "credential"), ("google_clients", "credential"), ("google_revoke_offer", "credential")] {
            let exists: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1)", [t], |r| r.get(0))?;
            if exists {
                out.extend(self.db.prepare(&format!("SELECT {c} FROM {t} WHERE {c} IS NOT NULL"))?.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?);
            }
        }
        Ok(out)
    }
    pub fn reserve_credential(&self, c: &ImapAccount) -> Result<()> {
        self.reserve_handle(&c.credential, &c.host, c.file)
    }
    pub fn reserve_handle(&self, key: &str, host: &str, file: bool) -> Result<()> {
        self.db.execute(
            "INSERT INTO pending_credential VALUES(?1,?2,?3)",
            params![key, host, file],
        )?;
        Ok(())
    }
    pub fn forget_reservation(&self, key: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM pending_credential WHERE handle=?1", [key])?;
        Ok(())
    }
    pub fn add_imap(&mut self, c: &ImapAccount, d: &inbox_source::Discovery) -> Result<()> {
        let tx = self.db.transaction()?;
        let attach = Self::unsigned_catalog(&tx, &c.name)?.is_some_and(|copy| {
            copy.kind == "imap"
                && copy.imap_mailbox == Some(mailbox_digest(&c.host, c.port, &c.user))
        });
        if !attach {
            tx.execute(
                "INSERT INTO accounts VALUES(?1,?3,'imap',?2,?4,180,?5,0)",
                params![c.name, d.identity.name, c.display, d.identity.endpoint, if d.filing == inbox_source::Filing::Labels { "labels" } else { "folders" }],
            )?;
        }
        tx.execute(
            "INSERT INTO imap_accounts(a,host,port,tls,username,test_ca,credential,fixture_file,server_caps) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                c.name,
                c.host,
                c.port,
                c.tls,
                c.user,
                c.ca,
                c.credential,
                c.file,
                c.caps
            ],
        )?;
        if c.oauth.is_some() {
            tx.execute("UPDATE imap_accounts SET oauth=?2 WHERE a=?1", params![c.name, c.oauth])?;
        }
        if c.imap_public {
            tx.execute("UPDATE imap_accounts SET public_only=?2 WHERE a=?1", params![c.name, PUBLIC_IMAP])?;
        }
        if !attach {
            super::register_collections(&tx, d)?;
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
    pub fn remove_imap(&mut self, a: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO pending_credential SELECT credential,host,(SELECT fixture FROM profile) FROM smtp_settings WHERE a=?1 AND credential IS NOT NULL",[a])?;
        if tx.execute("DELETE FROM imap_accounts WHERE a=?1", [a])? != 1 {
            return Err(Error::Invalid("not an IMAP account"));
        }
        for t in ["conversations", "collections", "checkpoints"] {
            tx.execute(&format!("DELETE FROM {t} WHERE a=?1"), [a])?;
        }
        tx.execute("DELETE FROM accounts WHERE id=?1", [a])?;
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn update_caps(&self, a: &str, caps: &str) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE imap_accounts SET server_caps=?2 WHERE a=?1 AND server_caps!=?2",
            [a, caps],
        )? != 0;
        if self.indexed && changed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(changed)
    }
    pub fn known(&self, a: &str) -> Result<Vec<inbox_source::ImapKnown>> {
        let base = "SELECT m.box,e.id,e.unread,e.starred FROM entries e JOIN memberships m ON(m.a,m.entry)=(e.a,e.id) WHERE e.a=?1 AND e.id NOT LIKE '%:out:%'";
        let ordered;
        let query = if self.has_imports()? {
            ordered = format!("{base} ORDER BY coalesce((SELECT ordinal FROM peer_entry_order WHERE (a,entry)=(e.a,e.id)),e.row_id),m.box");
            &ordered
        } else { base };
        let gmail = self.db.query_row("SELECT instr(' '||upper(server_caps)||' ', ' X-GM-EXT-1 ')>0 FROM imap_accounts WHERE a=?1", [a], |r|r.get::<_,bool>(0)).optional()?.unwrap_or(false);
        let legacy = format!("SELECT * FROM ({query}) WHERE id NOT LIKE '%:gm:%'");
        let mut known = self.db.prepare(if gmail { &legacy } else { query })?
            .query_map([a], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,None)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if gmail {
            known.extend(self.db.prepare("SELECT l.folder,l.location,e.unread,e.starred,l.entry FROM imap_location l JOIN entries e ON (e.a,e.id)=(l.a,l.entry) WHERE l.a=?1")?
                .query_map([a], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        Ok(known)
    }
    pub fn folder(&self, a: &str, id: &str) -> Result<String> {
        self.db.query_row(
        "SELECT id FROM collections WHERE a=?1 AND (id=?2 OR name=?2 OR (?2='inbox' AND role='inbox'))",[a,id],|r|r.get(0)).optional()?.ok_or(Error::Invalid("unknown mailbox"))
    }
    pub fn imap_thread(&self, id: &str) -> Result<(String, String)> {
        self.db.query_row("SELECT c.a,c.title FROM conversations c JOIN imap_accounts i ON i.a=c.a WHERE c.id=?1",[id],
        |r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::Invalid("unknown IMAP conversation"))
    }
    pub fn entry_flags(&self, a: &str, id: &str) -> Result<(bool, bool)> {
        Ok(self.db.query_row(
            "SELECT unread,starred FROM entries WHERE a=?1 AND id=?2",
            [a, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
}

/// v23 had no Gmail identity on disk. Replace a legacy row only after that exact
/// UIDVALIDITY/UID has supplied one. Preserve cached bytes, local drafts and queued
/// changes before the folder copy (and possibly its last conversation row) goes.
pub(super) fn fold_legacy_location(tx: &Transaction<'_>, a: &str, old: &str, new: &str) -> Result<()> {
    let legacy: Option<String> = tx.prepare_cached("SELECT conversation FROM entries WHERE a=?1 AND id=?2")?
        .query_row([a,old], |r| r.get(0)).optional()?;
    let Some(thread) = legacy else { return Ok(()) };
    let canonical: String = tx.query_row("SELECT conversation FROM entries WHERE a=?1 AND id=?2", [a,new], |r| r.get(0))?;
    tx.execute("UPDATE parts AS p SET (original,readable)=(SELECT original,readable FROM parts o WHERE (o.a,o.entry,o.id)=(p.a,?2,p.id))
        WHERE a=?1 AND entry=?3 AND original IS NULL AND EXISTS(SELECT 1 FROM parts o WHERE (o.a,o.entry,o.id)=(p.a,?2,p.id) AND o.original IS NOT NULL)", [a,old,new])?;
    for table in ["attachment_cache","imap_snippet","part_cut","draft_cleanup","local_fields","patches","server_attachment"] {
        tx.execute(&format!("UPDATE OR IGNORE {table} SET entry=?3 WHERE a=?1 AND entry=?2"), [a,old,new])?;
    }
    tx.execute("UPDATE draft_continues SET entry=?3 WHERE a=?1 AND entry=?2", [a,old,new])?;
    tx.execute("UPDATE draft_remote SET entry=?3,server=CASE WHEN server=?2 THEN ?3 ELSE server END WHERE a=?1 AND entry=?2", [a,old,new])?;
    tx.execute("UPDATE submission SET remote_entry=?3,thread=?4 WHERE a=?1 AND remote_entry=?2", [a,old,new,&canonical])?;
    tx.execute("UPDATE write_job SET entry=?3,thread=?4,verb=CASE WHEN verb='move' THEN 'labels' ELSE verb END
        WHERE entry=?2 AND op IN (SELECT id FROM write_group WHERE a=?1)", [a,old,new,&canonical])?;
    for table in ["snoozes","followups","muted_conversation"] {
        tx.execute(&format!("UPDATE OR IGNORE {table} SET conversation=?3 WHERE a=?1 AND conversation=?2"), [a,&thread,&canonical])?;
    }
    tx.execute("INSERT OR IGNORE INTO filing SELECT a,?3,bundle,basis FROM filing WHERE a=?1 AND id=?2", [a,&thread,&canonical])?;
    tx.execute("UPDATE ops SET conversation=?3 WHERE a=?1 AND conversation=?2",[a,&thread,&canonical])?;
    tx.execute("DELETE FROM entries WHERE a=?1 AND id=?2", [a,old])?;
    refresh_group(tx,a,&thread)
}

/// A day in milliseconds: how far either side of a message its subject hint reaches.
const DAY_MS: i64 = 86_400_000;

/// The addresses that are the person's on this account (its address, an IMAP sign-in that is
/// an address, and those they confirmed), trimmed and lowercased: submission.rs's `Store::own_addresses`, which a
/// transaction cannot reach, read from the same tables.
fn own_addresses(tx: &Transaction<'_>, a: &str) -> Result<Vec<String>> {
    let mut v: Vec<String> = vec![];
    if let Some(e) = tx.query_row("SELECT endpoint FROM accounts WHERE id=?1", [a], |r| r.get::<_, Option<String>>(0)).optional()?.flatten() {
        v.push(e);
    }
    if let Some(u) = tx.query_row("SELECT username FROM imap_accounts WHERE a=?1", [a], |r| r.get::<_, String>(0)).optional()? && u.contains('@') {
        v.push(u);
    }
    v.extend(tx.prepare_cached("SELECT address FROM account_address WHERE a=?1 AND confirmed")?.query_map([a], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?);
    Ok(v.into_iter().map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty()).collect())
}

/// `participants`' statement. CROSS JOIN keeps SQLite to this order: it has no statistics here, and
/// left to itself it starts from every recipient the account holds, for each message stored.
const PARTICIPANTS: &str = "SELECT endpoint FROM entries WHERE a=?1 AND conversation=?2 AND endpoint IS NOT NULL UNION SELECT r.endpoint FROM entries e CROSS JOIN recipients r ON (r.a,r.entry)=(e.a,e.id) WHERE e.a=?1 AND e.conversation=?2 AND r.endpoint IS NOT NULL";

/// Who a message set is made of: its entries' senders and their recipients, the person's own
/// addresses left out, every address trimmed and lowercased.
fn participants(tx: &Transaction<'_>, a: &str, conversation: &str, own: &[String]) -> Result<BTreeSet<String>> {
    Ok(tx
        .prepare(PARTICIPANTS)?
        .query_map([a, conversation], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<String>>>()?
        .into_iter()
        .map(|v| v.trim().to_lowercase())
        .filter(|v| !v.is_empty() && !own.contains(v))
        .collect())
}

pub(super) fn link(
    tx: &Transaction<'_>,
    a: &str,
    conversation: &str,
    related: &[String],
) -> Result<()> {
    // A subject hint (the fallback for a reply whose client left out References and In-Reply-To)
    // follows every ordinary key: "r" for a reply, "o" otherwise, then the subject. It is never
    // looked up as an alias of its own, so the conversation key never changes.
    let subject_prefix = format!("{a}:subject:");
    let mut hints: Vec<(bool, &str)> = vec![];
    let mut groups = BTreeSet::from([conversation.to_owned()]);
    for k in related {
        if let Some(hint) = k.strip_prefix(subject_prefix.as_str()) {
            match hint.split_once(':') {
                Some(("r", subject)) => hints.push((true, subject)),
                Some(("o", subject)) => hints.push((false, subject)),
                _ => {}
            }
            continue;
        }
        if let Some(cid) = tx
            .query_row(
                "SELECT cid FROM thread_alias WHERE a=?1 AND alias=?2",
                [a, k],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            groups.insert(cid);
        }
    }
    // A reply whose client left out threading headers shares no key with what it answers: its
    // subject, its date and its people name that conversation, which joins the group before the
    // survivor is chosen so the merge below records the rest. Its entry is written before these
    // links; without a date a hint says nothing at all.
    let date = if hints.is_empty() {
        None
    } else {
        tx.query_row("SELECT max(date_ms) FROM entries WHERE a=?1 AND conversation=?2", [a, conversation], |r| r.get::<_, Option<i64>>(0))?
    };
    if let Some(date) = date {
        let own = own_addresses(tx, a)?;
        let mine = participants(tx, a, conversation, &own)?;
        for (reply, subject) in &hints {
            // Nothing but prefixes left: it would name every conversation.
            if subject.is_empty() {
                continue;
            }
            if *reply {
                // The newest conversation whose title says this subject (a month either side, the
                // rule's own limit) and whose people are the message's own. Titles are compared
                // here, not narrowed in SQL: SQLite's lower() folds ASCII only and cannot collapse
                // white space, so an instr() filter drops titles thread_subject makes equal. Only
                // the newest 20 equal titles are asked for their people, as the old LIMIT 20 did:
                // each ask reads a whole conversation's senders and recipients, and a ticket system's
                // thousand "Re: Support request" conversations would otherwise all be read.
                let mut asked = 0;
                let mut stmt = tx.prepare("SELECT id,title FROM conversations INDEXED BY by_date WHERE a=?1 AND last_ms BETWEEN ?2 AND ?3 ORDER BY last_ms DESC")?;
                let rows = stmt.query_map(params![a, date - 30 * DAY_MS, date + DAY_MS], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                for row in rows {
                    let (cid, title) = row?;
                    if !groups.contains(&cid) && inbox_mail::thread_subject(&title) == *subject {
                        asked += 1;
                        if participants(tx, a, &cid, &own)?.iter().any(|v| mine.contains(v)) {
                            groups.insert(cid);
                            break;
                        }
                        if asked == 20 {
                            break;
                        }
                    }
                }
            } else {
                // Its reply may have been stored first (pages arrive newest first) and recorded
                // the hint this original looks up: taken within a month after it.
                let reply_here: Option<(String, i64)> = tx
                    .query_row(
                        "SELECT c.id,c.last_ms FROM thread_alias t JOIN conversations c ON (c.a,c.id)=(t.a,t.cid) WHERE t.a=?1 AND t.alias=?2",
                        params![a, format!("{a}:subject:r:{subject}")],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((cid, last)) = reply_here
                    && !groups.contains(&cid)
                    && (date - DAY_MS..=date + 30 * DAY_MS).contains(&last)
                    && participants(tx, a, &cid, &own)?.iter().any(|v| mine.contains(v))
                {
                    groups.insert(cid);
                }
            }
        }
    }
    // Deterministic survivor regardless of page boundaries or a late-arriving parent; never a
    // draft's own over one that holds messages (a saved reply would give the conversation its
    // key and subject).
    let mut held = None;
    for g in &groups {
        if tx.query_row(&format!("SELECT EXISTS(SELECT 1 FROM entries e WHERE a=?1 AND conversation=?2 AND NOT {})", super::projection::draft("e")), [a, g], |r| r.get::<_, bool>(0))? {
            held = Some(g);
            break;
        }
    }
    let winner = held.or(groups.first()).ok_or(Error::Invalid("empty reply graph"))?;
    for other in groups.iter().filter(|g| *g != winner) {
        tx.execute(
            "UPDATE entries SET conversation=?3 WHERE a=?1 AND conversation=?2",
            [a, other, winner],
        )?;
        tx.execute(
            "UPDATE thread_alias SET cid=?3 WHERE a=?1 AND cid=?2",
            [a, other, winner],
        )?;
        tx.execute("DELETE FROM conversations WHERE a=?1 AND id=?2", [a, other])?;
    }
    for k in related.iter().filter(|k| !k.starts_with(subject_prefix.as_str())) {
        tx.execute("INSERT INTO thread_alias VALUES(?1,?2,?3) ON CONFLICT(a,alias) DO UPDATE SET cid=excluded.cid",[a,k,winner])?;
    }
    // A reply's hint is an alias too, so its original, which may arrive later, finds it; an
    // original's hint only ever looked one up. A hint without a date did nothing, so it records
    // nothing either.
    for (reply, subject) in &hints {
        if *reply && date.is_some() {
            tx.execute("INSERT INTO thread_alias VALUES(?1,?2,?3) ON CONFLICT(a,alias) DO UPDATE SET cid=excluded.cid",params![a,format!("{a}:subject:r:{subject}"),winner])?;
        }
    }
    refresh_group(tx, a, winner)
}

pub(super) fn refresh_group(tx: &Transaction<'_>, a: &str, id: &str) -> Result<()> {
    // Its newest message's date: drafts count only when they are all it has.
    let newest: Option<i64> = tx.query_row(
        &format!("SELECT coalesce((SELECT max(date_ms) FROM entries e WHERE a=?1 AND conversation=?2 AND NOT {}),(SELECT max(date_ms) FROM entries WHERE a=?1 AND conversation=?2))", super::projection::draft("e")),
        [a, id],
        |r| r.get(0),
    )?;
    if let Some(date) = newest {
        tx.execute(
            "UPDATE conversations SET last_ms=?3 WHERE a=?1 AND id=?2",
            params![a, id, date],
        )?;
    } else {
        tx.execute("DELETE FROM conversations WHERE a=?1 AND id=?2", [a, id])?;
    }
    Ok(())
}

impl Store {
    pub fn set_imap_identity(&mut self, a: &str, name: &str, address: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        Self::stop_held(&tx, a)?;
        if tx.execute(
            "UPDATE accounts SET identity_name=?2,endpoint=?3 WHERE id=?1 AND kind='imap'",
            [a, name, address],
        )? != 1
        {
            return Err(Error::Invalid("unknown IMAP account"));
        }
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
    /// Messages in an account whose subject contains NEEDLE: (entry, conversation, sender
    /// address, Message-ID, References as JSON, subject). For delivery checks.
    #[allow(clippy::type_complexity)]
    pub fn find_by_subject(&self, a: &str, needle: &str) -> Result<Vec<(String, String, Option<String>, Option<String>, Option<String>, String)>> {
        Ok(self.db.prepare("SELECT e.id,e.conversation,e.endpoint,h.mid,h.refs,coalesce(h.subject,'') FROM entries e JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) WHERE e.a=?1 AND instr(h.subject,?2)>0 ORDER BY e.date_ms")?
            .query_map([a, needle], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// The roles of the folders a message is in (round 9: a delivery check of one account
    /// finds its message once in Sent and once in Inbox).
    pub fn entry_roles(&self, a: &str, entry: &str) -> Result<Vec<String>> {
        Ok(self.db.prepare("SELECT b.role FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE m.a=?1 AND m.entry=?2")?.query_map([a, entry], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn own_address(&self, a: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .prepare_cached("SELECT endpoint FROM accounts WHERE id=?1")?
            .query_row([a], |r| {
                r.get(0)
            })?)
    }
    pub fn record_sync_time(&self, a: &str, ms: i64) -> Result<()> {
        self.db.execute("INSERT INTO account_sync_time VALUES(?1,?2) ON CONFLICT(a) DO UPDATE SET at_ms=max(at_ms,excluded.at_ms)",params![a,ms])?;
        Ok(())
    }
    pub fn mark_check(&self, a: &str, ms: i64) -> Result<()> {
        self.db.execute("INSERT INTO account_check_time VALUES(?1,?2) ON CONFLICT(a) DO UPDATE SET at_ms=max(at_ms,excluded.at_ms)",params![a,ms])?;
        Ok(())
    }
    pub fn last_check(&self, a: &str) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT at_ms FROM account_check_time WHERE a=?1",
                [a],
                |r| r.get(0),
            )
            .optional()?)
    }
    /// An account's folders, those begun and those whole. With `every` false, the app's own
    /// reminder folder before its first read isn't counted, for what the download looks like: the
    /// first Remind me makes it and an account whose mail was all here read as downloading again
    /// until it was read (the tab counts blinked). Whether this server has all the mail counts
    /// every folder: one another Mac made, with mail in it, isn't read here yet.
    pub fn imap_inventory(&self, a: &str, every: bool) -> Result<(usize, usize, usize)> {
        Ok(self.db.query_row("SELECT count(*),count(p.stream),count(CASE WHEN p.checkpoint IS NOT NULL AND p.continuation IS NULL THEN 1 END) FROM collections b LEFT JOIN checkpoints p ON (p.a,p.stream)=(b.a,b.id) WHERE b.a=?1 AND (?3 OR p.stream IS NOT NULL OR b.name!=?2)",rusqlite::params![a, inbox_api::SNOOZE_LABEL, every],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?)
    }
    pub fn sync_times(&self) -> Result<std::collections::BTreeMap<String, i64>> {
        Ok(self
            .db
            .prepare("SELECT a,at_ms FROM account_sync_time")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
}

/// List previews kept per account, the newest read: those in view as the person scrolls (two
/// screens at a time) as well as the newest of the place, never one evicting another in view
/// (at 20, the 21st row in view pushed out the first and they were read again in turn). At
/// most 220 characters each.
const SNIPPETS_KEPT: i64 = 1000;

impl Store {
    /// Only the newest message supplies a conversation's list preview. Keep the working set
    /// bounded, including on accounts with many folders and on repeated scope changes.
    #[allow(clippy::type_complexity, reason = "rows as SQLite returns them, read once")]
    pub fn snippet_targets(
        &self,
        a: &str,
        scope: &str,
    ) -> Result<Vec<(String, String, Option<String>, bool)>> {
        Ok(self.db.prepare("SELECT x.id,e.id,(SELECT p.id FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.downloadable AND p.filename IS NULL AND p.original IS NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1), (e.preview!='' OR EXISTS(SELECT 1 FROM imap_snippet s WHERE (s.a,s.entry)=(e.a,e.id))) FROM scope_slot x JOIN entries e ON e.row_id=(SELECT row_id FROM entries WHERE a=x.a AND conversation=x.id ORDER BY date_ms DESC,id DESC LIMIT 1) WHERE x.a=?1 AND x.scope=?2 ORDER BY x.date DESC,x.id LIMIT 20")?.query_map([a,scope],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The same for named conversations, in the order given (those in view, at most 200).
    #[allow(clippy::type_complexity, reason = "rows as SQLite returns them, read once")]
    pub fn snippet_targets_in(&self, a: &str, conversations: &[String]) -> Result<Vec<(String, String, Option<String>, bool)>> {
        let mut q = self.db.prepare_cached("SELECT e.id,(SELECT p.id FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.downloadable AND p.filename IS NULL AND p.original IS NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1), (e.preview!='' OR EXISTS(SELECT 1 FROM imap_snippet s WHERE (s.a,s.entry)=(e.a,e.id))) FROM entries e WHERE e.a=?1 AND e.conversation=?2 ORDER BY e.date_ms DESC,e.id DESC LIMIT 1")?;
        let mut out = Vec::new();
        for c in conversations.iter().take(200) {
            if let Some((m, part, ready)) = q.query_row(params![a, c], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?))).optional()? {
                out.push((c.clone(), m, part, ready));
            }
        }
        Ok(out)
    }
    pub fn save_snippet(&mut self, a: &str, m: &str, s: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("INSERT OR REPLACE INTO imap_snippet(a,entry,text) SELECT a,id,?3 FROM entries WHERE a=?1 AND id=?2 AND preview=''",params![a,m,s])?;
        tx.execute("DELETE FROM imap_snippet WHERE a=?1 AND rowid NOT IN (SELECT rowid FROM imap_snippet WHERE a=?1 ORDER BY rowid DESC LIMIT ?2)",params![a, SNIPPETS_KEPT])?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    pub fn snippet_usage(&self, a: &str) -> Result<(usize, usize)> {
        Ok(self.db.query_row("SELECT count(*),coalesce(sum(length(cast(text as blob))),0) FROM imap_snippet WHERE a=?1",[a],|r|Ok((r.get(0)?,r.get(1)?)))?)
    }
}

impl Store {
    pub fn rename_account(&mut self, id: &str, name: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        if name.trim()!=name || name.is_empty() || name.len()>256 || name.chars().any(char::is_control) || tx.query_row("SELECT EXISTS(SELECT 1 FROM accounts WHERE id!=?1 AND (name=?2 COLLATE NOCASE OR id=?2 COLLATE NOCASE))",params![id,name],|r|r.get::<_,bool>(0))?{return Err(Error::Invalid("account name unavailable"))}
        if tx.execute(
            "UPDATE accounts SET name=?2 WHERE id=?1 AND kind IN ('google','imap')",
            params![id, name],
        )? != 1
        {
            return Err(Error::Invalid("unknown account"));
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use rusqlite::StatementStatus;
    use std::path::PathBuf;

    struct Profile(PathBuf);
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Two IMAP accounts, "a" and "b", with no mail.
    fn setup(name: &str) -> (Profile, Store) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = Profile(
            std::env::temp_dir().join(format!("inbox-imap-{name}-{}-{stamp}", std::process::id())),
        );
        let st = Store::create(&dir.0, None, true).expect("create");
        for a in ["a", "b"] {
            st.db.execute("INSERT INTO accounts VALUES(?1,?1,'imap','Me','Me@Home.example',180,'folders',0)", [a]).expect("account");
        }
        (dir, st)
    }

    fn message(
        tx: &Transaction<'_>,
        a: &str,
        conversation: &str,
        id: &str,
        from: Option<&str>,
        to: &[(&str, &str)],
    ) {
        tx.execute(
            "INSERT INTO conversations VALUES(?1,?2,'Lunch',1,'',0) ON CONFLICT DO NOTHING",
            [a, conversation],
        )
        .expect("conversation");
        tx.execute(
            "INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES(?1,?2,?3,'',?4,1,'',0,0)",
            params![a, id, conversation, from],
        )
        .expect("entry");
        for (i, (role, address)) in to.iter().enumerate() {
            tx.execute(
                "INSERT INTO recipients VALUES(?1,?2,?3,?4,'',?5)",
                params![a, id, role, i, address],
            )
            .expect("recipient");
        }
    }

    #[test]
    fn the_people_of_a_conversation_cost_the_same_however_much_mail_is_held() {
        let (_dir, mut st) = setup("cost");
        let tx = st.db.transaction().expect("transaction");
        // What SQLite does for one lookup, counted in its own steps, so no clock is involved.
        let steps = |tx: &Transaction<'_>| {
            let mut q = tx.prepare(PARTICIPANTS).expect("prepare");
            let people = q
                .query_map(["a", "c"], |r| r.get::<_, String>(0))
                .expect("query")
                .count();
            assert_eq!(people, 3);
            q.get_status(StatementStatus::VmStep)
        };
        message(
            &tx,
            "a",
            "c",
            "m",
            Some("ana@x.example"),
            &[("to", "bo@x.example"), ("cc", "cy@x.example")],
        );
        let alone = steps(&tx);
        for i in 0..500 {
            let to = [
                ("to", "dee@x.example"),
                ("to", "eli@x.example"),
                ("cc", "fay@x.example"),
            ];
            message(
                &tx,
                "a",
                &format!("other{i}"),
                &format!("other{i}"),
                Some("news@x.example"),
                &to,
            );
        }
        let among = steps(&tx);
        assert!(
            among <= alone * 2,
            "{alone} steps alone, {among} beside 500 unrelated messages"
        );
    }

    #[test]
    fn the_people_of_a_conversation_are_its_senders_and_recipients_without_the_person() {
        let (_dir, mut st) = setup("people");
        let tx = st.db.transaction().expect("transaction");
        message(&tx, "a", "sender", "m1", Some("Ana@X.example"), &[]);
        message(
            &tx,
            "a",
            "all",
            "m2",
            Some("ana@x.example"),
            &[
                ("to", " BO@x.example "),
                ("to", "me@home.EXAMPLE"),
                ("cc", "Cy@x.example"),
                ("bcc", "dee@x.example"),
            ],
        );
        message(
            &tx,
            "a",
            "all",
            "m3",
            Some("ME@home.example"),
            &[("to", "ana@X.example"), ("to", "eli@x.example")],
        );
        message(
            &tx,
            "a",
            "nobody",
            "m4",
            None,
            &[("to", "me@home.example"), ("cc", " ")],
        );
        // The other account holds the same ids, with other people.
        message(
            &tx,
            "b",
            "sender",
            "m1",
            Some("zoe@y.example"),
            &[("to", "yan@y.example")],
        );
        message(
            &tx,
            "b",
            "all",
            "m2",
            Some("zoe@y.example"),
            &[("bcc", "xiu@y.example")],
        );

        let people = |a: &str, conversation: &str| {
            let own = own_addresses(&tx, a).expect("own");
            participants(&tx, a, conversation, &own)
                .expect("people")
                .into_iter()
                .collect::<Vec<_>>()
        };
        assert_eq!(people("a", "sender"), ["ana@x.example"]);
        assert_eq!(
            people("a", "all"),
            [
                "ana@x.example",
                "bo@x.example",
                "cy@x.example",
                "dee@x.example",
                "eli@x.example"
            ]
        );
        assert!(people("a", "nobody").is_empty());
        assert!(people("a", "missing").is_empty());
        assert_eq!(people("b", "sender"), ["yan@y.example", "zoe@y.example"]);
        assert_eq!(people("b", "all"), ["xiu@y.example", "zoe@y.example"]);
    }
}
