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
    /// `end_ms` is what the clock on the person's wall shows then (a whole day, a time without a zone),
    /// wherever they are by that time; else a moment.
    pub wall: bool,
}

/// How far the person's clock is ahead of UTC.
fn offset_ms(now_ms: i64) -> i64 {
    i64::from(inbox_api::LocalClock::system(now_ms).offset_s) * 1000
}

/// SQL: another mail `q` puts an end to the event `r`: calls it off, or (not `off_only`) asks anew for
/// it. Not only by its file, which anybody can write who knows the event: it comes from who sent the
/// invitation, or organises it, and is neither in Spam nor in Trash unread.
fn replaced(off_only: bool) -> String {
    let anew = if off_only { "" } else { " OR q.asks AND q.sequence>r.sequence AND q.instance=r.instance" };
    format!("EXISTS(SELECT 1 FROM invite_fact q JOIN entries qe ON (qe.a,qe.id)=(q.a,q.entry) JOIN entries re ON (re.a,re.id)=(r.a,r.entry)
    WHERE q.a=r.a AND q.uid=r.uid AND q.entry<>r.entry AND q.organizer=r.organizer AND qe.date_ms>=re.date_ms AND lower(trim(coalesce(qe.endpoint,''))) IN (lower(trim(coalesce(re.endpoint,''))),r.organizer)
      AND (q.off AND q.sequence>=r.sequence AND q.instance IN (r.instance,''){anew})
      AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(q.a,q.entry) AND (b.role='junk' OR b.role='trash' AND qe.unread)))")
}

/// SQL: the part `p` is a calendar file.
const CALENDAR: &str = "(lower(p.mime) IN ('text/calendar','application/ics') OR lower(coalesce(p.filename,'')) LIKE '%.ics')";

