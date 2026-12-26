//! Provider drafts continued here: the local draft that stands in for one, and removing the
//! provider's copy once that draft is sent (after the provider accepts it) or discarded (after
//! the undo window).
use crate::{Error, Result, Store};
use inbox_mail::Fields;
use inbox_source as s;
use rusqlite::{OptionalExtension, params};

/// What a provider draft holds, to start a local draft from.
pub struct ProviderDraft {
    pub fields: Fields,
    /// The conversation it belongs to (a new message's own, a reply's answered one).
    pub thread: Option<String>,
    /// Its References chain (the last is the message it replies to).
    pub refs: Vec<String>,
    /// The address it was written from (its From), when it says one.
    pub from: Option<String>,
}
impl Store {
    /// The local draft already continuing this provider draft, if any.
    pub fn continuation(&self, a: &str, entry: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT c.id FROM draft_continues c WHERE c.a=?1 AND c.entry=?2 AND (EXISTS(SELECT 1 FROM compose_draft d WHERE d.id=c.id) OR EXISTS(SELECT 1 FROM discarded_draft d WHERE d.id=c.id))",
                params![a, entry],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub fn provider_draft(&self, a: &str, entry: &str) -> Result<ProviderDraft> {
        let row: Option<(String, String, Option<String>)> = self
            .db
            .query_row(
                "SELECT e.conversation,c.title,e.endpoint FROM entries e JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation) WHERE e.a=?1 AND e.id=?2 AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='drafts')",
                [a, entry],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (conversation, title, from) = row.ok_or(Error::Invalid("not a provider draft"))?;
        // A draft kept here only as its start isn't continued: the next save would put the start in
        // place of the whole one on the server. It opens as its conversation, and says it's cut.
        if self.has_table("part_cut")? && self.text_cut(a, entry)?.is_some() {
            return Err(Error::Invalid("draft kept in part"));
        }
        let text: Option<String> = self
            .db
            .query_row(
                "SELECT readable FROM parts WHERE a=?1 AND entry=?2 AND readable IS NOT NULL ORDER BY mime='text/plain' DESC LIMIT 1",
                [a, entry],
                |r| r.get(0),
            )
            .optional()?;
        // Text parts, or Gmail's metadata-only placeholder (message/rfc822 standing for the whole
        // message, parts unknown yet): either way the text must be fetched first.
        let unfetched: i64 = self.db.query_row(
            "SELECT count(*) FROM parts WHERE a=?1 AND entry=?2 AND (mime IN ('text/plain','text/html') OR (mime='message/rfc822' AND filename IS NULL))",
            [a, entry],
            |r| r.get(0),
        )?;
        let body = match text {
            Some(t) if t == s::html::UNREADABLE_TEXT => return Err(Error::Invalid("draft text unreadable")),
            Some(t) => t,
            None if unfetched == 0 => String::new(),
            None => return Err(Error::Invalid("hydrate original first")),
        };
        let headers: Option<(String, String, Option<String>)> = self
            .db
            .query_row("SELECT refs,subject,bcc FROM compose_headers WHERE a=?1 AND entry=?2", [a, entry], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        let (refs, subject, bcc) = match headers {
            Some((r, s, b)) => (
                serde_json::from_str::<Vec<String>>(&r).unwrap_or_default(),
                s,
                b.and_then(|b| serde_json::from_str::<Vec<String>>(&b).ok()).unwrap_or_default(),
            ),
            None => (vec![], title, vec![]),
        };
        let addr = |role: &str| -> Result<Vec<String>> {
            Ok(self
                .db
                .prepare("SELECT name,endpoint FROM recipients WHERE a=?1 AND entry=?2 AND role=?3 AND endpoint IS NOT NULL ORDER BY ordinal")?
                .query_map(params![a, entry, role], |r| {
                    let (n, e): (String, String) = (r.get(0)?, r.get(1)?);
                    Ok(if n.is_empty() || n == e { e } else { format!("{} <{e}>", n.replace(['"', '<', '>'], "")) })
                })?
                .collect::<rusqlite::Result<_>>()?)
        };
        Ok(ProviderDraft {
            fields: Fields { to: addr("to")?, cc: addr("cc")?, bcc, subject, body },
            thread: Some(conversation),
            refs,
            from: from.map(|f| f.trim().to_string()).filter(|f| !f.is_empty()),
        })
    }
    pub fn link_continuation(&self, id: &str, a: &str, entry: &str) -> Result<()> {
        // Round 11: how the provider draft looks now, kept: a sync may remove it (sent from the
        // phone) before this draft is saved or sent, and both check it against Sent.
        let look = crate::submission::entry_look(&self.db, a, entry)?.map(|l| crate::submission::json(&l)).transpose()?;
        self.db.execute("INSERT INTO draft_continues(id,a,entry,look) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET a=excluded.a,entry=excluded.entry,look=excluded.look", params![id, a, entry, look])?;
        Ok(())
    }
    /// The look of the provider draft a draft continues, as recorded when it was continued.
    pub fn continued_look(&self, id: &str) -> Result<Option<inbox_source::SentLook>> {
        let v: Option<String> = self.db.query_row("SELECT look FROM draft_continues WHERE id=?1", [id], |r| r.get(0)).optional()?.flatten();
        Ok(v.and_then(|v| serde_json::from_str::<crate::submission::CopyLook>(&v).ok()).map(|l| inbox_source::SentLook { subject: l.0, to: l.1, after_ms: l.2 }))
    }
    /// Its Message-ID, if the provider draft carried one.
    pub fn continued_mid(&self, id: &str) -> Result<Option<String>> {
        let v: Option<String> = self.db.query_row("SELECT look FROM draft_continues WHERE id=?1", [id], |r| r.get(0)).optional()?.flatten();
        Ok(v.and_then(|v| serde_json::from_str::<crate::submission::CopyLook>(&v).ok()).and_then(|l| l.3))
    }
    /// Provider drafts whose copy can go now: discarded past the undo window, or sent and
    /// accepted by the provider.
    pub fn draft_cleanup_due(&self, a: &str, now: i64) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare(
                "SELECT entry FROM draft_cleanup c WHERE a=?1 AND (after_op IS NULL AND (due<=?2 OR due>?2+10000) AND NOT EXISTS(SELECT 1 FROM compose_draft d JOIN draft_continues k ON k.id=d.id WHERE k.a=c.a AND k.entry=c.entry)
                   OR EXISTS(SELECT 1 FROM submission u WHERE u.id=c.after_op AND u.state='accepted')) ORDER BY entry LIMIT 50",
            )?
            .query_map(params![a, now], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// The earliest time a queued removal falls due, to wake for it.
    pub fn draft_cleanup_next(&self, a: &str) -> Result<Option<i64>> {
        // Sent drafts go when the send is accepted (finish of delivery calls the cleanup).
        Ok(self.db.query_row("SELECT min(due) FROM draft_cleanup WHERE a=?1 AND after_op IS NULL", [a], |r| r.get(0))?)
    }
    /// Removals that are due but cannot run yet (writes off, offline): look again in 9 s rather
    /// than waking at once (under the 10 s window, so the clock-jump rule does not fire).
    pub fn draft_cleanup_defer(&self, a: &str) -> Result<()> {
        let now: i64 = self.db.query_row("SELECT CAST(unixepoch('subsec')*1000 AS INTEGER)", [], |r| r.get(0))?;
        self.db.execute("UPDATE draft_cleanup SET due=?2 WHERE a=?1 AND after_op IS NULL AND due<=?2", params![a, now + 9_000])?;
        Ok(())
    }
    /// The provider's copy is gone: drop the local row with it.
    pub fn finish_draft_cleanup(&mut self, a: &str, entry: &str) -> Result<()> {
        self.ingest_target(a, vec![s::Change::RemoveEntry(entry.to_owned())])?;
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM draft_cleanup WHERE a=?1 AND entry=?2", [a, entry])?;
        tx.execute("DELETE FROM draft_continues WHERE a=?1 AND entry=?2", [a, entry])?;
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_draft_refuses_unreadable_fallback_text() {
        let dir = std::env::temp_dir().join(format!("aplos-continued-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let store = Store::create(&dir, None, true).expect("store");
        store.init_credentials().expect("creds");
        store.init_google().expect("google");
        store.init_outbox().expect("outbox");
        store.init_submissions().expect("submissions");
        store.init_attachments().expect("attachments");
        store.db.execute("INSERT INTO accounts VALUES('a','A','imap','Me','me@example.test',180,'folders',0)", []).expect("account");
        store.db.execute("INSERT INTO collections(a,id,name,role) VALUES('a','d','Drafts','drafts')", []).expect("box");
        store.db.execute("INSERT INTO conversations(a,id,title,last_ms,category,team) VALUES('a','c1','Draft',1,'People',0)", []).expect("conv");
        store.db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES('a','e1','c1','Me','me@example.test',1,'',0,0)", []).expect("entry");
        store.db.execute("INSERT INTO memberships(a,entry,box) VALUES('a','e1','d')", []).expect("member");
        store.db.execute("INSERT INTO parts(a,entry,id,mime,size,downloadable,readable) VALUES('a','e1','1','text/html',10,1,?1)", [s::html::UNREADABLE_TEXT]).expect("part");

        let err = store.provider_draft("a", "e1").err().expect("must refuse unreadable draft");
        assert!(matches!(err, Error::Invalid("draft text unreadable")), "got {err:?}");

        store.db.execute("UPDATE parts SET readable='Real draft words' WHERE a='a' AND entry='e1'", []).expect("update");
        let ok = store.provider_draft("a", "e1").expect("normal draft opens");
        assert_eq!(ok.fields.body, "Real draft words");

        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
