//! Snooze and send later (round 11), kept in the store so they last across restarts.
//!
//! Snooze: a conversation leaves the inbox until a time (on the account: moved to a label or
//! folder of the app's own, SNOOZE_LABEL) and comes back to the inbox, unread, at the top. The
//! time is known only here: the app returns it when it is running at that time, else at its next
//! start. Moved back to the inbox elsewhere before the time: the snooze ends there.
//!
//! Send later: a frozen message held in the outbox in state 'scheduled' until its time, then put
//! through the ordinary send ('held', due now) by one compare-and-set, so it is never sent twice.
//! A build without this round never sends a 'scheduled' message.
use super::*;
pub use inbox_api::mail::{SNOOZE_LABEL, Snooze};


impl Store {
    pub(crate) fn init_later(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS snoozes(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,until_ms INTEGER NOT NULL,at_ms INTEGER NOT NULL,label TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'away',returned_ms INTEGER,PRIMARY KEY(a,conversation));
             CREATE INDEX IF NOT EXISTS snoozes_due ON snoozes(state,until_ms);",
        )?;
        Ok(())
    }
    /// The submission's schedule columns (after init_submissions made the table).
    pub(crate) fn init_schedule(&self) -> Result<()> {
        for (col, ty) in [("scheduled_ms", "INTEGER"), ("released_ms", "INTEGER")] {
            if !self.db.prepare("SELECT 1 FROM pragma_table_info('submission') WHERE name=?1")?.exists([col])? {
                self.db.execute_batch(&format!("ALTER TABLE submission ADD COLUMN {col} {ty}"))?;
            }
        }
        Ok(())
    }
    pub fn snooze_add(&self, a: &str, conversation: &str, until_ms: i64, label: &str, now: i64) -> Result<()> {
        self.db.execute("INSERT OR REPLACE INTO snoozes(a,conversation,until_ms,at_ms,label,state,returned_ms) VALUES(?1,?2,?3,?4,?5,'away',NULL)", params![a, conversation, until_ms, now, label])?;
        Ok(())
    }
    pub fn snoozes(&self, a: Option<&str>) -> Result<Vec<Snooze>> {
        Ok(self.db.prepare("SELECT a,conversation,until_ms,at_ms,label,state,returned_ms FROM snoozes WHERE (?1 IS NULL OR a=?1) AND state='away' ORDER BY until_ms")?
            .query_map(params![a], |r| Ok(Snooze { a: r.get(0)?, conversation: r.get(1)?, until_ms: r.get(2)?, at_ms: r.get(3)?, label: r.get(4)?, state: r.get(5)?, returned_ms: r.get(6)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn snooze_of(&self, a: &str, conversation: &str) -> Result<Option<Snooze>> {
        Ok(self.snoozes(Some(a))?.into_iter().find(|s| s.conversation == conversation))
    }
    /// The earliest time a snooze is due.
    pub fn next_snooze(&self) -> Result<Option<i64>> {
        Ok(self.db.query_row("SELECT min(until_ms) FROM snoozes WHERE state='away'", [], |r| r.get(0))?)
    }
    /// Snoozes moved back to the inbox elsewhere before their time (a message of the conversation
    /// is in the account's inbox again): ended without a write. Their (account, conversation). Not
    /// while anything of the conversation is on its way: the reminder's own move out of the inbox may
    /// be with another Mac, or taken by the server and not seen here yet, and the mail then looks as
    /// if it were back. Its reminder was forgotten, and it never came back.
    pub fn snoozes_ended_elsewhere(&self) -> Result<Vec<(String, String)>> {
        let gone: Vec<(String, String)> = self.db.prepare(&format!("SELECT z.a,z.conversation FROM snoozes z WHERE z.state='away' AND EXISTS(SELECT 1 FROM entries e JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE e.a=z.a AND e.conversation=z.conversation AND b.role='inbox') AND NOT EXISTS(SELECT 1 FROM write_job j JOIN write_group g ON g.id=j.op WHERE g.a=z.a AND j.thread=z.conversation AND j.state IN {})", crate::outbox::ACTIVE))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        for (a, c) in &gone {
            self.db.execute("DELETE FROM snoozes WHERE a=?1 AND conversation=?2 AND state='away'", params![a, c])?;
        }
        Ok(gone)
    }
    /// The messages of a conversation that wait in the reminder's label. Not those deleted or marked
    /// spam since: on Gmail they keep the label there, and Inbox put on takes them out of the Trash.
    pub fn waiting_targets(&self, z: &Snooze) -> Result<Vec<String>> {
        let mut ids = self.scoped_targets(&z.label, &z.a, &z.conversation)?;
        if !ids.is_empty() {
            let trash = self.write_rights(&z.a)?.trash;
            for gone in ["@trash", "@junk"].into_iter().chain(trash.as_deref().filter(|t| *t != z.label)) {
                let gone = self.scoped_targets(gone, &z.a, &z.conversation)?;
                ids.retain(|id| !gone.contains(id));
            }
        }
        Ok(ids)
    }
    /// Back in the inbox at `now`: placed at the top of the inbox (its list date is now).
    pub fn snooze_returned(&mut self, a: &str, conversation: &str, now: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("UPDATE snoozes SET state='returned',returned_ms=?3 WHERE a=?1 AND conversation=?2", params![a, conversation, now])?;
        tx.execute("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)", params![a, conversation])?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    pub fn snooze_cancel(&self, a: &str, conversation: &str) -> Result<bool> {
        Ok(self.db.execute("DELETE FROM snoozes WHERE a=?1 AND conversation=?2 AND state='away'", params![a, conversation])? == 1)
    }
    /// The reminder this mail action began was undone: set aside ("undone") until its move back has
    /// landed. snooze_now gives the action and the reminder the same time.
    pub fn snoozes_set_aside(&self, op: i64) -> Result<usize> {
        Ok(self.db.execute("UPDATE snoozes SET state='undone' WHERE state='away' AND EXISTS(SELECT 1 FROM write_group g JOIN write_job j ON j.op=g.id WHERE g.id=?1 AND g.a=snoozes.a AND g.created=snoozes.at_ms AND j.thread=snoozes.conversation)", [op])?)
    }
    /// Marked done or deleted while it waited: the wait is over ("done"). It is kept for as long as
    /// that can be undone, so that an undo has it wait again, for the time it had.
    pub fn snooze_done(&self, a: &str, conversation: &str, now: i64) -> Result<bool> {
        Ok(self.db.execute("UPDATE snoozes SET state='done',at_ms=?3 WHERE a=?1 AND conversation=?2 AND state='away'", params![a, conversation, now])? == 1)
    }
    /// Reminders set aside whose conversation has nothing on its way any more: gone, unless it still
    /// waits in the reminder's label (the server refused the move back). Then the reminder is what
    /// brings it back, so it stands again. So does one ended by Done or Delete (`snooze_done`) that
    /// is in the label again: refused, or undone. Not one in the Trash or Spam, which on Gmail are
    /// labels over the others: it keeps the reminder's. Answers how many stand again.
    pub fn snoozes_settle(&mut self) -> Result<usize> {
        if !self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM snoozes WHERE state IN ('undone','done'))")?.query_row([], |r| r.get::<_, bool>(0))? {
            return Ok(0);
        }
        let settled = format!("state IN ('undone','done') AND NOT EXISTS(SELECT 1 FROM write_job j JOIN write_group g ON g.id=j.op WHERE g.a=snoozes.a AND j.thread=snoozes.conversation AND j.state IN {})", crate::outbox::ACTIVE);
        let tx = self.db.transaction()?;
        let again = tx.execute(&format!("UPDATE snoozes SET state='away' WHERE {settled} AND EXISTS(SELECT 1 FROM entries e JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) WHERE e.a=snoozes.a AND e.conversation=snoozes.conversation AND m.box=snoozes.label
            AND NOT EXISTS(SELECT 1 FROM memberships g JOIN collections b ON (b.a,b.id)=(g.a,g.box) WHERE (g.a,g.entry)=(e.a,e.id) AND (b.role IN ('junk','trash') OR b.id=(SELECT trash FROM write_policy p WHERE p.a=b.a))))"), [])?;
        // (The engine keeps an action's undo for a day.)
        tx.execute(&format!("DELETE FROM snoozes WHERE {settled} AND (state='undone' OR at_ms<(unixepoch('subsec')-172800)*1000)"), [])?;
        tx.commit()?;
        Ok(again)
    }
    /// Put a held message in the outbox until `at_ms` (send later).
    pub fn schedule_submission(&mut self, id: i64, at_ms: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE submission SET state='scheduled',due=?2,scheduled_ms=?2 WHERE id=?1 AND state IN ('held','scheduled')", params![id, at_ms])? != 1 {
            return Err(Error::Invalid("not waiting to be sent"));
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
    /// Scheduled messages whose time has come.
    pub fn scheduled_due(&self, now: i64) -> Result<Vec<i64>> {
        Ok(self.db.prepare("SELECT id FROM submission WHERE state='scheduled' AND due<=?1 ORDER BY due,id")?.query_map([now], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn next_scheduled(&self) -> Result<Option<i64>> {
        Ok(self.db.query_row("SELECT min(due) FROM submission WHERE state='scheduled'", [], |r| r.get(0))?)
    }
    /// Its time came: into the ordinary send now, with the message's `Date` header updated to send
    /// time while keeping `Message-ID` and the body untouched. False when another turn already did
    /// it (the compare-and-set that keeps it from being sent twice).
    pub fn release_scheduled(&mut self, id: i64, now: i64, offset_s: i32) -> Result<bool> {
        let tx = self.db.transaction()?;
        let Some(raw): Option<Vec<u8>> = tx
            .query_row("SELECT raw FROM submission WHERE id=?1 AND state='scheduled'", [id], |r| r.get(0))
            .optional()?
        else {
            return Ok(false);
        };
        let raw = inbox_mail::redate(&raw, now, offset_s).unwrap_or(raw);
        let n = tx.execute(
            "UPDATE submission SET state='held',due=?2,released_ms=?2,raw=?3 WHERE id=?1 AND state='scheduled'",
            params![id, now, raw],
        )?;
        if n == 1 {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(n == 1)
    }
    /// (scheduled for, released at) of a submission.
    pub fn schedule_of(&self, id: i64) -> Result<(Option<i64>, Option<i64>)> {
        Ok(self.db.query_row("SELECT scheduled_ms,released_ms FROM submission WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// While the reminder's own move out of the inbox is on its way, wherever it is just then, the mail
    /// still counts as in the inbox. That isn't somebody bringing it back.
    #[test]
    fn a_reminder_stands_while_its_move_is_on_its_way() -> Result<()> {
        const A: &str = "me@x.test";
        let dir = std::env::temp_dir().join(format!("inbox-reminder-stands-{}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&dir);
        let store = Store::create(&dir, None, true)?;
        store.init_credentials()?;
        store.init_google()?;
        store.init_outbox()?;
        store.init_submissions()?;
        store.init_later()?;
        store.db.execute("INSERT INTO accounts VALUES(?1,?1,'imap',?1,?1,0,'labels',0)", [A])?;
        for (id, role) in [("in", "inbox"), ("later", "")] {
            store.db.execute("INSERT INTO collections VALUES(?1,?2,?2,?3)", params![A, id, role])?;
        }
        store.db.execute("INSERT INTO conversations VALUES(?1,'c','Lease',1,'People',0)", [A])?;
        store.db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES(?1,'e','c','S','s@x.test',1,'',0,0)", [A])?;
        store.db.execute("INSERT INTO memberships VALUES(?1,'e','in')", [A])?;
        store.db.execute_batch("PRAGMA foreign_keys=OFF")?;
        store.db.execute("INSERT INTO write_group(id,a,created) VALUES(1,?1,5)", [A])?;
        store.db.execute("INSERT INTO write_job(j,op,entry,thread,verb,dest,state) VALUES(1,1,'e','c','move','later','queued')", [])?;
        for state in ["queued", "handed", "sending", "uncertain", "waiting", "accepted"] {
            store.snooze_add(A, "c", 9_000, "later", 5)?;
            store.db.execute("UPDATE write_job SET state=?1", [state])?;
            assert!(store.snoozes_ended_elsewhere()?.is_empty(), "forgotten while its move is {state}");
            assert!(store.snooze_of(A, "c")?.is_some(), "{state}");
        }
        // Done with, and the mail is in the inbox all the same: somebody brought it back.
        store.db.execute("UPDATE write_job SET state='applied'", [])?;
        assert_eq!(store.snoozes_ended_elsewhere()?.len(), 1);
        drop(store);
        let _gone = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn release_scheduled_updates_date_header_and_keeps_mid() -> Result<()> {
        const A: &str = "me@x.test";
        let dir = std::env::temp_dir().join(format!("inbox-send-later-date-{}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&dir);
        let mut store = Store::create(&dir, None, true)?;
        store.init_credentials()?;
        store.init_google()?;
        store.init_outbox()?;
        store.init_submissions()?;
        store.init_later()?;
        store.enable_projection(0)?;
        store.db.execute("INSERT INTO accounts VALUES(?1,?1,'google',?1,?1,0,'labels',0)", [A])?;

        // Written on Dec 25, 2026 at 23:30 PST (-08:00) = 2026-12-26T07:30:00Z.
        let created_ms: i64 = 1_798_270_200_000;
        // Scheduled for Jan 2, 2027 at 08:00 PST (-08:00) = 2027-01-02T16:00:00Z.
        let send_ms: i64 = 1_798_905_600_000;
        let pst: i32 = -8 * 3600;

        let mut d = inbox_mail::make_draft(A, &[A.into()], inbox_mail::Mode::New, None).expect("draft");
        d.fields.to = vec!["alice@x.test".into()];
        d.fields.subject = "Happy New Year".into();
        d.fields.body = "Forwarded:\r\nDate: Mon, 21 Dec 2026 10:00:00 -0800\r\nHello!".into();
        d.from = Some(A.into());
        store.save_new_draft(&d)?;
        let f = inbox_mail::freeze_at(&d, "Me", A, created_ms, pst, &[]).expect("freeze");
        let original_mid = f.mid.clone();
        let id = store.hold(&d, f, "Me", A, created_ms, None, 10_000)?;
        store.schedule_submission(id, send_ms)?;

        assert!(store.release_scheduled(id, send_ms, pst)?);
        assert!(!store.release_scheduled(id, send_ms, pst)?, "second release must be a no-op");

        let p = store.payload(id)?;
        let raw = String::from_utf8(p.raw).expect("utf-8");
        let (head, body) = raw.split_once("\r\n\r\n").expect("header/body split");
        let date_lines: Vec<&str> = head.lines().filter(|l| l.to_ascii_lowercase().starts_with("date:")).collect();
        let expected_date = format!("Date: {}", inbox_mail::rfc5322_date(send_ms, pst));
        assert_eq!(date_lines, vec![expected_date.as_str()], "Date header must reflect release time in 2027");
        assert!(head.contains(&format!("Message-ID: <{original_mid}>")), "Message-ID header must stay unchanged");
        assert_eq!(p.status.mid, original_mid, "submission.mid must stay unchanged");
        assert!(body.contains("Date: Mon, 21 Dec 2026 10:00:00 -0800"), "quoted Date in body must stay untouched");

        // Uncertain lookup window ("Not sure it was sent") must match the release time, not creation time.
        store.send_state(id, "uncertain")?;
        let look = store.unclear_look(id)?.expect("unclear_look");
        assert_eq!(look.after_ms, send_ms - 300_000);

        drop(store);
        let _gone = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
