//! Autopilot rules as kept (Precious: the person's own), the arrivals they've looked at, and each
//! time one acted (State: a log of rows grouped into runs, trimmed to the newest [`KEEP_RUNS`] once
//! a day old), with what undoes it.
//! A rule's row is shaped as the feed's Value items will want it (its id, its body as JSON, when
//! and where it was last written, a tombstone), so rules can follow between Macs later without a
//! change here. Matching is the caller's (`inbox_api::rules::matches`); this reads the facts.
use crate::{Error, Result, Store};
use inbox_api::Key;
use inbox_api::rules::{Action, Facts, MailKind, Rule};
use inbox_source::Signals;
use rusqlite::{OptionalExtension, params};

/// Rows kept, newest first; older ones go once a day old.
pub const KEEP_RUNS: i64 = 500;

/// A message as rules see it, with where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleMail {
    pub account: String,
    pub conversation: String,
    /// The message the facts are of.
    pub entry: String,
    /// Its arrival's seq (0 for a dry run's).
    pub seq: i64,
    pub date_ms: i64,
    pub facts: Facts,
}

/// How one of a run's changes is undone.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "op", rename_all = "camelCase")]
pub enum RunOp {
    /// A provider account's write group: `undo_mail(op)`.
    Mail(i64),
    /// A local (demo) edit: `local_undo(op)`.
    Local(i64),
    /// A reminder set: undone by returning the conversation (Unsnooze).
    Snooze,
    /// A deterministic filing override (Quiet to Other): undone by restoring the previous override.
    Filing { prev: Option<String> },
}

/// One time a rule acted, as it is noted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRun {
    pub rule: String,
    pub key: Key,
    pub entry: String,
    pub subject: String,
    pub from: String,
    pub at_ms: i64,
    pub did: Vec<Action>,
    pub ops: Vec<RunOp>,
    /// The run this row belongs to (its first row's seq); 0: this row starts one.
    pub firing: i64,
}

/// One time a rule acted, as kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRow {
    pub seq: i64,
    pub rule: String,
    pub key: Key,
    pub entry: String,
    pub subject: String,
    pub from: String,
    pub at_ms: i64,
    pub did: Vec<Action>,
    pub ops: Vec<RunOp>,
    pub undone: bool,
    /// The run it belongs to: its first row's seq.
    pub firing: i64,
}

/// One time a rule acted, as the log groups it: the seq naming it (its first row's, whether that
/// row is still here or not), and its rows, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunGroup {
    pub seq: i64,
    pub rows: Vec<RunRow>,
}

/// One message's facts, as rules read them, from `e` (its entry) and `c` (its conversation): who
/// wrote it, the addresses it came to, its subject (its own header's, else its conversation's), its
/// List signals, and whether it carries a file (the test the list's cards use).
const FACTS: &str = "coalesce(e.author,''),coalesce(e.endpoint,''),
     (SELECT json_group_array(r.endpoint ORDER BY r.rowid) FROM recipients r WHERE (r.a,r.entry)=(e.a,e.id) AND r.role IN ('to','cc') AND r.endpoint IS NOT NULL),
     coalesce((SELECT h.subject FROM compose_headers h WHERE (h.a,h.entry)=(e.a,e.id)),c.title),
     coalesce((SELECT s.bits FROM mail_signals s WHERE (s.a,s.entry)=(e.a,e.id)),0),
     EXISTS(SELECT 1 FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NOT NULL) OR EXISTS(SELECT 1 FROM mail_signals s WHERE (s.a,s.entry)=(e.a,e.id) AND s.bits&128 AND EXISTS(SELECT 1 FROM accounts ac WHERE ac.id=e.a AND ac.kind='google')) OR EXISTS(SELECT 1 FROM server_attachment g WHERE (g.a,g.entry)=(e.a,e.id))";
/// The start of a message's text, read as `to_verdict` reads it.
const TEXT: &str = "coalesce((SELECT substr(p.readable,1,2000) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL AND p.readable IS NOT NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1),'')";
/// A run's columns, in the order `run_row` reads them: its own, then the run it belongs to (its
/// own when no `autopilot_firing` row names one).
const RUN_COLUMNS: &str = "SELECT r.seq,r.rule,r.a,r.conversation,r.entry,r.subject,r.sender,r.at_ms,r.did,r.ops,r.undone,coalesce(f.firing,r.seq) FROM autopilot_run r LEFT JOIN autopilot_firing f ON f.run=r.seq";

