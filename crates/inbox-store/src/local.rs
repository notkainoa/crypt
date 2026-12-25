//! Local-only journal: durable before/after patches for synthetic accounts, distinct from the
//! provider outbox. Supports Read/Unread, Star, Archive, Trash, Spam, Label, Move, Snooze,
//! Unsnooze, Unsubscribe, and single-op Undo.
use crate::{Error, Result, Store};
use inbox_api::mail::{MailAction, SNOOZE_LABEL};
use rusqlite::{OptionalExtension, Transaction, params};
pub use inbox_api::mail::Edit;

impl Store {
    pub fn init_local_journal(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS local_actions(id INTEGER PRIMARY KEY, undone INTEGER NOT NULL DEFAULT 0);
     CREATE TABLE IF NOT EXISTS local_fields(op INTEGER REFERENCES local_actions,a TEXT,entry TEXT,field TEXT,before_value INTEGER NOT NULL,after_value INTEGER NOT NULL,
        PRIMARY KEY(op,a,entry,field)); CREATE INDEX IF NOT EXISTS local_history ON local_fields(a,entry,field,op);")?;
        Ok(())
    }

    pub fn local_edit(
        &mut self,
        targets: &[(String, String)],
        scope: &str,
        edit: Edit,
    ) -> Result<Option<i64>> {
        let action = match edit {
            Edit::Read(v) => MailAction::Read(v),
            Edit::Star(v) => MailAction::Star(v),
            Edit::Archive => MailAction::Archive,
            Edit::Trash => MailAction::Trash,
        };
        self.local_action(targets, scope, &action)
    }

