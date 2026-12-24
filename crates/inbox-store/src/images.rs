//! Senders whose remote images always show: an address ("ann@x.com") or a whole domain
//! ("@x.com"), when it was added and from which account. Settings lists and removes them; the
//! reader asks per message (Header.images_allowed).
use crate::{Error, Result, Store};
use rusqlite::{OptionalExtension, params};
pub use inbox_api::mail::ImageSender;

/// "Ann <ANN@x.com>" or "ann@x.com" -> "ann@x.com"; "@X.com" or "x.com" -> "@x.com".
pub fn normalize(v: &str) -> Option<String> {
    let v = v.trim();
    let v = v.rsplit_once('<').map_or(v, |(_, r)| r.trim_end_matches('>')).trim().to_lowercase();
    if v.is_empty() || v.len() > 320 || v.contains(char::is_whitespace) {
        return None;
    }
    match v.split_once('@') {
        Some(("", d)) if d.contains('.') => Some(format!("@{d}")),
        Some((l, d)) if !l.is_empty() && d.contains('.') => Some(v),
        None if v.contains('.') => Some(format!("@{v}")),
        _ => None,
    }
}
/// A recent HTML message eligible for background remote-image prefetching.
#[derive(Clone, Debug)]
pub struct PrefetchCandidate {
    pub account: String,
    pub conversation: String,
    pub entry: String,
    pub date_ms: i64,
    pub author: String,
    pub endpoint: Option<String>,
    pub preview: String,
}

/// The recent messages, from the conversations with recent mail (`by_date`) instead of every message.
/// A draft doesn't date its conversation, but drafts are left out here anyway.
const RECENT: &str = "conversations c CROSS JOIN entries e ON (e.a,e.conversation)=(c.a,c.id) WHERE c.last_ms>=?1 AND e.date_ms>=?1";

impl Store {
    pub(crate) fn init_image_senders(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS image_sender(sender TEXT PRIMARY KEY,account TEXT,added_ms INTEGER NOT NULL) WITHOUT ROWID;")?;
        Ok(())
    }
    /// Recent inbox HTML messages whose bodies are already stored locally, excluding Spam, Trash,
    /// Drafts, and messages locally moved to Spam/Trash. Ordered unread-first, newest-first so
    /// newly arrived mail in visible splits warms first.
    pub fn image_prefetch_candidates(&self, cutoff_ms: i64, limit: usize) -> Result<Vec<PrefetchCandidate>> {
        self.prefetch_candidates(RECENT, params![cutoff_ms, limit as i64])
    }

    /// The same eligibility rules, by indexed message key instead of the background scan's
    /// recency window. A burst of newer messages must not displace the one that just arrived.
    pub fn arrival_image_candidate(&self, a: &str, entry: &str) -> Result<Vec<PrefetchCandidate>> {
        self.prefetch_candidates("entries e WHERE e.a=?1 AND e.id=?3", params![a, 1, entry])
    }