/// A message read as a rule sees it: its arrival's seq (0 for a dry run's), then its facts.
fn rule_mail(r: &rusqlite::Row<'_>) -> rusqlite::Result<RuleMail> {
    let to: String = r.get(7)?;
    let signals = Signals::from_bits(r.get(9)?);
    Ok(RuleMail {
        account: r.get(1)?,
        conversation: r.get(3)?,
        entry: r.get(2)?,
        seq: r.get(0)?,
        date_ms: r.get(4)?,
        facts: Facts {
            from_name: r.get(5)?,
            from_address: r.get(6)?,
            to: serde_json::from_str(&to).unwrap_or_default(),
            subject: r.get(8)?,
            kind: MailKind::from_bundle(&r.get::<_, String>(11)?),
            list: signals.list || signals.unsubscribe,
            attachment: r.get(10)?,
            text: r.get(12)?,
            cold_outreach: false,
        },
    })
}

/// A run as kept, its two lists read back.
fn run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    Ok(RunRow {
        seq: r.get(0)?,
        rule: r.get(1)?,
        key: Key { account: r.get(2)?, id: r.get(3)? },
        entry: r.get(4)?,
        subject: r.get(5)?,
        from: r.get(6)?,
        at_ms: r.get(7)?,
        did: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        ops: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        undone: r.get(10)?,
        firing: r.get(11)?,
    })
}

