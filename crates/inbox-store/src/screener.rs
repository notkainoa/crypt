//! The screener: mail from first-time senders held out of the inbox until the person says yes or
//! no.
use crate::{Result, Store};
use inbox_api::SenderGroup;
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;

/// One conversation the screener holds: its account, id, the message that arrived, its sender
/// (lowercased) and whether the person already said no to that sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub account: String,
    pub conversation: String,
    pub entry: String,
    pub sender: String,
    pub no: bool,
}

/// Where the screener stands while it is on: since when, and the last arrival it looked at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screening {
    pub since: i64,
    pub seen: i64,
}

/// Whether rule run `k` took its conversation out of the inbox and nobody undid it: Done and
/// Remind, and Label on a folder account (a move).
const RULED: &str = "NOT k.undone AND EXISTS(SELECT 1 FROM json_each(k.did) d WHERE json_extract(d.value,'$.do') IN ('done','remind')
       OR (json_extract(d.value,'$.do')='label' AND (SELECT n.kind FROM accounts n WHERE n.id=k.a)='imap'))";

/// Whether any of sender `s.sender`'s messages in row `s`'s conversation is in the inbox, as it's
/// to be: put back by hand, or never taken out. Someone else's reply in the thread isn't that.
fn back() -> String {
    format!("EXISTS(SELECT 1 FROM entries e WHERE (e.a,e.conversation)=(s.a,s.conversation) AND lower(trim(e.endpoint))=s.sender AND {IN_INBOX})")
}

/// Whether message `e` of a provider's account is in an inbox as it's to be: its latest change to
/// the Inbox not yet confirmed, else what the provider says. Looked up for the one message: the
/// write_memberships view reads every membership there is for it.
pub(crate) const IN_INBOX: &str = "EXISTS(SELECT 1 FROM collections b WHERE b.a=e.a AND b.role='inbox' AND coalesce(
         (SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry=e.id AND g.a=e.a AND p.field='box:'||b.id AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1),EXISTS(SELECT 1 FROM memberships m WHERE (m.a,m.entry,m.box)=(e.a,e.id,b.id))))";

/// Whether screened row `s` is still the screener's: its sender's mail is out of the inbox, its
/// conversation in no Trash or Spam, and nothing of the person's own took it since (a block, a
/// mute, or a rule: one that took any of the conversation's mail has all of it, so Yes never puts
/// back what it took).
fn still_held() -> String {
    format!(
        "EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',s.a,s.conversation))
       AND NOT {}
       AND NOT EXISTS(SELECT 1 FROM blocked_sender k WHERE k.address=s.sender)
       AND NOT EXISTS(SELECT 1 FROM muted_conversation k WHERE (k.a,k.conversation)=(s.a,s.conversation))
       AND (s.a,s.conversation) NOT IN (SELECT k.a,k.conversation FROM autopilot_run k WHERE {RULED})",
        back()
    )
}

/// One sender's held conversations, while they are gathered.
struct Waiting {
    account: String,
    sender: String,
    subject: String,
    latest_ms: i64,
    unread: u32,
    /// Newest first.
    conversations: Vec<String>,
}

