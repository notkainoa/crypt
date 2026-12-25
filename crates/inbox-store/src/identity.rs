//! Send-as identities' facts (round 12): which addresses the account has had (so one Gmail no
//! longer lists shows as gone), and each address's last identities check (inboxctl
//! delivery-check --identities or --from).
use super::*;
pub use inbox_api::mail::IdentityFact;

impl Store {
    pub(crate) fn init_identity_facts(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS identity_seen(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,address TEXT NOT NULL COLLATE NOCASE,first_ms INTEGER NOT NULL,last_ms INTEGER NOT NULL,PRIMARY KEY(a,address));
             CREATE TABLE IF NOT EXISTS identity_check(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,address TEXT NOT NULL COLLATE NOCASE,at_ms INTEGER NOT NULL,passed INTEGER NOT NULL,why TEXT,PRIMARY KEY(a,address));
             CREATE TABLE IF NOT EXISTS invite_answer(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,uid TEXT NOT NULL,instance TEXT NOT NULL,answer TEXT NOT NULL,at_ms INTEGER NOT NULL,sequence INTEGER NOT NULL,start_ms INTEGER,end_ms INTEGER,location TEXT NOT NULL,held INTEGER,PRIMARY KEY(a,uid,instance));
             CREATE TABLE IF NOT EXISTS step_check(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,at_ms INTEGER NOT NULL,ok INTEGER NOT NULL,detail TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS default_from(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,address TEXT NOT NULL COLLATE NOCASE);
             CREATE TABLE IF NOT EXISTS provider_count(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,box TEXT NOT NULL,total INTEGER NOT NULL,unread INTEGER NOT NULL,conversations INTEGER NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,box));",
        )?;
        // The addresses already listed are ones the account has had (a profile from before).
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='send_as')", [], |r| r.get::<_, bool>(0))? {
            self.db.execute_batch("INSERT OR IGNORE INTO identity_seen SELECT a,address,0,0 FROM send_as")?;
        }
        // Before refusals were heard, an answer the server refused was kept as given. Its send says
        // so; one that may have gone out another way stays.
        if self.db.prepare("SELECT 1 FROM sqlite_master WHERE name='submission'")?.exists([])? {
            let refused: Vec<i64> = self.db.prepare("SELECT DISTINCT i.held FROM invite_answer i JOIN submission s ON s.id=i.held WHERE s.state='rejected' AND instr(coalesce(s.failure,''),'SentElsewhere')=0")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for id in refused {
                forget_answer(&self.db, id)?;
            }
        }
        Ok(())
    }
    /// Gmail's list as read now: every address on it is one this account has had.
    pub(crate) fn note_identities_seen(tx: &rusqlite::Transaction<'_>, a: &str, now: i64) -> Result<()> {
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='identity_seen')", [], |r| r.get::<_, bool>(0))? {
            tx.execute("INSERT INTO identity_seen SELECT a,address,?2,?2 FROM send_as WHERE a=?1 ON CONFLICT(a,address) DO UPDATE SET last_ms=excluded.last_ms", params![a, now])?;
        }
        Ok(())
    }
    /// The last identities check of an address (passed, or what differed: no message content).
    pub fn note_identity_check(&self, a: &str, address: &str, passed: bool, why: Option<&str>, now: i64) -> Result<()> {
        self.db.execute("INSERT OR REPLACE INTO identity_check VALUES(?1,?2,?3,?4,?5)", params![a, address, now, passed, why])?;
        Ok(())
    }
    /// Every address of the account in From, now and before, with what the app can say of it.
    pub fn identity_facts(&self, a: &str) -> Result<Vec<IdentityFact>> {
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='identity_check')", [], |r| r.get::<_, bool>(0))? {
            return Ok(vec![]);
        }
        let google: bool = self.db.query_row("SELECT kind='google' FROM accounts WHERE id=?1", [a], |r| r.get(0)).optional()?.unwrap_or(false);
        let mut out: Vec<IdentityFact> = vec![];
        let listed = self.identities(a)?;
        let check = |addr: &str| -> Result<(Option<i64>, Option<bool>, Option<String>)> {
            Ok(self.db.query_row("SELECT at_ms,passed,why FROM identity_check WHERE a=?1 AND address=?2", params![a, addr], |r| Ok((Some(r.get(0)?), Some(r.get(1)?), r.get(2)?))).optional()?.unwrap_or((None, None, None)))
        };
        for i in &listed {
            let (checked_ms, passed, why) = check(&i.address)?;
            out.push(IdentityFact { address: i.address.clone(), unusable: (!i.verified).then_some("notVerified"), checked_ms, passed, why });
        }
        if google {
            let gone: Vec<String> = self.db.prepare("SELECT address FROM identity_seen WHERE a=?1 AND address NOT IN (SELECT address FROM send_as WHERE a=?1) UNION SELECT address FROM identity_check WHERE a=?1 AND address NOT IN (SELECT address FROM send_as WHERE a=?1) ORDER BY 1")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for g in gone {
                let (checked_ms, passed, why) = check(&g)?;
                out.push(IdentityFact { address: g, unusable: Some("goneFromAccount"), checked_ms, passed, why });
            }
        }
        Ok(out)
    }
    /// Whether an address was this account's in From and Gmail no longer lists it.
    pub fn identity_gone(&self, a: &str, address: &str) -> Result<bool> {
        Ok(self.identity_facts(a)?.iter().any(|f| f.unusable == Some("goneFromAccount") && f.address.eq_ignore_ascii_case(address)))
    }
}