impl Store {
    /// The tables, made when missing. The arrivals already here are looked at already: a rule
    /// never acts on mail that came before the tables did.
    pub(crate) fn init_autopilot(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS autopilot_rule(id TEXT PRIMARY KEY,body TEXT NOT NULL,revision INTEGER NOT NULL,made_ms INTEGER NOT NULL,changed_ms INTEGER NOT NULL,server TEXT NOT NULL,deleted INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS autopilot_run(seq INTEGER PRIMARY KEY AUTOINCREMENT,rule TEXT NOT NULL,a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,entry TEXT NOT NULL,subject TEXT NOT NULL,sender TEXT NOT NULL,at_ms INTEGER NOT NULL,did TEXT NOT NULL,ops TEXT NOT NULL,undone INTEGER NOT NULL DEFAULT 0);
             CREATE INDEX IF NOT EXISTS autopilot_run_entry ON autopilot_run(rule,a,entry);
             CREATE TABLE IF NOT EXISTS autopilot_firing(run INTEGER PRIMARY KEY REFERENCES autopilot_run(seq) ON DELETE CASCADE,firing INTEGER NOT NULL) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS autopilot_seen(singleton INTEGER PRIMARY KEY CHECK(singleton=1),seq INTEGER NOT NULL);",
        )?;
        let seen: i64 = if self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='arrival')", [], |r| r.get::<_, bool>(0))? {
            self.db.query_row("SELECT coalesce(max(seq),0) FROM arrival", [], |r| r.get(0))?
        } else {
            0
        };
        self.db.execute("INSERT OR IGNORE INTO autopilot_seen VALUES(1,?1)", [seen])?;
        Ok(())
    }
    /// Keep a rule: made when new, replaced when `rule.revision` is not older than the kept one
    /// (a deleted rule's tombstone counts). `changed_ms` is set to `now_ms` and `server` noted.
    /// True when anything was written.
    pub fn put_rule(&self, rule: &Rule, server: &str, now_ms: i64) -> Result<bool> {
        let mut kept = rule.clone();
        kept.changed_ms = now_ms;
        let body = serde_json::to_string(&kept).map_err(|_| Error::Invalid("rule body"))?;
        let kept_revision: Option<i64> = self.db.prepare_cached("SELECT revision FROM autopilot_rule WHERE id=?1")?.query_row([&rule.id], |r| r.get(0)).optional()?;
        let written = match kept_revision {
            None => self.db.execute(
                "INSERT INTO autopilot_rule VALUES(?1,?2,?3,?4,?4,?5,0)",
                params![rule.id, body, rule.revision, now_ms, server],
            )?,
            Some(revision) if rule.revision >= revision => self.db.execute(
                "UPDATE autopilot_rule SET body=?2,revision=?3,changed_ms=?4,server=?5,deleted=0 WHERE id=?1",
                params![rule.id, body, rule.revision, now_ms, server],
            )?,
            Some(_) => 0,
        };
        Ok(written == 1)
    }
    /// Forget a rule (a tombstone stays). True when there was one.
    pub fn delete_rule(&self, id: &str, now_ms: i64) -> Result<bool> {
        Ok(self.db.execute("UPDATE autopilot_rule SET deleted=1,changed_ms=?2 WHERE id=?1 AND deleted=0", params![id, now_ms])? == 1)
    }
    /// Every rule kept and not deleted, oldest first (by when it was first made).
    pub fn rules(&self) -> Result<Vec<Rule>> {
        let bodies: Vec<String> = self
            .db
            .prepare_cached("SELECT body FROM autopilot_rule WHERE deleted=0 ORDER BY made_ms,id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(bodies.iter().filter_map(|b| serde_json::from_str(b).ok()).collect())
    }
    /// The arrivals after the last one looked at, oldest first, at most `limit`: messages in an
    /// inbox and in no Spam, Trash, Sent or Drafts, not written by the person, with their facts;
    /// and the seq of the newest arrival there is (to mark looked at, even when none is returned).
    pub fn rule_arrivals(&self, limit: usize) -> Result<(Vec<RuleMail>, i64)> {
        let last: i64 = self.db.query_row("SELECT coalesce(max(seq),0) FROM arrival", [], |r| r.get(0))?;
        let mut st = self.db.prepare_cached(&format!(
            "SELECT v.seq,v.a,v.entry,v.conversation,e.date_ms,{FACTS},
       coalesce((SELECT f.bundle FROM filing f WHERE (f.a,f.id)=(e.a,e.conversation)),c.category),{TEXT}
     FROM arrival v JOIN entries e ON (e.a,e.id)=(v.a,v.entry) JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation)
     WHERE v.seq>(SELECT seq FROM autopilot_seen)
       AND EXISTS(SELECT 1 FROM memberships m CROSS JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='inbox')
       AND NOT EXISTS(SELECT 1 FROM memberships m CROSS JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('junk','trash','sent','drafts'))
       AND (e.endpoint IS NULL OR lower(e.endpoint) NOT IN(SELECT lower(endpoint) FROM accounts WHERE id=e.a AND endpoint IS NOT NULL UNION SELECT lower(address) FROM send_as WHERE a=e.a UNION SELECT lower(address) FROM account_address WHERE a=e.a AND confirmed))
     ORDER BY v.seq LIMIT ?1"
        ))?;
        let mut rows = st.query_map([limit as i64], rule_mail)?.collect::<rusqlite::Result<Vec<_>>>()?;
        self.enrich_cold_outreach(&mut rows)?;
        Ok((rows, last))
    }
    /// The newest arrival seq recorded so far, or 0 when none exist.
    pub fn latest_arrival_seq(&self) -> Result<i64> {
        Ok(self.db.prepare_cached("SELECT coalesce(max(seq),0) FROM arrival")?.query_row([], |r| r.get(0))?)
    }
    /// The arrivals up to `seq` are looked at.
    pub fn rules_seen(&self, seq: i64) -> Result<()> {
        self.db.prepare_cached("UPDATE autopilot_seen SET seq=?1 WHERE seq<?1")?.execute([seq])?;
        Ok(())
    }
    /// The conversations in an inbox now (one account's, or every account's), newest first, at
    /// most `limit`, each with the facts of its newest message from someone else (its newest
    /// message when there's none). `text`: read the start of each one's text too.
    pub fn rule_candidates(&self, account: Option<&str>, limit: usize, text: bool) -> Result<Vec<RuleMail>> {
        let mut st = self.db.prepare_cached(&format!(
            "SELECT 0,x.a,e.id,x.id,e.date_ms,{FACTS},x.kind,CASE WHEN ?3 THEN {TEXT} ELSE '' END
     FROM scope_slot x JOIN conversations c ON (c.a,c.id)=(x.a,x.id) JOIN entries e ON e.row_id=(SELECT n.row_id FROM entries n WHERE (n.a,n.conversation)=(x.a,x.id)
       ORDER BY (n.endpoint IS NOT NULL AND lower(n.endpoint) IN(SELECT lower(endpoint) FROM accounts WHERE id=x.a AND endpoint IS NOT NULL UNION SELECT lower(address) FROM send_as WHERE a=x.a UNION SELECT lower(address) FROM account_address WHERE a=x.a AND confirmed)),n.date_ms DESC,n.id DESC LIMIT 1)
     WHERE x.scope='@inboxes' AND (?1 IS NULL OR x.a=?1) AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
     ORDER BY x.date DESC,x.a,x.id LIMIT ?2"
        ))?;
        let mut rows = st.query_map(params![account, limit as i64, text], rule_mail)?.collect::<rusqlite::Result<Vec<_>>>()?;
        self.enrich_cold_outreach(&mut rows)?;
        Ok(rows)
    }
    /// Whether this rule acted on this message already.
    pub fn rule_ran_on(&self, rule: &str, a: &str, entry: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM autopilot_run WHERE rule=?1 AND a=?2 AND entry=?3)")?
            .query_row(params![rule, a, entry], |r| r.get(0))?)
    }
    /// Note a time a rule acted, in the run `firing` names (0: this row starts one); the oldest
    /// rows past [`KEEP_RUNS`] go, once they are a day old. Its seq.
    pub fn note_rule_run(&self, run: &NewRun) -> Result<i64> {
        let did = serde_json::to_string(&run.did).map_err(|_| Error::Invalid("rule actions"))?;
        let ops = serde_json::to_string(&run.ops).map_err(|_| Error::Invalid("rule undo"))?;
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO autopilot_run(rule,a,conversation,entry,subject,sender,at_ms,did,ops) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![run.rule, run.key.account, run.key.id, run.entry, run.subject, run.from, run.at_ms, did, ops],
        )?;
        let seq = tx.last_insert_rowid();
        // The first row of a run has no row here: it is its own.
        if run.firing != 0 {
            tx.execute("INSERT INTO autopilot_firing(run,firing) VALUES(?1,?2)", params![seq, run.firing])?;
        }
        tx.execute(
            "DELETE FROM autopilot_run WHERE seq<=(SELECT seq FROM autopilot_run ORDER BY seq DESC LIMIT 1 OFFSET ?1) AND at_ms<?2",
            params![KEEP_RUNS, run.at_ms.saturating_sub(86_400_000)],
        )?;
        tx.commit()?;
        Ok(seq)
    }
    /// Every time a rule acted, newest first: one group a run, its rows newest first, wherever
    /// the rows of two runs came in the log.
    pub fn rule_runs(&self) -> Result<Vec<RunGroup>> {
        let rows = self
            .db
            .prepare_cached(&format!("{RUN_COLUMNS} ORDER BY r.seq DESC"))?
            .query_map([], run_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut by: std::collections::BTreeMap<i64, Vec<RunRow>> = std::collections::BTreeMap::new();
        for row in rows {
            by.entry(row.firing).or_default().push(row);
        }
        let mut groups: Vec<RunGroup> = by.into_iter().map(|(seq, rows)| RunGroup { seq, rows }).collect();
        // A group's place is its newest row, not the seq of a first row that may be gone.
        groups.sort_by_key(|g| std::cmp::Reverse(g.rows.first().map_or(g.seq, |r| r.seq)));
        Ok(groups)
    }
    /// The run `seq` names, as its newest row (None when it's gone).
    pub fn rule_run(&self, seq: i64) -> Result<Option<RunRow>> {
        Ok(self
            .db
            .prepare_cached(&format!("{RUN_COLUMNS} WHERE coalesce(f.firing,r.seq)=?1 ORDER BY r.seq DESC LIMIT 1"))?
            .query_row([seq], run_row)
            .optional()?)
    }
    /// Every row of the run `seq` names, newest first.
    pub fn rule_firing(&self, seq: i64) -> Result<Vec<RunRow>> {
        Ok(self
            .db
            .prepare_cached(&format!("{RUN_COLUMNS} WHERE coalesce(f.firing,r.seq)=?1 ORDER BY r.seq DESC"))?
            .query_map([seq], run_row)?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// The row `seq` is undone.
    pub fn rule_row_undone(&self, seq: i64) -> Result<()> {
        self.db.execute("UPDATE autopilot_run SET undone=1 WHERE seq=?1", [seq])?;
        Ok(())
    }
}

/// Compute deterministic cold-sales outreach verdict for a batch of RuleMail candidates using
/// local correspondent history, account org domain, message headers and HTML tracking pixels.
impl Store {
    fn enrich_cold_outreach(&self, mails: &mut [RuleMail]) -> Result<()> {
        if mails.is_empty() {
            return Ok(());
        }
        const FREEMAIL: &[&str] = &[
            "gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "live.com",
            "msn.com", "icloud.com", "me.com", "mac.com", "yahoo.com", "ymail.com",
            "aol.com", "proton.me", "protonmail.com", "pm.me", "fastmail.com", "hey.com",
        ];
        let mut own_map: std::collections::HashMap<String, Vec<String>> = Default::default();
        for mail in mails.iter_mut() {
            let addr = mail.facts.from_address.trim().to_ascii_lowercase();
            if !addr.contains('@') {
                continue;
            }
            if !own_map.contains_key(&mail.account) {
                let addrs: Vec<String> = self
                    .own_addresses(&mail.account)?
                    .into_iter()
                    .map(|v| v.trim().to_ascii_lowercase())
                    .collect();
                own_map.insert(mail.account.clone(), addrs);
            }
            let own = own_map.get(&mail.account).map(Vec::as_slice).unwrap_or_default();
            // Gate 1: prior reply to sender or own message in this thread?
            let sent_before: bool = self
                .db
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM correspondent_sent WHERE a=?1 AND lower(address)=?2 AND n>0)")
                .and_then(|mut s| s.query_row(params![&mail.account, &addr], |r| r.get(0)))
                .unwrap_or(false);
            let replied_in_thread: bool = if sent_before {
                true
            } else {
                let senders: Vec<String> = self
                    .db
                    .prepare_cached(&format!(
                        "SELECT DISTINCT lower(trim(coalesce(e.endpoint,''))) FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND NOT {} AND NOT {}",
                        crate::projection::unsent(&self.db, "e")?,
                        crate::projection::put_away(&self.db, "e")?
                    ))?
                    .query_map(params![&mail.account, &mail.conversation], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                senders.iter().any(|s| own.iter().any(|o| o == s))
            };
            if sent_before || replied_in_thread {
                continue;
            }
            let sender_domain = addr.rsplit_once('@').map_or("", |(_, d)| d);
            let same_org = !sender_domain.is_empty()
                && !FREEMAIL.contains(&sender_domain)
                && own.iter().any(|o| {
                    o.rsplit_once('@')
                        .is_some_and(|(_, d)| d == sender_domain)
                });
            if same_org {
                continue;
            }
            let header_hint: String = self
                .db
                .prepare_cached(
                    "SELECT coalesce(mid,'') || ' ' || coalesce(reply_to,'') || ' ' || coalesce(refs,'') FROM compose_headers WHERE a=?1 AND entry=?2",
                )?
                .query_row(params![&mail.account, &mail.entry], |r| r.get(0))
                .optional()?
                .unwrap_or_default();
            let preview_and_text = if mail.facts.text.is_empty() {
                let preview: String = self
                    .db
                    .prepare_cached("SELECT coalesce(preview,'') FROM entries WHERE a=?1 AND id=?2")?
                    .query_row(params![&mail.account, &mail.entry], |r| r.get(0))
                    .optional()?
                    .unwrap_or_default();
                let body: String = self
                    .db
                    .prepare_cached("SELECT coalesce(substr(readable,1,2000),'') FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND readable IS NOT NULL ORDER BY mime='text/plain' DESC,id LIMIT 1")?
                    .query_row(params![&mail.account, &mail.entry], |r| r.get(0))
                    .optional()?
                    .unwrap_or_default();
                if body.is_empty() { preview } else { body }
            } else {
                mail.facts.text.clone()
            };
            let html: Option<String> = self
                .db
                .prepare_cached("SELECT readable FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND mime='text/html' AND readable IS NOT NULL LIMIT 1")?
                .query_row(params![&mail.account, &mail.entry], |r| r.get(0))
                .optional()?;
            let has_tracking_pixel = html
                .as_deref()
                .is_some_and(|h| !inbox_mail::trackers::in_message(h).pictures.is_empty());
            let signals = inbox_api::rules::OutreachSignals {
                prior_reply: false,
                same_org: false,
                from_address: addr,
                headers: header_hint,
                subject: mail.facts.subject.clone(),
                text: preview_and_text,
                has_tracking_pixel,
            };
            mail.facts.cold_outreach = inbox_api::rules::is_cold_outreach(&signals);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::rules::Condition;
    use inbox_source as s;
    use std::path::PathBuf;

    /// A profile of its own under the system's temporary folder, removed when it goes.
    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            // Counted: a Mac's clock can give two threads the same number.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!("inbox-autopilot-{name}-{}-{stamp}-{n}", std::process::id())))
        }
        /// A writer as the engine opens one: the tables these reads use, and the list's.
        fn store(&self) -> Result<Store> {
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
    impl Drop for Profile {
        fn drop(&mut self) {
            // A temporary folder of our own: removed whatever happened.
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An account row, as a discovery would register one.
    fn account(store: &Store, id: &str, kind: &str, endpoint: Option<&str>) -> Result<()> {
        store.db.execute("INSERT INTO accounts VALUES(?1,?1,?2,?1,?3,200,'none',1)", params![id, kind, endpoint])?;
        Ok(())
    }

    fn rule(id: &str, revision: i64) -> Rule {
        Rule {
            id: id.into(),
            said: "when a receipt arrives, label it Receipts".into(),
            when: vec![Condition::Kind(MailKind::Receipt)],
            then: vec![Action::Label("Receipts".into())],
            account: None,
            on: true,
            revision,
            changed_ms: 0,
        }
    }

    #[test]
    fn a_rule_is_kept_replaced_and_deleted() -> Result<()> {
        let p = Profile::new("rule");
        let store = p.store()?;
        assert!(store.put_rule(&rule("r1", 1), "mac", 100)?);
        let kept = store.rules()?;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "r1");
        assert_eq!(kept[0].revision, 1);
        assert_eq!(kept[0].changed_ms, 100);
        // An older revision writes nothing, not even the sentence it carries.
        let mut older = rule("r1", 0);
        older.said = "when anything arrives".into();
        assert!(!store.put_rule(&older, "mac", 200)?);
        assert_eq!(store.rules()?, kept);
        // The same or a newer one replaces it.
        let mut newer = rule("r1", 2);
        newer.then = vec![Action::Done];
        assert!(store.put_rule(&newer, "mac", 300)?);
        let kept = store.rules()?;
        assert_eq!(kept[0].revision, 2);
        assert_eq!(kept[0].changed_ms, 300);
        assert_eq!(kept[0].then, vec![Action::Done]);
        assert!(store.put_rule(&rule("r1", 2), "mac", 350)?);
        // A delete leaves a tombstone: gone from the list, and an old revision can't wake it.
        assert!(store.delete_rule("r1", 400)?);
        assert!(!store.delete_rule("r1", 500)?);
        assert!(store.rules()?.is_empty());
        assert!(!store.put_rule(&rule("r1", 1), "mac", 600)?);
        assert!(store.rules()?.is_empty());
        assert!(store.put_rule(&rule("r1", 3), "mac", 700)?);
        assert_eq!(store.rules()?[0].changed_ms, 700);
        // Oldest first, by when each was first made: r1's row was never dropped.
        assert!(store.put_rule(&rule("r2", 1), "mac", 800)?);
        assert_eq!(store.rules()?.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["r1", "r2"]);
        Ok(())
    }

    #[test]
    fn runs_are_newest_first_and_the_oldest_go() -> Result<()> {
        let p = Profile::new("runs");
        let store = p.store()?;
        account(&store, "a", "imap", Some("me@example.com"))?;
        let run = |n: i64| NewRun {
            rule: "r1".into(),
            key: Key::new("a", format!("c{n}")),
            entry: format!("e{n}"),
            subject: format!("subject {n}"),
            from: "Ann".into(),
            at_ms: n,
            did: vec![Action::Star, Action::Read],
            ops: vec![RunOp::Mail(n), RunOp::Snooze],
            firing: 0,
        };
        let first = store.note_rule_run(&run(1))?;
        let second = store.note_rule_run(&run(2))?;
        assert_eq!(second, first + 1);
        assert!(store.rule_ran_on("r1", "a", "e1")?);
        assert!(!store.rule_ran_on("r1", "a", "e3")?);
        let runs = store.rule_runs()?;
        assert_eq!(runs.iter().map(|g| g.seq).collect::<Vec<_>>(), [second, first]);
        let row = &runs[0].rows[0];
        assert_eq!(row.key, Key::new("a", "c2"));
        assert_eq!(row.subject, "subject 2");
        assert_eq!(row.from, "Ann");
        assert_eq!(row.did, vec![Action::Star, Action::Read]);
        assert_eq!(row.ops, vec![RunOp::Mail(2), RunOp::Snooze]);
        assert!(!row.undone);
        // Rows noted in one run are one group, named by its first row.
        let mut together = run(3);
        together.firing = second;
        let third = store.note_rule_run(&together)?;
        assert_eq!(third, second + 1);
        let runs = store.rule_runs()?;
        assert_eq!(runs.iter().map(|g| g.seq).collect::<Vec<_>>(), [second, first]);
        assert_eq!(runs[0].rows.iter().map(|r| r.seq).collect::<Vec<_>>(), [third, second]);
        assert_eq!(store.rule_firing(second)?.len(), 2);
        store.rule_row_undone(first)?;
        assert!(store.rule_run(first)?.is_some_and(|r| r.undone));
        assert_eq!(store.rule_run(999)?, None);
        // Past KEEP_RUNS, a row stays while it is less than a day old.
        for n in 4..=KEEP_RUNS + 3 {
            store.note_rule_run(&run(n))?;
        }
        let kept: usize = store.rule_runs()?.iter().map(|g| g.rows.len()).sum();
        assert_eq!(kept, KEEP_RUNS as usize + 3);
        // A day later, the oldest go: the newest KEEP_RUNS stay.
        let mut later = run(KEEP_RUNS + 4);
        later.at_ms = KEEP_RUNS + 3 + 86_400_001;
        let fresh = store.note_rule_run(&later)?;
        let runs = store.rule_runs()?;
        assert_eq!(runs.len(), KEEP_RUNS as usize);
        assert_eq!(runs.first().map(|g| g.seq), Some(fresh));
        assert_eq!(runs.last().map(|g| g.seq), Some(5));
        assert_eq!(store.rule_run(first)?, None);
        // A run's row went, so its firing row did too.
        let orphans: i64 = store.db.query_row("SELECT count(*) FROM autopilot_firing WHERE run NOT IN(SELECT seq FROM autopilot_run)", [], |r| r.get(0))?;
        assert_eq!(orphans, 0);
        Ok(())
    }

    #[test]
    fn looking_never_moves_back() -> Result<()> {
        let p = Profile::new("seen");
        let store = p.store()?;
        let seen = |store: &Store| -> Result<i64> { Ok(store.db.query_row("SELECT seq FROM autopilot_seen", [], |r| r.get(0))?) };
        assert_eq!(seen(&store)?, 0);
        store.rules_seen(7)?;
        assert_eq!(seen(&store)?, 7);
        store.rules_seen(3)?;
        assert_eq!(seen(&store)?, 7);
        Ok(())
    }

    #[test]
    fn arrivals_are_the_ones_in_an_inbox_from_someone_else() -> Result<()> {
        let p = Profile::new("arrivals");
        let store = p.store()?;
        account(&store, "a", "imap", Some("me@example.com"))?;
        let db = &store.db;
        db.execute_batch("INSERT INTO collections VALUES('a','a:inbox','Inbox','inbox');INSERT INTO collections VALUES('a','a:junk','Junk','junk');")?;
        db.execute("INSERT INTO conversations VALUES('a','c1','A title',10,'Newsletters',0)", [])?;
        db.execute("INSERT INTO conversations VALUES('a','c2','Second title',20,'Updates',0)", [])?;
        for (entry, conversation, from, endpoint, date) in [
            ("e1", "c1", "Ann", "ann@example.com", 10),
            ("e2", "c1", "Me", "me@example.com", 40),
            ("e3", "c1", "Bo", "bo@example.com", 30),
            ("e4", "c2", "Cy", "cy@example.com", 20),
        ] {
            db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES('a',?1,?2,?3,?4,?5,'',1,0)", params![entry, conversation, from, endpoint, date])?;
        }
        for (entry, box_) in [("e1", "a:inbox"), ("e2", "a:inbox"), ("e3", "a:junk"), ("e4", "a:inbox")] {
            db.execute("INSERT INTO memberships VALUES('a',?1,?2)", params![entry, box_])?;
        }
        for (entry, role, name, endpoint) in [("e1", "to", "Me", "me@example.com"), ("e1", "cc", "Bo", "bo@example.com"), ("e4", "to", "Me", "me@example.com")] {
            db.execute("INSERT INTO recipients VALUES('a',?1,?2,0,?3,?4)", params![entry, role, name, endpoint])?;
        }
        for (entry, id, mime, filename, readable) in [("e1", "p1", "text/html", None, Some("html")), ("e1", "p2", "text/plain", None, Some("plain text")), ("e1", "p3", "application/pdf", Some("receipt.pdf"), None), ("e4", "p1", "text/plain", None, Some("hello"))] {
            db.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable,original,readable) VALUES('a',?1,?2,?3,?4,10,1,NULL,?5)", params![entry, id, mime, filename, readable])?;
        }
        db.execute("INSERT INTO mail_signals VALUES('a','e1',3)", [])?;
        db.execute("INSERT INTO mail_signals VALUES('a','e4',4)", [])?;
        db.execute("INSERT INTO compose_headers(a,entry,mid,refs,reply_to,subject,delivery_addresses) VALUES('a','e1','<m@example.com>','','','Own subject','[]')", [])?;
        db.execute("INSERT INTO filing VALUES('a','c2','Receipts','OpenCode read it as receipt')", [])?;
        for (entry, conversation) in [("e1", "c1"), ("e2", "c1"), ("e3", "c1"), ("e4", "c2")] {
            db.execute("INSERT INTO arrival(a,entry,conversation,at_ms) VALUES('a',?1,?2,100)", params![entry, conversation])?;
        }
        let (mails, last) = store.rule_arrivals(10)?;
        assert_eq!(last, 4);
        assert_eq!(mails.iter().map(|m| m.entry.as_str()).collect::<Vec<_>>(), ["e1", "e4"]);
        assert_eq!(mails[0].seq, 1);
        assert_eq!(mails[0].conversation, "c1");
        assert_eq!(mails[0].date_ms, 10);
        assert_eq!(
            mails[0].facts,
            Facts {
                from_name: "Ann".into(),
                from_address: "ann@example.com".into(),
                to: vec!["me@example.com".into(), "bo@example.com".into()],
                subject: "Own subject".into(),
                kind: MailKind::Newsletter,
                list: true,
                attachment: true,
                text: "plain text".into(),
                cold_outreach: false,
            }
        );
        assert_eq!(mails[1].facts.subject, "Second title");
        assert_eq!(mails[1].facts.kind, MailKind::Receipt);
        assert!(mails[1].facts.list);
        assert!(!mails[1].facts.attachment);
        // Looked at once, they're not read again.
        store.rules_seen(4)?;
        assert_eq!(store.rule_arrivals(10)?.0.len(), 0);
        Ok(())
    }

    /// One conversation with two messages: the newer from the person, the older from `from`, so a
    /// rule's facts come from the older one.
    fn conversation(a: &str, c: u32, last: i64, collection: &str, me: &str, from: &str) -> Vec<s::Change> {
        let id = format!("{a}:t{c}");
        let mut changes = vec![s::Change::Conversation(s::Conversation { key: id.clone(), title: format!("Conversation {c}"), last_ms: last, category: "People".into(), team: false })];
        for m in 0..2 {
            let mine = m == 1;
            changes.push(s::Change::Entry(s::Entry {
                size_estimate: None,
                key: format!("{a}:{c}:{m}"),
                conversation: id.clone(),
                author: s::Actor { name: if mine { "Me".to_string() } else { from.to_string() }, endpoint: Some(if mine { me.to_string() } else { format!("{}@example.com", from.to_lowercase()) }) },
                to: vec![s::Actor { name: "Me".into(), endpoint: Some(me.into()) }],
                cc: vec![],
                date_ms: last - if mine { 0 } else { 1000 },
                preview: "A preview of the message".into(),
                unread: !mine,
                starred: false,
                collections: vec![collection.into()],
                parts: vec![s::Part { charset: None, cid: None, key: "1".into(), media_type: "text/plain".into(), filename: None, bytes: 40, size_estimated: false, downloadable: true }],
                quoted: None,
                invite: None,
            }));
        }
        changes
    }

    #[test]
    fn candidates_are_the_inbox_newest_first() -> Result<()> {
        let p = Profile::new("candidates");
        let mut store = p.store()?;
        account(&store, "a", "imap", Some("me@example.com"))?;
        account(&store, "b", "imap", Some("me@example.org"))?;
        let now = 1_760_000_000_000i64;
        let mut changes = vec![s::Change::Collection(s::Collection { key: "a:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox })];
        changes.extend(conversation("a", 0, now, "a:inbox", "me@example.com", "Ann"));
        changes.extend(conversation("a", 1, now - 60_000, "a:inbox", "me@example.com", "Ann"));
        store.ingest("a", "seed", s::ChangePage { changes, end: s::PageEnd::Complete("done".into()) })?;
        let mut changes = vec![s::Change::Collection(s::Collection { key: "b:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox })];
        changes.extend(conversation("b", 0, now - 120_000, "b:inbox", "me@example.org", "Bo"));
        store.ingest("b", "seed", s::ChangePage { changes, end: s::PageEnd::Complete("done".into()) })?;
        // The start of its text, for the reads that ask for it.
        store.db.execute("UPDATE parts SET readable='hello' WHERE a='a' AND entry='a:0:0'", [])?;
        let all = store.rule_candidates(None, 10, false)?;
        assert_eq!(all.iter().map(|m| (m.account.as_str(), m.conversation.as_str())).collect::<Vec<_>>(), [("a", "a:t0"), ("a", "a:t1"), ("b", "b:t0")]);
        assert_eq!(all[0].seq, 0);
        assert_eq!(all[0].facts.from_name, "Ann");
        assert_eq!(all[0].facts.from_address, "ann@example.com");
        assert_eq!(all[0].facts.text, "");
        let with_text = store.rule_candidates(Some("a"), 1, true)?;
        assert_eq!(with_text.len(), 1);
        assert_eq!(with_text[0].facts.text, "hello");
        assert_eq!(store.rule_candidates(None, 2, false)?.len(), 2);
        assert!(store.rule_candidates(Some("nobody"), 10, false)?.is_empty());
        Ok(())
    }

    /// The dry run's read over a demo mailbox: how long `rule_candidates` takes at the scan the app
    /// uses (DRY_RUN_SCAN), with the text. Ignored: it builds 5,000 conversations first.
    #[test]
    #[ignore = "timing: builds 5,000 conversations"]
    fn candidates_over_a_demo_inbox_are_quick() -> Result<()> {
        let p = Profile::new("candidates-quick");
        let mut store = p.store()?;
        // The demo's accounts are synthetic: the list shows them when they're all there is.
        account(&store, "demo", "synthetic", Some("me@demo.test"))?;
        let now = 1_760_000_000_000i64;
        let mut page = vec![s::Change::Collection(s::Collection { key: "demo:INBOX".into(), name: "Inbox".into(), role: s::Role::Inbox })];
        for c in 0..5_000 {
            page.extend(conversation("demo", c, now - c as i64 * 60_000, "demo:INBOX", "me@demo.test", "Ann"));
            if page.len() >= 2_000 {
                store.ingest("demo", "seed", s::ChangePage { changes: std::mem::take(&mut page), end: s::PageEnd::More(c.to_string()) })?;
            }
        }
        store.ingest("demo", "seed", s::ChangePage { changes: page, end: s::PageEnd::Complete("done".into()) })?;
        let started = std::time::Instant::now();
        let mails = store.rule_candidates(None, 2_000, true)?;
        eprintln!("rule_candidates(None, 2000, true): {} conversations in {:.1} ms", mails.len(), started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(mails.len(), 2_000);
        assert_eq!(mails[0].account, "demo");
        assert_eq!(mails[0].seq, 0);
        // The newest message is the person's, so the facts are of the one before it.
        assert_eq!(mails[0].facts.from_name, "Ann");
        assert!(mails[0].date_ms > mails[1].date_ms);
        Ok(())
    }

    #[test]
    fn rules_seen_skips_noop_write_when_seq_unchanged() -> Result<()> {
        let p = Profile::new("rules-seen-noop");
        let store = p.store()?;
        assert_eq!(store.latest_arrival_seq()?, 0);
        // Initial seq is 0: marking 0 seen must not write a row.
        store.rules_seen(0)?;
        assert_eq!(store.db.changes(), 0);
        // Advancing seq updates once.
        store.rules_seen(7)?;
        assert_eq!(store.db.changes(), 1);
        // Repeating the same or an older seq must not write again.
        store.rules_seen(7)?;
        assert_eq!(store.db.changes(), 0);
        store.rules_seen(3)?;
        assert_eq!(store.db.changes(), 0);
        let cur: i64 = store.db.query_row("SELECT seq FROM autopilot_seen", [], |r| r.get(0))?;
        assert_eq!(cur, 7);
        Ok(())
    }
}
