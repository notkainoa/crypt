//! Durable answers to a client's most recent intents. A recorded intent without an answer may
//! have run before a crash; treating it as new would repeat the side effect.
use crate::{Error, Result, Store};
use rusqlite::{OptionalExtension, params};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    New,
    Done(String),
    Begun,
}

pub fn encode(answer: &std::result::Result<inbox_api::Answer, inbox_api::Fault>) -> Result<String> {
    serde_json::to_string(answer).map_err(|_| Error::Invalid("request answer"))
}
pub fn decode(answer: &str) -> Result<std::result::Result<inbox_api::Answer, inbox_api::Fault>> {
    serde_json::from_str(answer).map_err(|_| Error::Invalid("stored request answer"))
}
impl Error {
    /// Whether this error is a missing row (`QueryReturnedNoRows`).
    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::Sql(rusqlite::Error::QueryReturnedNoRows))
    }
}

impl Store {
    pub fn request_begin(&self, who: &str, key: &str, now: i64) -> Result<Seen> {
        if who.is_empty() || key.is_empty() || key.len() > 256 {
            return Err(Error::Invalid("request key"));
        }
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM request_done WHERE at_ms<=?1",
            [now.saturating_sub(86_400_000)],
        )?;
        let previous = tx
            .query_row(
                "SELECT answer FROM request_done WHERE who=?1 AND key=?2",
                [who, key],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?;
        let seen = match previous {
            Some(Some(answer)) => Seen::Done(answer),
            Some(None) => Seen::Begun,
            None => {
                tx.execute(
                    "INSERT INTO request_done(who,key,at_ms) VALUES(?1,?2,?3)",
                    params![who, key, now],
                )?;
                Seen::New
            }
        };
        tx.commit()?;
        Ok(seen)
    }
    pub fn request_end(&self, who: &str, key: &str, answer: &str) -> Result<()> {
        if self.db.execute(
            "UPDATE request_done SET answer=?3 WHERE who=?1 AND key=?2 AND answer IS NULL",
            [who, key, answer],
        )? != 1
        {
            return Err(Error::Invalid("request already ended or expired"));
        }
        Ok(())
    }
}

impl Store {
    /// Load by portable id without treating a damaged row or failed read as an absent draft.
    pub fn carried_draft(&self, id: &str) -> Result<Option<inbox_mail::Draft>> {
        match self.draft(id) {
            Ok(d) => Ok(Some(d)),
            Err(Error::Sql(rusqlite::Error::QueryReturnedNoRows)) => Ok(None),
            Err(e) => Err(e),
        }
    }
    /// Whether a missing draft is currently held (undo window) or scheduled to send later.
    pub fn draft_sending(&self, id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM submission WHERE state IN ('held','scheduled') AND json_extract(draft,'$.id')=?1)",
            [id],
            |r| r.get(0),
        )?)
    }
    /// Whether this draft has gone out: a submission holds it and is waiting to go, on its way,
    /// sent, relayed, or refused as sent elsewhere or maybe sent (its draft not put back); or the
    /// account no longer has it a draft (draft_remote says it was sent elsewhere). A send taken
    /// back, or refused with its draft put back, is not: its draft is in Drafts again.
    pub fn draft_gone_out(&self, id: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM submission WHERE (state IN ('held','scheduled','submitting','uncertain','unconfirmed','accepted','relayed') OR (state='rejected' AND instr(coalesce(failure,''),'SentElsewhere')>0)) AND json_extract(draft,'$.id')=?1) OR EXISTS(SELECT 1 FROM draft_remote WHERE id=?1 AND state='sent')",
            [id],
            |r| r.get(0),
        )?)
    }
    /// The revision in the JSON and the SQL compare-and-set are always the same. A newer
    /// local version wins, including attachments added on this server.
    pub fn put_carried_draft(&self, d: &inbox_mail::Draft) -> Result<inbox_mail::Draft> {
        let data = serde_json::to_string(d).map_err(|_| Error::Invalid("draft data"))?;
        let tx = self.db.unchecked_transaction()?;
        // An UPSERT's DO UPDATE overrides the draft_saved trigger's OR REPLACE.
        // An ordinary update lets that trigger advance the saved timestamp.
        tx.execute(
            "UPDATE compose_draft SET revision=?3,data=?4 WHERE id=?1 AND a=?2 AND revision<=?3",
            params![d.id, d.account, d.revision, data],
        )?;
        tx.execute(
            "INSERT INTO compose_draft(id,a,revision,data) SELECT ?1,?2,?3,?4
             WHERE NOT EXISTS(SELECT 1 FROM compose_draft WHERE id=?1)",
            params![d.id, d.account, d.revision, data],
        )?;
        let stored = self.draft(&d.id)?;
        if stored.account != d.account {
            return Err(Error::Invalid("draft account"));
        }
        tx.commit()?;
        Ok(stored)
    }
}

