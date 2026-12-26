//! What the calendar files here ask, kept from the time each was read: whether one still waits for the
//! person's answer. The row's Accept, the opened mail's and the sending of the answer all go by it, so
//! none offers to accept what is over, called off (in the same conversation or in a mail of its own)
//! or for somebody else.
use crate::{Result, Store};
use rusqlite::{OptionalExtension, params};

/// One event of a mail's calendar file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InviteFact {
    pub uid: String,
    /// Which date of a series, "" for the event itself.
    pub instance: String,
    pub sequence: i64,
    pub organizer: String,
    /// It asks the person: they are invited, and it isn't their own event.
    pub asks: bool,
    pub off: bool,
    /// When it's over; None: not known, or it goes on.
    pub end_ms: Option<i64>,
}

/// SQL: another mail `q` puts an end to the event `r`: calls it off, or asks anew for it.
const REPLACED: &str = "EXISTS(SELECT 1 FROM invite_fact q JOIN entries qe ON (qe.a,qe.id)=(q.a,q.entry) JOIN entries re ON (re.a,re.id)=(r.a,r.entry)
    WHERE q.a=r.a AND q.uid=r.uid AND q.entry<>r.entry AND q.organizer=r.organizer AND qe.date_ms>=re.date_ms
      AND (q.off AND q.sequence>=r.sequence AND q.instance IN (r.instance,'') OR q.asks AND q.sequence>r.sequence AND q.instance=r.instance))";

impl Store {
    pub(crate) fn init_invite_facts(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS invite_fact(a TEXT NOT NULL,entry TEXT NOT NULL,uid TEXT NOT NULL,instance TEXT NOT NULL,sequence INTEGER NOT NULL,organizer TEXT NOT NULL,asks INTEGER NOT NULL,off INTEGER NOT NULL,end_ms INTEGER,told INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(a,entry,uid,instance),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE ON UPDATE CASCADE) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS invite_fact_uid ON invite_fact(a,uid);",
        )?;
        Ok(())
    }
    /// Keeps what a mail's calendar file says (nothing asked, when it holds no event).
    pub fn remember_invites(&self, a: &str, entry: &str, events: &[InviteFact]) -> Result<()> {
        let none = [InviteFact::default()];
        for e in if events.is_empty() { &none[..] } else { events } {
            self.db.prepare_cached("INSERT INTO invite_fact(a,entry,uid,instance,sequence,organizer,asks,off,end_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
                ON CONFLICT(a,entry,uid,instance) DO UPDATE SET sequence=excluded.sequence,organizer=excluded.organizer,asks=excluded.asks,off=excluded.off,end_ms=excluded.end_ms")?
                .execute(params![a, entry, e.uid, e.instance, e.sequence, e.organizer.trim().to_lowercase(), e.asks, e.off, e.end_ms])?;
        }
        Ok(())
    }

    /// Whether a mail's invitation still waits for the person's answer at `now_ms`. None: its file
    /// hasn't been read here.
    pub fn invitation_open(&self, a: &str, entry: &str, now_ms: i64) -> Result<Option<bool>> {
        if !self.has_table("invite_fact")? {
            return Ok(None);
        }
        let (known, open): (bool, bool) = self.db.prepare_cached(&format!(
            "SELECT count(*)>0,coalesce(max(r.asks AND NOT r.off AND (r.end_ms IS NULL OR r.end_ms>?3) AND NOT {REPLACED}),0) FROM invite_fact r WHERE r.a=?1 AND r.entry=?2"
        ))?.query_row(params![a, entry, now_ms], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(known.then_some(open))
    }

    /// Whether an event was called off, or asked anew, in another mail.
    pub fn invitation_replaced(&self, a: &str, entry: &str, uid: &str, instance: &str) -> Result<bool> {
        if !self.has_table("invite_fact")? {
            return Ok(false);
        }
        Ok(self.db.prepare_cached(&format!("SELECT {REPLACED} FROM invite_fact r WHERE r.a=?1 AND r.entry=?2 AND r.uid=?3 AND r.instance=?4"))?
            .query_row(params![a, entry, uid, instance], |r| r.get(0)).optional()?.unwrap_or(false))
    }

    /// Whether an event was called off in another mail, a separate one its organiser sent since.
    pub fn called_off_since(&self, a: &str, entry: &str, uid: &str, instance: &str) -> Result<bool> {
        if !self.has_table("invite_fact")? {
            return Ok(false);
        }
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM invite_fact r JOIN invite_fact q ON q.a=r.a AND q.uid=r.uid AND q.entry<>r.entry AND q.organizer=r.organizer AND q.off AND q.sequence>=r.sequence AND q.instance IN (r.instance,'')
            JOIN entries qe ON (qe.a,qe.id)=(q.a,q.entry) JOIN entries re ON (re.a,re.id)=(r.a,r.entry) WHERE r.a=?1 AND r.entry=?2 AND r.uid=?3 AND r.instance=?4 AND qe.date_ms>=re.date_ms)")?
            .query_row(params![a, entry, uid, instance], |r| r.get(0))?)
    }

    /// The other conversations with a mail about one of this mail's events.
    pub fn same_event(&self, a: &str, entry: &str) -> Result<Vec<String>> {
        if !self.has_table("invite_fact")? {
            return Ok(vec![]);
        }
        Ok(self.db.prepare_cached("SELECT DISTINCT e.conversation FROM invite_fact r JOIN invite_fact q ON q.a=r.a AND q.uid=r.uid AND q.entry<>r.entry JOIN entries e ON (e.a,e.id)=(q.a,q.entry) WHERE r.a=?1 AND r.entry=?2 AND r.uid<>'' LIMIT 50")?
            .query_map([a, entry], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// The conversations whose invitation has ended by `now_ms`, each told once: they wait no more.
    pub fn invites_ended(&self, now_ms: i64) -> Result<Vec<(String, String)>> {
        if !self.has_table("invite_fact")? {
            return Ok(vec![]);
        }
        let out: Vec<(String, String)> = self.db.prepare_cached("SELECT DISTINCT r.a,e.conversation FROM invite_fact r JOIN entries e ON (e.a,e.id)=(r.a,r.entry) WHERE NOT r.told AND r.asks AND r.end_ms<=?1")?
            .query_map([now_ms], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        if !out.is_empty() {
            self.db.execute("UPDATE invite_fact SET told=1 WHERE NOT told AND asks AND end_ms<=?1", [now_ms])?;
        }
        Ok(out)
    }

    /// When the next invitation ends.
    pub fn next_invite_end(&self) -> Result<Option<i64>> {
        if !self.has_table("invite_fact")? {
            return Ok(None);
        }
        Ok(self.db.prepare_cached("SELECT min(end_ms) FROM invite_fact WHERE NOT told AND asks")?.query_row([], |r| r.get(0))?)
    }
}