    fn prefetch_sql(messages: &str) -> String {
        format!("SELECT e.a,e.conversation,e.id,e.date_ms,e.author,e.endpoint,e.preview
                 FROM {messages}
                   AND EXISTS(SELECT 1 FROM parts p WHERE p.a=e.a AND p.entry=e.id AND p.mime='text/html' AND p.filename IS NULL AND p.original IS NOT NULL)
                   AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='inbox')
                   AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('junk','trash','drafts'))
                   AND NOT EXISTS(SELECT 1 FROM collections b WHERE b.a=e.a AND b.role IN ('junk','trash') AND (SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry=e.id AND g.a=e.a AND p.field='box:'||b.id AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1))
                 ORDER BY e.unread DESC,e.date_ms DESC,e.id DESC
                 LIMIT ?2")
    }
    fn prefetch_candidates(&self, messages: &str, args: impl rusqlite::Params) -> Result<Vec<PrefetchCandidate>> {
        let sql = Self::prefetch_sql(messages);
        Ok(self.db.prepare_cached(&sql)?
            .query_map(args, |r| {
                Ok(PrefetchCandidate {
                    account: r.get(0)?,
                    conversation: r.get(1)?,
                    entry: r.get(2)?,
                    date_ms: r.get(3)?,
                    author: r.get(4)?,
                    endpoint: r.get(5)?,
                    preview: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn image_senders(&self) -> Result<Vec<ImageSender>> {
        Ok(self
            .db
            .prepare("SELECT sender,account,added_ms FROM image_sender ORDER BY added_ms DESC,sender")?
            .query_map([], |r| Ok(ImageSender { sender: r.get(0)?, account: r.get(1)?, added_ms: r.get(2)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Add (or put back, with its old time, to undo a removal).
    pub fn allow_images(&self, sender: &str, account: Option<&str>, added_ms: i64) -> Result<ImageSender> {
        let s = normalize(sender).ok_or(Error::Invalid("not an address or domain"))?;
        self.db.execute(
            "INSERT INTO image_sender VALUES(?1,?2,?3) ON CONFLICT(sender) DO UPDATE SET account=excluded.account,added_ms=excluded.added_ms",
            params![s, account, added_ms],
        )?;
        Ok(ImageSender { sender: s, account: account.map(str::to_owned), added_ms })
    }
    /// Remove; answers what was removed so it can be put back.
    pub fn forbid_images(&self, sender: &str) -> Result<Option<ImageSender>> {
        let s = normalize(sender).ok_or(Error::Invalid("not an address or domain"))?;
        let old = self
            .db
            .query_row("SELECT sender,account,added_ms FROM image_sender WHERE sender=?1", [&s], |r| Ok(ImageSender { sender: r.get(0)?, account: r.get(1)?, added_ms: r.get(2)? }))
            .optional()?;
        self.db.execute("DELETE FROM image_sender WHERE sender=?1", [&s])?;
        Ok(old)
    }
    /// Whether a sender's address (or its domain) is on the list.
    pub fn images_allowed(&self, address: Option<&str>) -> Result<bool> {
        let Some(a) = address.and_then(normalize).filter(|v| !v.starts_with('@')) else { return Ok(false) };
        let domain = format!("@{}", a.rsplit_once('@').map_or("", |(_, d)| d));
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM image_sender WHERE sender IN (?1,?2))")?.query_row([&a, &domain], |r| r.get(0))?)
    }
}

/// Three questions that no longer start from every message: pictures to fetch ahead, the rows in
/// Drafts and a conversation's missing texts. Each is asked as it was and as it is, of the same
/// mailbox.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{projection::MISSING_IN_CONVERSATION, submission::server_drafts_sql};
    use rusqlite::{StatementStatus::VmStep, ToSql, types::Value};

    const PICTURES_BEFORE: &str = "SELECT e.a,e.conversation,e.id,e.date_ms,e.author,e.endpoint,e.preview
                 FROM entries e
                 WHERE e.date_ms>=?1
                   AND EXISTS(SELECT 1 FROM parts p WHERE p.a=e.a AND p.entry=e.id AND p.mime='text/html' AND p.filename IS NULL AND p.original IS NOT NULL)
                   AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='inbox')
                   AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role IN ('junk','trash','drafts'))
                   AND NOT EXISTS(SELECT 1 FROM collections b WHERE b.a=e.a AND b.role IN ('junk','trash') AND (SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry=e.id AND g.a=e.a AND p.field='box:'||b.id AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1))
                 ORDER BY e.unread DESC,e.date_ms DESC,e.id DESC
                 LIMIT ?2";
    const DRAFTS_BEFORE: &str = "SELECT e.a,e.id,e.conversation,c.title,e.preview,e.date_ms FROM entries e JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation)
            WHERE (?1 IS NULL OR e.a=?1) AND e.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='drafts')
            AND NOT EXISTS(SELECT 1 FROM draft_continues k WHERE k.a=e.a AND k.entry=e.id)
            ORDER BY e.date_ms DESC LIMIT ?2";
    const MISSING_BEFORE: &str = "SELECT count(DISTINCT p.entry) FROM parts p JOIN entries e ON e.a=p.a AND e.id=p.entry WHERE e.a=?1 AND e.conversation=?2 AND p.filename IS NULL AND p.downloadable AND p.original IS NULL";
    struct Profile(std::path::PathBuf);
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }
    fn store(name: &str) -> Result<(Profile, Store)> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = Profile(std::env::temp_dir().join(format!("inbox-slow-{name}-{}-{stamp}", std::process::id())));
        let store = Store::create(&dir.0, None, true)?;
        store.init_credentials()?;
        store.init_google()?;
        store.init_outbox()?;
        store.init_submissions()?;
        store.init_attachments()?;
        store.init_search()?;
        Ok((dir, store))
    }
    /// The same numbers each run, each below the one asked for.
    fn dice(mut seed: u64) -> impl FnMut(u64) -> u64 {
        move |n| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        }
    }
    /// What a question answers, in its order, and SQLite's own count of the steps it took.
    fn ask(store: &Store, sql: &str, args: &[&dyn ToSql]) -> Result<(Vec<Vec<Value>>, i32)> {
        let mut q = store.db.prepare(sql)?;
        let columns = q.column_count();
        let rows = q.query_map(args, |r| (0..columns).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Value>>>())?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((rows, q.get_status(VmStep)))
    }
    fn plan(store: &Store, sql: &str, args: &[&dyn ToSql]) -> Result<Vec<String>> {
        let mut q = store.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        Ok(q.query_map(args, |r| r.get(3))?.collect::<rusqlite::Result<_>>()?)
    }
    fn pictures() -> String {
        Store::prefetch_sql(RECENT)
    }
    fn account(db: &rusqlite::Connection, a: &str, kind: &str) -> Result<()> {
        db.execute("INSERT INTO accounts VALUES(?1,?1,?2,?1,?1,0,'labels',0)", [a, kind])?;
        for (id, role) in [("i", "inbox"), ("d", "drafts"), ("d2", "drafts"), ("j", "junk"), ("t", "trash"), ("x", "custom")] {
            db.execute("INSERT INTO collections VALUES(?1,?1||':'||?2,?2,?3)", params![a, id, role])?;
        }
        Ok(())
    }
    /// A message with its HTML here, its plain text still to come.
    fn message(db: &rusqlite::Connection, a: &str, conversation: &str, id: &str, date: i64, unread: bool, boxes: &[&str]) -> Result<()> {
        db.execute("INSERT INTO conversations VALUES(?1,?2,'t',?3,'People',0) ON CONFLICT DO NOTHING", params![a, conversation, date])?;
        db.execute("INSERT INTO entries(a,id,conversation,author,date_ms,preview,unread,starred) VALUES(?1,?2,?3,'x',?4,'',?5,0)", params![a, id, conversation, date, unread])?;
        part(db, a, id, "1", "text/html", None, true, true)?;
        part(db, a, id, "2", "text/plain", None, true, false)?;
        for b in boxes {
            db.execute("INSERT INTO memberships VALUES(?1,?2,?1||':'||?3)", [a, id, b])?;
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn part(db: &rusqlite::Connection, a: &str, entry: &str, id: &str, mime: &str, filename: Option<&str>, downloadable: bool, here: bool) -> Result<()> {
        db.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable,original) VALUES(?1,?2,?3,?4,?5,1,?6,?7)", params![a, entry, id, mime, filename, downloadable, here.then_some(b"x")])?;
        Ok(())
    }
    /// A move to Spam or Trash (or out of it) not yet on the server.
    fn moving(db: &rusqlite::Connection, a: &str, entry: &str, state: &str, to: &str, desired: bool) -> Result<()> {
        db.execute("INSERT INTO write_group(a,created) VALUES(?1,0)", [a])?;
        db.execute("INSERT INTO write_job(op,entry,thread,verb,dest,state) VALUES(last_insert_rowid(),?1,'','','',?2)", [entry, state])?;
        db.execute("INSERT INTO write_patch VALUES(last_insert_rowid(),'box:'||?1||':'||?2,0,?3)", params![a, to, desired])?;
        Ok(())
    }
    /// The conversations' dates, as the app keeps them.
    fn date_conversations(store: &Store) -> Result<()> {
        let tx = store.db.unchecked_transaction()?;
        let all: Vec<(String, String)> = tx.prepare("SELECT a,id FROM conversations")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        for (a, c) in all {
            crate::imap::refresh_group(&tx, &a, &c)?;
        }
        tx.commit()?;
        Ok(())
    }
    fn names(store: &Store, cutoff: i64) -> Result<Vec<String>> {
        Ok(store.image_prefetch_candidates(cutoff, 40)?.into_iter().map(|c| c.entry).collect())
    }

    #[test]
    fn slow_questions_answer_the_known_cases() -> Result<()> {
        let (_dir, store) = store("known")?;
        let db = &store.db;
        account(db, "a", "imap")?;
        account(db, "b", "google")?;
        account(db, "empty", "imap")?;
        account(db, "made-up", "synthetic")?;
        // Pictures: exactly at the limit, just before it, and an old conversation with new mail.
        message(db, "a", "c1", "a:at", 100, false, &["i"])?;
        message(db, "a", "c2", "a:before", 99, true, &["i"])?;
        message(db, "a", "c3", "a:old", 5, true, &["i"])?;
        message(db, "a", "c3", "a:new", 150, false, &["i"])?;
        message(db, "b", "c4", "b:unread", 120, true, &["i"])?;
        message(db, "b", "c5", "b:junk", 160, true, &["i", "j"])?;
        message(db, "b", "c6", "b:leaving", 170, true, &["i"])?;
        moving(db, "b", "b:leaving", "queued", "t", true)?;
        // Drafts: newer than its conversation, in both folders, only in the second, continued here,
        // the same date.
        message(db, "a", "c2", "a:reply", 200, false, &["d"])?;
        message(db, "a", "c7", "a:both", 50, false, &["d", "d2"])?;
        message(db, "a", "c8", "a:zz", 60, false, &["d"])?;
        message(db, "a", "c9", "a:aa", 60, false, &["d2"])?;
        message(db, "a", "c9", "a:continued", 70, false, &["d"])?;
        db.execute("INSERT INTO draft_continues(id,a,entry) VALUES('local','a','a:continued')", [])?;
        message(db, "b", "c4", "b:draft", 55, false, &["d"])?;
        message(db, "made-up", "c1", "made-up:draft", 300, false, &["d"])?;
        date_conversations(&store)?;
        let dated: i64 = db.query_row("SELECT last_ms FROM conversations WHERE a='a' AND id='c2'", [], |r| r.get(0))?;
        assert_eq!(dated, 99, "a draft doesn't date its conversation");

        assert_eq!(names(&store, 100)?, ["b:unread", "a:new", "a:at"]);
        assert_eq!(names(&store, 101)?, ["b:unread", "a:new"]);
        assert_eq!(names(&store, 201)?, [""; 0]);
        // By its key, whatever its date.
        assert_eq!(store.arrival_image_candidate("a", "a:old")?.len(), 1);
        assert_eq!(store.arrival_image_candidate("b", "b:junk")?.len(), 0);

        let drafts = |account: Option<&str>, limit: usize| -> Result<Vec<String>> { Ok(store.draft_rows(account, limit)?.into_iter().map(|d| d.id).collect()) };
        assert_eq!(drafts(None, 9)?, ["a:reply", "a:aa", "a:zz", "b:draft", "a:both"]);
        assert_eq!(drafts(None, 2)?, ["a:reply", "a:aa"]);
        assert_eq!(drafts(Some("b"), 9)?, ["b:draft"]);
        assert_eq!(drafts(Some("empty"), 9)?, [""; 0]);

        part(db, "a", "a:new", "3", "text/calendar", None, true, false)?;
        part(db, "a", "a:new", "4", "application/pdf", Some("a.pdf"), true, false)?;
        assert_eq!(store.missing_in_conversation("a", "c3")?, 2);
        db.execute("UPDATE parts SET original=x'00' WHERE entry='a:old'", [])?;
        assert_eq!(store.missing_in_conversation("a", "c3")?, 1);
        assert_eq!(store.missing_in_conversation("b", "c3")?, 0);
        Ok(())
    }

    #[test]
    fn slow_questions_agree_on_mixed_mailboxes() -> Result<()> {
        let mut roll = dice(0x9e37_79b9_7f4a_7c15);
        let mut found = [0; 3];
        for round in 0..16 {
            let (_dir, store) = store(&format!("mixed-{round}"))?;
            let db = &store.db;
            let accounts: Vec<String> = (0..1 + round % 4).map(|i| format!("a{i}")).collect();
            db.execute_batch("BEGIN")?;
            for (i, a) in accounts.iter().enumerate() {
                account(db, a, if round % 5 == 0 { "synthetic" } else { ["imap", "google", "synthetic"][roll(3) as usize] })?;
                // In every third mailbox the first account is empty.
                for c in 0..if i == 0 && round % 3 == 0 { 0 } else { 30 } {
                    for m in 0..1 + roll(4) {
                        let mut boxes: Vec<&str> = ["d", "d2", "j", "t", "x"].into_iter().filter(|_| roll(7) == 0).collect();
                        if roll(3) > 0 {
                            boxes.push("i");
                        }
                        // IDs in another order than the messages came in; few dates, so many are equal.
                        let id = format!("{a}:{}m{c}-{m}", roll(10));
                        message(db, a, &format!("c{c}"), &id, roll(21) as i64, roll(2) == 0, &boxes)?;
                        if roll(3) == 0 {
                            db.execute("DELETE FROM parts WHERE a=?1 AND entry=?2 AND id=?3", params![a, id, ["1", "2"][roll(2) as usize]])?;
                        }
                        if roll(3) == 0 {
                            db.execute("UPDATE parts SET original=NULL,downloadable=?3 WHERE a=?1 AND entry=?2", params![a, id, roll(2) as i64])?;
                        }
                        if roll(4) == 0 {
                            part(db, a, &id, "3", "text/html", Some("page.html"), true, roll(2) == 0)?;
                        }
                        if roll(8) == 0 {
                            db.execute("INSERT INTO draft_continues(id,a,entry) VALUES(?2,?1,?2)", [a, &id])?;
                        }
                        if roll(6) == 0 {
                            moving(db, a, &id, ["queued", "done"][roll(2) as usize], ["j", "t"][roll(2) as usize], roll(3) > 0)?;
                        }
                    }
                }
            }
            db.execute_batch("COMMIT")?;
            date_conversations(&store)?;
            for limit in [1_i64, 3, 40, 1_000] {
                for cutoff in [0_i64, 7, 14, 20, 21] {
                    let args: [&dyn ToSql; 2] = [&cutoff, &limit];
                    let old = ask(&store, PICTURES_BEFORE, &args)?.0;
                    assert_eq!(ask(&store, &pictures(), &args)?.0, old, "pictures, round {round}, from {cutoff}, at most {limit}");
                    assert_eq!(store.image_prefetch_candidates(cutoff, limit as usize)?.len(), old.len());
                    found[0] += old.len();
                }
                for a in std::iter::once(None).chain(accounts.iter().map(|a| Some(a.as_str()))) {
                    let args: [&dyn ToSql; 2] = [&a, &limit];
                    let old = ask(&store, DRAFTS_BEFORE, &args)?.0;
                    assert_eq!(ask(&store, &server_drafts_sql(), &args)?.0, old, "Drafts, round {round}, {a:?}, at most {limit}");
                    assert_eq!(store.draft_rows(a, limit as usize)?.len(), old.len());
                    found[1] += old.len();
                }
            }
            for a in &accounts {
                for c in 0..31 {
                    let c = format!("c{c}");
                    let args: [&dyn ToSql; 2] = [a, &c];
                    let old = ask(&store, MISSING_BEFORE, &args)?.0;
                    assert_eq!(ask(&store, MISSING_IN_CONVERSATION, &args)?.0, old, "missing texts, round {round}, {a} {c}");
                    let n = store.missing_in_conversation(a, &c)?;
                    assert_eq!(old, [[Value::Integer(n as i64)]]);
                    found[2] += n;
                }
            }
        }
        assert!(found.iter().all(|n| *n > 300), "each question found something: {found:?}");
        Ok(())
    }

    #[test]
    fn slow_questions_use_their_indexes() -> Result<()> {
        let (_dir, store) = store("plan")?;
        let nobody: Option<&str> = None;
        let questions: [(String, [&dyn ToSql; 2], &[&str]); 3] = [
            (
                pictures(),
                [&1_i64, &40_i64],
                &["SEARCH c USING COVERING INDEX by_date (last_ms>?)", "SEARCH e USING INDEX in_thread (a=? AND conversation=? AND date_ms>?)"],
            ),
            (
                server_drafts_sql(),
                [&nobody, &40_i64],
                &["SEARCH b USING INDEX by_role (a=? AND role=?)", "SEARCH m USING COVERING INDEX in_scope (box=? AND a=?)", "SEARCH e USING INDEX sqlite_autoindex_entries_1 (a=? AND id=?)"],
            ),
            (
                MISSING_IN_CONVERSATION.to_owned(),
                [&"a", &"c"],
                &["SEARCH e USING COVERING INDEX in_thread (a=? AND conversation=?)", "SEARCH p USING INDEX sqlite_autoindex_parts_1 (a=? AND entry=?)"],
            ),
        ];
        for (sql, args, uses) in questions {
            let plan = plan(&store, &sql, &args)?;
            for part in uses {
                assert!(plan.iter().any(|p| p == part), "{part}: {plan:#?}");
            }
            // The few accounts are gone through, nothing else.
            assert!(!plan.iter().any(|p| p.starts_with("SCAN") && !p.starts_with("SCAN accounts")), "{plan:#?}");
        }
        Ok(())
    }

    /// Each question's steps, before and now, on a settled mailbox of so many messages: two to a
    /// conversation, the last 200 in the inbox, 20 drafts, two texts missing.
    fn settled(messages: i64) -> Result<[(i32, i32); 3]> {
        let (_dir, store) = store(&format!("steps-{messages}"))?;
        let a = "me@x.test";
        store.db.execute_batch("BEGIN")?;
        account(&store.db, a, "google")?;
        for sql in [
            "INSERT INTO conversations SELECT ?1,'c'||i,'t',i,'People',0 FROM k WHERE i%2=0",
            "INSERT INTO entries(a,id,conversation,author,date_ms,preview,unread,starred) SELECT ?1,?1||':m'||i,'c'||(i+i%2),'x',i,'',0,0 FROM k",
            "INSERT INTO parts(a,entry,id,mime,size,downloadable,original) SELECT ?1,?1||':m'||i,'1','text/html',1,1,x'00' FROM k",
            "INSERT INTO parts(a,entry,id,mime,size,downloadable,original) SELECT ?1,?1||':m'||i,'2','text/plain',1,1,CASE WHEN i>2 THEN x'00' END FROM k",
            "INSERT INTO memberships SELECT ?1,?1||':m'||i,?1||CASE WHEN i%(?2/20)=0 THEN ':d' WHEN i>?2-200 THEN ':i' ELSE ':x' END FROM k",
        ] {
            store.db.execute(&format!("WITH RECURSIVE k(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM k WHERE i<?2) {sql}"), params![a, messages])?;
        }
        store.db.execute_batch("COMMIT")?;
        let everyone: Option<&str> = None;
        let recent = messages - 60;
        let measure = |name: &str, before: &str, now: &str, args: &[&dyn ToSql], rows: usize| -> Result<(i32, i32)> {
            let clock = std::time::Instant::now();
            let (old, old_steps) = ask(&store, before, args)?;
            let old_time = clock.elapsed();
            let clock = std::time::Instant::now();
            let (new, new_steps) = ask(&store, now, args)?;
            println!("{messages} messages, {name}: {old_steps} steps in {old_time:?} before, {new_steps} in {:?} now", clock.elapsed());
            assert_eq!(new, old, "{name}");
            assert_eq!(new.len(), rows, "{name}");
            Ok((old_steps, new_steps))
        };
        Ok([
            measure("pictures", PICTURES_BEFORE, &pictures(), &[&recent, &40_i64], 40)?,
            measure("Drafts", DRAFTS_BEFORE, &server_drafts_sql(), &[&everyone, &300_i64], 20)?,
            measure("missing texts", MISSING_BEFORE, MISSING_IN_CONVERSATION, &[&a, &"c2"], 1)?,
        ])
    }

    #[test]
    fn slow_questions_cost_the_same_in_a_large_mailbox() -> Result<()> {
        for ((old_small, small), (old_large, large)) in settled(1_000)?.into_iter().zip(settled(4_000)?) {
            assert!(large < 15_000 && large - small < 500, "{small}, {large}");
            assert!(old_large - old_small > 6_000, "it grew with the mailbox: {old_small}, {old_large}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "a measurement: run with --ignored --nocapture"]
    fn slow_questions_at_100_000_messages() -> Result<()> {
        assert!(settled(100_000)?.iter().all(|(_, now)| *now < 15_000));
        Ok(())
    }
}
