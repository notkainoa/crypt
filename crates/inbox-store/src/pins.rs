//! User-owned pinned conversations (with undo), watched threads, expired sign-in auto-archive
//! tracking, and deterministic filing overrides (for Autopilot's Quiet-to-Other action).

use crate::{Error, Result, Store};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

/// Offset applied to `pin_undo.id` so pin undo operation IDs never collide with `write_group.id`
/// or `local_actions.id`, allowing `UndoMail(op)` and `UndoPin(op)` to undo seamlessly.
pub const PIN_OP_BASE: i64 = 1_000_000_000_000;

/// An active inbox single-message candidate eligible to check for expired sign-in / 2FA code or
/// magic-link auto-archiving (and upcoming expiry scheduling).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiredSigninCandidate {
    pub account: String,
    pub conversation: String,
    pub entry: String,
    pub subject: String,
    pub from: String,
    pub from_addr: Option<String>,
    pub preview: String,
    pub text: String,
    pub date_ms: i64,
}

impl Store {
    pub(crate) fn init_wishlist(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS pinned_conversation(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS pin_undo(id INTEGER PRIMARY KEY AUTOINCREMENT,undone INTEGER NOT NULL DEFAULT 0,at_ms INTEGER NOT NULL,items TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS watched_conversation(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS signin_auto_archived(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,entry TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,entry)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS filing_override(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,bundle TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation)) WITHOUT ROWID;",
        )?;
        Ok(())
    }

    /// Pin or unpin one or more conversations. Returns `Some(PIN_OP_BASE + undo_id)` if at least
    /// one conversation changed state, or `None` if all were already in the target state.
    pub fn pin_set(
        &mut self,
        keys: &[(String, String)],
        on: bool,
        now_ms: i64,
    ) -> Result<Option<i64>> {
        if keys.is_empty() {
            return Ok(None);
        }
        let tx = self.db.transaction()?;
        let mut changed: Vec<(String, String, Option<i64>)> = Vec::new();
        for (a, conv) in keys {
            let prev: Option<i64> = tx
                .prepare_cached(
                    "SELECT at_ms FROM pinned_conversation WHERE a=?1 AND conversation=?2",
                )?
                .query_row(params![a, conv], |r| r.get(0))
                .optional()?;
            if on && prev.is_none() {
                tx.execute(
                    "INSERT INTO pinned_conversation(a,conversation,at_ms) VALUES(?1,?2,?3)",
                    params![a, conv, now_ms],
                )?;
                changed.push((a.clone(), conv.clone(), None));
            } else if !on && prev.is_some() {
                tx.execute(
                    "DELETE FROM pinned_conversation WHERE a=?1 AND conversation=?2",
                    params![a, conv],
                )?;
                changed.push((a.clone(), conv.clone(), prev));
            }
        }
        if changed.is_empty() {
            return Ok(None);
        }
        let items = serde_json::to_string(&changed).map_err(|_| Error::Invalid("pin undo"))?;
        tx.execute(
            "INSERT INTO pin_undo(undone,at_ms,items) VALUES(0,?1,?2)",
            params![now_ms, items],
        )?;
        let id = tx.last_insert_rowid();
        // Bump projection_rev so clients know to refresh list pages.
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='projection_rev')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute("UPDATE projection_rev SET value=value+1", [])?;
        }
        tx.commit()?;
        Ok(Some(PIN_OP_BASE + id))
    }

    /// Undo a previous `pin_set` operation by its `op` (`>= PIN_OP_BASE`).
    pub fn pin_undo(&mut self, op: i64) -> Result<Vec<(String, String)>> {
        if op < PIN_OP_BASE {
            return Err(Error::Invalid("unknown pin undo"));
        }
        let id = op - PIN_OP_BASE;
        let tx = self.db.transaction()?;
        let items_json: Option<String> = tx
            .prepare_cached("SELECT items FROM pin_undo WHERE id=?1 AND undone=0")?
            .query_row([id], |r| r.get(0))
            .optional()?;
        let Some(items_json) = items_json else {
            return Err(Error::Invalid("unknown or already undone pin action"));
        };
        let items: Vec<(String, String, Option<i64>)> =
            serde_json::from_str(&items_json).map_err(|_| Error::Invalid("pin undo"))?;
        tx.execute("UPDATE pin_undo SET undone=1 WHERE id=?1", [id])?;
        let mut keys = Vec::with_capacity(items.len());
        for (a, conv, prev_at) in items {
            match prev_at {
                Some(at) => {
                    tx.execute(
                        "INSERT OR REPLACE INTO pinned_conversation(a,conversation,at_ms) VALUES(?1,?2,?3)",
                        params![a, conv, at],
                    )?;
                }
                None => {
                    tx.execute(
                        "DELETE FROM pinned_conversation WHERE a=?1 AND conversation=?2",
                        params![a, conv],
                    )?;
                }
            }
            keys.push((a, conv));
        }
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='projection_rev')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute("UPDATE projection_rev SET value=value+1", [])?;
        }
        tx.commit()?;
        Ok(keys)
    }

    pub fn pinned_keys(&self) -> Result<Vec<(String, String)>> {
        if !self.wishlist_table_exists("pinned_conversation")? {
            return Ok(Vec::new());
        }
        Ok(self
            .db
            .prepare_cached(
                "SELECT a,conversation FROM pinned_conversation ORDER BY at_ms DESC,a,conversation",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn pinned_set(&self) -> Result<BTreeSet<(String, String)>> {
        Ok(self.pinned_keys()?.into_iter().collect())
    }

    pub fn is_pinned(&self, a: &str, conversation: &str) -> Result<bool> {
        if !self.wishlist_table_exists("pinned_conversation")? {
            return Ok(false);
        }
        Ok(self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM pinned_conversation WHERE a=?1 AND conversation=?2)",
            )?
            .query_row(params![a, conversation], |r| r.get(0))?)
    }

    /// Mark or unmark a conversation as watched.
    pub fn watch_set(&mut self, a: &str, conversation: &str, on: bool, now_ms: i64) -> Result<bool> {
        let changed = if on {
            let exists: bool = self
                .db
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM watched_conversation WHERE a=?1 AND conversation=?2)",
                )?
                .query_row(params![a, conversation], |r| r.get(0))?;
            if exists {
                false
            } else {
                self.db.execute(
                    "INSERT INTO watched_conversation(a,conversation,at_ms) VALUES(?1,?2,?3)",
                    params![a, conversation, now_ms],
                )?;
                true
            }
        } else {
            self.db.execute(
                "DELETE FROM watched_conversation WHERE a=?1 AND conversation=?2",
                params![a, conversation],
            )? > 0
        };
        if changed
            && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='projection_rev')",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            self.db.execute("UPDATE projection_rev SET value=value+1", [])?;
        }
        Ok(changed)
    }

    pub fn watched_keys(&self) -> Result<Vec<(String, String)>> {
        if !self.wishlist_table_exists("watched_conversation")? {
            return Ok(Vec::new());
        }
        Ok(self
            .db
            .prepare_cached(
                "SELECT a,conversation FROM watched_conversation ORDER BY at_ms DESC,a,conversation",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn watched_set(&self) -> Result<BTreeSet<(String, String)>> {
        Ok(self.watched_keys()?.into_iter().collect())
    }

    pub fn is_watched(&self, a: &str, conversation: &str) -> Result<bool> {
        if !self.wishlist_table_exists("watched_conversation")? {
            return Ok(false);
        }
        Ok(self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM watched_conversation WHERE a=?1 AND conversation=?2)",
            )?
            .query_row(params![a, conversation], |r| r.get(0))?)
    }

    /// Set or clear a precious filing override (e.g. `"Promotions"` to move cold outreach to Other),
    /// returning the previous override and republishing the conversation's projection slots.
    pub fn set_filing_override(
        &mut self,
        a: &str,
        conversation: &str,
        bundle: Option<&str>,
        now_ms: i64,
    ) -> Result<Option<String>> {
        let tx = self.db.transaction()?;
        let prev: Option<String> = tx
            .prepare_cached("SELECT bundle FROM filing_override WHERE a=?1 AND conversation=?2")?
            .query_row(params![a, conversation], |r| r.get(0))
            .optional()?;
        match bundle {
            Some(b) => {
                tx.execute(
                    "INSERT OR REPLACE INTO filing_override(a,conversation,bundle,at_ms) VALUES(?1,?2,?3,?4)",
                    params![a, conversation, b, now_ms],
                )?;
            }
            None => {
                tx.execute(
                    "DELETE FROM filing_override WHERE a=?1 AND conversation=?2",
                    params![a, conversation],
                )?;
            }
        }
        if self.indexed {
            tx.execute(
                "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                params![a, conversation],
            )?;
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(prev)
    }

    /// Active inbox single-message candidates in `[oldest_ms, newest_ms]` that are unstarred,
    /// unsnoozed, unpinned, unwatched, not manually filing/triage-overridden, not yet
    /// auto-archived, and not in Trash/Spam/Sent/Drafts (accounting for pending `write_job`s).
    pub fn expired_signin_candidates(
        &self,
        newest_ms: i64,
        oldest_ms: i64,
    ) -> Result<Vec<ExpiredSigninCandidate>> {
        let mut st = self.db.prepare_cached(&self.signin_candidates_sql()?)?;
        Ok(st
            .query_map(params![newest_ms, oldest_ms], |r| {
                Ok(ExpiredSigninCandidate {
                    account: r.get(0)?,
                    conversation: r.get(1)?,
                    entry: r.get(2)?,
                    subject: r.get(3)?,
                    from: r.get(4)?,
                    from_addr: r.get(5)?,
                    preview: r.get(6)?,
                    text: r.get(7)?,
                    date_ms: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// `expired_signin_candidates`, from ?2 to ?1.
    fn signin_candidates_sql(&self) -> Result<String> {
        let has_writes = self.wishlist_table_exists("write_job")?
            && self.db.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM write_job WHERE state IN ('queued','handed','sending','waiting','accepted','uncertain'))",
            )?.query_row([], |r| r.get::<_, bool>(0))?;
        let has_triage_overrides = self.wishlist_table_exists("triage_overrides")?;
        let has_snoozes = self.wishlist_table_exists("snoozes")?;

        let starred_guard = if has_writes {
            "coalesce((SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry=e.id AND g.a=e.a AND p.field='starred' AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1), e.starred)=0"
        } else {
            "e.starred=0"
        };
        let inbox_guard = if has_writes {
            "EXISTS(SELECT 1 FROM collections b WHERE b.a=e.a AND b.role='inbox' AND coalesce((SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry=e.id AND g.a=e.a AND p.field='box:'||b.id AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1), EXISTS(SELECT 1 FROM memberships m WHERE (m.a,m.entry,m.box)=(e.a,e.id,b.id)))=1)"
        } else {
            "EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='inbox')"
        };
        let excluded_box_guard = if has_writes {
            "NOT EXISTS(SELECT 1 FROM collections b WHERE b.a=e.a AND b.role IN ('junk','trash','sent','drafts') AND coalesce((SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry=e.id AND g.a=e.a AND p.field='box:'||b.id AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1), EXISTS(SELECT 1 FROM memberships m WHERE (m.a,m.entry,m.box)=(e.a,e.id,b.id)))=1)"
        } else {
            "NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('junk','trash','sent','drafts'))"
        };
        let snooze_guard = if has_snoozes {
            "AND NOT EXISTS(SELECT 1 FROM snoozes sz WHERE (sz.a,sz.conversation)=(e.a,e.conversation))"
        } else {
            ""
        };
        let triage_override_guard = if has_triage_overrides {
            "AND NOT EXISTS(SELECT 1 FROM triage_overrides tov WHERE (tov.a,tov.conversation)=(e.a,e.conversation) AND tov.deleted=0)"
        } else {
            ""
        };

        // From the newest conversations (`by_date`), not from every message: `entries` has no index
        // on its date, and the engine asks this after each change to the mail. A conversation is as
        // new as its newest message, and only those of one message count here. CROSS JOIN keeps
        // SQLite to this order.
        let sql = format!(
            "SELECT e.a,e.conversation,e.id,
                    coalesce((SELECT h.subject FROM compose_headers h WHERE (h.a,h.entry)=(e.a,e.id)),c.title),
                    coalesce(nullif(e.author,''),e.endpoint,''),
                    e.endpoint,
                    coalesce(e.preview,''),
                    coalesce((SELECT substr(p.readable,1,16384) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL AND p.readable IS NOT NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1),''),
                    e.date_ms
             FROM conversations c
             CROSS JOIN entries e ON (e.a,e.conversation)=(c.a,c.id)
             CROSS JOIN accounts a ON a.id=e.a
             WHERE c.last_ms>=?2 AND e.date_ms<=?1 AND e.date_ms>=?2
               AND (a.kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
               AND {starred_guard}
               AND {inbox_guard}
               AND {excluded_box_guard}
               {snooze_guard}
               AND NOT EXISTS(SELECT 1 FROM pinned_conversation pc WHERE (pc.a,pc.conversation)=(e.a,e.conversation))
               AND NOT EXISTS(SELECT 1 FROM watched_conversation wc WHERE (wc.a,wc.conversation)=(e.a,e.conversation))
               AND NOT EXISTS(SELECT 1 FROM filing_override fo WHERE (fo.a,fo.conversation)=(e.a,e.conversation))
               {triage_override_guard}
               AND NOT EXISTS(SELECT 1 FROM signin_auto_archived sa WHERE (sa.a,sa.entry)=(e.a,e.id))
               AND (SELECT count(*) FROM entries oe WHERE (oe.a,oe.conversation)=(e.a,e.conversation))=1
             ORDER BY e.date_ms DESC
             LIMIT 500"
        );
        Ok(sql)
    }

    pub fn mark_signin_auto_archived(&self, a: &str, entry: &str, now_ms: i64) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO signin_auto_archived(a,entry,at_ms) VALUES(?1,?2,?3)",
            params![a, entry, now_ms],
        )?;
        Ok(())
    }

    fn wishlist_table_exists(&self, name: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)")?
            .query_row([name], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "me@x.test";

    #[test]
    fn signin_candidates_are_recent_lone_inbox_messages_found_without_reading_all_mail() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("inbox-signin-candidates-{}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&dir);
        let mut store = Store::create(&dir, None, true)?;
        // As the engine sets one up at its start.
        store.init_credentials()?;
        store.init_google()?;
        store.init_outbox()?;
        store.init_submissions()?;
        store.init_attachments()?;
        store.init_blobs()?;
        store.init_echo()?;
        store.init_mesh_store()?;
        store.enable_projection(0)?;
        store.db.execute("INSERT INTO accounts VALUES(?1,?1,'imap',?1,?1,0,'labels',0)", [A])?;
        for (id, role) in [("in", "inbox"), ("arch", "archive"), ("sent", "sent")] {
            store.db.execute("INSERT INTO collections VALUES(?1,?2,?2,?3)", params![A, id, role])?;
        }
        // Every mix of age, length, place and star, some at the window's very edges.
        let (oldest, newest) = (10_000, 20_000);
        let mut wanted = Vec::new();
        let mut n = 0;
        for date in [1_000, 9_999, 10_000, 15_000, 20_000, 20_001] {
            for messages in [1, 2] {
                for place in ["in", "arch", "sent"] {
                    for starred in [false, true] {
                        n += 1;
                        let c = format!("c{n}");
                        store.db.execute("INSERT INTO conversations VALUES(?1,?2,'Code',?3,'People',0)", params![A, c, date + i64::from(messages) - 1])?;
                        for m in 0..messages {
                            let e = format!("{c}-{m}");
                            store.db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES(?1,?2,?3,'S','s@x.test',?4,'',0,?5)", params![A, e, c, date + i64::from(m), starred])?;
                            store.db.execute("INSERT INTO memberships VALUES(?1,?2,?3)", params![A, e, place])?;
                        }
                        if (oldest..=newest).contains(&date) && messages == 1 && place == "in" && !starred {
                            wanted.push((date, c));
                        }
                    }
                }
            }
        }
        let mut found: Vec<_> = store.expired_signin_candidates(newest, oldest)?.into_iter().map(|c| (c.date_ms, c.conversation)).collect();
        assert!(found.windows(2).all(|w| w[0].0 >= w[1].0), "newest first");
        found.sort();
        wanted.sort();
        assert_eq!(found, wanted);
        assert_eq!(found.len(), 3);

        // One put away and taken back by the person stays, also where a move gives it another name (IMAP).
        let (_, taken_back) = found[0].clone();
        let old = format!("{taken_back}-0");
        store.mark_signin_auto_archived(A, &old, newest)?;
        let tx = store.db.unchecked_transaction()?;
        crate::outbox::rebind(&tx, A, &old, "renamed")?;
        tx.commit()?;
        let left: Vec<String> = store.expired_signin_candidates(newest, oldest)?.into_iter().map(|c| c.conversation).collect();
        assert_eq!(left.len(), 2);
        assert!(!left.contains(&taken_back), "put away a second time");

        let plan: Vec<String> = store.db.prepare(&format!("EXPLAIN QUERY PLAN {}", store.signin_candidates_sql()?))?
            .query_map(params![newest, oldest], |r| r.get(3))?.collect::<rusqlite::Result<_>>()?;
        assert!(plan.iter().any(|l| l.contains("by_date")), "from the newest conversations: {plan:#?}");
        assert!(!plan.iter().any(|l| l.starts_with("SCAN e") || l.starts_with("SCAN c")), "never all mail: {plan:#?}");
        drop(store);
        let _gone = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
