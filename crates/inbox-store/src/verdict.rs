//! OpenCode's verdicts on new mail, and the connection that asks for them: the table the
//! projection reads as one more evidence (filing.rs), the rule that turns an answer into a
//! bundle, and the messages still to read. Off until the person connects; nothing here reaches
//! the network (worker/opencode.rs asks).
use crate::{Error, Result, Store};
use inbox_source::Signals;
use rusqlite::{OptionalExtension, Transaction, params};

/// What one message was read as: the two answers as probabilities (0 to 1), and the model that
/// gave them.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub important: f64,
    pub kind: String,
    pub confidence: f64,
    pub model: String,
    pub at_ms: i64,
}
/// The confidence a kind must reach to decide, and the probability "important" must reach on its
/// own. The rule's numbers live here alone.
pub const KIND_CONFIDENCE: f64 = 0.6;
pub const IMPORTANT_PROBABILITY: f64 = 0.7;
/// The rule: "People" when the message is important, "Promotions" when it is marketing or a
/// pitch, and None when today's rules stand. A verdict may only move mail between Important and
/// Other: filing.rs still keeps the conversation of a message the person wrote in, or whose
/// sender wrote back, where it is.
pub fn decides(important: f64, kind: &str, confidence: f64) -> Option<&'static str> {
    if matches!(kind, "person" | "action") && confidence >= KIND_CONFIDENCE {
        return Some("People");
    }
    if important >= IMPORTANT_PROBABILITY {
        return Some("People");
    }
    if matches!(kind, "marketing" | "pitch") && confidence >= KIND_CONFIDENCE {
        return Some("Promotions");
    }
    None
}
/// One message to read: what goes to the model and where its verdict goes.
#[derive(Clone, Debug)]
pub struct Letter {
    pub account: String,
    pub entry: String,
    pub conversation: String,
    pub from_name: String,
    pub from_address: String,
    pub subject: String,
    /// It was addressed to one of the account's own addresses (not to a list or another).
    pub direct: bool,
    /// It carries List-Unsubscribe.
    pub unsubscribe: bool,
    /// The start of its text (never fetched for this: what is cached, or nothing).
    pub text: String,
}
/// How this Mac's connection to an OpenCode server stands between runs. The password is not
/// here: this Mac's own is read from OpenCode's registration again at every connect, and a
/// remote one is the credential store's.
#[derive(Clone, Debug, Default)]
pub struct Link {
    /// Sorting new mail now.
    pub on: bool,
    /// The server's address, when it isn't this Mac's own (typed in Settings).
    pub address: Option<String>,
    /// The model in use, "provider\tid\tname".
    pub model: Option<String>,
    /// The models the server last offered, one "provider\tid\tname" a line.
    pub models: String,
    /// The free tier is spent until this UTC ms (the server's Retry-After).
    pub until_ms: Option<i64>,
    /// When this connection began: mail that arrived before it is never read.
    pub at_ms: Option<i64>,
}
/// The bundle OpenCode's reading of a conversation gives it, and why; None when there is no
/// verdict for it, or the rule leaves the message where it is. Read by filing.rs when it files a
/// conversation, so a verdict is one more evidence and a new list shows what it says.
pub(crate) fn bundle(
    tx: &Transaction<'_>,
    a: &str,
    conversation: &str,
) -> Result<Option<(&'static str, String)>> {
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='mail_verdict')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(None);
    }
    let row: Option<(f64, String, f64)> = tx
        .query_row(
            "SELECT v.important,v.kind,v.confidence FROM mail_verdict v JOIN entries e ON (e.a,e.id)=(v.a,v.entry) WHERE v.a=?1 AND e.conversation=?2 AND NOT EXISTS(SELECT 1 FROM mail_verdict_held h WHERE h.a=v.a AND h.entry=v.entry) ORDER BY e.date_ms DESC,e.id DESC LIMIT 1",
            params![a, conversation],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row.and_then(|(important, kind, confidence)| {
        decides(important, &kind, confidence).map(|b| (b, format!("OpenCode read it as {kind}")))
    }))
}
impl Store {
    pub(crate) fn init_verdicts(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS mail_verdict(a TEXT NOT NULL,entry TEXT NOT NULL,important REAL NOT NULL,kind TEXT NOT NULL,confidence REAL NOT NULL,model TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,entry)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS mail_verdict_held(a TEXT NOT NULL,entry TEXT NOT NULL,PRIMARY KEY(a,entry)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS opencode(singleton INTEGER PRIMARY KEY CHECK(singleton=1),active INTEGER NOT NULL DEFAULT 0,address TEXT,model TEXT,models TEXT NOT NULL DEFAULT '',until_ms INTEGER,at_ms INTEGER);",
        )?;
        Ok(())
    }
    /// Keep one message's verdict. `applied`: file its conversation again now (new mail answered
    /// within the wait, before its first list). Otherwise it is held, and the row the person can see
    /// does not move: `apply_held` files it once its conversation is outside every visible scope.
    pub fn keep_verdict(&mut self, a: &str, entry: &str, v: &Verdict, applied: bool) -> Result<()> {
        let tx = self.db.transaction()?;
        let conversation = tx
            .query_row(
                "SELECT conversation FROM entries WHERE a=?1 AND id=?2",
                params![a, entry],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .ok_or(Error::Invalid("no such message"))?;
        tx.execute(
            "INSERT INTO mail_verdict VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(a,entry) DO UPDATE SET important=excluded.important,kind=excluded.kind,confidence=excluded.confidence,model=excluded.model,at_ms=excluded.at_ms",
            params![a, entry, v.important, v.kind, v.confidence, v.model, v.at_ms],
        )?;
        if applied {
            tx.execute(
                "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                params![a, conversation],
            )?;
            tx.execute(
                "DELETE FROM mail_verdict_held WHERE a=?1 AND entry=?2",
                params![a, entry],
            )?;
            if self.indexed {
                Self::publish(&tx, true)?;
            }
        } else {
            tx.execute(
                "INSERT OR IGNORE INTO mail_verdict_held VALUES(?1,?2)",
                params![a, entry],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    /// File the conversations of the held verdicts that are in none of these visible scopes
    /// (account, scope): what the person can't be looking at. With no visible scope known, nothing
    /// is filed (it can't be shown to be off screen). Returns the (account, conversation) pairs
    /// now filed.
    pub fn apply_held(&mut self, visible: &[(String, String)]) -> Result<Vec<(String, String)>> {
        if visible.is_empty() {
            return Ok(Vec::new());
        }
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='scope_slot')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(Vec::new());
        }
        let held: Vec<(String, String, String)> = self
            .db
            .prepare("SELECT h.a,h.entry,e.conversation FROM mail_verdict_held h JOIN entries e ON (e.a,e.id)=(h.a,h.entry) ORDER BY h.a,h.entry")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut due = Vec::new();
        for (a, entry, conversation) in held {
            let mut shown = false;
            for scope in visible
                .iter()
                .filter(|(account, _)| *account == a)
                .map(|(_, scope)| scope)
            {
                shown = self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM scope_slot WHERE scope=?1 AND a=?2 AND id=?3)",
                    params![scope, &a, &conversation],
                    |r| r.get::<_, bool>(0),
                )?;
                if shown {
                    break;
                }
            }
            if !shown {
                due.push((a, entry, conversation));
            }
        }
        if due.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.db.transaction()?;
        for (a, entry, conversation) in &due {
            tx.execute(
                "DELETE FROM mail_verdict_held WHERE a=?1 AND entry=?2",
                params![a, entry],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                params![a, conversation],
            )?;
        }
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(due.into_iter().map(|(a, _, c)| (a, c)).collect())
    }
    /// Whether this message's verdict is kept but not filed yet (its row was on screen).
    pub fn verdict_held(&self, a: &str, entry: &str) -> Result<bool> {
        Ok(self
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM mail_verdict_held WHERE a=?1 AND entry=?2)",
                params![a, entry],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false))
    }
    /// Disconnect: every verdict goes, and every conversation it moved is filed again by today's
    /// rules.
    pub fn forget_verdicts(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO projection_dirty(a,id) SELECT v.a,e.conversation FROM mail_verdict v JOIN entries e ON (e.a,e.id)=(v.a,v.entry)",
            [],
        )?;
        tx.execute("DELETE FROM mail_verdict", [])?;
        tx.execute("DELETE FROM mail_verdict_held", [])?;
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn verdict_of(&self, a: &str, entry: &str) -> Result<Option<Verdict>> {
        Ok(self
            .db
            .query_row(
                "SELECT important,kind,confidence,model,at_ms FROM mail_verdict WHERE a=?1 AND entry=?2",
                params![a, entry],
                |r| {
                    Ok(Verdict {
                        important: r.get(0)?,
                        kind: r.get(1)?,
                        confidence: r.get(2)?,
                        model: r.get(3)?,
                        at_ms: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }
    /// New mail still to read: messages that arrived after the connection began, in an inbox, not
    /// in Spam, Trash, Sent or a draft, from someone the person hasn't written in it with, with
    /// text here already (never fetched for this), newest first.
    pub fn to_verdict(&self, after_ms: i64, limit: usize) -> Result<Vec<Letter>> {
        let rule = |e: &str| Ok::<_, crate::Error>(format!("NOT {} AND NOT {}", crate::projection::unsent(&self.db, e)?, crate::projection::put_away(&self.db, e)?));
        let mut st = self.db.prepare(&format!(
            "SELECT e.a,e.id,e.conversation,coalesce(e.author,''),coalesce(e.endpoint,''),
       coalesce((SELECT h.subject FROM compose_headers h WHERE (h.a,h.entry)=(e.a,e.id)),c.title),
       EXISTS(SELECT 1 FROM recipients r WHERE (r.a,r.entry)=(e.a,e.id) AND r.role='to' AND r.endpoint IS NOT NULL AND lower(r.endpoint) IN
         (SELECT lower(endpoint) FROM accounts WHERE id=e.a AND endpoint IS NOT NULL UNION SELECT lower(address) FROM send_as WHERE a=e.a UNION SELECT lower(address) FROM account_address WHERE a=e.a AND confirmed)),
       coalesce((SELECT s.bits FROM mail_signals s WHERE (s.a,s.entry)=(e.a,e.id)),0),
       coalesce((SELECT substr(p.readable,1,2000) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL AND p.readable IS NOT NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1),'')
     FROM arrival v JOIN entries e ON (e.a,e.id)=(v.a,v.entry) JOIN conversations c ON c.a=e.a AND c.id=e.conversation JOIN accounts ac ON ac.id=e.a
     WHERE v.at_ms>=?1 AND c.last_ms>=?3 AND ac.kind IN ('google','imap')
       AND NOT EXISTS(SELECT 1 FROM mail_verdict d WHERE (d.a,d.entry)=(e.a,e.id))
       AND EXISTS(SELECT 1 FROM memberships m CROSS JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='inbox')
       AND NOT EXISTS(SELECT 1 FROM memberships m CROSS JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='sent')
       AND {}
       AND NOT EXISTS(SELECT 1 FROM entries o WHERE o.a=e.a AND o.conversation=e.conversation AND {} AND o.endpoint IS NOT NULL AND lower(o.endpoint) IN
         (SELECT lower(endpoint) FROM accounts WHERE id=e.a AND endpoint IS NOT NULL UNION SELECT lower(address) FROM send_as WHERE a=e.a UNION SELECT lower(address) FROM account_address WHERE a=e.a AND confirmed))
       AND NOT EXISTS(SELECT 1 FROM correspondent x WHERE x.a=e.a AND x.address=lower(e.endpoint) AND x.written)
       AND EXISTS(SELECT 1 FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL AND p.readable IS NOT NULL AND trim(p.readable)<>'')
     ORDER BY e.date_ms DESC,v.seq DESC LIMIT ?2",
            rule("e")?,
            rule("o")?
        ))?;
        let rows = st
            .query_map(params![after_ms, limit as i64, crate::projection::inbox_cutoff(inbox_api::LocalClock::now().now_ms)], |r| {
                let bits: i64 = r.get(7)?;
                Ok(Letter {
                    account: r.get(0)?,
                    entry: r.get(1)?,
                    conversation: r.get(2)?,
                    from_name: r.get(3)?,
                    from_address: r.get(4)?,
                    subject: r.get(5)?,
                    direct: r.get(6)?,
                    unsubscribe: Signals::from_bits(bits).unsubscribe,
                    text: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter(|l| !l.text.trim().is_empty())
            .collect())
    }
    /// How the connection stood when it was last changed.
    pub fn opencode(&self) -> Result<Link> {
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='opencode')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(Link::default());
        }
        Ok(self
            .db
            .query_row(
                "SELECT active,address,model,models,until_ms,at_ms FROM opencode WHERE singleton=1",
                [],
                |r| {
                    Ok(Link {
                        on: r.get(0)?,
                        address: r.get(1)?,
                        model: r.get(2)?,
                        models: r.get(3)?,
                        until_ms: r.get(4)?,
                        at_ms: r.get(5)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }
    pub fn save_opencode(&self, l: &Link) -> Result<()> {
        self.db.execute(
            "INSERT INTO opencode VALUES(1,?1,?2,?3,?4,?5,?6) ON CONFLICT(singleton) DO UPDATE SET active=excluded.active,address=excluded.address,model=excluded.model,models=excluded.models,until_ms=excluded.until_ms,at_ms=excluded.at_ms",
            params![l.on, l.address, l.model, l.models, l.until_ms, l.at_ms],
        )?;
        Ok(())
    }
}
