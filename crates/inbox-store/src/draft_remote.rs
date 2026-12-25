//! Drafts saved to the account (round 8): each local draft's copy on the server, what this app
//! last wrote there, and how saving it goes. The copy is also the draft's continuation
//! (draft_continues), so the cleanup that deletes a continued provider draft once it is sent,
//! or discarded past the undo window, deletes this copy the same way.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftRemote {
    pub a: String,
    /// The provider's draft (Gmail's draft ID; IMAP: the message's key) and its message.
    pub server: Option<String>,
    pub entry: Option<String>,
    /// The Message-ID of the last write tried (kept before it is sent, so a write whose
    /// answer was lost is known again by it).
    pub mid: Option<String>,
    /// Round 13: the revision marker of the last write tried (X-Inbox-Draft-Revision): the
    /// Message-ID stays for the draft's life; a change elsewhere is told by this. None for a
    /// draft last written by an older build (its Message-ID then tells, as before).
    pub marker: Option<String>,
    pub saved_rev: i64,
    pub saved_ms: Option<i64>,
    /// "pending" | "saving" | "saved" | "waiting" | "off" | "conflict" | "deleted" | "sent"
    pub state: String,
    pub remote_ms: Option<i64>,
    pub attempt: i64,
    pub next_ms: Option<i64>,
    pub reason: Option<String>,
    /// Keep this one: the next save overwrites a copy changed elsewhere.
    pub force: bool,
    /// On a conflict: the message the account's draft holds now, the other version (round 11). Gone
    /// from there: a sent message that may be it. Send looks for it once more, also after "Keep it".
    pub other: Option<String>,
}
/// What a draft said that went out whole from elsewhere: kept with its row, for whoever still has those words.
#[derive(serde::Serialize, serde::Deserialize)]
struct Went {
    says: String,
    files: Vec<String>,
}
impl Went {
    fn of(d: &inbox_mail::Draft) -> Result<String> {
        crate::submission::json(&Went { says: Went::says(d), files: d.attachments.iter().map(|a| a.name.clone()).collect() })
    }
    /// Its people, subject and words, as a number (FNV-1a: the same in every version of the app).
    fn says(d: &inbox_mail::Draft) -> String {
        let f = &d.fields;
        let mut people: Vec<String> = [&f.to, &f.cc, &f.bcc].into_iter().flatten().filter_map(|t| inbox_mail::email_of(t)).collect();
        people.sort();
        let words = f.body.split_whitespace();
        let all = people.iter().map(String::as_str).chain(["\n", f.subject.trim(), "\n"]).chain(words);
        let hash = all.flat_map(|w| w.bytes().chain([0])).fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        format!("{hash:016x}")
    }
}
impl Store {
    pub(crate) fn init_draft_remote(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS draft_remote(id TEXT PRIMARY KEY,a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,server TEXT,entry TEXT,mid TEXT,saved_rev INTEGER NOT NULL DEFAULT 0,saved_ms INTEGER,state TEXT NOT NULL DEFAULT 'pending',remote_ms INTEGER,attempt INTEGER NOT NULL DEFAULT 0,next_ms INTEGER,reason TEXT,force INTEGER NOT NULL DEFAULT 0)")?;
        // Round 11: a conflict names the other version.
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('draft_remote') WHERE name='other'")?.exists([])? {
            self.db.execute_batch("ALTER TABLE draft_remote ADD COLUMN other TEXT")?;
        }
        // Round 13: the save's revision marker.
        if !self.db.prepare("SELECT 1 FROM pragma_table_info('draft_remote') WHERE name='marker'")?.exists([])? {
            self.db.execute_batch("ALTER TABLE draft_remote ADD COLUMN marker TEXT")?;
        }
        Ok(())
    }
    pub fn draft_remote(&self, id: &str) -> Result<Option<DraftRemote>> {
        Ok(self.db.query_row("SELECT a,server,entry,mid,saved_rev,saved_ms,state,remote_ms,attempt,next_ms,reason,force,other,marker FROM draft_remote WHERE id=?1", [id], |r| Ok(DraftRemote { marker: r.get(13)?, a: r.get(0)?, server: r.get(1)?, entry: r.get(2)?, mid: r.get(3)?, saved_rev: r.get(4)?, saved_ms: r.get(5)?, state: r.get(6)?, remote_ms: r.get(7)?, attempt: r.get(8)?, next_ms: r.get(9)?, reason: r.get(10)?, force: r.get(11)?, other: r.get(12)? })).optional()?)
    }
    /// Changed elsewhere since our last write: when, and the other version's message.
    pub fn draft_conflict(&self, id: &str, at_ms: i64, other: Option<&str>) -> Result<()> {
        self.db.execute("UPDATE draft_remote SET state='conflict',reason=NULL,remote_ms=?2,other=?3,next_ms=NULL WHERE id=?1", params![id, at_ms, other])?;
        Ok(())
    }
    /// Not a draft there any more, and not known to be sent; `sent`: a sent message that looks like it.
    pub fn draft_gone(&self, id: &str, sent: Option<&str>) -> Result<()> {
        self.db.execute("UPDATE draft_remote SET state='deleted',reason=NULL,other=?2,next_ms=NULL WHERE id=?1", params![id, sent])?;
        sent.map_or(Ok(()), |sent| self.draft_went(id, sent))
    }
    /// `sent` went out from elsewhere as this draft; whether with its words can't be told. The draft says so
    /// from now on (`Draft::went`).
    pub fn draft_went(&self, id: &str, sent: &str) -> Result<()> {
        self.db.execute("UPDATE compose_draft SET data=json_set(data,'$.went',?2) WHERE id=?1", params![id, sent])?;
        Ok(())
    }
    /// A write is about to be tried with this Message-ID.
    pub fn draft_save_begin(&self, id: &str, a: &str, mid: &str, marker: Option<&str>) -> Result<()> {
        self.db.execute("INSERT INTO draft_remote(id,a,mid,marker,state) VALUES(?1,?2,?3,?4,'saving') ON CONFLICT(id) DO UPDATE SET mid=excluded.mid,marker=excluded.marker,state='saving'", params![id, a, mid, marker])?;
        Ok(())
    }
    /// The server has revision `rev`: its copy is `server` holding `entry`. The copy it
    /// replaced, if another message, is gone from the server: gone here too.
    pub fn draft_saved(&mut self, id: &str, a: &str, server: &str, entry: &str, rev: i64, now: i64) -> Result<()> {
        let old: Option<String> = self.db.query_row("SELECT entry FROM draft_remote WHERE id=?1", [id], |r| r.get(0)).optional()?.flatten();
        let local = self.db.query_row("SELECT EXISTS(SELECT 1 FROM compose_draft WHERE id=?1) OR EXISTS(SELECT 1 FROM discarded_draft WHERE id=?1)", [id], |r| r.get::<_, bool>(0))?;
        self.db.execute("UPDATE draft_remote SET server=?2,entry=?3,saved_rev=?4,saved_ms=?5,state='saved',attempt=0,next_ms=NULL,reason=NULL,remote_ms=NULL,force=0 WHERE id=?1", params![id, server, entry, rev, now])?;
        // Sent while this write was on its way, and not gone yet: the copy goes with that send, and stays
        // if it's taken back.
        let send: Option<i64> = if local { None } else { self.db.query_row("SELECT max(id) FROM submission WHERE a=?1 AND json_extract(draft,'$.id')=?2 AND state IN ('held','scheduled','submitting','uncertain','unconfirmed')", [a, id], |r| r.get(0))? };
        if local || send.is_some() {
            // The continuation is our copy now; the look of a provider draft it began as stays.
            self.db.execute("INSERT INTO draft_continues(id,a,entry) VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET a=excluded.a,entry=excluded.entry", params![id, a, entry])?;
        }
        if !local {
            // Sent or discarded while this write was on its way: the copy goes now.
            self.db.execute("INSERT OR REPLACE INTO draft_cleanup VALUES(?1,?2,?3,?4)", params![a, entry, now, send])?;
        }
        if let Some(old) = old.filter(|o| o != entry) {
            self.ingest_target(a, vec![inbox_source::Change::RemoveEntry(old)])?;
        }
        Ok(())
    }
    pub fn draft_state(&self, id: &str, state: &str, reason: Option<&str>, remote_ms: Option<i64>, next_ms: Option<i64>) -> Result<()> {
        self.db.execute("UPDATE draft_remote SET state=?2,reason=?3,remote_ms=coalesce(?4,remote_ms),next_ms=?5,attempt=CASE WHEN ?2='waiting' THEN attempt+1 ELSE attempt END WHERE id=?1", params![id, state, reason, remote_ms, next_ms])?;
        Ok(())
    }
    /// "Keep this one": the next save overwrites the copy changed elsewhere.
    pub fn draft_keep_local(&self, id: &str) -> Result<bool> {
        Ok(self.db.execute("UPDATE draft_remote SET force=1,state='pending' WHERE id=?1 AND state IN ('conflict','deleted')", [id])? == 1)
    }
    /// Local drafts newer than their server copy (or with none), not stopped by a conflict, a
    /// deletion elsewhere or a server that can't take them: saved again at launch.
    pub fn drafts_to_save(&self) -> Result<Vec<(String, String)>> {
        Ok(self.db.prepare("SELECT d.id,d.a FROM compose_draft d LEFT JOIN draft_remote r ON r.id=d.id WHERE d.revision>coalesce(r.saved_rev,0) AND coalesce(r.state,'pending') NOT IN ('conflict','deleted','off','sent')")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The provider draft a local draft continues (a draft begun on the server), if any.
    pub fn continued_entry(&self, id: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT entry FROM draft_continues WHERE id=?1", [id], |r| r.get(0)).optional()?)
    }
    /// Sent elsewhere (it is in the account's Sent): the local draft goes, no undo. What it had that
    /// wasn't sent (`sent`: the message that was) stays, as a draft of its own: its id. `whole`: the message
    /// was read, and says just what this revision does.
    pub fn draft_sent_elsewhere(&mut self, id: &str, sent: Option<&str>, whole: Option<i64>) -> Result<Option<String>> {
        let d = self.carried_draft(id)?;
        let went = d.as_ref().filter(|d| whole == Some(d.revision)).map(Went::of).transpose()?;
        let kept = if went.is_some() { None } else { d.map(|d| self.own_words(&d, sent)).transpose()?.flatten() };
        let old = self.sent_draft(id, sent)?;
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM compose_draft WHERE id=?1", [id])?;
        tx.execute("DELETE FROM draft_continues WHERE id=?1", [id])?;
        tx.execute("UPDATE draft_remote SET state='sent',other=?2,reason=?3 WHERE id=?1", params![id, sent, went])?;
        if let Some(d) = &kept {
            crate::submission::put_kept(&tx, d)?;
        }
        tx.commit()?;
        if let Some((a, old)) = old {
            self.ingest_target(&a, vec![inbox_source::Change::RemoveEntry(old)])?;
        }
        Ok(kept.map(|d| d.id))
    }
    /// The account's draft of one that was sent from elsewhere, still listed here until the next look
    /// for mail. Not where it is the sent message itself, as on Gmail.
    pub(crate) fn sent_draft(&self, id: &str, sent: Option<&str>) -> Result<Option<(String, String)>> {
        let Some(sent) = sent else { return Ok(None) };
        Ok(self.db.query_row("SELECT a,entry FROM draft_continues WHERE id=?1 AND entry!=?2", [id, sent], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }
    /// A draft that was sent from elsewhere, as a new one, if it holds what the account never had:
    /// written here after its last save there, or since the other program's draft was opened.
    pub(crate) fn own_words(&self, d: &inbox_mail::Draft, sent: Option<&str>) -> Result<Option<inbox_mail::Draft>> {
        // (A draft is saved once more as it is sent, changed or not, so its revision tells little.)
        if let Some(sent) = sent
            && self.says_the_same(&d.account, sent, d)?
        {
            return Ok(None);
        }
        let saved: Option<i64> = self.db.query_row("SELECT saved_rev FROM draft_remote WHERE id=?1 AND saved_ms IS NOT NULL", [&d.id], |r| r.get(0)).optional()?;
        let own = match (saved, self.continued_entry(&d.id)?) {
            (Some(rev), _) => d.revision > rev,
            (None, None) => true,
            (None, Some(entry)) => match self.provider_draft(&d.account, &entry) {
                Ok(p) => {
                    let mut was = p.fields;
                    inbox_mail::normalize_recipients(&mut was);
                    let files = self.part_facts(&d.account, &entry)?.iter().filter(|(_, f)| !f.inline).count();
                    was != d.fields || !d.quote.is_empty() || files != d.attachments.len()
                }
                // (Taken from here by a look for new mail meanwhile.)
                Err(_) => d.revision > 1,
            },
        };
        // A new message's words are a new message of their own: in the conversation of the one that was
        // sent they'd have no place on the page, and Send would still send them.
        let thread = d.thread.clone().filter(|_| d.mode != inbox_mail::Mode::New);
        Ok(own.then(|| inbox_mail::Draft { id: inbox_mail::new_id(), thread, went: Some(sent.unwrap_or_default().to_owned()), ..d.clone() }))
    }
    /// `id` is made again after it was gone: what is known of its copy on the account was the old one's, and
    /// would pass for a save of this one.
    pub fn forget_remote(&self, id: &str) -> Result<()> {
        self.db.execute("DELETE FROM draft_remote WHERE id=?1", [id])?;
        self.db.execute("DELETE FROM draft_continues WHERE id=?1", [id])?;
        Ok(())
    }
    /// The sent message `id` went out as from elsewhere, if it has all the words of `d` and goes to the same
    /// people; with its files, for whoever knows which `d` was to have.
    pub fn went_whole(&self, id: &str, d: &inbox_mail::Draft) -> Result<Option<(String, Vec<inbox_mail::DraftAttachment>)>> {
        let Some(row) = self.draft_remote(id)?.filter(|r| r.state == "sent") else { return Ok(None) };
        // The message was compared when it was found: it has what the draft said then.
        if let Some(went) = row.reason.as_deref().and_then(|r| serde_json::from_str::<Went>(r).ok())
            && went.says == Went::says(d)
        {
            let file = |name: String| inbox_mail::DraftAttachment { id: String::new(), name, mime: String::new(), size: 0, blob: String::new(), sha256: String::new(), taken_ms: 0, state: inbox_mail::AttachState::Ready, source: None };
            return Ok(Some((row.other.unwrap_or_default(), went.files.into_iter().map(file).collect())));
        }
        let Some(sent) = row.other else { return Ok(None) };
        if !self.same_words(&d.account, &sent, d)? {
            return Ok(None);
        }
        let file = |(id, p): (String, crate::attach::PartFacts)| inbox_mail::DraftAttachment { id, name: p.name, mime: p.mime, size: p.bytes, blob: String::new(), sha256: String::new(), taken_ms: 0, state: inbox_mail::AttachState::Ready, source: None };
        let files = self.part_facts(&d.account, &sent)?.into_iter().filter(|(_, p)| !p.inline).map(file).collect();
        Ok(Some((sent, files)))
    }
    /// Whether a message has all that a draft has. No, while its text isn't here.
    fn says_the_same(&self, a: &str, entry: &str, d: &inbox_mail::Draft) -> Result<bool> {
        Ok(self.same_words(a, entry, d)? && self.part_facts(a, entry)?.iter().filter(|(_, p)| !p.inline).count() == d.attachments.len())
    }
    /// The same without its files.
    fn same_words(&self, a: &str, entry: &str, d: &inbox_mail::Draft) -> Result<bool> {
        let text: Option<String> = self.db.query_row("SELECT readable FROM parts WHERE a=?1 AND entry=?2 AND readable IS NOT NULL ORDER BY mime='text/plain' DESC LIMIT 1", [a, entry], |r| r.get(0)).optional()?;
        let Some((subject, ..)) = crate::submission::entry_look(&self.db, a, entry)? else { return Ok(false) };
        let words = |t: &str| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        if text.is_none_or(|t| words(&t) != words(&d.fields.body)) || subject.trim() != d.fields.subject.trim() {
            return Ok(false);
        }
        let mut to = self.db.prepare("SELECT lower(endpoint) FROM recipients WHERE a=?1 AND entry=?2 AND role IN ('to','cc','bcc') AND endpoint IS NOT NULL")?.query_map([a, entry], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        let f = &d.fields;
        // (The sent copy may not say who was in Bcc.)
        let bcc = f.bcc.iter().filter_map(|t| inbox_mail::email_of(t)).filter(|t| !to.contains(t)).collect::<Vec<_>>();
        let mut mine: Vec<String> = [&f.to, &f.cc, &f.bcc].into_iter().flatten().filter_map(|t| inbox_mail::email_of(t)).collect();
        to.extend(bcc);
        to.sort();
        mine.sort();
        Ok(to == mine)
    }
}
