//! What the impostor guard reads (inbox-engine's impostor.rs): the people the person writes to
//! by name, the domains they write to, whether a message's authentication was read, and the
//! account's kind. Reads only; derived tables (correspondent, mail_auth), so a Mac that hasn't
//! built them yet answers nothing and the guard says nothing.
use super::*;

impl Store {
    /// The addresses of people the person has written to who go by this whole name (lower case,
    /// as correspondent_term keeps whole names), the most recent first.
    pub fn written_by_name(&self, a: &str, name: &str) -> Result<Vec<String>> {
        Ok(self.db.prepare_cached("SELECT p.address FROM correspondent_term t INDEXED BY correspondent_match CROSS JOIN correspondent p ON (p.a,p.address)=(t.a,t.address) WHERE t.a=?1 AND t.term=?2 AND p.written ORDER BY p.last_ms DESC LIMIT 8")?.query_map(params![a, name], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// Whether the person has written to this address.
    pub fn has_written_to(&self, a: &str, address: &str) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM correspondent WHERE a=?1 AND address=?2 AND written)")?.query_row(params![a, address.trim().to_lowercase()], |r| r.get(0))?)
    }
    /// Whether the account had mail from an address a week or more before `before_ms`, and it wasn't
    /// thrown out as junk: somebody the person has dealt with.
    pub fn heard_before(&self, a: &str, address: &str, before_ms: i64) -> Result<bool> {
        const WEEK_MS: i64 = 7 * 86_400_000;
        if address.trim().is_empty() {
            return Ok(false);
        }
        // Almost every sender is told by the index of people first: no mail from them, no scan.
        let once: Option<i64> = self.db.prepare_cached("SELECT last_ms FROM correspondent WHERE a=?1 AND address=?2")?.query_row(params![a, address.trim().to_lowercase()], |r| r.get(0)).optional()?;
        if once.is_none() {
            return Ok(false);
        }
        Ok(self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM entries e WHERE e.a=?1 AND e.endpoint=?2 COLLATE NOCASE AND e.date_ms<=?3 AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('junk','trash')))")?
            .query_row(params![a, address.trim(), before_ms - WEEK_MS], |r| r.get(0))?)
    }
    /// The domains (after the @, lower case) of the addresses the person has written to.
    pub fn written_domains(&self, a: &str) -> Result<Vec<String>> {
        Ok(self.db.prepare_cached("SELECT DISTINCT lower(substr(address,instr(address,'@')+1)) FROM correspondent WHERE a=?1 AND written AND instr(address,'@')>0 LIMIT 20000")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// `heard_before`, a week before the message `id` came.
    pub fn heard_a_week_before(&self, a: &str, address: &str, id: &str) -> Result<bool> {
        let at: Option<i64> = self.db.prepare_cached("SELECT date_ms FROM entries WHERE a=?1 AND id=?2")?.query_row(params![a, id], |r| r.get(0)).optional()?;
        at.map_or(Ok(false), |at| self.heard_before(a, address, at))
    }
    /// What authenticated a message: Some("") when its headers were read and nothing did, None
    /// when they weren't read (mail synced before round 7, demo mail).
    pub fn auth_read(&self, a: &str, m: &str) -> Result<Option<String>> {
        Ok(self.db.prepare_cached("SELECT domain FROM mail_auth WHERE a=?1 AND entry=?2")?.query_row(params![a, m], |r| r.get(0)).optional()?)
    }
    /// Whether the account is a Google account, whose server always says what authenticated a
    /// message.
    pub fn is_google(&self, a: &str) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT kind='google' FROM accounts WHERE id=?1")?.query_row([a], |r| r.get(0)).optional()?.unwrap_or(false))
    }
}
