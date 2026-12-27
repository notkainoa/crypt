//! Knowing the mail, the store's part: the messages that may answer a question asked of it. The
//! text rules are know_text's; this reads the mail index and the messages' own text.
use inbox_api::know::text::{self as know_text, Want};
use crate::{Result, Store};

/// A message that may answer a question, with the passage of it that answers best.
#[derive(Clone, Debug)]
pub struct Passage {
    pub account: String,
    pub conversation: String,
    pub entry: String,
    /// Who wrote it, as stored, and their address.
    pub author: String,
    pub endpoint: Option<String>,
    pub date_ms: i64,
    /// The conversation's subject.
    pub subject: String,
    /// One to three sentences of its own text (what it quotes left out), at most 600 characters.
    pub text: String,
    pub score: f32,
}

/// Index matches looked at for one question, and messages read of them.
const MATCHES: usize = 2000;
const READ: usize = 60;
/// A passage's length, in characters.
const PASSAGE: usize = 600;

/// Whether a message (account, entry, author, address, preview) only looks like someone it isn't.
pub type Doubted<'a> = dyn FnMut(&str, &str, &str, Option<&str>, &str) -> bool + 'a;

/// How a sender is matched when looking for newer live mail from them (`Store::newer_from_sender`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SenderMatch<'a> {
    /// Exact sender email address (trimmed, case-insensitive).
    Address(&'a str),
    /// Registrable organisation domain (matches `@domain` or `*.domain`).
    Domain(&'a str),
}

impl Store {
    /// Live conversations in `account` with a non-draft, non-Spam/Trash message from `sender`
    /// strictly newer than `after_ms`, newest first, at most `limit`.
    /// Narrowed directly in SQL by account, timestamp, live scope, and sender bind parameters so
    /// unrelated accounts, drafts, and older mail cannot starve the window.
    pub fn newer_from_sender(&self, account: &str, sender: SenderMatch<'_>, after_ms: i64, limit: usize) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(vec![]);
        }
        let target = match sender {
            SenderMatch::Address(a) | SenderMatch::Domain(a) => a.trim().to_ascii_lowercase(),
        };
        if target.is_empty() {
            return Ok(vec![]);
        }
        let tokens: Vec<String> = crate::search::index_text(&target)
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect();
        if tokens.is_empty() {
            return Ok(vec![]);
        }
        let has_fts: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='mail_fts')", [], |r| r.get(0))?;
        if !has_fts {
            return Ok(vec![]);
        }
        let has_dirty: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='search_dirty')", [], |r| r.get(0))?;
        let fts_expr = format!("{{sender}} : \"{}\"", tokens.join(" "));
        let dirty = if has_dirty { " UNION SELECT row id FROM (SELECT row FROM search_dirty ORDER BY row DESC LIMIT 200)" } else { "" };
        let unsent = crate::projection::unsent(&self.db, "e")?;
        let put_away = crate::projection::put_away(&self.db, "e")?;
        match sender {
            SenderMatch::Address(_) => {
                let sql = format!(
                    "WITH m AS MATERIALIZED (SELECT rowid id FROM mail_fts WHERE mail_fts MATCH ?1{dirty})
                     SELECT e.conversation
                     FROM m CROSS JOIN entries e ON e.row_id=m.id
                     WHERE e.a=?2 AND e.date_ms>?3
                       AND lower(trim(coalesce(e.endpoint,'')))=?4
                       AND EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',e.a,e.conversation))
                       AND NOT {unsent} AND NOT {put_away}
                     GROUP BY e.conversation
                     ORDER BY max(e.date_ms) DESC,e.conversation
                     LIMIT ?5"
                );
                let rows = self
                    .db
                    .prepare(&sql)?
                    .query_map(rusqlite::params![fts_expr, account, after_ms, target, limit as i64], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            }
            SenderMatch::Domain(_) => {
                let at_dom = format!("@{target}");
                let dot_dom = format!(".{target}");
                let sql = format!(
                    "WITH m AS MATERIALIZED (SELECT rowid id FROM mail_fts WHERE mail_fts MATCH ?1{dirty})
                     SELECT e.conversation
                     FROM m CROSS JOIN entries e ON e.row_id=m.id
                     WHERE e.a=?2 AND e.date_ms>?3
                       AND (
                         (length(lower(trim(coalesce(e.endpoint,''))))>length(?4) AND substr(lower(trim(coalesce(e.endpoint,''))),-length(?4))=?4)
                         OR (instr(lower(trim(coalesce(e.endpoint,''))),'@')>0
                             AND instr(lower(trim(coalesce(e.endpoint,''))),'@')<length(lower(trim(coalesce(e.endpoint,''))))-length(?5)
                             AND substr(lower(trim(coalesce(e.endpoint,''))),-length(?5))=?5)
                       )
                       AND EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',e.a,e.conversation))
                       AND NOT {unsent} AND NOT {put_away}
                     GROUP BY e.conversation
                     ORDER BY max(e.date_ms) DESC,e.conversation
                     LIMIT ?6"
                );
                let rows = self
                    .db
                    .prepare(&sql)?
                    .query_map(rusqlite::params![fts_expr, account, after_ms, at_dom, dot_dom, limit as i64], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            }
        }
    }
    /// The messages most likely to answer `question`, best first, one per conversation, at most
    /// `limit`: any of its words in the mail index (bm25, the subject and the sender above the
    /// body, a year's age halving the weight), then each message's own text read for the passage
    /// that holds most of the question's words (and the kind of thing it asks for: a time, a
    /// place, an amount). Outside Spam and Trash, and never the person's own unsent drafts: they are no
    /// mail, and what is found here can go to a model. The demo's mail only while there's no other.
    pub fn ask_passages(&self, question: &str, now_ms: i64, limit: usize) -> Result<Vec<Passage>> {
        Ok(self.ask_passages_but(question, now_ms, limit, 0, |_| false)?.0)
    }
    /// `ask_passages` without those `leave_out` names: chosen as if they weren't there, so that one of them
    /// which fits best doesn't push the others out. And the conversations (account, id) of those it couldn't read.
    /// `at_least`: so many are taken, if there are, however far they are behind the best. A question can need
    /// two mails, and who reads them all can tell which one answers it. Then one also counts whose subject or
    /// sender alone has a word of the question.
    pub fn ask_passages_but(&self, question: &str, now_ms: i64, limit: usize, at_least: usize, mut leave_out: impl FnMut(&Passage) -> bool) -> Result<(Vec<Passage>, Vec<(String, String)>)> {
        let words = know_text::content_words(question);
        let want = know_text::want(question);
        // Each word as the index has it (CJK spaced) in a phrase; one of four letters or more
        // also as a prefix (flights for flight).
        let terms: Vec<String> = words
            .iter()
            .filter_map(|w| {
                let parts: Vec<String> = crate::search::index_text(w).split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).map(str::to_owned).collect();
                (!parts.is_empty()).then(|| if w.chars().count() >= 4 && parts.len() == 1 { format!("\"{}\"*", parts[0]) } else { format!("\"{}\"", parts.join(" ")) })
            })
            .collect();
        if terms.is_empty() || limit == 0 {
            return Ok((vec![], vec![]));
        }
        let expr = terms.join(" OR ");
        let visible = "SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')";
        let sql = format!(
            "WITH m AS MATERIALIZED (SELECT rowid id,bm25(mail_fts,6.0,2.0,8.0,3.0) r FROM mail_fts WHERE mail_fts MATCH ?1 ORDER BY r LIMIT {MATCHES})
             SELECT e.a,e.conversation,e.id,e.author,e.endpoint,e.date_ms,c.title,e.preview,
               (SELECT substr(readable,1,65536) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1),
               m.r/(1.0+max(0,?2-e.date_ms)/31536000000.0) s,
               coalesce((SELECT bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category)='People'
             FROM m CROSS JOIN entries e ON e.row_id=m.id CROSS JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation)
             WHERE e.a IN({visible}) AND EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',e.a,e.conversation)) AND NOT {} AND NOT {}
             ORDER BY s LIMIT {READ}",
            crate::projection::unsent(&self.db, "e")?,
            crate::projection::put_away(&self.db, "e")?
        );
        type Found = (String, String, String, String, Option<String>, i64, String, String, Option<String>, f64, bool);
        let rows: Vec<Found> = self
            .db
            .prepare(&sql)?
            .query_map(rusqlite::params![expr, now_ms], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out: Vec<(Passage, f64)> = vec![];
        let mut broken = vec![];
        for (account, conversation, entry, author, endpoint, date_ms, subject, preview, readable, rank, person) in rows {
            let said = readable.as_deref().unwrap_or(&preview);
            // One that can't be read costs only itself.
            let read = || {
                crate::break_on_purpose("ask", said);
                let own = know_text::own_text(said);
                know_text::best_passage(&own, &words, want, PASSAGE).or_else(|| {
                    let above = format!("{author} {} {subject}", endpoint.as_deref().unwrap_or(""));
                    (at_least > 0 && know_text::hits(&above, &words) > 0).then(|| (own.trim().chars().take(PASSAGE).collect(), 0.0))
                })
            };
            let best = inbox_domain::caught::once(|| ("passage", &account, &entry, said.len(), question), read);
            let Some(best) = best else {
                broken.push((account, conversation));
                continue;
            };
            let Some((text, fit)) = best else { continue };
            // The words it covers anywhere (its sender, its subject, the passage), then those in
            // the passage itself, then the shape the question asks for.
            let named = format!("{author} {} {subject} {text}", endpoint.as_deref().unwrap_or(""));
            // Mail from a person answers a person's question before a notice quoting someone does.
            let score = know_text::hits(&named, &words) as f32 + 0.5 * know_text::hits(&text, &words) as f32 + if want == Want::Other { 0.0 } else { fit.fract() } + if person { 1.0 } else { 0.0 };
            out.push((Passage { account, conversation, entry, author, endpoint, date_ms, subject, text, score }, rank));
        }
        // Best first; between equals, the index's rank (more negative is better).
        out.sort_by(|(a, ra), (b, rb)| b.score.total_cmp(&a.score).then(ra.total_cmp(rb)));
        // Only what comes close to the best: a passing mention a full word behind isn't a source.
        let mut kept: Vec<Passage> = vec![];
        for (p, _) in out {
            if kept.len() >= limit || kept.len() >= at_least && kept.first().is_some_and(|best| p.score <= best.score - 1.0) {
                break;
            }
            if !kept.iter().any(|k| k.account == p.account && k.conversation == p.conversation) && !leave_out(&p) {
                kept.push(p);
            }
        }
        Ok((kept, broken))
    }
}

