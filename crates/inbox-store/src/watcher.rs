//! Cursor-ordered transitions. A submission number is allocated before sending and
//! its outcome can change; sync trouble can disappear entirely between two polls.
use crate::{Result, Store};
use inbox_api::WatchEvent;
use rusqlite::{OptionalExtension, params};

impl Store {
    pub(crate) fn init_watcher_events(&self) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let first = !tx
            .prepare("SELECT 1 FROM sqlite_master WHERE name='watcher_event'")?
            .exists([])?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS watcher_event(
                seq INTEGER PRIMARY KEY AUTOINCREMENT, a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                kind TEXT NOT NULL, at_ms INTEGER NOT NULL DEFAULT(CAST(unixepoch('subsec')*1000 AS INTEGER)),
                entry TEXT, conversation TEXT, operation INTEGER, detail TEXT);
             CREATE UNIQUE INDEX IF NOT EXISTS watcher_arrival ON watcher_event(a,entry) WHERE kind='message.new';
             CREATE INDEX IF NOT EXISTS watcher_account_kind ON watcher_event(a,kind,seq);
             CREATE TRIGGER IF NOT EXISTS watcher_send AFTER UPDATE OF state ON submission
             WHEN old.state != new.state AND new.state IN ('accepted','rejected') BEGIN
                INSERT INTO watcher_event(a,kind,entry,conversation,operation,detail)
                VALUES(new.a,CASE new.state WHEN 'accepted' THEN 'message.sent' ELSE 'send.failed' END,
                       coalesce(new.remote_entry,new.local_entry),new.thread,new.id,new.failure);
             END;"
        )?;
        // The membership and sender used here are the ones at arrival, not at poll
        // time: a watcher still sees mail already read, archived or deleted.
        let incoming = "FROM arrival v JOIN entries e ON (e.a,e.id)=(v.a,v.entry)
            WHERE NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (m.a,m.box)=(b.a,b.id)
                             WHERE (m.a,m.entry)=(v.a,v.entry) AND b.role IN ('sent','drafts'))
              AND NOT EXISTS(SELECT 1 FROM send_as s WHERE s.a=v.a AND s.address=e.endpoint COLLATE NOCASE)
              AND NOT EXISTS(SELECT 1 FROM account_address d WHERE d.a=v.a AND d.address=e.endpoint AND d.confirmed)
              AND NOT EXISTS(SELECT 1 FROM accounts a WHERE a.id=v.a AND a.endpoint=e.endpoint COLLATE NOCASE)
              AND NOT EXISTS(SELECT 1 FROM imap_accounts i WHERE i.a=v.a AND i.username=e.endpoint COLLATE NOCASE)";
        let insert = format!(
            "INSERT OR IGNORE INTO watcher_event(a,kind,at_ms,entry,conversation)
            SELECT v.a,'message.new',v.at_ms,v.entry,v.conversation {incoming}"
        );
        // One made before the person could confirm addresses doesn't know them.
        if tx.prepare("SELECT 1 FROM sqlite_master WHERE name='watcher_incoming' AND instr(sql,'account_address')=0")?.exists([])? {
            tx.execute_batch("DROP TRIGGER watcher_incoming")?;
        }
        tx.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS watcher_incoming AFTER INSERT ON arrival BEGIN
            {insert} AND v.seq=new.seq; END;"
        ))?;
        if first {
            tx.execute_batch(&format!(
                "{insert} ORDER BY v.seq;
                INSERT INTO watcher_event(a,kind,at_ms,entry,conversation,operation,detail)
                SELECT a,CASE state WHEN 'accepted' THEN 'message.sent' ELSE 'send.failed' END,
                       due,coalesce(remote_entry,local_entry),thread,id,failure FROM submission
                WHERE state IN ('accepted','rejected') ORDER BY id;"
            ))?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn note_sync_outcome(&self, account: &str, trouble: Option<&str>) -> Result<()> {
        // Compare with the last durable outcome, so a restart between an outage
        // and its recovery neither loses the recovery nor repeats the error.
        let detail = trouble.unwrap_or("recovered");
        self.db.prepare_cached("INSERT INTO watcher_event(a,kind,detail)
            SELECT ?1,'account.trouble',?2 WHERE coalesce(
                (SELECT detail FROM watcher_event WHERE a=?1 AND kind='account.trouble' ORDER BY seq DESC LIMIT 1),
                'recovered') != ?2")?.execute(params![account,detail])?;
        Ok(())
    }

    /// Why an account's last trouble was a sign-in its server said is wrong ("accountLocked"…), as
    /// its outcome was noted (`note_sync_outcome`, "… (reason=accountLocked)"): known at a start,
    /// where the server isn't asked again. None: another trouble, or the server didn't say.
    pub fn sign_in_reason(&self, account: &str) -> Result<Option<&'static str>> {
        let last: Option<String> = self.db.query_row("SELECT detail FROM watcher_event WHERE a=?1 AND kind='account.trouble' ORDER BY seq DESC LIMIT 1", [account], |r| r.get(0)).optional()?;
        Ok(last.and_then(|d| inbox_source::SIGN_IN_REASONS.into_iter().find(|r| d.ends_with(&format!("(reason={r})")))))
    }

    /// Whether the account's last trouble was a refused password that is waited out: its count was in
    /// memory only, and a service that starts again and again must not begin it anew each time.
    pub fn sign_in_unsure(&self, account: &str) -> Result<bool> {
        let last: Option<String> = self.db.query_row("SELECT detail FROM watcher_event WHERE a=?1 AND kind='account.trouble' ORDER BY seq DESC LIMIT 1", [account], |r| r.get(0)).optional()?;
        Ok(last.is_some_and(|d| d.contains("reason=signInUnsure")))
    }

    pub fn watch_events(
        &self,
        after: i64,
        limit: usize,
        account: Option<&str>,
        types: &[String],
    ) -> Result<(Vec<WatchEvent>, i64, bool)> {
        let end = self
            .db
            .prepare_cached("SELECT seq FROM sqlite_sequence WHERE name='watcher_event'")?
            .query_row([], |r| r.get::<_, i64>(0))
            .optional()?
            .unwrap_or(0);
        let mut events = self
            .db
            .prepare_cached(
                "SELECT seq,kind,a,at_ms,entry,conversation,operation,detail FROM watcher_event
            WHERE seq>?1 AND seq<=?2 AND (?3 IS NULL OR a=?3)
              AND (?4='[]' OR kind IN (SELECT value FROM json_each(?4))) ORDER BY seq LIMIT ?5",
            )?
            .query_map(
                params![
                    after,
                    end,
                    account,
                    super::submission::json(&types)?,
                    limit + 1
                ],
                |r| {
                    Ok(WatchEvent {
                        seq: r.get(0)?,
                        kind: r.get(1)?,
                        account: r.get(2)?,
                        at_ms: r.get(3)?,
                        message_id: r.get(4)?,
                        conversation_id: r.get(5)?,
                        operation: r.get(6)?,
                        detail: r.get(7)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = events.len() > limit;
        events.truncate(limit);
        let cursor = if more {
            events.last().map_or(after, |e| e.seq)
        } else {
            end.max(after)
        };
        Ok((events, cursor, more))
    }
}