impl Store {
    pub fn init_screener(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS screener(singleton INTEGER PRIMARY KEY CHECK(singleton=1),since_ms INTEGER NOT NULL,seen INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS screened(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,sender TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation,sender)) WITHOUT ROWID;",
        )?;
        Ok(())
    }
    /// Since when it's on and the last arrival it looked at; None while it is off.
    pub fn screening(&self) -> Result<Option<Screening>> {
        Ok(self
            .db
            .prepare_cached("SELECT since_ms,seen FROM screener WHERE singleton=1")?
            .query_row([], |r| Ok(Screening { since: r.get(0)?, seen: r.get(1)? }))
            .optional()?)
    }
    /// The arrivals up to `seq` are looked at: each is once, over restarts too.
    pub fn screener_seen(&self, seq: i64) -> Result<()> {
        self.db.prepare_cached("UPDATE screener SET seen=max(seen,?1)")?.execute([seq])?;
        Ok(())
    }
    /// Turn the screener on from `now` (turning it on again keeps the first time), or off.
    pub fn set_screener(&self, on: bool, now: i64) -> Result<()> {
        if on {
            self.db.execute("INSERT OR IGNORE INTO screener VALUES(1,?1,(SELECT coalesce(max(seq),0) FROM arrival))", params![now])?;
        } else {
            self.db.execute("DELETE FROM screener", [])?;
        }
        Ok(())
    }
    /// Arrivals to look at for holding, after arrival `after` (each looked at once): mail that
    /// arrived after `since`, the newest in its conversation, in an inbox, in a People
    /// conversation, from a sender the person never wrote to or back and hasn't let in or blocked,
    /// in no conversation they muted or a rule took. Whether the sender wrote before the screener
    /// began is the caller's (senders_before), so no arrival costs a pass over the account, and so
    /// is what's still in the inbox (only_new). At most `limit`, oldest first; with them the
    /// last arrival looked at, and whether more are waiting.
    pub fn to_screen(&self, since: i64, after: i64, limit: usize) -> Result<(Vec<Held>, i64, bool)> {
        let top: i64 = self.db.prepare_cached("SELECT coalesce(max(seq),0) FROM arrival")?.query_row([], |r| r.get(0))?;
        let mut st = self.db.prepare_cached(&format!(
            "SELECT v.seq,e.a,e.conversation,e.id,lower(trim(e.endpoint)),
       EXISTS(SELECT 1 FROM sender_choice s WHERE s.a=e.a AND s.sender=lower(trim(e.endpoint)) AND s.choice='no')
     FROM arrival v JOIN entries e ON (e.a,e.id)=(v.a,v.entry) JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation) JOIN accounts ac ON ac.id=e.a
     WHERE v.seq>?2 AND v.seq<=?3 AND v.at_ms>=?1
       AND ac.kind IN ('google','imap')
       AND trim(coalesce(e.endpoint,''))<>''
       AND NOT EXISTS(SELECT 1 FROM sender_choice s WHERE s.a=e.a AND s.sender=lower(trim(e.endpoint)) AND s.choice IN ('yes','important'))
       AND NOT EXISTS(SELECT 1 FROM blocked_sender k WHERE k.address=lower(trim(e.endpoint)))
       AND NOT EXISTS(SELECT 1 FROM muted_conversation k WHERE (k.a,k.conversation)=(e.a,e.conversation))
       AND NOT EXISTS(SELECT 1 FROM correspondent x WHERE x.a=e.a AND x.address=lower(trim(e.endpoint)) AND x.written)
       AND coalesce((SELECT f.bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category)='People'
       AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='inbox')
       AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('junk','trash','sent','drafts'))
       AND NOT EXISTS(SELECT 1 FROM arrival v2 WHERE v2.seq>v.seq AND v2.a=v.a AND v2.conversation=v.conversation)
       AND NOT EXISTS(SELECT 1 FROM entries o WHERE o.a=e.a AND o.conversation=e.conversation AND o.endpoint IS NOT NULL AND lower(o.endpoint) IN
         (SELECT lower(endpoint) FROM accounts WHERE id=e.a AND endpoint IS NOT NULL UNION SELECT lower(address) FROM send_as WHERE a=e.a UNION SELECT lower(address) FROM account_address WHERE a=e.a AND confirmed))
       AND NOT EXISTS(SELECT 1 FROM autopilot_run k WHERE (k.a,k.conversation)=(e.a,e.conversation) AND {RULED})
     ORDER BY v.seq LIMIT ?4"
        ))?;
        let rows = st
            .query_map(params![since, after, top, limit as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    Held {
                        account: r.get(1)?,
                        conversation: r.get(2)?,
                        entry: r.get(3)?,
                        sender: r.get(4)?,
                        no: r.get(5)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // A full page: looked at up to its last; else everything that had arrived.
        let more = rows.len() >= limit;
        let upto = if more { rows.last().map_or(top, |(seq, _)| *seq) } else { top };
        Ok((rows.into_iter().map(|(_, h)| h).collect(), upto, more))
    }
    /// The senders (account, lowercased address) of messages dated before `since`, among the
    /// entries from entry `after` (its row) on, and the last entry there is: the first call reads
    /// every entry once, later ones only what came since. A shortcut, not the last word: a row can
    /// be reused after a delete or re-dated in place, so a sender it doesn't name is asked of
    /// wrote_before.
    pub fn senders_before(&self, since: i64, after: i64) -> Result<(Vec<(String, String)>, i64)> {
        let top: i64 = self.db.prepare_cached("SELECT coalesce(max(row_id),0) FROM entries")?.query_row([], |r| r.get(0))?;
        let senders = self
            .db
            .prepare_cached("SELECT DISTINCT a,lower(trim(endpoint)) FROM entries WHERE row_id>=?1 AND row_id<=?2 AND date_ms<?3 AND endpoint IS NOT NULL AND trim(endpoint)<>''")?
            .query_map(params![after.min(top), top, since], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((senders, top))
    }
    /// Which of these senders (lowercased) of account `a` have a message dated before `since`:
    /// exact, one pass over the account's mail for all of them.
    pub fn wrote_before(&self, a: &str, senders: &[String], since: i64) -> Result<Vec<String>> {
        if senders.is_empty() {
            return Ok(vec![]);
        }
        let marks = (3..senders.len() + 3).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let sql = format!("SELECT DISTINCT lower(trim(endpoint)) FROM entries WHERE a=?1 AND date_ms<?2 AND endpoint IS NOT NULL AND lower(trim(endpoint)) IN ({marks})");
        let args: Vec<rusqlite::types::Value> = [rusqlite::types::Value::from(a.to_owned()), rusqlite::types::Value::from(since)].into_iter().chain(senders.iter().map(|x| rusqlite::types::Value::from(x.clone()))).collect();
        Ok(self.db.prepare(&sql)?.query_map(rusqlite::params_from_iter(args), |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    /// Whether what a held conversation has in the inbox (`ids`) is this sender's new mail and
    /// nothing else: the message that arrived is still there (no rule took it), and every other
    /// arrived after `after` from them too. A conversation the person already had in the inbox,
    /// or put back there, isn't the screener's to take out.
    pub fn only_new(&self, held: &Held, ids: &[String], after: i64) -> Result<bool> {
        if !ids.contains(&held.entry) {
            return Ok(false);
        }
        let ids_json = serde_json::to_string(ids).map_err(|_| crate::Error::Invalid("message ids"))?;
        let new: i64 = self
            .db
            .prepare_cached(
                "SELECT count(DISTINCT j.value) FROM json_each(?1) j CROSS JOIN arrival v ON (v.a,v.entry)=(?2,j.value) CROSS JOIN entries e ON (e.a,e.id)=(v.a,v.entry)
     WHERE v.seq>?3 AND lower(trim(e.endpoint))=?4",
            )?
            .query_row(params![ids_json, held.account, after, held.sender], |r| r.get(0))?;
        Ok(usize::try_from(new).is_ok_and(|n| n == ids.len()))
    }
    /// Hold one sender's conversation out of the inbox. True when it wasn't held yet.
    pub fn screen(&self, held: &Held, now: i64) -> Result<bool> {
        Ok(self.db.execute(
            "INSERT OR IGNORE INTO screened VALUES(?1,?2,?3,?4)",
            params![held.account, held.conversation, held.sender, now],
        )? == 1)
    }
    /// Not held after all.
    pub fn unscreen(&self, held: &Held) -> Result<()> {
        self.db.execute("DELETE FROM screened WHERE a=?1 AND conversation=?2 AND sender=?3", params![held.account, held.conversation, held.sender])?;
        Ok(())
    }
    /// A sender's mail back in the inbox (put there by hand) is the person's again, for good: no
    /// longer held, whatever is done with it next.
    pub fn screened_back(&self) -> Result<()> {
        self.db.prepare_cached(&format!("DELETE FROM screened AS s WHERE {}", back()))?.execute([])?;
        Ok(())
    }
    /// Of a conversation's messages, the ones from a sender (lowercased).
    pub fn messages_from(&self, a: &str, ids: Vec<String>, sender: &str) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM entries WHERE a=?1 AND id=?2 AND lower(trim(endpoint))=?3)")?;
        let mut out = vec![];
        for id in ids {
            if q.query_row(params![a, id, sender], |r| r.get(0))? {
                out.push(id);
            }
        }
        Ok(out)
    }
    /// The senders the screener waits on, grouped like Cleanup's: their held conversations
    /// newest first, with the newest one's subject and how many have something unread. A sender
    /// drops out once the person said yes or no, and a conversation once anything else of theirs
    /// took it (still_held).
    pub fn screened(&self) -> Result<Vec<SenderGroup>> {
        let rows = self
            .db
            .prepare(&format!(
                "SELECT s.a,s.sender,s.conversation,c.title,c.last_ms,
       EXISTS(SELECT 1 FROM entries e WHERE (e.a,e.conversation)=(s.a,s.conversation) AND e.unread)
     FROM screened s JOIN conversations c ON (c.a,c.id)=(s.a,s.conversation)
     WHERE NOT EXISTS(SELECT 1 FROM sender_choice x WHERE x.a=s.a AND x.sender=s.sender AND x.choice IN ('yes','no'))
       AND {}
     ORDER BY c.last_ms DESC,c.id",
                still_held()
            ))?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut groups: Vec<Waiting> = vec![];
        let mut at: HashMap<(String, String), usize> = HashMap::new();
        for (account, sender, conversation, subject, latest_ms, unread) in rows {
            let i = *at.entry((account.clone(), sender.clone())).or_insert_with(|| {
                groups.push(Waiting {
                    account,
                    sender,
                    subject,
                    latest_ms,
                    unread: 0,
                    conversations: vec![],
                });
                groups.len() - 1
            });
            let g = &mut groups[i];
            g.unread += u32::from(unread);
            g.conversations.push(conversation);
        }
        groups.sort_by(|x, y| {
            y.latest_ms
                .cmp(&x.latest_ms)
                .then_with(|| x.account.cmp(&y.account))
                .then_with(|| x.sender.cmp(&y.sender))
        });
        // One name lookup a sender: the newest of their messages in the held conversations.
        let mut author = self.db.prepare(
            "SELECT author FROM entries WHERE a=?1 AND conversation IN (SELECT conversation FROM screened WHERE a=?1 AND sender=?2)
       AND lower(trim(endpoint))=?2 ORDER BY date_ms DESC,row_id DESC LIMIT 1",
        )?;
        let mut out = Vec::with_capacity(groups.len());
        for g in groups {
            let name: String = author.query_row(params![g.account, g.sender], |r| r.get(0)).optional()?.unwrap_or_default();
            let name = name.trim();
            out.push(SenderGroup {
                account: g.account,
                sender: g.sender.clone(),
                name: if name.is_empty() { g.sender } else { name.to_owned() },
                conversations: g.conversations,
                unread: g.unread,
                latest_ms: g.latest_ms,
                subject: g.subject,
                unsubscribe: None,
            });
        }
        Ok(out)
    }
    /// Let a sender's held conversations go for an account, and say which are still held (the ones
    /// to put back in the inbox).
    pub fn release_screened(&self, a: &str, sender: &str) -> Result<Vec<String>> {
        let sender = sender.trim().to_ascii_lowercase();
        let tx = self.db.unchecked_transaction()?;
        let conversations = tx
            .prepare(&format!("SELECT s.conversation FROM screened s WHERE s.a=?1 AND s.sender=?2 AND {} ORDER BY s.conversation", still_held()))?
            .query_map(params![a, &sender], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.execute("DELETE FROM screened WHERE a=?1 AND sender=?2", params![a, sender])?;
        tx.commit()?;
        Ok(conversations)
    }
    /// Let every held conversation go, and say which of an undecided sender's are still held (the
    /// ones to put back in the inbox). The rest go unreturned.
    pub fn release_all_screened(&self) -> Result<Vec<(String, String, String)>> {
        let tx = self.db.unchecked_transaction()?;
        let conversations = tx
            .prepare(&format!(
                "SELECT s.a,s.conversation,s.sender FROM screened s WHERE NOT EXISTS(SELECT 1 FROM sender_choice x WHERE x.a=s.a AND x.sender=s.sender AND x.choice IN ('yes','no')) AND {} ORDER BY s.a,s.conversation",
                still_held()
            ))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.execute("DELETE FROM screened", [])?;
        tx.commit()?;
        Ok(conversations)
    }
}