/// Who a conversation waits on, by its newest message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// Someone asked the person something, and the person hasn't answered (is:unanswered).
    OnYou,
    /// The person asked something, and no one has answered (is:waiting).
    OnThem,
    /// The person said they would do something, and hasn't yet (is:promised; promises.rs).
    Promised,
}

/// How far back a conversation can still be waiting: on the person, two weeks; on someone
/// else, five.
const ON_YOU: i64 = 14 * 86_400_000;
const ON_THEM: i64 = 35 * 86_400_000;
/// A question the person asked is waiting only once it's had a moment to be answered.
const ASKED_AGO: i64 = 12 * 3_600_000;
/// Conversations looked at, newest first.
const LOOKED_AT: usize = 1500;

thread_local! {
    /// The last waiting() answer on this thread's connection, by (file, the database's version as
    /// this connection sees it, which kind, the minute): a search pages and types through the same
    /// answer, and the brief reads it again only when mail changed.
    #[allow(clippy::type_complexity, reason = "one cache entry")]
    static WAITING: std::cell::RefCell<Option<((String, i64, bool, i64), Vec<(String, String, i64)>)>> = const { std::cell::RefCell::new(None) };
}

impl Store {
    /// The conversations waiting, newest first, as (account, conversation, the newest message's
    /// date). On you: it's still in an inbox (one marked done isn't waiting), its newest message
    /// is someone else's, sent to the person (in To, at one of their addresses), mail from a
    /// person rather than in bulk, and it asks something of its reader. On them: its newest message is the person's own and asks something, and was sent
    /// more than twelve hours ago. Drafts don't count as a newest message; Spam and Trash are left
    /// out; the demo's mail only while there's no other.
    pub fn waiting(&self, kind: Waiting, now_ms: i64) -> Result<Vec<(String, String, i64)>> {
        if kind == Waiting::Promised {
            return Ok(self.promises(&inbox_api::LocalClock::system(now_ms))?.into_iter().map(|p| (p.account, p.conversation, p.sent_ms)).collect());
        }
        let version: i64 = self.db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        let key = (self.db.path().unwrap_or_default().to_owned(), version, kind == Waiting::OnYou, now_ms / 60_000);
        if let Some(hit) = WAITING.with(|c| c.borrow().as_ref().filter(|(k, _)| *k == key).map(|(_, v)| v.clone())) {
            return Ok(hit);
        }
        let own = self.every_own_address()?;
        let own_json = serde_json::to_string(&own).unwrap_or_else(|_| "[]".into());
        // Whose the newest message is, decided here before the limit: the person's own for them,
        // someone else's (from a person, not bulk) for the person.
        let author = match kind {
            Waiting::OnThem | Waiting::Promised => "lower(trim(coalesce(e.endpoint,''))) IN (SELECT value FROM json_each(?3))",
            Waiting::OnYou => "lower(trim(coalesce(e.endpoint,''))) NOT IN (SELECT value FROM json_each(?3)) AND coalesce((SELECT bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category)='People'",
        };
        let since = now_ms - if kind == Waiting::OnYou { ON_YOU } else { ON_THEM };
        let visible = "SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')";
        let sql = format!(
            "SELECT c.a,c.id,e.id,e.endpoint,e.date_ms,e.preview,
               (SELECT substr(readable,1,16384) FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1),
               coalesce((SELECT bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category)
             FROM conversations c INDEXED BY by_date
             CROSS JOIN entries e ON e.a=c.a AND e.id=(SELECT e2.id FROM entries e2 WHERE e2.a=c.a AND e2.conversation=c.id
               AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e2.a,e2.id) AND b.role='drafts')
               ORDER BY e2.date_ms DESC,e2.id DESC LIMIT 1)
             WHERE c.last_ms>=?1 AND c.a IN({visible}) AND EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=(?2,c.a,c.id)) AND {author}
             ORDER BY c.last_ms DESC,c.a,c.id LIMIT {LOOKED_AT}"
        );
        type Newest = (String, String, String, Option<String>, i64, String, Option<String>, String);
        let rows: Vec<Newest> = self
            .db
            .prepare(&sql)?
            .query_map(rusqlite::params![since, if kind == Waiting::OnYou { "@inboxes" } else { "@live" }, own_json], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut to_me = self.db.prepare_cached("SELECT lower(trim(endpoint)) FROM recipients WHERE a=?1 AND entry=?2 AND role='to' AND endpoint IS NOT NULL")?;
        let mut out = vec![];
        for (a, conversation, entry, endpoint, date_ms, preview, readable, bundle) in rows {
            let mine = endpoint.as_deref().is_some_and(|e| own.contains(&e.trim().to_lowercase()));
            let fits = match kind {
                Waiting::OnYou => !mine && bundle == "People" && to_me.query_map([&a, &entry], |r| r.get::<_, String>(0))?.filter_map(|v| v.ok()).any(|v| own.contains(&v)),
                Waiting::OnThem | Waiting::Promised => mine && date_ms <= now_ms - ASKED_AGO,
            };
            let said = readable.as_deref().unwrap_or(&preview);
            let asks = || {
                crate::break_on_purpose("asks", said);
                know_text::asks(said)
            };
            if fits && inbox_domain::caught::once(|| ("asks", &a, &entry, said.len()), asks).unwrap_or(false) {
                out.push((a, conversation, date_ms));
            }
        }
        WAITING.with(|c| *c.borrow_mut() = Some((key, out.clone())));
        Ok(out)
    }
}