impl Store {
    pub(crate) fn init_invite_facts(&self) -> Result<()> {
        // (One made by a build in the making, before `wall`: it fills again.)
        if self.has_table("invite_fact")? && !self.db.prepare("SELECT 1 FROM pragma_table_info('invite_fact') WHERE name='wall'")?.exists([])? {
            self.db.execute_batch("DROP TABLE invite_fact")?;
        }
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS invite_fact(a TEXT NOT NULL,entry TEXT NOT NULL,uid TEXT NOT NULL,instance TEXT NOT NULL,sequence INTEGER NOT NULL,organizer TEXT NOT NULL,asks INTEGER NOT NULL,off INTEGER NOT NULL,end_ms INTEGER,wall INTEGER NOT NULL DEFAULT 0,told INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(a,entry,uid,instance),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE ON UPDATE CASCADE) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS invite_fact_uid ON invite_fact(a,uid);",
        )?;
        Ok(())
    }
    /// Keeps what a mail's calendar file says (nothing asked, when it holds no event).
    pub fn remember_invites(&self, a: &str, entry: &str, events: &[InviteFact]) -> Result<()> {
        let none = [InviteFact::default()];
        // Together: a mail can hold a thousand, and each write by itself waits for the disk.
        let tx = self.db.unchecked_transaction()?;
        for e in if events.is_empty() { &none[..] } else { events } {
            tx.prepare_cached("INSERT INTO invite_fact(a,entry,uid,instance,sequence,organizer,asks,off,end_ms,wall) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                ON CONFLICT(a,entry,uid,instance) DO UPDATE SET sequence=excluded.sequence,organizer=excluded.organizer,asks=excluded.asks,off=excluded.off,end_ms=excluded.end_ms,wall=excluded.wall")?
                .execute(params![a, entry, e.uid, e.instance, e.sequence, e.organizer.trim().to_lowercase(), e.asks, e.off, e.end_ms, e.wall])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Whether a mail has a calendar file. (Outlook's has no name.)
    pub fn has_calendar(&self, a: &str, entry: &str) -> Result<bool> {
        Ok(self.db.prepare_cached(&format!("SELECT EXISTS(SELECT 1 FROM parts p WHERE p.a=?1 AND p.entry=?2 AND {CALENDAR})"))?.query_row([a, entry], |r| r.get(0))?)
    }
    /// The mails since then with one that hasn't been read, the newest first, and their conversations.
    pub fn calendars_unread(&self, a: &str, since_ms: i64) -> Result<Vec<(String, String)>> {
        if !self.has_table("invite_fact")? {
            return Ok(vec![]);
        }
        Ok(self.db.prepare(&format!("SELECT e.id,e.conversation FROM entries e WHERE e.a=?1 AND e.date_ms>?2 AND EXISTS(SELECT 1 FROM parts p WHERE p.a=e.a AND p.entry=e.id AND {CALENDAR}) AND NOT EXISTS(SELECT 1 FROM invite_fact f WHERE f.a=e.a AND f.entry=e.id)
            AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('junk','trash')) ORDER BY e.date_ms DESC LIMIT 200"))?
            .query_map(params![a, since_ms], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a mail's invitation still waits for the person's answer at `now_ms`. None: its file
    /// hasn't been read here.
    pub fn invitation_open(&self, a: &str, entry: &str, now_ms: i64) -> Result<Option<bool>> {
        if !self.has_table("invite_fact")? {
            return Ok(None);
        }
        let (known, open): (bool, bool) = self.db.prepare_cached(&format!(
            "SELECT count(*)>0,coalesce(max(r.asks AND NOT r.off AND (r.end_ms IS NULL OR r.end_ms>?3+r.wall*?4) AND NOT {}),0) FROM invite_fact r WHERE r.a=?1 AND r.entry=?2", replaced(false)
        ))?.query_row(params![a, entry, now_ms, offset_ms(now_ms)], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(known.then_some(open))
    }

    /// Whether an event was called off, or asked anew, in another mail.
    pub fn invitation_replaced(&self, a: &str, entry: &str, uid: &str, instance: &str) -> Result<bool> {
        if !self.has_table("invite_fact")? {
            return Ok(false);
        }
        Ok(self.db.prepare_cached(&format!("SELECT {} FROM invite_fact r WHERE r.a=?1 AND r.entry=?2 AND r.uid=?3 AND r.instance=?4", replaced(false)))?
            .query_row(params![a, entry, uid, instance], |r| r.get(0)).optional()?.unwrap_or(false))
    }

    /// Whether an event was called off in another mail, a separate one its organiser sent since.
    pub fn called_off_since(&self, a: &str, entry: &str, uid: &str, instance: &str) -> Result<bool> {
        if !self.has_table("invite_fact")? {
            return Ok(false);
        }
        Ok(self.db.prepare_cached(&format!("SELECT {} FROM invite_fact r WHERE r.a=?1 AND r.entry=?2 AND r.uid=?3 AND r.instance=?4", replaced(true)))?
            .query_row(params![a, entry, uid, instance], |r| r.get(0)).optional()?.unwrap_or(false))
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
        let out: Vec<(String, String)> = self.db.prepare_cached("SELECT DISTINCT r.a,e.conversation FROM invite_fact r JOIN entries e ON (e.a,e.id)=(r.a,r.entry) WHERE NOT r.told AND r.asks AND r.end_ms<=?1+r.wall*?2")?
            .query_map([now_ms, offset_ms(now_ms)], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        if !out.is_empty() {
            self.db.execute("UPDATE invite_fact SET told=1 WHERE NOT told AND asks AND end_ms<=?1+wall*?2", [now_ms, offset_ms(now_ms)])?;
        }
        Ok(out)
    }

    /// When the next invitation ends, by the clock as it goes at `now_ms`.
    pub fn next_invite_end(&self, now_ms: i64) -> Result<Option<i64>> {
        if !self.has_table("invite_fact")? {
            return Ok(None);
        }
        Ok(self.db.prepare_cached("SELECT min(end_ms-wall*?1) FROM invite_fact WHERE NOT told AND asks")?.query_row([offset_ms(now_ms)], |r| r.get(0))?)
    }
}