    /// Full local write parity for synthetic accounts (`Read`, `Star`, `Archive`, `Trash`,
    /// `Spam`, `Label`, `Move`), recorded in `local_actions` / `local_fields` for atomic undo.
    pub fn local_action(
        &mut self,
        targets: &[(String, String)],
        scope: &str,
        action: &MailAction,
    ) -> Result<Option<i64>> {
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO local_actions DEFAULT VALUES", [])?;
        let op = tx.last_insert_rowid();
        for (a, id) in targets {
            let (kind, filing): (String, String) =
                tx.query_row("SELECT kind,filing FROM accounts WHERE id=?1", [a], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            if kind != "synthetic" {
                return Err(Error::Invalid("read-only account"));
            }
            match action {
                MailAction::Read(v) => patch(&tx, op, a, id, "unread", !v)?,
                MailAction::Star(v) => patch(&tx, op, a, id, "starred", *v)?,
                MailAction::Archive | MailAction::Trash => {
                    let boxes = entry_boxes(&tx, a, id)?;
                    let trash = matches!(action, MailAction::Trash);
                    let dest_role = if trash { "trash" } else { "archive" };
                    let dest: Option<String> = if trash || filing == "folders" {
                        Some(unique_role_box(&tx, a, dest_role)?)
                    } else {
                        None
                    };
                    for (b, role) in boxes {
                        if Some(&b) != dest.as_ref()
                            && (trash
                                || (filing == "folders" && (scope == b || scope.starts_with('@')))
                                || role == "inbox")
                        {
                            patch(&tx, op, a, id, &format!("box:{b}"), false)?;
                        }
                    }
                    if let Some(b) = dest {
                        patch(&tx, op, a, id, &format!("box:{b}"), true)?;
                    }
                }
                MailAction::Spam(spam) => {
                    let boxes = entry_boxes(&tx, a, id)?;
                    if *spam {
                        let junk = ensure_synthetic_box(&tx, a, "spam", "Spam", "junk")?;
                        for (b, _) in boxes {
                            if b != junk {
                                patch(&tx, op, a, id, &format!("box:{b}"), false)?;
                            }
                        }
                        patch(&tx, op, a, id, &format!("box:{junk}"), true)?;
                    } else {
                        let inbox = unique_role_box(&tx, a, "inbox")?;
                        for (b, role) in boxes {
                            if matches!(role.as_str(), "junk" | "trash") {
                                patch(&tx, op, a, id, &format!("box:{b}"), false)?;
                            }
                        }
                        patch(&tx, op, a, id, &format!("box:{inbox}"), true)?;
                    }
                }
                MailAction::Label { collection, apply } => {
                    let role = collection_role(&tx, a, collection)?;
                    if *apply && role == "inbox" {
                        for (b, r) in entry_boxes(&tx, a, id)? {
                            if matches!(r.as_str(), "junk" | "trash") {
                                patch(&tx, op, a, id, &format!("box:{b}"), false)?;
                            }
                        }
                    }
                    patch(&tx, op, a, id, &format!("box:{collection}"), *apply)?;
                }
                MailAction::Move { collection } => {
                    let dest_role = collection_role(&tx, a, collection)?;
                    let boxes = entry_boxes(&tx, a, id)?;
                    for (b, role) in boxes {
                        if b == *collection {
                            continue;
                        }
                        let remove = if filing == "folders" {
                            true
                        } else if dest_role == "inbox" {
                            matches!(role.as_str(), "trash" | "junk" | "archive")
                        } else {
                            matches!(role.as_str(), "inbox" | "trash" | "junk")
                                || (!scope.starts_with('@') && scope == b)
                        };
                        if remove {
                            patch(&tx, op, a, id, &format!("box:{b}"), false)?;
                        }
                    }
                    patch(&tx, op, a, id, &format!("box:{collection}"), true)?;
                }
            }
        }
        if !has_fields(&tx, op)? {
            return Ok(None);
        }
        if self.indexed {
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(Some(op))
    }

    /// Snooze a synthetic conversation until `until_ms`: moves its entries into a synthetic
    /// snooze collection and records the `snoozes` row, undoable via `local_undo`.
    pub fn local_snooze(
        &mut self,
        a: &str,
        conversation: &str,
        until_ms: i64,
        now_ms: i64,
    ) -> Result<Option<i64>> {
        let tx = self.db.transaction()?;
        let (kind, filing): (String, String) =
            tx.query_row("SELECT kind,filing FROM accounts WHERE id=?1", [a], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        if kind != "synthetic" {
            return Err(Error::Invalid("read-only account"));
        }
        let snooze_box = ensure_synthetic_box(&tx, a, "snoozed", SNOOZE_LABEL, "custom")?;
        let entries = conversation_entries(&tx, a, conversation)?;
        if entries.is_empty() {
            return Ok(None);
        }
        tx.execute("INSERT INTO local_actions DEFAULT VALUES", [])?;
        let op = tx.last_insert_rowid();
        for id in &entries {
            for (b, role) in entry_boxes(&tx, a, id)? {
                if b != snooze_box && (filing == "folders" || role == "inbox") {
                    patch(&tx, op, a, id, &format!("box:{b}"), false)?;
                }
            }
            patch(&tx, op, a, id, &format!("box:{snooze_box}"), true)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO snoozes(a,conversation,until_ms,at_ms,label,state,returned_ms) VALUES(?1,?2,?3,?4,?5,'away',NULL)",
            params![a, conversation, until_ms, now_ms, snooze_box],
        )?;
        if !has_fields(&tx, op)? {
            tx.commit()?;
            return Ok(None);
        }
        if self.indexed {
            tx.execute(
                "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                params![a, conversation],
            )?;
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(Some(op))
    }

    /// Cancel a synthetic snooze and move the conversation back into its inbox.
    pub fn local_unsnooze(&mut self, a: &str, conversation: &str) -> Result<Option<i64>> {
        let tx = self.db.transaction()?;
        let kind: String =
            tx.query_row("SELECT kind FROM accounts WHERE id=?1", [a], |r| r.get(0))?;
        if kind != "synthetic" {
            return Err(Error::Invalid("read-only account"));
        }
        let inbox = unique_role_box(&tx, a, "inbox")?;
        let snooze_box: String = tx
            .query_row(
                "SELECT label FROM snoozes WHERE a=?1 AND conversation=?2",
                params![a, conversation],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| format!("{a}:snoozed"));
        let entries = conversation_entries(&tx, a, conversation)?;
        if entries.is_empty() {
            return Ok(None);
        }
        tx.execute("INSERT INTO local_actions DEFAULT VALUES", [])?;
        let op = tx.last_insert_rowid();
        for id in &entries {
            patch(&tx, op, a, id, &format!("box:{snooze_box}"), false)?;
            patch(&tx, op, a, id, &format!("box:{inbox}"), true)?;
        }
        tx.execute(
            "DELETE FROM snoozes WHERE a=?1 AND conversation=?2 AND state='away'",
            params![a, conversation],
        )?;
        if !has_fields(&tx, op)? {
            tx.commit()?;
            return Ok(None);
        }
        if self.indexed {
            tx.execute(
                "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                params![a, conversation],
            )?;
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(Some(op))
    }

    /// Return a due synthetic snooze back to the inbox at `now_ms` (unread, pinned at top).
    pub fn local_snooze_return(
        &mut self,
        a: &str,
        conversation: &str,
        now_ms: i64,
    ) -> Result<Option<i64>> {
        let tx = self.db.transaction()?;
        let kind: String =
            tx.query_row("SELECT kind FROM accounts WHERE id=?1", [a], |r| r.get(0))?;
        if kind != "synthetic" {
            return Err(Error::Invalid("read-only account"));
        }
        let inbox = unique_role_box(&tx, a, "inbox")?;
        let snooze_box: String = tx
            .query_row(
                "SELECT label FROM snoozes WHERE a=?1 AND conversation=?2",
                params![a, conversation],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| format!("{a}:snoozed"));
        let entries = conversation_entries(&tx, a, conversation)?;
        if entries.is_empty() {
            return Ok(None);
        }
        tx.execute("INSERT INTO local_actions DEFAULT VALUES", [])?;
        let op = tx.last_insert_rowid();
        for (idx, id) in entries.iter().enumerate() {
            patch(&tx, op, a, id, &format!("box:{snooze_box}"), false)?;
            patch(&tx, op, a, id, &format!("box:{inbox}"), true)?;
            if idx + 1 == entries.len() {
                patch(&tx, op, a, id, "unread", true)?;
            }
        }
        tx.execute(
            "UPDATE snoozes SET state='returned',returned_ms=?3 WHERE a=?1 AND conversation=?2",
            params![a, conversation, now_ms],
        )?;
        if !has_fields(&tx, op)? {
            tx.commit()?;
            return Ok(None);
        }
        if self.indexed {
            tx.execute(
                "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                params![a, conversation],
            )?;
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(Some(op))
    }

    /// Local-only unsubscribe for synthetic accounts: records the unsubscribe in `unsubscribed`
    /// without performing any network request. Returns `true` if newly recorded.
    pub fn local_unsubscribe(&mut self, a: &str, entry: &str, now_ms: i64) -> Result<bool> {
        let kind: String =
            self.db
                .query_row("SELECT kind FROM accounts WHERE id=?1", [a], |r| r.get(0))?;
        if kind != "synthetic" {
            return Err(Error::Invalid("read-only account"));
        }
        let Some(u) = self.unsubscribe(a, entry)? else {
            return Ok(false);
        };
        if u.done_ms.is_some() {
            return Ok(false);
        }
        let how = if u.one_click { "oneClick" } else { "local" };
        self.unsubscribed(a, entry, how, now_ms)?;
        Ok(true)
    }

    pub fn local_undo(&mut self, op: i64) -> Result<Vec<(String, String)>> {
        let tx = self.db.transaction()?;
        if tx.execute(
            "UPDATE local_actions SET undone=1 WHERE id=?1 AND NOT undone",
            [op],
        )? != 1
        {
            return Err(Error::Invalid("unknown or already undone action"));
        }
        let fields = tx
            .prepare("SELECT a,entry,field,before_value,after_value FROM local_fields WHERE op=?1")?
            .query_map([op], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                    r.get::<_, bool>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut threads = std::collections::BTreeSet::new();
        for (a, e, f, before, after) in fields {
            let later: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM local_fields f JOIN local_actions l ON l.id=f.op WHERE f.a=?1 AND f.entry=?2 AND f.field=?3 AND f.op>?4 AND NOT l.undone)",
                params![a, e, f, op],
                |r| r.get(0),
            )?;
            if later || value(&tx, &a, &e, &f)? != after {
                return Err(Error::Invalid("newer change prevents undo"));
            }
            let c: String = tx.query_row(
                "SELECT conversation FROM entries WHERE a=?1 AND id=?2",
                [&a, &e],
                |r| r.get(0),
            )?;
            assign(&tx, &a, &e, &f, before)?;
            if before
                && let Some(b) = f.strip_prefix("box:")
                && tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM collections WHERE a=?1 AND id=?2 AND role='inbox')",
                        [&a, b],
                        |r| r.get::<_, bool>(0),
                    )?
            {
                let has_snoozes: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='snoozes')",
                    [],
                    |r| r.get(0),
                )?;
                if has_snoozes {
                    tx.execute(
                        "DELETE FROM snoozes WHERE a=?1 AND conversation=?2 AND state='away'",
                        params![a, c],
                    )?;
                }
            }
            threads.insert((a, c));
        }
        if self.indexed {
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(threads.into_iter().collect())
    }
}

fn has_fields(tx: &Transaction<'_>, op: i64) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM local_fields WHERE op=?1)",
        [op],
        |r| r.get(0),
    )?)
}