/// One thing the morning brief names: its conversation, who (or what) it is, and when.
#[derive(Clone, Debug)]
pub struct Named {
    pub account: String,
    pub conversation: String,
    /// The sender's name as stored with their address (the brief takes their first name), or an
    /// invitation's title.
    pub who: String,
    pub address: Option<String>,
    pub subject: String,
    pub at_ms: i64,
}

/// Conversations each of the brief's lists names, at most: the app says three, one person once
/// and only the place's account's, so it's given enough to choose from.
const NAMED: usize = 50;

/// What the morning brief says, from the mail here.
#[derive(Clone, Debug, Default)]
pub struct Morning {
    /// Conversations from people that came in since last night and are unread, newest first
    /// (at most NAMED), and how many there are.
    pub overnight: Vec<Named>,
    pub overnight_total: usize,
    /// Invitations that start today, soonest first (at most two).
    pub today: Vec<Named>,
    /// Reminders that come back today, soonest first (at most two).
    pub back: Vec<Named>,
    /// Conversations still waiting on the person from before last night, newest first (at most
    /// NAMED), and how many.
    pub waiting: Vec<Named>,
    pub waiting_total: usize,
}

impl Store {
    /// The morning brief: what came in from people since `since_ms` (unread, in an inbox, the
    /// newest message someone else's), what's on today (`day` is today's start and end, UTC ms)
    /// and who's waiting on the person. The demo's mail only while there's no other.
    /// `doubted`: whether a message (account, entry, its author, address and preview) only looks
    /// like someone it isn't; the brief names no one by such mail and doesn't count it.
    pub fn morning(&self, since_ms: i64, day: (i64, i64), now_ms: i64, doubted: &mut Doubted<'_>) -> Result<Morning> {
        let own = self.every_own_address()?;
        let visible = "SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')";
        let newest = "SELECT e2.id FROM entries e2 WHERE e2.a=c.a AND e2.conversation=c.id ORDER BY e2.date_ms DESC,e2.id DESC LIMIT 1";
        let sql = format!(
            "SELECT c.a,c.id,e.author,e.endpoint,c.title,e.date_ms,e.id,e.preview FROM scope_slot x CROSS JOIN conversations c ON (c.a,c.id)=(x.a,x.id)
             CROSS JOIN entries e ON e.a=c.a AND e.id=({newest})
             WHERE x.scope='@inboxes' AND c.last_ms>=?1 AND c.a IN({visible})
               AND coalesce((SELECT bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category)='People'
               AND EXISTS(SELECT 1 FROM entries u WHERE u.a=c.a AND u.conversation=c.id AND u.unread)
             ORDER BY c.last_ms DESC,c.a,c.id LIMIT 200"
        );
        let mut m = Morning::default();
        type Row = (String, String, String, Option<String>, String, i64, String, String);
        let rows: Vec<Row> = self.db.prepare(&sql)?.query_map([since_ms], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?.collect::<rusqlite::Result<_>>()?;
        for (account, conversation, who, address, subject, at_ms, entry, preview) in rows {
            if address.as_deref().is_some_and(|e| own.contains(&e.trim().to_lowercase())) || doubted(&account, &entry, &who, address.as_deref(), &preview) {
                continue;
            }
            m.overnight_total += 1;
            if m.overnight.len() < NAMED {
                m.overnight.push(Named { account, conversation, who, address, subject, at_ms });
            }
        }
        let live = "EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',e.a,e.conversation))";
        // Every version of the invitations in conversations with one today, newest message first:
        // an updated invitation is another row, and only its newest says when it is.
        let invites = format!(
            "SELECT e.a,e.conversation,i.title,c.title,i.start_ms FROM invites i JOIN entries e ON (e.a,e.id)=(i.a,i.entry) JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation)
             WHERE e.a IN({visible}) AND {live} AND i.start_ms IS NOT NULL
               AND EXISTS(SELECT 1 FROM invites i2 JOIN entries e2 ON (e2.a,e2.id)=(i2.a,i2.entry) WHERE e2.a=e.a AND e2.conversation=e.conversation AND i2.start_ms>=?1 AND i2.start_ms<?2)
             ORDER BY e.date_ms DESC,e.id DESC LIMIT 60"
        );
        let invites: Vec<Named> = self
            .db
            .prepare(&invites)?
            .query_map(rusqlite::params![day.0, day.1], |r| Ok(Named { account: r.get(0)?, conversation: r.get(1)?, who: r.get::<_, Option<String>>(2)?.unwrap_or_default(), address: None, subject: r.get(3)?, at_ms: r.get(4)? }))?
            .collect::<rusqlite::Result<_>>()?;
        // Each event once, as its newest version has it; those still ahead today, soonest first.
        let mut newest: Vec<Named> = vec![];
        for n in invites {
            if !newest.iter().any(|t| t.who.eq_ignore_ascii_case(&n.who) && t.account == n.account && t.conversation == n.conversation) {
                newest.push(n);
            }
        }
        newest.retain(|n| n.at_ms >= day.0.max(now_ms) && n.at_ms < day.1);
        newest.sort_by_key(|n| n.at_ms);
        newest.truncate(2);
        m.today = newest;
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='snoozes')", [], |r| r.get::<_, bool>(0))? {
            let back = format!("SELECT s.a,s.conversation,c.title,s.until_ms FROM snoozes s JOIN conversations c ON (c.a,c.id)=(s.a,s.conversation) WHERE s.state='away' AND s.until_ms>=?1 AND s.until_ms<?2 AND s.a IN({visible}) AND EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',s.a,s.conversation)) ORDER BY s.until_ms LIMIT 2");
            m.back = self
                .db
                .prepare(&back)?
                .query_map(rusqlite::params![now_ms.max(day.0), day.1], |r| Ok(Named { account: r.get(0)?, conversation: r.get(1)?, who: String::new(), address: None, subject: r.get(2)?, at_ms: r.get(3)? }))?
                .collect::<rusqlite::Result<_>>()?;
        }
        // Still waiting from before last night (what came since is named above).
        let waiting: Vec<(String, String, i64)> = self.waiting(Waiting::OnYou, now_ms)?.into_iter().filter(|(_, _, at)| *at < since_ms).collect();
        // Who's waiting: the newest message as waiting() read it (a draft of the person's isn't).
        let mut who = self.db.prepare_cached("SELECT e.author,e.endpoint,c.title,e.id,e.preview FROM entries e JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation) WHERE e.a=?1 AND e.conversation=?2 AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='drafts') ORDER BY e.date_ms DESC,e.id DESC LIMIT 1")?;
        for (account, conversation, at_ms) in waiting {
            let (name, address, subject, entry, preview): (String, Option<String>, String, String, String) = who.query_row([&account, &conversation], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
            if doubted(&account, &entry, &name, address.as_deref(), &preview) {
                continue;
            }
            m.waiting_total += 1;
            if m.waiting.len() < NAMED {
                m.waiting.push(Named { account, conversation, who: name, address, subject, at_ms });
            }
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::SenderMatch;
    use crate::Store;
    use inbox_source as s;

    #[test]
    fn newer_from_sender_scopes_account_time_live_and_sender() {
        let dir = std::env::temp_dir().join(format!("inbox-store-newer-sender-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        struct Clean(std::path::PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = Clean(dir.clone());
        let mut st = Store::create(&dir, None, true).expect("create");
        st.init_outbox().expect("outbox");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let folder = |key: &str, role| s::Collection { key: key.into(), name: key.into(), role };
        for acct in ["work", "other"] {
            st.register(&s::Discovery {
                account: acct.into(),
                name: acct.into(),
                source_kind: "imap".into(),
                identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some(format!("jordan@{acct}.example")) },
                mark_hue: 0.5,
                filing: s::Filing::Folders,
                capabilities: vec![],
                stream: "main".into(),
                collections: vec![folder("inbox", s::Role::Inbox), folder("drafts", s::Role::Drafts), folder("trash", s::Role::Trash)],
                label_colors: vec![],
            })
            .expect("register");
        }
        let mut add = |acct: &str, id: &str, addr: &str, date_ms: i64, box_id: &str| {
            st.ingest(
                acct,
                "main",
                s::ChangePage {
                    changes: vec![
                        s::Change::Conversation(s::Conversation { key: id.into(), title: id.into(), last_ms: date_ms, category: "Updates".into(), team: false }),
                        s::Change::Entry(s::Entry {
                            size_estimate: None,
                            key: format!("{id}-1"),
                            conversation: id.into(),
                            author: s::Actor { name: "Harbor Electric".into(), endpoint: Some(addr.into()) },
                            to: vec![],
                            cc: vec![],
                            date_ms,
                            preview: "hello".into(),
                            unread: true,
                            starred: false,
                            collections: vec![box_id.into()],
                            parts: vec![],
                            quoted: None,
                            invite: None,
                        }),
                    ],
                    end: s::PageEnd::Complete("1".into()),
                },
            )
            .expect("ingest");
        };

        add("work", "old", "billing@harborelectric.example", 1_000, "inbox");
        add("work", "same_dom", "receipts@harborelectric.example", 2_000, "inbox");
        add("work", "sub_dom", "pay@mail.harborelectric.example", 3_000, "inbox");
        add("work", "draft", "billing@harborelectric.example", 4_000, "drafts");
        add("work", "trashed", "billing@harborelectric.example", 5_000, "trash");
        add("work", "lookalike", "billing@not-harborelectric.example", 6_000, "inbox");
        add("work", "suffix_spoof", "billing@harborelectric.example.bad.example", 7_000, "inbox");
        add("other", "cross_acct", "billing@harborelectric.example", 8_000, "inbox");
        add("work", "free_one", "alex@freebox.example", 2_500, "inbox");
        add("work", "free_two", "sam@freebox.example", 3_500, "inbox");
        while st.search_backlog().unwrap_or(0) > 0 {
            st.index_some().expect("index");
        }

        let dom = st.newer_from_sender("work", SenderMatch::Domain("harborelectric.example"), 1_000, 4).expect("domain");
        assert_eq!(dom, vec!["sub_dom", "same_dom"]);

        let exact = st.newer_from_sender("work", SenderMatch::Address("alex@freebox.example"), 1_000, 4).expect("address");
        assert_eq!(exact, vec!["free_one"]);
    }
}
