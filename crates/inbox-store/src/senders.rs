//! Cleanup and the screener: the inbox grouped by who sent it, and the person's choices about
//! senders.
use crate::{Result, Store};
use inbox_api::{SenderChoiceKind, SenderGroup};
use rusqlite::OptionalExtension;
use std::collections::{BTreeSet, HashMap, HashSet};

/// One sender's inbox conversations in an account, while they are gathered.
struct Group {
    account: String,
    sender: String,
    /// The names on their mail, newest first.
    names: Vec<String>,
    subject: String,
    latest_ms: i64,
    unread: u32,
    /// (conversation, its newest message from them), newest first.
    conversations: Vec<(String, String)>,
}

impl Store {
    pub fn init_senders(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS sender_choice(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,sender TEXT NOT NULL,choice TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,sender)) WITHOUT ROWID")?;
        Ok(())
    }
    /// Cleanup's groups: every sender's inbox conversations, the most conversations first, at
    /// most `limit`, with the newest message of theirs that can be unsubscribed from. The
    /// conversations in `keep` are left out: nothing done to all of a sender's mail is done to them.
    pub fn sender_groups(&self, limit: usize, keep: &HashSet<(String, String)>) -> Result<Vec<SenderGroup>> {
        let accounts: Vec<String> = self
            .db
            .prepare("SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic') ORDER BY rowid")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut own = BTreeSet::new();
        for a in &accounts {
            for address in self.own_addresses(a)? {
                let address = address.trim().to_ascii_lowercase();
                if !address.is_empty() {
                    own.insert(address);
                }
            }
        }
        // The senders the person keeps out of Cleanup, by account (none in a profile this build
        // hasn't written to yet).
        let mut kept: HashMap<String, HashSet<String>> = HashMap::new();
        let made: bool = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='sender_choice')")?.query_row([], |r| r.get(0))?;
        for (a, sender) in if made {
            self.db
                .prepare("SELECT a,sender FROM sender_choice WHERE choice='keep'")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            vec![]
        }
        {
            kept.entry(a).or_default().insert(sender);
        }
        // The person's addresses are left out in SQL: one placeholder each, none when there are
        // none (NOT IN () is not SQL).
        let not_own = if own.is_empty() {
            String::new()
        } else {
            format!(
                " AND lower(trim(e2.endpoint)) NOT IN ({})",
                (2..=own.len() + 1).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",")
            )
        };
        // One query per account: each inbox conversation and the message that says who it is
        // from, the newest not written by the person.
        let sql = format!(
            "SELECT x.id,x.u,x.date,e.id,lower(trim(e.endpoint)),e.author,c.title
            FROM scope_slot x JOIN conversations c ON (c.a,c.id)=(x.a,x.id)
            JOIN entries e ON e.row_id=(SELECT e2.row_id FROM entries e2 WHERE (e2.a,e2.conversation)=(x.a,x.id) AND e2.endpoint IS NOT NULL{not_own} ORDER BY e2.date_ms DESC,e2.row_id DESC LIMIT 1)
            WHERE x.scope='@inboxes' AND x.a=?1 ORDER BY x.date DESC,x.id"
        );
        let mut q = self.db.prepare(&sql)?;
        let mut groups: Vec<Group> = vec![];
        for a in &accounts {
            let skip = kept.get(a);
            let mut found: HashMap<String, usize> = HashMap::new();
            let rows = q.query_map(
                rusqlite::params_from_iter(std::iter::once(a.as_str()).chain(own.iter().map(String::as_str))),
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )?;
            for row in rows {
                let (conversation, unread, date, message, sender, author, title): (String, i64, i64, String, String, String, String) = row?;
                if sender.is_empty() || skip.is_some_and(|s| s.contains(&sender)) || (!keep.is_empty() && keep.contains(&(a.clone(), conversation.clone()))) {
                    continue;
                }
                let at = *found.entry(sender.clone()).or_insert_with(|| {
                    groups.push(Group {
                        account: a.clone(),
                        sender,
                        names: vec![],
                        subject: title,
                        latest_ms: date,
                        unread: 0,
                        conversations: vec![],
                    });
                    groups.len() - 1
                });
                let g = &mut groups[at];
                let name = crate::text::best_name(&author, Some(&g.sender));
                g.names.push(name);
                g.unread += u32::from(unread > 0);
                g.conversations.push((conversation, message));
            }
        }
        groups.retain(|g| g.conversations.len() >= 2);
        groups.sort_by(|x, y| {
            y.conversations
                .len()
                .cmp(&x.conversations.len())
                .then(y.latest_ms.cmp(&x.latest_ms))
                .then_with(|| x.sender.cmp(&y.sender))
        });
        groups.truncate(limit);
        let mut out = Vec::with_capacity(groups.len());
        for g in groups {
            let mut unsubscribe = None;
            for (conversation, message) in g.conversations.iter().take(10) {
                if let Some(u) = self.unsubscribe(&g.account, message)? {
                    unsubscribe = Some((message.clone(), conversation.clone(), u));
                    break;
                }
            }
            out.push(SenderGroup {
                account: g.account,
                name: crate::fold::called_at(&g.sender, &g.names.iter().map(String::as_str).collect::<Vec<_>>()),
                sender: g.sender,
                conversations: g.conversations.into_iter().map(|(conversation, _)| conversation).collect(),
                unread: g.unread,
                latest_ms: g.latest_ms,
                subject: g.subject,
                unsubscribe,
            });
        }
        Ok(out)
    }
    /// Keep a sender's choice: 'keep' leaves them out of Cleanup, 'yes' and 'no' are the
    /// screener's, None forgets it.
    pub fn set_sender_choice(&self, a: &str, sender: &str, choice: Option<SenderChoiceKind>, now: i64) -> Result<()> {
        let sender = sender.trim().to_ascii_lowercase();
        match choice {
            Some(c) => {
                let c = match c {
                    SenderChoiceKind::Keep => "keep",
                    SenderChoiceKind::Yes => "yes",
                    SenderChoiceKind::No => "no",
                    SenderChoiceKind::Important => "important",
                    SenderChoiceKind::Feed => "feed",
                    SenderChoiceKind::Other => "other",
                };
                self.db.execute("INSERT OR REPLACE INTO sender_choice VALUES(?1,?2,?3,?4)", rusqlite::params![a, sender, c, now])?;
            }
            None => {
                self.db.execute("DELETE FROM sender_choice WHERE a=?1 AND sender=?2", rusqlite::params![a, sender])?;
            }
        }
        Ok(())
    }
    /// What the person chose about a sender: nothing for no row or a choice this build doesn't
    /// know.
    pub fn sender_choice(&self, a: &str, sender: &str) -> Result<Option<SenderChoiceKind>> {
        let sender = sender.trim().to_ascii_lowercase();
        let choice: Option<String> = self
            .db
            .prepare_cached("SELECT choice FROM sender_choice WHERE a=?1 AND sender=?2")?
            .query_row(rusqlite::params![a, &sender], |r| r.get(0))
            .optional()?;
        Ok(choice.as_deref().and_then(|c| match c {
            "keep" => Some(SenderChoiceKind::Keep),
            "yes" => Some(SenderChoiceKind::Yes),
            "no" => Some(SenderChoiceKind::No),
            "important" => Some(SenderChoiceKind::Important),
            "feed" => Some(SenderChoiceKind::Feed),
            "other" => Some(SenderChoiceKind::Other),
            _ => None,
        }))
    }
    /// Mark every conversation from `sender` in account `a` dirty and republish so an updated
    /// split override (`important`, `feed`, `other`, or cleared) takes effect immediately.
    pub fn refile_sender(&mut self, a: &str, sender: &str) -> Result<Vec<String>> {
        let sender = sender.trim().to_ascii_lowercase();
        let tx = self.db.transaction()?;
        let convs: Vec<String> = tx
            .prepare(
                "SELECT DISTINCT conversation FROM entries WHERE a=?1 AND lower(trim(endpoint))=?2",
            )?
            .query_map(rusqlite::params![a, &sender], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !convs.is_empty() {
            for c in &convs {
                tx.execute(
                    "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                    rusqlite::params![a, c],
                )?;
            }
            if self.indexed {
                Self::publish(&tx, true)?;
            }
        }
        tx.commit()?;
        Ok(convs)
    }
}
