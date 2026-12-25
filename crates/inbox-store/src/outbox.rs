//! Observed replica tables are never modified by enqueue/undo. Pending field deltas are
//! selected by the projection in the same transaction as their durable target receipts.
use crate::{Error, Result, Store};
use inbox_source::WritableFolder;
use rusqlite::{OptionalExtension, Transaction, params};
pub use inbox_api::mail::{ActionFailure, Job, MailAction, WriteRights};
pub const ACTIVE: &str = "('queued','handed','sending','uncertain','waiting','accepted')";
#[cfg(test)]
mod each_tests;
impl Store {
    pub fn init_outbox(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS write_policy(a TEXT PRIMARY KEY REFERENCES accounts ON DELETE CASCADE,archive TEXT,trash TEXT);
 CREATE TABLE IF NOT EXISTS write_folder(a TEXT REFERENCES write_policy ON DELETE CASCADE,box TEXT,flags INTEGER,star INTEGER,PRIMARY KEY(a,box));
 CREATE TABLE IF NOT EXISTS write_group(id INTEGER PRIMARY KEY,a TEXT REFERENCES accounts ON DELETE CASCADE,created INTEGER NOT NULL,undone INTEGER NOT NULL DEFAULT 0);
 CREATE TABLE IF NOT EXISTS write_job(j INTEGER PRIMARY KEY,op INTEGER REFERENCES write_group ON DELETE CASCADE,entry TEXT NOT NULL,thread TEXT NOT NULL,verb TEXT NOT NULL,dest TEXT NOT NULL,state TEXT NOT NULL,inverse INTEGER,wait_for INTEGER);
 CREATE TABLE IF NOT EXISTS move_witness(j INTEGER PRIMARY KEY REFERENCES write_job ON DELETE CASCADE, proof TEXT NOT NULL);
 CREATE INDEX IF NOT EXISTS job_pending ON write_job(state,j);
 CREATE TABLE IF NOT EXISTS write_patch(j INTEGER REFERENCES write_job ON DELETE CASCADE,field TEXT,before_value INTEGER NOT NULL,desired INTEGER NOT NULL,PRIMARY KEY(j,field));
 CREATE INDEX IF NOT EXISTS write_job_entry ON write_job(entry,j);
 DROP VIEW IF EXISTS write_memberships; DROP VIEW IF EXISTS write_latest;
 CREATE VIEW write_latest AS SELECT a,entry,field,desired FROM (SELECT g.a,j.entry,p.field,p.desired,row_number() OVER(PARTITION BY g.a,j.entry,p.field ORDER BY j.j DESC) AS n FROM write_group g JOIN write_job j ON j.op=g.id JOIN write_patch p ON p.j=j.j WHERE j.state IN ('queued','handed','sending','uncertain','waiting','accepted')) WHERE n=1;
 CREATE VIEW IF NOT EXISTS write_memberships AS SELECT e.a,e.entry,e.box FROM effective e WHERE NOT EXISTS(SELECT 1 FROM write_latest l WHERE (l.a,l.entry,l.field)=(e.a,e.entry,'box:'||e.box)) UNION ALL SELECT a,entry,substr(field,5) FROM write_latest WHERE field LIKE 'box:%' AND desired;
 UPDATE write_job SET state='uncertain' WHERE state='sending';")?;
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('write_folder') WHERE name='star')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            let tx = self.db.unchecked_transaction()?;
            tx.execute_batch("ALTER TABLE write_folder ADD COLUMN star INTEGER; UPDATE write_folder SET star=flags")?;
            tx.commit()?;
        }
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('write_job') WHERE name='reason')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            self.db
                .execute_batch("ALTER TABLE write_job ADD COLUMN reason TEXT")?;
        }
        Ok(())
    }
    pub fn set_write_folders(
        &mut self,
        a: &str,
        archive: Option<&str>,
        trash: Option<&str>,
        boxes: &[WritableFolder],
    ) -> Result<()> {
        if archive.is_some() && archive == trash {
            return Err(Error::Invalid("destinations coincide"));
        }
        for v in [archive, trash].into_iter().flatten() {
            if !boxes.iter().any(|b| b.id == v) {
                return Err(Error::Invalid("folder not writable"));
            }
        }
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO write_policy VALUES(?1,?2,?3)",
            params![a, archive, trash],
        )?;
        for b in boxes {
            tx.execute(
                "INSERT INTO write_folder(a,box,flags,star) VALUES(?1,?2,?3,?4)",
                params![a, b.id, b.read, b.star],
            )?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO projection_dirty SELECT a,id FROM conversations WHERE a=?1",
            [a],
        )?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    pub fn policy_enabled(&self, a: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM write_policy WHERE a=?1)",
            [a],
            |r| r.get(0),
        )?)
    }
    pub fn refresh_write_folders(&mut self, a: &str, boxes: &[WritableFolder]) -> Result<bool> {
        let old = self.flag_folders(a)?;
        if old == boxes {
            return Ok(false);
        }
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM write_folder WHERE a=?1", [a])?;
        for b in boxes {
            tx.execute(
                "INSERT INTO write_folder(a,box,flags,star) VALUES(?1,?2,?3,?4)",
                params![a, b.id, b.read, b.star],
            )?;
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(true)
    }
    fn flag_folders(&self, a: &str) -> Result<Vec<WritableFolder>> {
        Ok(self.db.prepare("SELECT f.box,f.flags,f.star FROM write_folder f JOIN collections b ON(b.a,b.id)=(f.a,f.box) WHERE f.a=?1 ORDER BY f.box")?.query_map([a],|r|Ok(WritableFolder{id:r.get(0)?,read:r.get(1)?,star:r.get(2)?}))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn write_rights(&self, a: &str) -> Result<WriteRights> {
        let mut r = WriteRights::default();
        let kind: String =
            self.db
                .query_row("SELECT kind FROM accounts WHERE id=?1", [a], |r| r.get(0))?;
        let roles = |role: &str| -> Result<Option<String>> {
            Ok(self
                .db
                .query_row(
                    "SELECT min(id) FROM collections WHERE a=?1 AND role=?2 HAVING count(*)=1",
                    [a, role],
                    |r| r.get(0),
                )
                .optional()?)
        };
        let copy = Self::unsigned_catalog(&self.db, a)?;
        if kind == "google" {
            let enabled = match &copy {
                Some(c) => c.write.enabled,
                None => self.google_writes_enabled(a)?,
            };
            if !enabled {
                r.upgrade = true;
                return Ok(r);
            }
            r.read = true;
            r.star = true;
            r.archive = roles("inbox")?;
            r.trash = roles("trash")?;
            r.labels=self.db.prepare("SELECT b.id FROM collections b WHERE a=?1 AND role='custom' AND NOT EXISTS(SELECT 1 FROM retired_google_label s WHERE(s.a,s.id)=(b.a,b.id)) ORDER BY id")?.query_map([a],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
        } else if kind == "imap" {
            let policy = if let Some(c) = &copy {
                c.write.enabled.then(|| (c.write.archive.clone(),c.write.trash.clone()))
            } else { self
                .db
                .query_row(
                    "SELECT archive,trash FROM write_policy WHERE a=?1",
                    [a],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<String>>(1)?,
                        ))
                    },
                )
                .optional()? };
            if let Some((ar, tr)) = policy {
                r.flag_folders = match &copy {
                    Some(c) => c.write.folders.iter().map(|f|WritableFolder{id:f.id.clone(),read:f.flags,star:f.star}).collect(),
                    None => self.flag_folders(a)?,
                };
                r.read = r.flag_folders.iter().any(|v| v.read);
                r.star = r.flag_folders.iter().any(|v| v.star);
                let caps: String = if let Some(c)=&copy {c.server_caps.clone().unwrap_or_default()} else {self.db.query_row(
                    "SELECT server_caps FROM imap_accounts WHERE a=?1",
                    [a],
                    |r| r.get(0),
                )? };
                // Moves need UIDPLUS (COPYUID and UID EXPUNGE); MOVE is used where the server has
                // it, else COPY, and only what COPYUID confirms is removed (round 13: was MOVE
                // and UIDPLUS both, so a server without MOVE had no moves at all).
                let gmail = caps.split_whitespace().any(|x| x.eq_ignore_ascii_case("X-GM-EXT-1"));
                if gmail || caps.split_whitespace().any(|x| x == "UIDPLUS") {
                    r.folders = r.flag_folders.iter().map(|v| v.id.clone()).collect();
                    r.archive = ar.or(roles("archive")?).filter(|b| r.folders.contains(b));
                    r.trash = tr.or(roles("trash")?).filter(|b| r.folders.contains(b));
                    if gmail {
                        r.labels = self.db.prepare("SELECT id FROM collections WHERE a=?1 AND role='custom' ORDER BY id")?
                            .query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
                        r.labels.retain(|b| r.folders.contains(b));
                        r.archive_from = roles("inbox")?.filter(|b| r.folders.contains(b));
                    }
                }
            }
        }
        Ok(r)
    }
    fn google_for_queue(&self, a: &str) -> Result<bool> {
        if self.google_accounts()?.iter().any(|c| c.id == a) { return Ok(true); }
        Ok(Self::unsigned_catalog(&self.db, a)?.is_some_and(|c| c.kind == "google"))
    }
    pub fn queue_mail(
        &mut self,
        a: &str,
        thread: &str,
        ids: &[String],
        act: &MailAction,
        now: i64,
    ) -> Result<Option<i64>> {
        let rights = self.write_rights(a)?;
        let google = self.google_for_queue(a)?;
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO write_group(a,created) VALUES(?1,?2)",
            params![a, now],
        )?;
        let op = tx.last_insert_rowid();
        let Queued { jobs, refused } = queue_into(&tx, op, a, thread, ids, act, &rights, google)?;
        if jobs == 0 {
            return refused.map_or(Ok(None), |why| Err(Error::Invalid(why)));
        }
        dirty(&tx, a, thread)?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(Some(op))
    }
    /// Commit one group per account and its cross-account undo bundle with the changes.
    /// A refused conversation rolls back to its savepoint; every success names the same undo.
    pub fn queue_mail_batch(
        &mut self,
        scope: &str,
        items: &[(String, String, MailAction)],
        now: i64,
    ) -> Result<Vec<Result<Option<i64>>>> {
        let mut meta: std::collections::HashMap<String, (WriteRights, bool)> = std::collections::HashMap::new();
        for (a, _, _) in items {
            if !meta.contains_key(a) {
                let rights = self.write_rights(a)?;
                let google = self.google_for_queue(a)?;
                meta.insert(a.clone(), (rights, google));
            }
        }
        let mut tx = self.db.transaction()?;
        let mut outcomes = Vec::with_capacity(items.len());
        let mut groups = std::collections::BTreeMap::new();
        for (a, thread, act) in items {
            let ids = match Self::scoped_targets_in(&tx, scope, a, thread) {
                Ok(ids) => ids,
                Err(e) => {
                    outcomes.push(Err(e));
                    continue;
                }
            };
            let (rights, google) = &meta[a];
            let sp = tx.savepoint()?;
            let op = match groups.get(a) {
                Some(&op) => op,
                None => {
                    sp.execute("INSERT INTO write_group(a,created) VALUES(?1,?2)", params![a, now])?;
                    sp.last_insert_rowid()
                }
            };
            match queue_into(&sp, op, a, thread, &ids, act, rights, *google) {
                Ok(Queued { jobs, .. }) if jobs > 0 => {
                    dirty(&sp, a, thread)?;
                    sp.commit()?;
                    groups.insert(a.clone(), op);
                    outcomes.push(Ok(Some(op)));
                }
                Ok(Queued { refused: Some(why), .. }) => {
                    drop(sp);
                    outcomes.push(Err(Error::Invalid(why)));
                }
                Ok(Queued { refused: None, .. }) => {
                    drop(sp);
                    outcomes.push(Ok(None));
                }
                Err(e) => {
                    drop(sp);
                    outcomes.push(Err(e));
                }
            }
        }
        let mut ops = groups.into_values().collect::<Vec<_>>();
        ops.sort_unstable();
        if let Some(&lead) = ops.first() {
            if ops.len() > 1 {
                Self::bundle_in(&tx, &ops)?;
            }
            for op in outcomes.iter_mut().filter_map(|o| o.as_mut().ok()?.as_mut()) {
                *op = lead;
            }
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(outcomes)
    }
    /// One action on many conversations of one account, as one write group (one undo). Members
    /// already as asked are left out; None when nothing changes.
    pub fn queue_mail_many(&mut self, a: &str, targets: &[(String, Vec<String>)], act: &MailAction, now: i64) -> Result<Option<i64>> {
        Ok(self.queue_mail_set(a, targets, act, now)?.map(|(op, _)| op))
    }
    /// queue_mail_many, with how many conversations were left out because the action isn't one
    /// for where they are (Archive of mail in Trash); refused when they all are.
    pub fn queue_mail_set(&mut self, a: &str, targets: &[(String, Vec<String>)], act: &MailAction, now: i64) -> Result<Option<(i64, usize)>> {
        let rights = self.write_rights(a)?;
        let google = self.google_for_queue(a)?;
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO write_group(a,created) VALUES(?1,?2)", params![a, now])?;
        let op = tx.last_insert_rowid();
        let (mut jobs, mut left, mut why) = (0, 0, None);
        for (thread, ids) in targets {
            let q = queue_into(&tx, op, a, thread, ids, act, &rights, google)?;
            if q.jobs > 0 {
                dirty(&tx, a, thread)?;
            } else if q.refused.is_some() {
                left += 1;
                why = why.or(q.refused);
            }
            jobs += q.jobs;
        }
        if jobs == 0 {
            return why.map_or(Ok(None), |w| Err(Error::Invalid(w)));
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(Some((op, left)))
    }
    /// Take back a group none of whose jobs has started (a whole-mailbox action that another
    /// account refused): its jobs are canceled and the mailboxes look as before.
    pub fn cancel_queued_group(&mut self, op: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        let threads: Vec<(String, String)> = tx.prepare("SELECT g.a,j.thread FROM write_job j JOIN write_group g ON g.id=j.op WHERE j.op=?1")?.query_map([op], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        tx.execute("UPDATE write_job SET state='canceled' WHERE op=?1 AND state='queued'", [op])?;
        tx.execute("UPDATE write_group SET undone=1 WHERE id=?1", [op])?;
        for (a, t) in &threads {
            dirty(&tx, a, t)?;
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// Groups queued together across accounts: undoing the first undoes them all.
    pub fn bundle(&self, ops: &[i64]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        Self::bundle_in(&tx, ops)?;
        tx.commit()?;
        Ok(())
    }
    fn bundle_in(db: &rusqlite::Connection, ops: &[i64]) -> Result<()> {
        db.execute_batch("CREATE TABLE IF NOT EXISTS write_bundle(op INTEGER PRIMARY KEY,lead INTEGER NOT NULL)")?;
        for o in ops {
            db.execute("INSERT OR REPLACE INTO write_bundle VALUES(?1,?2)", params![o, ops[0]])?;
        }
        Ok(())
    }
    /// The groups bundled with op (itself first), or just op.
    pub fn bundled(&self, op: i64) -> Result<Vec<i64>> {
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='write_bundle')", [], |r| r.get::<_, bool>(0))? {
            return Ok(vec![op]);
        }
        let v: Vec<i64> = self.db.prepare("SELECT op FROM write_bundle WHERE lead=?1 ORDER BY op")?.query_map([op], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(if v.is_empty() { vec![op] } else { v })
    }
    pub fn job(&self, id: i64) -> Result<Job> {
        let mut j=self.db.query_row("SELECT j.j,g.id,g.a,j.entry,j.thread,j.verb,j.dest,j.state,j.inverse,(SELECT proof FROM move_witness WHERE move_witness.j=j.j),EXISTS(SELECT 1 FROM write_job k WHERE k.wait_for=j.j AND k.state='waiting'),j.reason FROM write_job j JOIN write_group g ON g.id=j.op WHERE j.j=?1",[id],|r|Ok(Job{detail:r.get::<_,Option<String>>(11)?.and_then(|v|v.strip_prefix("rejected:").map(str::to_owned)),reason:match r.get::<_,Option<String>>(11)?.as_deref(){Some(v) if v.starts_with("rejected")=>Some(ActionFailure::ServerRejected),Some("undo")=>Some(ActionFailure::UndoConflict),Some("state")=>Some(ActionFailure::StateConflict),_=>None},id:r.get(0)?,op:r.get(1)?,a:r.get(2)?,entry:r.get(3)?,thread:r.get(4)?,verb:r.get(5)?,dest:r.get(6)?,state:r.get(7)?,inverse:r.get(8)?,witness:r.get(9)?,undo_requested:r.get(10)?,patches:vec![]}))?;
        j.patches = self
            .db
            .prepare(
                "SELECT field,before_value,desired FROM write_patch WHERE j=?1 ORDER BY field",
            )?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(j)
    }
    pub fn receipt(&self, op: i64) -> Result<Vec<Job>> {
        let ids = self
            .db
            .prepare("SELECT j FROM write_job WHERE op=?1 ORDER BY j")?
            .query_map([op], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() {
            return Err(Error::Invalid("unknown receipt"));
        }
        ids.into_iter().map(|id| self.job(id)).collect()
    }
    pub fn mail_pending(&self, a: &str) -> Result<bool> {
        Ok(self.db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM write_job j JOIN write_group g ON j.op=g.id WHERE g.a=?1 AND j.state IN {ACTIVE})"),[a],|r|r.get(0))?)
    }
    /// The account's next job to send: Gmail with its modify grant on, IMAP (and Microsoft) with a
    /// write policy, the person's "Allow changes" (round 12: on any profile, not only a test one).
    pub fn next_write(&self, a: &str, after: i64) -> Result<Option<Job>> {
        // Reconcile a v23 Gmail folder copy before sending its queued write: folding its
        // UID rebinds the journal to the Gmail ID. A missing original can settle as gone.
        let id=self.db.query_row("SELECT j.j FROM write_job j JOIN write_group g ON g.id=j.op JOIN accounts ac ON ac.id=g.a WHERE g.a=?1 AND ((ac.kind='google' AND EXISTS(SELECT 1 FROM modify_grant WHERE a=g.a AND enabled)) OR (ac.kind='imap' AND EXISTS(SELECT 1 FROM write_policy WHERE a=g.a))) AND NOT (ac.kind='imap' AND ac.filing='labels' AND substr(j.entry,length(g.a)+1,5)=':box:' AND EXISTS(SELECT 1 FROM entries WHERE a=g.a AND id=j.entry)) AND j.j>?2 AND j.state IN ('queued','uncertain') AND NOT EXISTS(SELECT 1 FROM write_job k JOIN write_group h ON h.id=k.op WHERE h.a=g.a AND k.entry=j.entry AND k.j<j.j AND k.state IN ('uncertain','sending','waiting','queued','handed')) ORDER BY j.j LIMIT 1",params![a,after],|r|r.get(0)).optional()?;
        id.map(|n| self.job(n)).transpose()
    }
    /// Jobs that can go to Gmail in one messages.batchModify: the next job (as next_write picks
    /// it) and up to `max` in all with the same verb and the same changes, each the first active
    /// job for its message. Only read, star and label changes (archive is the Inbox label);
    /// empty when the next job is anything else.
    pub fn next_batch(&self, a: &str, max: usize) -> Result<Vec<Job>> {
        let Some(first) = self.next_write(a, 0)? else { return Ok(vec![]) };
        let google = self.google_accounts()?.iter().any(|c| c.id == a);
        // Gmail: read, star, labels (archive is the Inbox label), and Trash and its undo: TRASH
        // can be applied by label (Google's labels guide), so trash is a label change too.
        // IMAP: read and star, and moves (archive, trash, a folder), one source folder a batch.
        let verbs: &[&str] = if google { &["flag", "labels", "trash", "untrash"] } else { &["flag", "move"] };
        if !verbs.contains(&first.verb.as_str()) || first.witness.is_some() || first.patches.iter().any(|(f, _, _)| !(f.starts_with("box:") || f == "unread" || f == "starred")) {
            return Ok(vec![]);
        }
        // An IMAP message's folder is its key's prefix (folder:uidvalidity:uid).
        let folder = |e: &str| e.rsplitn(3, ':').nth(2).map(str::to_owned);
        let first_folder = folder(&first.entry);
        let want = wanted(&first);
        let mut out = vec![];
        for id in self.ready_jobs(a, &first.verb, max * 4)? {
            let j = self.job(id)?;
            if wanted(&j) == want && j.inverse.is_some() == first.inverse.is_some() && j.witness.is_none() && (google || folder(&j.entry) == first_folder) && j.verb == first.verb {
                out.push(j);
                if out.len() >= max {
                    break;
                }
            }
        }
        Ok(out)
    }
    /// The account's jobs of one kind that nothing earlier for the same message holds up.
    fn ready_jobs(&self, a: &str, verb: &str, max: usize) -> Result<Vec<i64>> {
        Ok(self.db.prepare("SELECT j.j FROM write_job j JOIN write_group g ON g.id=j.op WHERE g.a=?1 AND j.verb=?2 AND j.state IN ('queued','uncertain') AND NOT EXISTS(SELECT 1 FROM write_job k JOIN write_group h ON h.id=k.op WHERE h.a=g.a AND k.entry=j.entry AND k.j<j.j AND k.state IN ('uncertain','sending','waiting','queued','handed')) ORDER BY j.j LIMIT ?3")?
            .query_map(params![a, verb, max as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Gmail over IMAP: the next job and the later ones that ask for the same, to be made of all
    /// their messages at once, each with where its message was last seen ("folder:uidvalidity:uid").
    /// All are in one mailbox: All Mail for labels, which keeps a message's number whatever its
    /// labels. Trash and Spam are no such labels (a message leaves All Mail for them, and gets
    /// another number), so what puts mail there or takes it out isn't in a set, and nor are the
    /// jobs in `alone`. Nor is a move from one label to another: that is two commands, and cut off
    /// between them many messages would have both labels, which an undo can't tell from what another
    /// device did. Empty: the next job goes by itself. None: not such an account.
    pub fn next_set(&self, a: &str, max: usize, alone: &std::collections::BTreeSet<i64>) -> Result<Option<Vec<(Job, String)>>> {
        let gmail = self.db.query_row("SELECT instr(' '||upper(server_caps)||' ',' X-GM-EXT-1 ')>0 FROM imap_accounts WHERE a=?1", [a], |r| r.get::<_, bool>(0)).optional()?.unwrap_or(false);
        if !gmail {
            return Ok(None);
        }
        let mut out = vec![];
        let Some(first) = self.next_write(a, 0)?.filter(|j| !alone.contains(&j.id) && matches!(j.verb.as_str(), "flag" | "labels")) else { return Ok(Some(out)) };
        let away: Vec<String> = self.db.prepare("SELECT 'box:'||id FROM collections WHERE a=?1 AND role IN ('trash','junk')")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        if first.patches.iter().any(|(f, _, _)| away.contains(f)) {
            return Ok(Some(out));
        }
        // (All Mail is where a message is without the Inbox's label, not a label of its own.)
        let all: Vec<String> = self.db.prepare("SELECT 'box:'||id FROM collections WHERE a=?1 AND role='archive'")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let labels = |on: bool| first.patches.iter().any(|(f, _, d)| f.starts_with("box:") && *d == on && !all.contains(f));
        if labels(true) && labels(false) {
            return Ok(Some(out));
        }
        let Some((folder, _)) = self.last_seen(a, &first)? else { return Ok(Some(out)) };
        let want = wanted(&first);
        for id in self.ready_jobs(a, &first.verb, max * 4)? {
            if alone.contains(&id) {
                continue;
            }
            let j = self.job(id)?;
            if wanted(&j) != want || j.inverse.is_some() != first.inverse.is_some() {
                continue;
            }
            if let Some((_, location)) = self.last_seen(a, &j)?.filter(|(f, _)| *f == folder) {
                out.push((j, location));
                if out.len() >= max {
                    break;
                }
            }
        }
        Ok(Some(out))
    }
    /// The mailbox and number to reach a Gmail job's message by: All Mail's, and for a read mark or
    /// a star, which are the message's own wherever it is reached, else Trash's, Spam's or any.
    fn last_seen(&self, a: &str, j: &Job) -> Result<Option<(String, String)>> {
        let found: Option<(String, String, String)> = self
            .db
            .prepare_cached("SELECT l.folder,l.location,c.role FROM imap_location l INDEXED BY imap_location_entry JOIN collections c ON (c.a,c.id)=(l.a,l.folder) WHERE l.a=?1 AND l.entry=?2 ORDER BY CASE c.role WHEN 'archive' THEN 0 WHEN 'trash' THEN 1 WHEN 'junk' THEN 1 ELSE 2 END,l.folder,l.location LIMIT 1")?
            .query_row([a, &j.entry], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        Ok(found.filter(|(_, _, role)| j.verb == "flag" || role == "archive").map(|(folder, location, _)| (folder, location)))
    }
    /// Jobs claimed and not settled go back into the outbox, each in the state given ("queued":
    /// nothing of it was sent). One the person has undone meanwhile must not be queued again: it would
    /// be sent first and only then taken back. Those stay claimed and are returned, to be settled as
    /// "canceled" with their undo. (Stopped before that, they are in doubt at the next start, and are
    /// looked at before anything is sent.) A job that isn't claimed any more is left as it is.
    pub fn put_back(&mut self, jobs: &[(i64, &str)]) -> Result<std::collections::BTreeSet<i64>> {
        let tx = self.db.transaction()?;
        let mut undone = std::collections::BTreeSet::new();
        for (j, state) in jobs {
            if *state == "queued" && tx.query_row("SELECT EXISTS(SELECT 1 FROM write_job j JOIN write_job k ON k.wait_for=j.j WHERE j.j=?1 AND j.state='sending' AND k.state='waiting')", [j], |r| r.get(0))? {
                undone.insert(*j);
                continue;
            }
            tx.execute("UPDATE write_job SET state=?2 WHERE j=?1 AND state='sending'", params![j, state])?;
        }
        tx.commit()?;
        Ok(undone)
    }
    /// Witnesses for a batch's moves, kept before anything moves (recover_move reads them).
    pub fn set_witnesses(&mut self, w: &[(i64, String)]) -> Result<()> {
        let tx = self.db.transaction()?;
        for (j, proof) in w {
            tx.execute("INSERT OR REPLACE INTO move_witness VALUES(?1,?2)", params![j, proof])?;
        }
        tx.commit()?;
        Ok(())
    }
    /// Settle a batch whose messages went different ways (IMAP: a move's new keys), in one
    /// transaction.
    pub fn finish_each(&mut self, jobs: &[(Job, &str, Option<String>)]) -> Result<()> {
        let tx = self.db.transaction()?;
        for (j, state, replacement) in jobs {
            Self::finish_in(&tx, j, state, replacement.as_deref(), None, true)?;
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// The account's jobs being sent now.
    pub fn sending_jobs(&self, a: &str) -> Result<Vec<Job>> {
        let ids: Vec<i64> = self.db.prepare("SELECT j.j FROM write_job j JOIN write_group g ON g.id=j.op WHERE g.a=?1 AND j.state='sending'")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        ids.into_iter().map(|i| self.job(i)).collect()
    }
    /// When a job's group was made (UTC ms).
    pub fn job_created(&self, j: &Job) -> Result<i64> {
        Ok(self.db.query_row("SELECT created FROM write_group WHERE id=?1", [j.op], |r| r.get(0))?)
    }
    /// Messages this account changed itself in groups made since `since` and already applied:
    /// their history events are its own.
    pub fn own_recent_writes(&self, a: &str, since: i64) -> Result<std::collections::BTreeSet<String>> {
        Ok(self.db.prepare("SELECT DISTINCT j.entry FROM write_job j JOIN write_group g ON g.id=j.op WHERE g.a=?1 AND g.created>=?2 AND j.state IN ('applied','accepted')")?.query_map(params![a, since], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// When the account last finished a sync round (UTC ms).
    pub fn last_sync_ms(&self, a: &str) -> Result<Option<i64>> {
        Ok(self.db.query_row("SELECT at_ms FROM account_sync_time WHERE a=?1", [a], |r| r.get(0)).optional()?)
    }
    /// How an action went, over its whole bundle: done (applied, or already so), changed
    /// elsewhere (left as it is now), refused, gone, still to send.
    pub fn action_summary(&self, op: i64) -> Result<(usize, usize, usize, usize, usize)> {
        let ops = self.bundled(op)?;
        let ops = if ops.is_empty() { vec![op] } else { ops };
        let (mut done, mut elsewhere, mut refused, mut gone, mut pending) = (0, 0, 0, 0, 0);
        for o in ops {
            for (state, reason, n) in self.db.prepare("SELECT state,coalesce(reason,''),count(*) FROM write_job WHERE op=?1 GROUP BY 1,2")?.query_map([o], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? as usize)))?.collect::<rusqlite::Result<Vec<_>>>()? {
                match (state.as_str(), reason.as_str()) {
                    ("applied" | "satisfied", _) => done += n,
                    ("conflict", "rejected") | ("rejected", _) => refused += n,
                    ("conflict", _) => elsewhere += n,
                    ("gone", _) => gone += n,
                    ("canceled", _) => {}
                    _ => pending += n,
                }
            }
        }
        Ok((done, elsewhere, refused, gone, pending))
    }
    /// An op and those bundled with it (just itself when none).
    pub fn bundled_or_self(&self, op: i64) -> Result<Vec<i64>> {
        let ops = self.bundled(op)?;
        Ok(if ops.is_empty() { vec![op] } else { ops })
    }
    /// action_summary by conversation: (done, changed_elsewhere, refused, gone, pending), each
    /// conversation counted once by its messages' outcomes (pending, then refused, then changed
    /// elsewhere, then done, then gone).
    pub fn conversation_summary(&self, ops: &[i64]) -> Result<(usize, usize, usize, usize, usize)> {
        let mut by: std::collections::BTreeMap<(String, String), u8> = std::collections::BTreeMap::new();
        for o in ops {
            for (a, thread, state, reason) in self.db.prepare("SELECT g.a,j.thread,j.state,coalesce(j.reason,'') FROM write_job j JOIN write_group g ON g.id=j.op WHERE j.op=?1")?.query_map([o], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()? {
                // Higher wins: 0 canceled, 1 gone, 2 done, 3 elsewhere, 4 refused, 5 pending.
                let rank = match (state.as_str(), reason.as_str()) {
                    ("canceled", _) => 0,
                    ("gone", _) => 1,
                    ("applied" | "satisfied", _) => 2,
                    ("conflict", "rejected") | ("rejected", _) => 4,
                    ("conflict", _) => 3,
                    _ => 5,
                };
                let e = by.entry((a, thread)).or_insert(0);
                *e = (*e).max(rank);
            }
        }
        let n = |r: u8| by.values().filter(|v| **v == r).count();
        Ok((n(2), n(3), n(4), n(1), n(5)))
    }
    /// A bundled action's parts, one per account: (account, op, conversations), lead first.
    pub fn bulk_parts(&self, op: i64) -> Result<Vec<(String, i64, usize)>> {
        let ops = self.bundled(op)?;
        let ops = if ops.is_empty() { vec![op] } else { ops };
        let mut out = vec![];
        for o in ops {
            let row: Option<(String, i64)> = self.db.query_row("SELECT g.a,(SELECT count(DISTINCT thread) FROM write_job WHERE op=g.id) FROM write_group g WHERE g.id=?1", [o], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
            if let Some((a, n)) = row {
                out.push((a, o, n as usize));
            }
        }
        Ok(out)
    }
    /// How one op of a bundle went (as action_summary, for that op alone).
    pub fn op_summary(&self, op: i64) -> Result<(usize, usize, usize, usize, usize)> {
        let (mut done, mut elsewhere, mut refused, mut gone, mut pending) = (0, 0, 0, 0, 0);
        for (state, reason, n) in self.db.prepare("SELECT state,coalesce(reason,''),count(*) FROM write_job WHERE op=?1 GROUP BY 1,2")?.query_map([op], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? as usize)))?.collect::<rusqlite::Result<Vec<_>>>()? {
            match (state.as_str(), reason.as_str()) {
                ("applied" | "satisfied", _) => done += n,
                ("conflict", "rejected") | ("rejected", _) => refused += n,
                ("conflict", _) => elsewhere += n,
                ("gone", _) => gone += n,
                ("canceled", _) => {}
                _ => pending += n,
            }
        }
        Ok((done, elsewhere, refused, gone, pending))
    }
    /// Mail in the account's Sent from each of its addresses (lowercased), most first.
    pub fn sent_counts(&self, a: &str) -> Result<Vec<(String, usize)>> {
        Ok(self.db.prepare("SELECT lower(e.endpoint),count(*) FROM collections c JOIN memberships m ON (m.a,m.box)=(c.a,c.id) JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE c.a=?1 AND c.role='sent' AND e.endpoint IS NOT NULL GROUP BY 1 ORDER BY 2 DESC,1")?.query_map([a], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize)))?.collect::<rusqlite::Result<_>>()?)
    }
    /// Mark a batch sending, in one transaction; the jobs still as they were are returned.
    pub fn claim_batch(&mut self, jobs: &[Job]) -> Result<Vec<Job>> {
        let tx = self.db.transaction()?;
        let mut out = vec![];
        for j in jobs {
            if tx.execute("UPDATE write_job SET state='sending' WHERE j=?1 AND state=?2", params![j.id, j.state])? == 1 {
                out.push(j.clone());
            }
        }
        tx.commit()?;
        Ok(out)
    }
    /// Settle a whole batch in one transaction ("applied", or "conflict" when refused).
    pub fn finish_batch(&mut self, jobs: &[Job], state: &str, rejected: Option<&str>) -> Result<()> {
        let tx = self.db.transaction()?;
        for j in jobs {
            Self::finish_in(&tx, j, state, None, rejected, false)?;
        }
        // What waited on them, once for the whole batch (was once per job: a scan of the
        // outbox each time, quadratic at tens of thousands).
        let ids = serde_json::to_string(&jobs.iter().map(|j| j.id).collect::<Vec<_>>()).map_err(|_| Error::Invalid("batch"))?;
        tx.execute(
            "UPDATE write_job SET state=?2,reason=CASE WHEN ?2='conflict' THEN 'undo' END WHERE state='waiting' AND wait_for IN (SELECT value FROM json_each(?1))",
            params![ids, match state { "applied" => "queued", "satisfied" | "canceled" => "canceled", _ => "conflict" }],
        )?;
        loop {
            if tx.execute("UPDATE write_job SET state='canceled' WHERE state='waiting' AND wait_for IN (SELECT j FROM write_job WHERE state IN ('canceled','gone','conflict','rejected','satisfied'))",[])?==0 {break}
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// Changes still to send to the provider for an account (queued, sending, uncertain or
    /// waiting on another): "2,400 changes still to send".
    pub fn pending_changes(&self, a: &str) -> Result<usize> {
        Ok(self.db.query_row("SELECT count(*) FROM write_job j JOIN write_group g ON g.id=j.op WHERE g.a=?1 AND j.state IN ('queued','handed','sending','uncertain','waiting')", [a], |r| r.get::<_, i64>(0))? as usize)
    }
    pub fn interrupt_writes(&self, a: &str) -> Result<()> {
        self.db.execute("UPDATE write_job SET state='uncertain' WHERE state='sending' AND op IN (SELECT id FROM write_group WHERE a=?1)",[a])?;
        self.interrupt_submission(a)?;
        Ok(())
    }
    pub fn claim(
        &mut self,
        j: &Job,
        fields: &[(String, bool, bool)],
        witness: Option<&str>,
    ) -> Result<bool> {
        let tx = self.db.transaction()?;
        if tx.execute(
            "UPDATE write_job SET state='sending' WHERE j=?1 AND state=?2",
            params![j.id, j.state],
        )? != 1
        {
            return Ok(false);
        }
        if let Some(proof) = witness {
            tx.execute(
                "INSERT OR REPLACE INTO move_witness VALUES(?1,?2)",
                params![j.id, proof],
            )?;
        }
        if j.state == "queued" {
            for (f, _, v) in &j.patches {
                if !fields.iter().any(|(k, _, _)| k == f) {
                    assign(&tx, &j.a, &j.entry, f, *v)?;
                    crate::repl::expect_label(&tx, &j.a, &j.entry, j.id, f, *v, crate::echo::now_ms())?;
                }
            }
            tx.execute("DELETE FROM write_patch WHERE j=?1", [j.id])?;
            for (f, b, d) in fields {
                tx.execute(
                    "INSERT INTO write_patch VALUES(?1,?2,?3,?4)",
                    params![j.id, f, b, d],
                )?;
            }
        }
        tx.commit()?;
        Ok(true)
    }
    pub fn finish_write(&mut self, j: &Job, state: &str, replacement: Option<&str>) -> Result<()> {
        self.finish_write_reason(j, state, replacement, None)
    }
    pub fn finish_write_reason(
        &mut self,
        j: &Job,
        state: &str,
        replacement: Option<&str>,
        rejected: Option<&str>,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        if Self::finish_in(&tx, j, state, replacement, rejected, true)? {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
    /// One job settled inside the caller's transaction; false when it was already settled.
    fn finish_in(tx: &rusqlite::Transaction<'_>, j: &Job, state: &str, replacement: Option<&str>, rejected: Option<&str>, cascade: bool) -> Result<bool> {
        // Refused by the server (a 400, a permission): its own state, "rejected", with the
        // server's reason (round 9, the frame's note: it read as "changed on the server").
        // Round 13: a COPY the server didn't confirm (no MOVE, no COPYUID): refused, in the
        // person's words; the original stays where it was.
        let (state, rejected) = if state == "copied-unconfirmed" { ("conflict", Some(COPY_UNCONFIRMED)) } else { (state, rejected) };
        // One message of many that the server refused: as finish_mail says it of one alone.
        let (state, rejected) = if state == "refused" { ("conflict", Some("serverRefused")) } else { (state, rejected) };
        let state = if state == "conflict" && rejected.is_some() { "rejected" } else { state };
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM write_job WHERE j=?1 AND state IN ('sending','uncertain','queued'))",[j.id],|r|r.get::<_,bool>(0))?{return Ok(false)}
        let e = if let Some(new) = replacement {
            // Already here under the key it has there (Gmail's All Mail, put back in the inbox
            // somewhere else and done again): the one that moved is the message.
            let here: Option<String> = tx.query_row("SELECT conversation FROM entries WHERE a=?1 AND id=?2 AND id!=?3", [&j.a, new, &j.entry], |r| r.get(0)).optional()?;
            if let Some(thread) = here {
                tx.execute("DELETE FROM entries WHERE a=?1 AND id=?2", [&j.a, new])?;
                super::imap::refresh_group(tx, &j.a, &thread)?;
                dirty(tx, &j.a, &thread)?;
            }
            rebind(tx, &j.a, &j.entry, new)?;
            tx.execute("UPDATE write_origin SET replacement=?2 WHERE local_j=?1", params![j.id,new])?;
            new
        } else {
            &j.entry
        };
        if matches!(state, "applied" | "satisfied") {
            let now = crate::echo::now_ms();
            for (f, _, v) in &j.patches {
                assign(tx, &j.a, e, f, *v)?;
                crate::repl::expect_label(tx, &j.a, e, j.id, f, *v, now)?;
            }
        }
        tx.execute(
            "UPDATE write_job SET state=?2,reason=?3 WHERE j=?1",
            params![
                j.id,
                state,
                match (state, rejected) {
                    ("rejected", Some(why)) => Some(format!("rejected:{why}")),
                    ("conflict", _) => Some(if j.inverse.is_some() { "undo" } else { "state" }.to_owned()),
                    _ => None,
                }
            ],
        )?;
        if state == "gone" {
            tx.execute("DELETE FROM entries WHERE a=?1 AND id=?2", [&j.a, e])?;
            super::imap::refresh_group(tx, &j.a, &j.thread)?;
        }
        if cascade && state != "uncertain" {
            tx.execute(
                "UPDATE write_job SET state=?2,reason=CASE WHEN ?2='conflict' THEN 'undo' END WHERE wait_for=?1 AND state='waiting'",
                params![
                    j.id,
                    match state {
                        "applied" => "queued",
                        "satisfied" | "canceled" => "canceled",
                        _ => "conflict",
                    }
                ],
            )?;
        }
        // A skipped/failed dependency can have another waiting stage (untrash then restore Inbox).
        // (if + loop, not while: cascade never changes inside; clippy's while_immutable_condition.)
        if cascade {
            loop {
            if tx.execute("UPDATE write_job SET state='canceled' WHERE state='waiting' AND wait_for IN (SELECT j FROM write_job WHERE state IN ('canceled','gone','conflict','rejected','satisfied'))",[])?==0 {break}
            }
        }
        dirty(tx, &j.a, &j.thread)?;
        Ok(true)
    }
    pub fn undo_mail(&mut self, op: i64, now: i64) -> Result<Option<i64>> {
        let jobs = self.receipt(op)?;
        if jobs.iter().any(|j| j.inverse.is_some()) {
            return Err(Error::Invalid("cannot undo compensation"));
        }
        let a = &jobs[0].a;
        let tx = self.db.transaction()?;
        if tx.execute(
            "UPDATE write_group SET undone=1 WHERE id=?1 AND undone=0 AND created>=?2",
            params![op, now - 86_400_000],
        )? != 1
        {
            return Err(Error::Invalid("expired or already undone"));
        }
        tx.execute(
            "INSERT INTO write_group(a,created) VALUES(?1,?2)",
            params![a, now],
        )?;
        let inverse = tx.last_insert_rowid();
        let mut n = 0;
        for j in jobs.iter().rev() {
            // A later change the person has undone, and the undo that took it back, cancel out:
            // neither makes undoing this older change a conflict.
            let later:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM write_patch p JOIN write_job k ON k.j=p.j JOIN write_group g ON g.id=k.op WHERE g.a=?1 AND k.entry=?2 AND k.j>?3 AND g.undone=0 AND (k.inverse IS NULL OR NOT EXISTS(SELECT 1 FROM write_job m JOIN write_group h ON h.id=m.op WHERE m.j=k.inverse AND m.j>?3 AND h.undone=1)) AND k.state NOT IN ('canceled','conflict','rejected','gone','satisfied') AND p.field IN (SELECT field FROM write_patch WHERE j=?3))",params![a,j.entry,j.id],|r|r.get(0))?;
            if matches!(
                j.state.as_str(),
                "satisfied" | "canceled" | "gone" | "conflict" | "rejected"
            ) {
                continue;
            }
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM entries WHERE a=?1 AND id=?2)",
                [a, &j.entry],
                |r| r.get(0),
            )?;
            let mut conflict = later;
            if exists && j.state != "queued" {
                for (f, _, desired) in &j.patches {
                    conflict |= value(&tx, a, &j.entry, f, true)? != *desired;
                }
            }
            if !exists || conflict {
                let skipped = insert(
                    &tx,
                    inverse,
                    &j.entry,
                    &j.thread,
                    &j.verb,
                    &j.dest,
                    Some(j.id),
                    None,
                    &[],
                )?;
                tx.execute(
                    "UPDATE write_job SET state=?2,reason=CASE WHEN ?2='conflict' THEN 'undo' END WHERE j=?1",
                    params![skipped, if exists { "conflict" } else { "gone" }],
                )?;
                n += 1;
                continue;
            }
            match j.state.as_str() {
                "queued" => {
                    tx.execute("UPDATE write_job SET state='canceled' WHERE j=?1", [j.id])?;
                }
                "applied" | "accepted" | "handed" | "sending" | "uncertain" => {
                    let wait = matches!(j.state.as_str(), "handed" | "sending" | "uncertain").then_some(j.id);
                    let mut fields = j
                        .patches
                        .iter()
                        .map(|(f, b, d)| (f.clone(), *d, *b))
                        .collect::<Vec<_>>();
                    let mut verb = j.verb.as_str();
                    let mut dest = j.dest.clone();
                    if verb == "move" {
                        dest = fields
                            .iter()
                            .find(|v| v.2)
                            .and_then(|v| v.0.strip_prefix("box:"))
                            .ok_or(Error::Invalid("missing move source"))?
                            .into();
                    }
                    if verb == "trash" {
                        verb = "untrash";
                        let inbox = format!("box:{a}:g:l:INBOX");
                        let restore = fields
                            .iter()
                            .filter(|p| p.0 == inbox)
                            .cloned()
                            .collect::<Vec<_>>();
                        fields.retain(|p| p.0 != inbox);
                        let first = insert(
                            &tx,
                            inverse,
                            &j.entry,
                            &j.thread,
                            verb,
                            "",
                            Some(j.id),
                            wait,
                            &fields,
                        )?;
                        if !restore.is_empty() {
                            insert(
                                &tx,
                                inverse,
                                &j.entry,
                                &j.thread,
                                "labels",
                                "",
                                Some(j.id),
                                Some(first),
                                &restore,
                            )?;
                        }
                    } else {
                        insert(
                            &tx,
                            inverse,
                            &j.entry,
                            &j.thread,
                            verb,
                            &dest,
                            Some(j.id),
                            wait,
                            &fields,
                        )?;
                    }
                    n += 1;
                }
                "satisfied" | "canceled" | "gone" | "conflict" | "rejected" => (),
                _ => return Err(Error::Invalid("cannot undo dependent action")),
            }
            dirty(&tx, a, &j.thread)?;
        }
        if n == 0 {
            tx.execute("DELETE FROM write_group WHERE id=?1", [inverse])?;
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok((n > 0).then_some(inverse))
    }
    /// Round 13: one account's part of a bundled undo that sends nothing, kept as its own undo
    /// group so the undo's summary counts it: `settled` (its writes were still queued and are
    /// now canceled: undone without a word to the provider) or `refused` (the account can't
    /// write now, or the undo was turned down: the reason). None when op had nothing to count.
    pub fn undo_recorded(&mut self, op: i64, now: i64, refused: Option<&str>) -> Result<Option<i64>> {
        let jobs = self.receipt(op)?;
        let Some(a) = jobs.first().map(|j| j.a.clone()) else { return Ok(None) };
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO write_group(a,created) VALUES(?1,?2)", params![a, now])?;
        let group = tx.last_insert_rowid();
        let mut n = 0;
        for j in &jobs {
            let take = match refused {
                Some(_) => !matches!(j.state.as_str(), "canceled" | "gone" | "conflict" | "rejected"),
                None => j.state == "canceled",
            };
            if !take || j.inverse.is_some() {
                continue;
            }
            let k = insert(&tx, group, &j.entry, &j.thread, &j.verb, &j.dest, Some(j.id), None, &[])?;
            match refused {
                Some(reason) => tx.execute("UPDATE write_job SET state='rejected',reason=?2 WHERE j=?1", params![k, format!("rejected:{reason}")])?,
                None => tx.execute("UPDATE write_job SET state='satisfied' WHERE j=?1", [k])?,
            };
            n += 1;
        }
        if n == 0 {
            tx.execute("DELETE FROM write_group WHERE id=?1", [group])?;
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok((n > 0).then_some(group))
    }
}
/// Archive of mail that is in Trash or Spam, Trash of mail already there: nothing to see would
/// change, so it is refused, not answered as done.
pub(crate) const ARCHIVE_IN_TRASH: &str = "archive in trash";
pub(crate) const ARCHIVE_IN_SPAM: &str = "archive in spam";
pub(crate) const ALREADY_IN_TRASH: &str = "already in trash";
/// Round 13: ServerRejected's detail for a COPY the server didn't confirm (no MOVE, no COPYUID).
pub const COPY_UNCONFIRMED: &str = "Copied, but this server couldn't confirm it, so the original was left where it was";
#[allow(clippy::too_many_arguments, reason = "a write job's columns, in one transaction")]
fn insert(
    tx: &rusqlite::Connection,
    op: i64,
    e: &str,
    t: &str,
    verb: &str,
    dest: &str,
    inv: Option<i64>,
    wait: Option<i64>,
    fields: &[(String, bool, bool)],
) -> Result<i64> {
    tx.execute("INSERT INTO write_job(op,entry,thread,verb,dest,state,inverse,wait_for) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![op,e,t,verb,dest,if wait.is_some(){"waiting"}else{"queued"},inv,wait])?;
    let j = tx.last_insert_rowid();
    for (f, b, d) in fields {
        tx.execute(
            "INSERT INTO write_patch VALUES(?1,?2,?3,?4)",
            params![j, f, b, d],
        )?;
    }
    Ok(j)
}
/// What a job asks for, to group those that ask for the same.
fn wanted(j: &Job) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = j.patches.iter().map(|(f, _, d)| (f.clone(), *d)).collect();
    v.sort();
    v
}
/// What queue_into made: jobs, and why a message was left out because the action isn't one for
/// where it is (None: none was).
struct Queued {
    jobs: usize,
    refused: Option<&'static str>,
}
#[allow(clippy::too_many_arguments)]
fn queue_into(
    tx: &rusqlite::Connection,
    op: i64,
    a: &str,
    thread: &str,
    ids: &[String],
    act: &MailAction,
    rights: &WriteRights,
    google: bool,
) -> Result<Queued> {
    // A folder account's Junk and Inbox, where Spam goes and Not spam comes back to.
    let folder_role = |role: &str| -> Result<Option<String>> {
        Ok(tx
            .query_row(
                "SELECT min(id) FROM collections WHERE a=?1 AND role=?2 HAVING count(*)=1",
                [a, role],
                |r| r.get(0),
            )
            .optional()?
            .filter(|id| rights.folders.contains(id)))
    };
    let gmail_imap = !google && !ids.is_empty() && ids.iter().all(|e| e.strip_prefix(a).is_some_and(|s| s.starts_with(":gm:")));
    let labels = google || gmail_imap;
    let inbox = rights.archive_from.clone().unwrap_or_else(|| format!("{a}:g:l:INBOX"));
    let trash = if gmail_imap { rights.trash.clone().unwrap_or_default() } else { format!("{a}:g:l:TRASH") };
    let spam_label = if gmail_imap { folder_role("junk")?.unwrap_or_default() } else { format!("{a}:g:l:SPAM") };
    let (junk, folder_inbox) = if !google && matches!(act, MailAction::Spam(_)) {
        (folder_role("junk")?, folder_role("inbox")?)
    } else {
        (None, None)
    };
    // Gmail over IMAP: the conversation's inbox copies, wherever Done was asked. A label's copy (and
    // Sent's) stays where it is; in Trash or Spam it is refused, as on Gmail's own accounts.
    let inbox_copies: Vec<String>;
    let ids = match (act, rights.archive_from.as_deref()) {
        (MailAction::Archive, Some(from)) if !gmail_imap => {
            let all_in = |b: Option<&str>| b.is_some() && !ids.is_empty() && ids.iter().all(|e| e.rsplitn(3, ':').nth(2) == b);
            if all_in(rights.trash.as_deref()) {
                return Ok(Queued { jobs: 0, refused: Some(ARCHIVE_IN_TRASH) });
            }
            if all_in(folder_role("junk")?.as_deref()) {
                return Ok(Queued { jobs: 0, refused: Some(ARCHIVE_IN_SPAM) });
            }
            let mut copies = vec![];
            for e in tx
                .prepare_cached("SELECT id FROM entries WHERE a=?1 AND conversation=?2 AND substr(id,1,length(?3)+1)=?3||':' ORDER BY id")?
                .query_map([a, thread, from], |r| r.get::<_, String>(0))?
            {
                let e = e?;
                if value(tx, a, &e, &format!("box:{from}"), true)? {
                    copies.push(e);
                }
            }
            inbox_copies = copies;
            inbox_copies.as_slice()
        }
        _ => ids,
    };
    let mut jobs = 0;
    let mut refused = None;
    for e in ids {
        if e.contains(":out:") {
            return Err(Error::Invalid("pending server binding"));
        }

        let actual: String = tx.query_row(
            "SELECT conversation FROM entries WHERE a=?1 AND id=?2",
            [a, e],
            |r| r.get(0),
        )?;
        if actual != thread {
            return Err(Error::Invalid("stale member"));
        }
        let mut fs = vec![];
        let mut dest = String::new();
        let original = e.rsplitn(3, ':').nth(2).unwrap_or("");
        // Gmail's Trash and Spam are labels over every other: mail in one is nowhere else, so an
        // action that would leave it there does nothing to see. Archive is refused there, Trash
        // in Trash; what files it somewhere else takes it out too.
        let (in_trash, in_spam) = if labels { (value(tx, a, e, &format!("box:{trash}"), true)?, value(tx, a, e, &format!("box:{spam_label}"), true)?) } else { (rights.trash.as_deref() == Some(original), false) };
        match act {
            MailAction::Archive if labels && (in_trash || in_spam) => {
                refused = Some(if in_trash { ARCHIVE_IN_TRASH } else { ARCHIVE_IN_SPAM });
                continue;
            }
            MailAction::Trash if in_trash => {
                refused = Some(ALREADY_IN_TRASH);
                continue;
            }
            _ => {}
        }
        // In the same change as the label it goes to: no half can be refused alone.
        let out_of = |fs: &mut Vec<(String, bool)>| {
            if !trash.is_empty() { fs.push((format!("box:{trash}"), false)); }
            if !spam_label.is_empty() { fs.push((format!("box:{spam_label}"), false)); }
        };
        let verb = match act {
            MailAction::Read(read)
                if rights.read
                    && (labels
                        || rights
                            .flag_folders
                            .iter()
                            .any(|f| f.id == original && f.read)) =>
            {
                fs.push(("unread".into(), !*read));
                if google {
                    fs.push((format!("box:{a}:g:l:UNREAD"), !*read));
                }
                "flag"
            }
            MailAction::Star(star)
                if rights.star
                    && (labels
                        || rights
                            .flag_folders
                            .iter()
                            .any(|f| f.id == original && f.star)) =>
            {
                fs.push(("starred".into(), *star));
                if google {
                    fs.push((format!("box:{a}:g:l:STARRED"), *star));
                }
                "flag"
            }
            MailAction::Archive if labels && rights.archive.is_some() => {
                fs.push((format!("box:{inbox}"), false));
                "labels"
            }
            MailAction::Trash if labels && rights.trash.is_some() => {
                fs.push((format!("box:{trash}"), true));
                fs.push((format!("box:{inbox}"), false));
                if gmail_imap {
                    // Trash can clear Gmail's Starred and Important memberships as well as
                    // custom labels. Journal each prior value so undo can restore it.
                    for label in &rights.labels {
                        fs.push((format!("box:{label}"), false));
                    }
                    for role in ["flagged", "important"] {
                        if let Some(label) = folder_role(role)? {
                            fs.push((format!("box:{label}"), false));
                        }
                    }
                }
                // From Spam: out of it in the same change (messages.trash alone leaves SPAM on,
                // and the mail in both).
                if in_spam {
                    fs.push((format!("box:{spam_label}"), false));
                }
                if gmail_imap || in_spam { "labels" } else { "trash" }
            }
            // Spam is a label too: SPAM added and Inbox taken off (Not spam the reverse), one
            // messages.modify per message and one batchModify for many, as Archive.
            MailAction::Spam(spam) if labels && rights.archive.is_some() && !spam_label.is_empty() => {
                if *spam {
                    fs.push((format!("box:{spam_label}"), true));
                    fs.push((format!("box:{inbox}"), false));
                    fs.push((format!("box:{trash}"), false));
                } else {
                    fs.push((format!("box:{inbox}"), true));
                    out_of(&mut fs);
                }
                "labels"
            }
            // Move to Inbox (and archive's undo from a label view): the Inbox label added or
            // taken off, on Gmail as on any label; from Trash or Spam, out of it too.
            MailAction::Label { collection, apply } if labels && *collection == inbox && rights.archive.is_some() => {
                fs.push((format!("box:{inbox}"), *apply));
                if *apply {
                    out_of(&mut fs);
                }
                "labels"
            }
            MailAction::Move { collection } if labels && *collection == inbox && rights.archive.is_some() => {
                fs.push((format!("box:{inbox}"), true));
                out_of(&mut fs);
                "labels"
            }
            // A move on Gmail (round 9, the frame's note): the label added and the Inbox taken off
            // in one job, so one messages.batchModify: one half can never be refused alone.
            MailAction::Move { collection } if labels && rights.labels.contains(collection) && rights.archive.is_some() => {
                fs.push((format!("box:{collection}"), true));
                fs.push((format!("box:{inbox}"), false));
                out_of(&mut fs);
                "labels"
            }
            MailAction::Label { collection, apply } if rights.labels.contains(collection) => {
                fs.push((format!("box:{collection}"), *apply));
                "labels"
            }
            MailAction::Move { .. } | MailAction::Archive | MailAction::Trash | MailAction::Spam(_) if !labels => {
                dest = match act {
                    MailAction::Move { collection } => Some(collection.clone()),
                    MailAction::Archive => rights.archive.clone(),
                    MailAction::Spam(true) => junk.clone(),
                    MailAction::Spam(false) => folder_inbox.clone(),
                    _ => rights.trash.clone(),
                }
                .filter(|d| rights.folders.contains(d))
                // Round 12: no Trash (or Archive) the server marks as such (special-use) or the
                // person chose: said as that, never an expunge in its place.
                .ok_or(match act {
                    MailAction::Trash => Error::Invalid("no trash folder"),
                    MailAction::Archive => Error::Invalid("no archive folder"),
                    MailAction::Spam(true) => Error::Invalid("no junk folder"),
                    MailAction::Spam(false) => Error::Invalid("no inbox folder"),
                    _ => Error::Invalid("filing not available"),
                })?;
                if !rights.folders.iter().any(|b| b == original) {
                    return Err(Error::Invalid("source not writable"));
                }
                if original == dest {
                    continue;
                }
                fs.extend([
                    (format!("box:{original}"), false),
                    (format!("box:{dest}"), true),
                ]);
                "move"
            }
            _ => return Err(Error::Invalid("action not available")),
        };
        if gmail_imap && verb == "labels" && let Some(archive) = &rights.archive {
            let mut archived = true;
            for role in ["inbox","junk","trash","drafts","sent"] {
                if let Some(b) = folder_role(role)? {
                    let field = format!("box:{b}");
                    archived &= !match fs.iter().find(|(f,_)| f == &field) {
                        Some((_,desired)) => *desired,
                        None => value(tx, a, e, &field, true)?,
                    };
                }
            }
            fs.push((format!("box:{archive}"),archived));
        }
        let mut patches = vec![];
        for (f, v) in fs {
            let before = value(tx, a, e, &f, true)?;
            if before != v {
                patches.push((f, before, v));
            }
        }
        if patches.is_empty() {
            continue;
        }
        if verb == "move" && patches.len() != 2 {
            return Err(Error::Invalid("overlapping move"));
        }
        insert(tx, op, e, thread, verb, &dest, None, None, &patches)?;
        jobs += 1;
    }
    Ok(Queued { jobs, refused })
}
fn dirty(tx: &rusqlite::Connection, a: &str, t: &str) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO projection_dirty VALUES(?1,?2)",
        [a, t],
    )?;
    Ok(())
}
fn value(tx: &rusqlite::Connection, a: &str, e: &str, f: &str, effective: bool) -> Result<bool> {
    // The newest pending change for this message and field, by the entry index (the
    // write_latest view computes every message's: quadratic while thousands are queued).
    if effective
        && let Some(v) = tx
            .query_row(
                "SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry=?2 AND g.a=?1 AND p.field=?3 AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1",
                [a, e, f],
                |r| r.get(0),
            )
            .optional()?
    {
        return Ok(v);
    }
    if let Some(b) = f.strip_prefix("box:") {
        return Ok(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM memberships WHERE a=?1 AND entry=?2 AND box=?3)",
            [a, e, b],
            |r| r.get(0),
        )?);
    }
    let col = match f {
        "unread" => "unread",
        "starred" => "starred",
        _ => return Err(Error::Invalid("unknown field")),
    };
    Ok(tx.query_row(
        &format!("SELECT {col} FROM entries WHERE a=?1 AND id=?2"),
        [a, e],
        |r| r.get(0),
    )?)
}
pub(crate) fn assign(tx: &Transaction, a: &str, e: &str, f: &str, v: bool) -> Result<()> {
    if let Some(b) = f.strip_prefix("box:") {
        if v {
            tx.execute("INSERT OR IGNORE INTO memberships SELECT ?1,?2,?3 WHERE EXISTS(SELECT 1 FROM entries WHERE a=?1 AND id=?2) AND EXISTS(SELECT 1 FROM collections WHERE a=?1 AND id=?3)",[a,e,b])?;
        } else {
            tx.execute(
                "DELETE FROM memberships WHERE a=?1 AND entry=?2 AND box=?3",
                [a, e, b],
            )?;
        }
    } else {
        let col = match f {
            "unread" => "unread",
            "starred" => "starred",
            _ => return Err(Error::Invalid("unknown field")),
        };
        tx.execute(
            &format!("UPDATE entries SET {col}=?3 WHERE a=?1 AND id=?2"),
            params![a, e, v],
        )?;
    }
    Ok(())
}
pub(crate) fn rebind(tx: &Transaction, a: &str, old: &str, new: &str) -> Result<()> {
    tx.execute_batch("PRAGMA defer_foreign_keys=ON")?;
    tx.execute(
        "UPDATE entries SET id=?3 WHERE a=?1 AND id=?2",
        [a, old, new],
    )?;
    // Round 12: and every table whose reference to the message doesn't follow a rename (no ON
    // UPDATE CASCADE), as the schema says: an IMAP move of mail that had just arrived (its
    // arrival row) failed the whole write on its foreign key ("FOREIGN KEY constraint failed").
    let mut tables: Vec<String> = ["parts", "invites", "memberships", "recipients", "imap_snippet"].map(String::from).to_vec();
    let named: Vec<String> = tx
        .prepare("SELECT DISTINCT m.name FROM sqlite_master m, pragma_foreign_key_list(m.name) f WHERE m.type='table' AND f.\"table\"='entries' AND f.\"from\"='entry' AND upper(f.on_update)!='CASCADE'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for t in named {
        if !tables.contains(&t) {
            tables.push(t);
        }
    }
    for t in tables {
        tx.execute(
            &format!("UPDATE {t} SET entry=?3 WHERE a=?1 AND entry=?2"),
            [a, old, new],
        )?;
    }
    for table in ["mail_verdict","server_attachment","peer_label_due","peer_label_seen","label_due","label_seen"] {
        tx.execute(&format!("UPDATE {table} SET entry=?3 WHERE a=?1 AND entry=?2"), [a,old,new])?;
    }
    tx.execute("UPDATE write_job SET entry=?3 WHERE op IN (SELECT id FROM write_group WHERE a=?1) AND entry=?2",[a,old,new])?;
    Ok(())
}

#[cfg(test)]
mod sets_tests;