#[cfg(test)]
mod draft_gone_tests {
    use super::*;

    #[test]
    fn draft_sending_and_gone_out_distinguish_states_past_130_newer_sends() {
        let dir = std::env::temp_dir().join(format!(
            "aplos-draft-gone-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::create(&dir, None, true).unwrap();
        store.init_credentials().unwrap();
        store.init_google().unwrap();
        store.init_submissions().unwrap();
        store.db.execute(
            "INSERT INTO accounts VALUES('a','A','imap','A','a@example.test',180,'folders',0)",
            [],
        ).unwrap();

        let insert_sub = |mid: &str, draft_id: &str, state: &str, failure: Option<&str>| {
            let draft_json = format!(r#"{{"id":"{draft_id}"}}"#);
            store.db.execute(
                "INSERT INTO submission(a,state,due,mid,draft,raw,envelope,sender,name,reply,failure) VALUES('a',?1,1000,?2,?3,X'00','[]','a@example.test','A',0,?4)",
                params![state, mid, draft_json, failure],
            ).unwrap();
        };

        // 1. Held and scheduled are `draft_sending == true`.
        insert_sub("<held@t>", "d-held", "held", None);
        assert!(store.draft_sending("d-held").unwrap());
        assert!(store.draft_gone_out("d-held").unwrap());

        insert_sub("<sched@t>", "d-sched", "scheduled", None);
        assert!(store.draft_sending("d-sched").unwrap());
        assert!(store.draft_gone_out("d-sched").unwrap());

        // 2. Canceled and ordinary rejected sends are neither sending nor gone out.
        insert_sub("<canc@t>", "d-canc", "canceled", None);
        assert!(!store.draft_sending("d-canc").unwrap());
        assert!(!store.draft_gone_out("d-canc").unwrap());

        insert_sub("<rej@t>", "d-rej", "rejected", Some(r#"{"ServerSaidNo":{"code":550,"text":"no"}}"#));
        assert!(!store.draft_sending("d-rej").unwrap());
        assert!(!store.draft_gone_out("d-rej").unwrap());

        // 3. Rejected as SentElsewhere / MaybeSentElsewhere IS gone out (not sending).
        insert_sub("<se@t>", "d-se", "rejected", Some(r#"{"SentElsewhere":{"entry":null,"kept":null}}"#));
        assert!(!store.draft_sending("d-se").unwrap());
        assert!(store.draft_gone_out("d-se").unwrap());

        // 4. Accepted draft pushed past 130 newer sends (beyond ListOutgoing's 128-row window):
        //    `draft_gone_out` still finds it directly by draft id.
        insert_sub("<old@t>", "d-old", "accepted", None);
        for i in 0..130 {
            insert_sub(&format!("<newer-{i}@t>"), &format!("d-newer-{i}"), "accepted", None);
        }
        assert!(!store.draft_sending("d-old").unwrap());
        assert!(store.draft_gone_out("d-old").unwrap());
        assert!(!store.draft_gone_out("d-discarded").unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
