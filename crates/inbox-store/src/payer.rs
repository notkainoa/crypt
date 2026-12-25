//! What an account's earlier mail says of whoever a bill comes from: read before a button to pay it
//! stands anywhere (inbox-engine's impostor.rs).

use crate::{Result, Store};
use rusqlite::{OptionalExtension, params};

/// Earlier mail that says something of its sender: not Spam, and not deleted unread.
const KEPT: &str = "NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND (b.role='junk' OR b.role='trash' AND e.unread))";

impl Store {
    /// A conversation's newest message that isn't the person's own: its ID, and its sender's name.
    pub fn newest_received(&self, a: &str, c: &str) -> Result<Option<(String, String)>> {
        let own: Vec<String> = self.own_addresses(a)?.into_iter().map(|v| v.trim().to_lowercase()).collect();
        let mut q = self.db.prepare_cached("SELECT id,author,lower(trim(coalesce(endpoint,''))) FROM entries WHERE a=?1 AND conversation=?2 ORDER BY date_ms DESC,id DESC LIMIT 50")?;
        for row in q.query_map(params![a, c], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
            let (id, name, address) = row?;
            // (A name somebody relays under is theirs, whatever the address says, as it is where mail is
            // sorted: a bill that borrows the person's own address isn't judged by the mail before it.)
            if !own.contains(&address) || crate::text::relayed(&name) {
                return Ok(Some((id, name)));
            }
        }
        Ok(None)
    }

    /// The domain that is confirmed to have sent a message (registrable), and when it came.
    pub fn confirmed_sender(&self, a: &str, entry: &str) -> Result<Option<(String, i64)>> {
        Ok(self.db.prepare_cached("SELECT au.domain,e.date_ms FROM mail_auth au JOIN entries e ON (e.a,e.id)=(au.a,au.entry) WHERE au.a=?1 AND au.entry=?2 AND au.domain!=''")?.query_row(params![a, entry], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// Whether mail confirmed to be from `domain` had come by `until_ms`, under `name` where one is
    /// given (lower case), and was kept.
    pub fn confirmed_by(&self, a: &str, domain: &str, name: Option<&str>, until_ms: i64) -> Result<bool> {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM mail_auth au JOIN entries e ON (e.a,e.id)=(au.a,au.entry) WHERE au.a=?1 AND au.domain=?2 AND e.date_ms<=?3 AND (?4 IS NULL OR lower(trim(e.author,' \"'''))=?4) AND {KEPT})");
        Ok(self.db.prepare_cached(&sql)?.query_row(params![a, domain, until_ms, name], |r| r.get(0))?)
    }

    /// The other domain than `domain` that is confirmed to have sent mail under `name` (lower case),
    /// the latest if there are several, of mail that was kept. (Reads every message's name: for a
    /// sender not known otherwise.)
    pub fn name_confirmed_elsewhere(&self, a: &str, name: &str, domain: &str) -> Result<Option<String>> {
        let sql = format!("SELECT au.domain FROM entries e JOIN mail_auth au ON (au.a,au.entry)=(e.a,e.id) WHERE e.a=?1 AND lower(trim(e.author,' \"'''))=?2 AND au.domain NOT IN ('',?3) AND {KEPT} ORDER BY e.date_ms DESC,e.id DESC LIMIT 1");
        Ok(self.db.prepare_cached(&sql)?.query_row(params![a, name, domain], |r| r.get(0)).optional()?)
    }

    /// Whether the account is the demo's, whose mail no server ever took in.
    pub fn is_demo_account(&self, a: &str) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT kind='synthetic' FROM accounts WHERE id=?1")?.query_row([a], |r| r.get(0)).optional()?.unwrap_or(false))
    }
}