/// One stored message found by its Message-ID (round 12: the identities check reads what the
/// provider stored, not what was asked).
#[derive(Clone, Debug)]
pub struct StoredByMid {
    pub entry: String,
    pub conversation: String,
    pub from_name: String,
    pub from_address: Option<String>,
    pub to: Vec<(String, Option<String>)>,
    pub roles: Vec<String>,
    pub refs: String,
    pub subject: String,
}
/// A stored message as by_entry reads it: entry, conversation, author, address, refs, subject, mid.
type EntryRow = (String, String, String, Option<String>, String, String, String);
impl Store {
    /// The Message-IDs a message of the person's own names as what it answers (its References, its
    /// In-Reply-To); of one just sent, whose copy isn't back yet, those of the mail it was written
    /// under. So whether another mail was there when it was written, however late it went out. None:
    /// not known.
    pub fn written_under(&self, a: &str, entry: &str) -> Result<Option<std::collections::BTreeSet<String>>> {
        // (Both are kept as lists. A draft's parent is named by its Message-ID.)
        let sent: Option<(String, Option<String>)> = self.db.prepare_cached("SELECT coalesce(json_extract(draft,'$.refs'),'[]'),json_extract(draft,'$.parent_id') FROM submission WHERE a=?1 AND local_entry=?2")?.query_row(params![a, entry], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let (refs, parent) = match sent {
            Some(sent) => sent,
            None => match self.db.prepare_cached("SELECT refs FROM compose_headers WHERE a=?1 AND entry=?2")?.query_row(params![a, entry], |r| r.get::<_, String>(0)).optional()? {
                Some(refs) => (refs, None),
                None => return Ok(None),
            },
        };
        let refs: Vec<String> = serde_json::from_str(&refs).unwrap_or_default();
        let plain = |id: &String| Some(id.trim().trim_matches(['<', '>']).to_ascii_lowercase()).filter(|id| !id.is_empty());
        let ids: std::collections::BTreeSet<String> = refs.iter().chain(&parent).filter_map(plain).collect();
        Ok(Some(ids).filter(|ids| !ids.is_empty()))
    }

    /// Where a message asks for its answers (its Reply-To), lower case. Empty where it says nothing of
    /// that, or its headers aren't here yet.
    pub fn answers_go_to(&self, a: &str, entry: &str) -> Result<Vec<String>> {
        let kept: Option<String> = self.db.prepare_cached("SELECT reply_to FROM compose_headers WHERE a=?1 AND entry=?2")?.query_row(params![a, entry], |r| r.get(0)).optional()?;
        let to: Vec<String> = serde_json::from_str(&kept.unwrap_or_default()).unwrap_or_default();
        Ok(to.iter().map(|t| t.rsplit_once('<').map_or(t.as_str(), |(_, address)| address).trim().trim_end_matches('>').to_lowercase()).filter(|t| t.contains('@')).collect())
    }

    /// A message's own Message-ID, as `written_under` gives them.
    pub fn message_id(&self, a: &str, entry: &str) -> Result<Option<String>> {
        let mid: Option<String> = self.db.prepare_cached("SELECT mid FROM compose_headers WHERE a=?1 AND entry=?2")?.query_row(params![a, entry], |r| r.get(0)).optional()?;
        Ok(mid.map(|m| m.trim().trim_matches(['<', '>']).to_ascii_lowercase()).filter(|m| !m.is_empty()))
    }

    pub fn by_mid(&self, a: &str, mid: &str) -> Result<Vec<StoredByMid>> {
        let mid = mid.trim().trim_start_matches('<').trim_end_matches('>').to_ascii_lowercase();
        let rows: Vec<(String, String, String, Option<String>, String, String)> = self.db.prepare("SELECT e.id,e.conversation,e.author,e.endpoint,h.refs,coalesce(h.subject,'') FROM entries e JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) WHERE e.a=?1 AND lower(trim(h.mid,'<>'))=?2 ORDER BY e.date_ms")?
            .query_map(params![a, mid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?.collect::<rusqlite::Result<_>>()?;
        self.stored_rows(a, rows)
    }
    /// Round 12: one message by its entry (the ID the provider answered a send with), with the
    /// Message-ID stored for it ("" when its headers aren't stored, as for one that couldn't be
    /// read). Gmail may give a sent message a Message-ID of its own: the sender's copy is found
    /// by its ID, never only by the Message-ID it was sent with.
    pub fn by_entry(&self, a: &str, entry: &str) -> Result<Option<(StoredByMid, String)>> {
        let rows: Vec<EntryRow> = self.db.prepare("SELECT e.id,e.conversation,e.author,e.endpoint,coalesce(h.refs,''),coalesce(h.subject,''),coalesce(h.mid,'') FROM entries e LEFT JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) WHERE e.a=?1 AND e.id=?2")?
            .query_map(params![a, entry], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<rusqlite::Result<_>>()?;
        let Some((e, c, n, ad, refs, subject, mid)) = rows.into_iter().next() else { return Ok(None) };
        Ok(self.stored_rows(a, vec![(e, c, n, ad, refs, subject)])?.pop().map(|r| (r, mid)))
    }
    fn stored_rows(&self, a: &str, rows: Vec<(String, String, String, Option<String>, String, String)>) -> Result<Vec<StoredByMid>> {
        let mut out = vec![];
        for (entry, conversation, from_name, from_address, refs, subject) in rows {
            let to = self.db.prepare("SELECT name,endpoint FROM recipients WHERE a=?1 AND entry=?2 AND role='to' ORDER BY ordinal")?.query_map(params![a, entry], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            let roles = self.db.prepare("SELECT b.role FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE m.a=?1 AND m.entry=?2")?.query_map(params![a, entry], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            out.push(StoredByMid { entry, conversation, from_name, from_address, to, roles, refs, subject });
        }
        Ok(out)
    }
}
/// Round 13: an invitation's answer as kept: "ACCEPTED" | "TENTATIVE" | "DECLINED", when, the
/// SEQUENCE answered, the time and place answered, and the reply's send while it is held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteAnswer {
    pub answer: String,
    pub at_ms: i64,
    pub sequence: i64,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub location: String,
    pub held: Option<i64>,
}
/// After an instance in `invite_answer`: the answer the one kept there took the place of.
const BEFORE: &str = " before";
/// Before an entry's id in place of a uid: the answer given to the invitation that message brought.
const MESSAGE: &str = "message:";
/// The invitation answer a send carried never reached the organiser (taken back, or refused): it's
/// forgotten, for the event and for the message it came in, and the one it replaced stands again.
pub(crate) fn forget_answer(tx: &rusqlite::Connection, id: i64) -> Result<()> {
    if !tx.prepare("SELECT 1 FROM sqlite_master WHERE name='invite_answer'")?.exists([])? {
        return Ok(());
    }
    let carried: Vec<(String, String, String)> = tx.prepare("SELECT a,uid,instance FROM invite_answer WHERE held=?1")?.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    tx.execute("DELETE FROM invite_answer WHERE held=?1", [id])?;
    for (a, uid, instance) in carried {
        tx.execute("UPDATE invite_answer SET instance=?3 WHERE a=?1 AND uid=?2 AND instance=?3||?4", params![a, uid, instance, BEFORE])?;
    }
    Ok(())
}
/// Round 13: a place in a step check: (place, provider total, provider unread, local total, local
/// unread, counted as conversations?).
pub type StepRow = (String, usize, usize, usize, usize, bool);
impl Store {
    /// Round 13: the answer kept for an invitation (by UID and instance); held only while its
    /// reply is still held.
    pub fn invite_answer(&self, a: &str, uid: &str, instance: &str) -> Result<Option<InviteAnswer>> {
        if !self.db.prepare("SELECT 1 FROM sqlite_master WHERE name='invite_answer'")?.exists([])? {
            return Ok(None);
        }
        Ok(self.db.query_row("SELECT i.answer,i.at_ms,i.sequence,i.start_ms,i.end_ms,i.location,CASE WHEN EXISTS(SELECT 1 FROM submission s WHERE s.id=i.held AND s.state IN ('held','scheduled')) THEN i.held END FROM invite_answer i WHERE i.a=?1 AND i.uid=?2 AND i.instance=?3", params![a, uid, instance], |r| Ok(InviteAnswer { answer: r.get(0)?, at_ms: r.get(1)?, sequence: r.get(2)?, start_ms: r.get(3)?, end_ms: r.get(4)?, location: r.get(5)?, held: r.get(6)? })).optional()?)
    }
    /// Keeps the answer. The one it takes the place of is kept beside it, for when its reply is
    /// taken back: the organiser still has the earlier one.
    pub fn set_invite_answer(&self, a: &str, uid: &str, instance: &str, v: &InviteAnswer) -> Result<()> {
        let before = format!("{instance}{BEFORE}");
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM invite_answer WHERE a=?1 AND uid=?2 AND instance=?3", params![a, uid, before])?;
        tx.execute("UPDATE invite_answer SET instance=?4 WHERE a=?1 AND uid=?2 AND instance=?3", params![a, uid, instance, before])?;
        tx.execute("INSERT OR REPLACE INTO invite_answer VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)", params![a, uid, instance, v.answer, v.at_ms, v.sequence, v.start_ms, v.end_ms, v.location, v.held])?;
        tx.commit()?;
        Ok(())
    }
    /// The answer given to the invitation one message brought ("ACCEPTED" and so on). None when
    /// its reply was taken back or turned down. (`invite_answer` is by the event, which only the
    /// message's original bytes name.)
    pub fn message_answer(&self, a: &str, entry: &str) -> Result<Option<String>> {
        if !self.db.prepare("SELECT 1 FROM sqlite_master WHERE name='invite_answer'")?.exists([])? {
            return Ok(None);
        }
        Ok(self.db.query_row("SELECT i.answer FROM invite_answer i WHERE i.a=?1 AND i.uid=?2 AND i.instance=''", params![a, format!("{MESSAGE}{entry}")], |r| r.get(0)).optional()?)
    }
    /// Keeps the answer for the message its invitation came in, beside the event's own.
    pub fn set_message_answer(&self, a: &str, entry: &str, v: &InviteAnswer) -> Result<()> {
        self.set_invite_answer(a, &format!("{MESSAGE}{entry}"), "", v)
    }
    /// The message whose invitation a send answers.
    pub fn answers_message(&self, id: i64) -> Result<Option<(String, String)>> {
        if !self.db.prepare("SELECT 1 FROM sqlite_master WHERE name='invite_answer'")?.exists([])? {
            return Ok(None);
        }
        Ok(self.db.query_row("SELECT a,substr(uid,?3) FROM invite_answer WHERE held=?1 AND substr(uid,1,?3-1)=?2", params![id, MESSAGE, MESSAGE.len() as i64 + 1], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }
    /// Round 13: a held send taken back with nothing left to edit (its draft goes with it); an
    /// invitation answer it carried is forgotten, and the one it replaced stands again. False when its hold has ended.
    pub fn discard_held_send(&mut self, id: i64) -> Result<bool> {
        let tx = self.db.transaction()?;
        // Edited after it may have been sent: its files stay a moment more, as a discarded draft's
        // do, for the draft its words go on in (`AttachCopy`).
        tx.execute("INSERT OR REPLACE INTO discarded_draft SELECT json_extract(draft,'$.id'),a,CAST(unixepoch('subsec')*1000 AS INTEGER)+10000,draft FROM submission WHERE id=?1 AND state='rejected' AND instr(coalesce(failure,''),'MaybeSentElsewhere')>0", [id])?;
        if tx.execute("UPDATE submission SET state='canceled' WHERE id=?1 AND (state IN ('held','scheduled') OR state='rejected' AND instr(coalesce(failure,''),'MaybeSentElsewhere')>0)", [id])? != 1 {
            return Ok(false);
        }
        tx.execute("DELETE FROM draft_cleanup WHERE after_op=?1", [id])?;
        forget_answer(&tx, id)?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(true)
    }
    /// Round 13: the last check of the account against the provider: (at_ms, in step, the
    /// differences as JSON: [[place, provider_total, provider_unread, local_total, local_unread,
    /// conversations]]).
    pub fn step_check(&self, a: &str) -> Result<Option<(i64, bool, Vec<StepRow>)>> {
        if !self.db.prepare("SELECT 1 FROM sqlite_master WHERE name='step_check'")?.exists([])? {
            return Ok(None);
        }
        let row: Option<(i64, bool, String)> = self.db.query_row("SELECT at_ms,ok,detail FROM step_check WHERE a=?1", [a], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        Ok(row.map(|(at, ok, d)| (at, ok, serde_json::from_str(&d).unwrap_or_default())))
    }
    /// Keep a check: when, in step, and the places that differed.
    pub fn set_step_check(&self, a: &str, at_ms: i64, ok: bool, differ: &[StepRow]) -> Result<()> {
        let detail = serde_json::to_string(differ).unwrap_or_default();
        self.db.execute("INSERT OR REPLACE INTO step_check VALUES(?1,?2,?3,?4)", params![a, at_ms, ok, detail])?;
        Ok(())
    }
    /// Round 12: the provider's counts kept for an account's places: (box, total, unread,
    /// conversations?).
    pub fn provider_counts(&self, a: &str) -> Result<Vec<(String, usize, usize, bool)>> {
        Ok(self.db.prepare("SELECT box,total,unread,conversations FROM provider_count WHERE a=?1")?.query_map([a], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize, r.get::<_, i64>(2)? as usize, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The provider's counts for places, read beside a pass: one for a place that has gone
    /// meanwhile is left out.
    pub fn ingest_counts(&mut self, a: &str, mut counts: Vec<s::Change>) -> Result<()> {
        let here: std::collections::HashSet<String> = self.db.prepare("SELECT id FROM collections WHERE a=?1")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        counts.retain(|c| matches!(c, s::Change::ProviderCount { collection, .. } if here.contains(collection)));
        self.ingest_target(a, counts)
    }
    /// Round 12: the local count of a place as the provider counts it: conversations (as the
    /// projection counts them) or messages. (total, unread).
    pub fn local_count(&self, a: &str, box_id: &str, conversations: bool) -> Result<(usize, usize)> {
        Ok(if conversations {
            // As the projection counts a place: a conversation is there with a message there,
            // unread with an unread message there (from the messages, not the projection,
            // which may not have caught up).
            self.db.query_row("SELECT count(DISTINCT e.conversation),count(DISTINCT CASE WHEN e.unread THEN e.conversation END) FROM memberships m JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE m.a=?1 AND m.box=?2", params![a, box_id], |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)))?
        } else {
            self.db.query_row("SELECT count(*),coalesce(sum(e.unread),0) FROM memberships m JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE m.a=?1 AND m.box=?2", params![a, box_id], |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)))?
        })
    }
    /// Round 12: a place's provider count forgotten (its pass ended: the local count is true).
    pub fn forget_provider_count(&self, a: &str, box_id: &str) -> Result<()> {
        self.db.execute("DELETE FROM provider_count WHERE a=?1 AND box=?2", params![a, box_id])?;
        Ok(())
    }
}
impl Store {
    /// The conversation a message is in (round 12).
    /// Round 13: every message key an account has here (to tell a provider's search hit not
    /// downloaded yet).
    pub fn entry_ids(&self, a: &str) -> Result<std::collections::HashSet<String>> {
        Ok(self.db.prepare("SELECT id FROM entries WHERE a=?1")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn entry_conversation(&self, a: &str, entry: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT conversation FROM entries WHERE a=?1 AND id=?2", params![a, entry], |r| r.get(0)).optional()?)
    }
}
impl Store {
    /// Round 12: the account's address a message arrived at (None for mail it sent).
    /// Reads only addresses (the sender, the recipients, the delivery headers kept with the
    /// message's headers), never its body: a message not downloaded yet has one too (round 12:
    /// reading it through origin(), which needs the body, failed a whole conversation's page
    /// for every message not yet downloaded).
    pub fn arrived_at(&self, a: &str, entry: &str) -> Result<Option<String>> {
        let own = self.own_addresses(a)?;
        let primary = self.identity(a).ok().map(|v| v.1);
        self.arrived_at_with(a, entry, &own, primary.as_deref())
    }
    /// arrived_at with the account's own addresses and primary already read (a list's page).
    pub fn arrived_at_with(&self, a: &str, entry: &str, own: &[String], primary: Option<&str>) -> Result<Option<String>> {
        let row: Option<(Option<String>, Option<String>)> = self.db.prepare_cached("SELECT e.endpoint,h.delivery_addresses FROM entries e LEFT JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) WHERE e.a=?1 AND e.id=?2")?.query_row(params![a, entry], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((from, delivery)) = row else { return Ok(None) };
        if from.as_deref().is_some_and(|f| own.iter().any(|x| x.eq_ignore_ascii_case(f))) {
            return Ok(None);
        }
        let delivery: Vec<String> = delivery.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
        let addr = |role: &str| -> Result<Vec<String>> {
            Ok(self.db.prepare_cached("SELECT endpoint FROM recipients WHERE a=?1 AND entry=?2 AND role=?3 AND endpoint IS NOT NULL ORDER BY ordinal")?.query_map(params![a, entry, role], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        };
        Ok(inbox_mail::arrived_at(own, primary, &delivery, &addr("to")?, &addr("cc")?))
    }
}
impl Store {
    /// Round 12: the profile's own id (made on first open), which every keychain item it writes
    /// names, so keychain-orphans can tell another profile's items from orphans.
    pub(crate) fn init_profile_id(&self) -> Result<()> {
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='profile')", [], |r| r.get::<_, bool>(0))? {
            return Ok(());
        }
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('profile') WHERE name='id'")?.exists([])? {
            self.db.execute_batch("ALTER TABLE profile ADD COLUMN id TEXT")?;
        }
        // 128 random bits (std's per-process random keys, over the clock): no dependency.
        use std::hash::BuildHasher;
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let id = format!("{:016x}{:016x}", std::hash::RandomState::new().hash_one(t), std::hash::RandomState::new().hash_one(t ^ 0x5bd1_e995));
        self.db.execute("UPDATE profile SET id=?1 WHERE id IS NULL", [id])?;
        Ok(())
    }
    pub fn profile_id(&self) -> Result<Option<String>> {
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('profile') WHERE name='id'")?.exists([])? {
            return Ok(None);
        }
        Ok(self.db.query_row("SELECT id FROM profile", [], |r| r.get(0)).optional()?.flatten())
    }
}
impl Store {
    /// Round 12: an IMAP account's OAuth client (Microsoft), a column added on open.
    pub(crate) fn init_oauth(&self) -> Result<()> {
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='imap_accounts')", [], |r| r.get::<_, bool>(0))?
            && !self.db.prepare("SELECT 1 FROM pragma_table_info('imap_accounts') WHERE name='oauth'")?.exists([])?
        {
            self.db.execute_batch("ALTER TABLE imap_accounts ADD COLUMN oauth TEXT")?;
        }
        // Schema 15: which of an account's servers another device named (imap::PUBLIC_*).
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='imap_accounts')", [], |r| r.get::<_, bool>(0))?
            && !self.db.prepare("SELECT 1 FROM pragma_table_info('imap_accounts') WHERE name='public_only'")?.exists([])?
        {
            self.db.execute_batch("ALTER TABLE imap_accounts ADD COLUMN public_only INTEGER")?;
        }
        Ok(())
    }
}