fn entry_boxes(tx: &Transaction<'_>, a: &str, id: &str) -> Result<Vec<(String, String)>> {
    Ok(tx
        .prepare("SELECT b.id,b.role FROM effective m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE m.a=?1 AND m.entry=?2")?
        .query_map([a, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn conversation_entries(tx: &Transaction<'_>, a: &str, conversation: &str) -> Result<Vec<String>> {
    Ok(tx
        .prepare("SELECT id FROM entries WHERE a=?1 AND conversation=?2 ORDER BY date_ms,id")?
        .query_map([a, conversation], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn unique_role_box(tx: &Transaction<'_>, a: &str, role: &str) -> Result<String> {
    tx.query_row(
        "SELECT min(id) FROM collections WHERE a=?1 AND role=?2 HAVING count(*)=1",
        [a, role],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::Invalid("no filing destination"))
}

fn collection_role(tx: &Transaction<'_>, a: &str, collection: &str) -> Result<String> {
    tx.query_row(
        "SELECT role FROM collections WHERE a=?1 AND id=?2",
        [a, collection],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::Invalid("no filing destination"))
}

fn ensure_synthetic_box(
    tx: &Transaction<'_>,
    a: &str,
    suffix: &str,
    name: &str,
    role: &str,
) -> Result<String> {
    if role != "custom"
        && let Some(existing) = tx
            .query_row(
                "SELECT id FROM collections WHERE a=?1 AND role=?2 LIMIT 1",
                [a, role],
                |r| r.get::<_, String>(0),
            )
            .optional()?
    {
        return Ok(existing);
    }
    let id = format!("{a}:{suffix}");
    tx.execute(
        "INSERT OR IGNORE INTO collections(a,id,name,role) VALUES(?1,?2,?3,?4)",
        params![a, id, name, role],
    )?;
    Ok(id)
}

fn value(tx: &Transaction<'_>, a: &str, e: &str, f: &str) -> Result<bool> {
    if let Some(b) = f.strip_prefix("box:") {
        Ok(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM memberships WHERE a=?1 AND entry=?2 AND box=?3)",
            [a, e, b],
            |r| r.get(0),
        )?)
    } else {
        let q = match f {
            "unread" => "SELECT unread FROM entries WHERE a=?1 AND id=?2",
            "starred" => "SELECT starred FROM entries WHERE a=?1 AND id=?2",
            _ => return Err(Error::Invalid("unknown field")),
        };
        Ok(tx.query_row(q, [a, e], |r| r.get(0))?)
    }
}

fn assign(tx: &Transaction<'_>, a: &str, e: &str, f: &str, v: bool) -> Result<()> {
    if let Some(b) = f.strip_prefix("box:") {
        if v {
            tx.execute(
                "INSERT OR IGNORE INTO memberships VALUES(?1,?2,?3)",
                [a, e, b],
            )?;
        } else {
            tx.execute(
                "DELETE FROM memberships WHERE a=?1 AND entry=?2 AND box=?3",
                [a, e, b],
            )?;
        }
    } else {
        let q = match f {
            "unread" => "UPDATE entries SET unread=?3 WHERE a=?1 AND id=?2",
            "starred" => "UPDATE entries SET starred=?3 WHERE a=?1 AND id=?2",
            _ => return Err(Error::Invalid("unknown field")),
        };
        tx.execute(q, params![a, e, v])?;
    }
    Ok(())
}

fn patch(tx: &Transaction<'_>, op: i64, a: &str, e: &str, f: &str, v: bool) -> Result<()> {
    let before = value(tx, a, e, f)?;
    if before != v {
        tx.execute(
            "INSERT INTO local_fields VALUES(?1,?2,?3,?4,?5,?6)",
            params![op, a, e, f, before, v],
        )?;
        assign(tx, a, e, f, v)?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_source as s;
    use std::path::PathBuf;

    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            // Counted: a Mac's clock can give two threads the same number.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "inbox-local-{name}-{}-{stamp}-{n}",
                std::process::id()
            )))
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn setup(name: &str) -> (Profile, Store) {
        let dir = Profile::new(name);
        let mut st = Store::create(&dir.0, None, true).expect("create");
        st.init_credentials().expect("creds");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("subs");
        st.init_attachments().expect("attach");
        st.init_search().expect("search");
        st.init_wishlist().expect("wishlist");
        st.init_local_journal().expect("local");
        st.enable_projection(0).expect("proj");
        let d = s::Discovery {
            account: "syn".into(),
            name: "Personal".into(),
            source_kind: "synthetic".into(),
            identity: s::Actor {
                name: "Jordan".into(),
                endpoint: Some("jordan@postbox.example".into()),
            },
            mark_hue: 255.0,
            filing: s::Filing::Labels,
            collections: vec![
                s::Collection { key: "syn:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox },
                s::Collection { key: "syn:all".into(), name: "All mail".into(), role: s::Role::All },
                s::Collection { key: "syn:trash".into(), name: "Trash".into(), role: s::Role::Trash },
                s::Collection { key: "syn:travel".into(), name: "Travel".into(), role: s::Role::Custom },
            ],
            capabilities: vec![(s::Feature::Archive, s::Support::LocalOnly)],
            stream: "seed/v1".into(),
            label_colors: vec![],
        };
        st.register(&d).expect("register");
        let now = inbox_api::LocalClock::now().now_ms;
        st.ingest(
            "syn",
            "seed/v1",
            s::ChangePage {
                changes: vec![
                    s::Change::Conversation(s::Conversation {
                        key: "c1".into(),
                        title: "Newsletter #1".into(),
                        last_ms: now - 10_000,
                        category: "Newsletters".into(),
                        team: false,
                    }),
                    s::Change::Entry(s::Entry {
                        size_estimate: None,
                        key: "c1-m0".into(),
                        conversation: "c1".into(),
                        author: s::Actor {
                            name: "Weekly".into(),
                            endpoint: Some("news@weekly.example".into()),
                        },
                        to: vec![],
                        cc: vec![],
                        date_ms: now - 10_000,
                        preview: "Issue 1".into(),
                        unread: true,
                        starred: false,
                        collections: vec!["syn:inbox".into()],
                        parts: vec![],
                        quoted: None,
                        invite: None,
                    }),
                    s::Change::MailHeaders {
                        entry: "c1-m0".into(),
                        headers: s::MailHeaders {
                            unsubscribe: Some("<https://weekly.example/unsub/1>".into()),
                            unsubscribe_post: true,
                            bcc: vec![],
                            delivery_addresses: s::DeliveryHeaders::default(),
                            mid: "<c1-m0@weekly.example>".into(),
                            refs: vec![],
                            reply_to: vec![],
                            subject: "Newsletter #1".into(),
                            signals: s::Signals { known: true, list: true, unsubscribe: true, ..Default::default() },
                            authenticated: Some("weekly.example".into()),
                        },
                    },
                ],
                end: s::PageEnd::Complete("seed/v1".into()),
            },
        )
        .expect("ingest");
        (dir, st)
    }

    #[test]
    fn synthetic_local_write_parity_and_undo() {
        let (_dir, mut st) = setup("parity");
        let t = vec![("syn".to_owned(), "c1-m0".to_owned())];
        let now = inbox_api::LocalClock::now().now_ms;

        // Read & Star
        let op_read = st.local_action(&t, "@inboxes", &MailAction::Read(true)).expect("read").expect("op");
        let op_star = st.local_action(&t, "@inboxes", &MailAction::Star(true)).expect("star").expect("op");
        let (unread, starred): (bool, bool) = st
            .db
            .query_row("SELECT unread,starred FROM entries WHERE a='syn' AND id='c1-m0'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("flags");
        assert!(!unread && starred);
        st.local_undo(op_star).expect("undo star");
        st.local_undo(op_read).expect("undo read");

        // Label add + Move + Archive + Trash + Spam
        let op_lbl = st
            .local_action(&t, "@inboxes", &MailAction::Label { collection: "syn:travel".into(), apply: true })
            .expect("label")
            .expect("op");
        let has_travel: bool = st
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM memberships WHERE a='syn' AND entry='c1-m0' AND box='syn:travel')", [], |r| r.get(0))
            .expect("travel");
        assert!(has_travel);
        st.local_undo(op_lbl).expect("undo label");

        let op_move = st
            .local_action(&t, "@inboxes", &MailAction::Move { collection: "syn:travel".into() })
            .expect("move")
            .expect("op");
        let in_inbox: bool = st
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM memberships WHERE a='syn' AND entry='c1-m0' AND box='syn:inbox')", [], |r| r.get(0))
            .expect("inbox");
        assert!(!in_inbox);
        st.local_undo(op_move).expect("undo move");

        let op_spam = st.local_action(&t, "@inboxes", &MailAction::Spam(true)).expect("spam").expect("op");
        let in_spam: bool = st
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM memberships WHERE a='syn' AND entry='c1-m0' AND box='syn:spam')", [], |r| r.get(0))
            .expect("spam box");
        assert!(in_spam);
        st.local_undo(op_spam).expect("undo spam");

        // Snooze, undo snooze, re-snooze, and return
        let op_snooze = st.local_snooze("syn", "c1", now + 3_600_000, now).expect("snooze").expect("op");
        assert!(st.snooze_of("syn", "c1").expect("snooze_of").is_some());
        st.local_undo(op_snooze).expect("undo snooze");
        assert!(st.snooze_of("syn", "c1").expect("snooze_of").is_none());

        st.local_snooze("syn", "c1", now + 3_600_000, now).expect("snooze2");
        st.local_snooze_return("syn", "c1", now + 3_600_000).expect("return");
        assert!(st.snooze_of("syn", "c1").expect("snooze_of").is_none());
        let back_in_inbox: bool = st
            .db
            .query_row("SELECT EXISTS(SELECT 1 FROM memberships WHERE a='syn' AND entry='c1-m0' AND box='syn:inbox')", [], |r| r.get(0))
            .expect("back in inbox");
        assert!(back_in_inbox);

        // Local Unsubscribe
        assert!(st.local_unsubscribe("syn", "c1-m0", now).expect("unsub"));
        assert!(!st.local_unsubscribe("syn", "c1-m0", now).expect("idempotent unsub"));
        let u = st.unsubscribe("syn", "c1-m0").expect("read unsub").expect("some");
        assert_eq!(u.done_how.as_deref(), Some("oneClick"));
        assert_eq!(u.done_ms, Some(now));
    }
}
