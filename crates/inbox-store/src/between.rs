//! What someone's page is headed by (search's `with:`): what the person wrote they'd do for them, as
//! notes with their dates, and the name they go by.
use crate::promises::Standing;
use crate::{Result, Store};
use inbox_api::LocalClock;
use rusqlite::OptionalExtension;

impl Store {
    /// What the person wrote to an address that they'd do, newest first: what's known, never that
    /// it's still to do. None from a conversation about something hard.
    pub fn wrote_to(&self, address: &str, clock: &LocalClock) -> Result<Vec<Standing>> {
        let address = address.trim().to_lowercase();
        let mut out: Vec<Standing> = self.promises(clock)?.into_iter().filter(|p| !p.tender && p.to.contains(&address)).collect();
        out.sort_by_key(|p| std::cmp::Reverse(p.sent_ms));
        Ok(out)
    }
}

impl Store {
    /// Someone's name as completion knows it (the latest they gave), or nothing.
    pub fn person_name(&self, address: &str) -> Result<String> {
        if !self.has_table("correspondent")? {
            return Ok(String::new());
        }
        Ok(self.db.prepare_cached("SELECT name FROM correspondent WHERE a IN (SELECT id FROM accounts) AND address=?1 ORDER BY last_ms DESC LIMIT 1")?.query_row([address], |r| r.get(0)).optional()?.unwrap_or_default())
    }
}
