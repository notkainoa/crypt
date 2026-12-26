//! Store-side inputs for the client projections. Summary queries never select original body blobs.
use crate::{Error, Result, Store};
use inbox_api::mail::MailAction;
use rusqlite::{OptionalExtension, params};
pub use inbox_api::mail::{AccountInfo, BoxBackfill, BoxInfo, Card, Count, FileInfo, Header, Invitation, Person};

/// SQL: the message `e` (an entries row) is a draft on the server.
pub(crate) fn draft(e: &str) -> String {
    format!("EXISTS(SELECT 1 FROM memberships dm CROSS JOIN collections db ON (db.a,db.id)=(dm.a,dm.box) WHERE (dm.a,dm.entry)=({e}.a,{e}.id) AND db.role='drafts')")
}
/// SQL: the person wrote message `e` (an entries row) and hasn't sent it: it is in Drafts, or the server
/// marks it so in a folder nobody has named yet. (Some servers leave the mark on what went: Sent wins.
/// Mail from somebody else can carry it too, once it was moved or imported: in the inbox it is mail,
/// unless it is from nobody yet.)
/// Whatever is sorted or goes to an AI asks this and `put_away`, not `draft`, which is about the folder.
pub(crate) fn unsent(db: &rusqlite::Connection, e: &str) -> Result<String> {
    let drafted = draft(e);
    if !there(db, "mail_signals")? {
        return Ok(drafted);
    }
    let mark = inbox_source::Signals::DRAFT;
    let is_in = |role: &str| format!("EXISTS(SELECT 1 FROM memberships dm CROSS JOIN collections db ON (db.a,db.id)=(dm.a,dm.box) WHERE (dm.a,dm.entry)=({e}.a,{e}.id) AND db.role='{role}')");
    let own = own(db, e)?;
    Ok(format!(
        "({drafted} OR EXISTS(SELECT 1 FROM mail_signals ds WHERE (ds.a,ds.entry)=({e}.a,{e}.id) AND ds.bits&{mark}) AND NOT {} AND (NOT {} OR trim(coalesce({e}.endpoint,''))='' OR {own}))",
        is_in("sent"),
        is_in("inbox")
    ))
}
/// SQL: message `e` is from an address of the person's own (those `own_addresses` gives).
pub(crate) fn own(db: &rusqlite::Connection, e: &str) -> Result<String> {
    let mut own = format!("EXISTS(SELECT 1 FROM accounts wa WHERE wa.id={e}.a AND wa.endpoint=trim({e}.endpoint) COLLATE NOCASE)");
    for (table, address, only) in [("imap_accounts", "username", ""), ("account_address", "address", " AND wa.confirmed"), ("send_as", "address", "")] {
        if there(db, table)? {
            own.push_str(&format!(" OR EXISTS(SELECT 1 FROM {table} wa WHERE wa.a={e}.a AND wa.{address}=trim({e}.endpoint) COLLATE NOCASE{only})"));
        }
    }
    Ok(format!("({own})"))
}
/// SQL: conversation `c` of account `a` has a message that was sent or received and is still there. What
/// is sorted by itself, counted as waiting for it, or found for a question goes by this one rule.
pub(crate) fn mail_is_here(db: &rusqlite::Connection, a: &str, c: &str) -> Result<String> {
    Ok(format!("EXISTS(SELECT 1 FROM entries o WHERE o.a={a} AND o.conversation={c} AND NOT {} AND NOT {})", unsent(db, "o")?, put_away(db, "o")?))
}
/// SQL: message `e` is in Trash or Spam, also where the person chose which folder is Trash.
pub(crate) fn put_away(db: &rusqlite::Connection, e: &str) -> Result<String> {
    let chosen = if there(db, "write_policy")? { " OR gb.id=(SELECT trash FROM write_policy gp WHERE gp.a=gb.a)" } else { "" };
    Ok(format!("EXISTS(SELECT 1 FROM memberships gm CROSS JOIN collections gb ON (gb.a,gb.id)=(gm.a,gm.box) WHERE (gm.a,gm.entry)=({e}.a,{e}.id) AND (gb.role IN ('junk','trash'){chosen}))"))
}
/// SQL: what collection `b` is, the folder the person chose as Trash with the rest.
pub(crate) fn role_of(db: &rusqlite::Connection, b: &str) -> Result<String> {
    Ok(if there(db, "write_policy")? { format!("CASE WHEN {b}.id=(SELECT trash FROM write_policy p WHERE p.a={b}.a) THEN 'trash' ELSE {b}.role END") } else { format!("{b}.role") })
}
fn there(db: &rusqlite::Connection, table: &str) -> Result<bool> {
    Ok(db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)")?.query_row([table], |r| r.get(0))?)
}
/// SQL: latest pending write_patch.desired for one `(a, entry, field)`, looked up via the
/// `write_job_entry(entry, j)` index instead of scanning the `write_latest` window-function view.
pub(crate) fn write_latest_expr(a: &str, entry: &str, field: &str) -> String {
    format!(
        "(SELECT p.desired FROM write_job j JOIN write_group g ON g.id=j.op JOIN write_patch p ON p.j=j.j WHERE j.entry={entry} AND g.a={a} AND p.field={field} AND j.state IN ('queued','handed','sending','uncertain','waiting','accepted') ORDER BY j.j DESC LIMIT 1)"
    )
}
/// SQL CTE fragments defining `edge(a, entry, box)` for a bounded materialized CTE `d(a, id, ...)`,
/// avoiding full-table materialization of the `effective` and `write_memberships` window views.
fn scoped_edges_cte(writes: bool, queued: bool) -> &'static str {
    match (writes, queued) {
        (false, false) => "edge AS MATERIALIZED(SELECT m.a,m.entry,m.box FROM d CROSS JOIN memberships m ON (m.a,m.entry)=(d.a,d.id))",
        (false, true) => "pend AS MATERIALIZED(SELECT p.a,p.entry,p.box,p.desired,row_number() OVER(PARTITION BY p.a,p.entry,p.box ORDER BY p.op DESC) n FROM patches p JOIN ops o ON o.a=p.a AND o.id=p.op WHERE o.state='queued'),
      edge AS MATERIALIZED(SELECT m.a,m.entry,m.box FROM d CROSS JOIN memberships m ON (m.a,m.entry)=(d.a,d.id) WHERE NOT EXISTS(SELECT 1 FROM pend p WHERE (p.a,p.entry,p.box)=(m.a,m.entry,m.box))
        UNION ALL SELECT p.a,p.entry,p.box FROM pend p WHERE p.n=1 AND p.desired=1 AND (p.a,p.entry) IN (SELECT a,id FROM d))",
        (true, false) => "wl AS MATERIALIZED(SELECT a,entry,field,desired FROM (SELECT g.a,j.entry,p.field,p.desired,row_number() OVER(PARTITION BY g.a,j.entry,p.field ORDER BY j.j DESC) n FROM d CROSS JOIN write_job j ON j.entry=d.id JOIN write_group g ON g.id=j.op AND g.a=d.a JOIN write_patch p ON p.j=j.j WHERE j.state IN ('queued','handed','sending','uncertain','waiting','accepted') AND p.field LIKE 'box:%') WHERE n=1),
      edge AS MATERIALIZED(SELECT m.a,m.entry,m.box FROM d CROSS JOIN memberships m ON (m.a,m.entry)=(d.a,d.id) WHERE NOT EXISTS(SELECT 1 FROM wl l WHERE (l.a,l.entry,l.field)=(m.a,m.entry,'box:'||m.box))
        UNION ALL SELECT a,entry,substr(field,5) FROM wl WHERE desired)",
        (true, true) => "pend AS MATERIALIZED(SELECT p.a,p.entry,p.box,p.desired,row_number() OVER(PARTITION BY p.a,p.entry,p.box ORDER BY p.op DESC) n FROM patches p JOIN ops o ON o.a=p.a AND o.id=p.op WHERE o.state='queued'),
      eff AS MATERIALIZED(SELECT m.a,m.entry,m.box FROM d CROSS JOIN memberships m ON (m.a,m.entry)=(d.a,d.id) WHERE NOT EXISTS(SELECT 1 FROM pend p WHERE (p.a,p.entry,p.box)=(m.a,m.entry,m.box))
        UNION ALL SELECT p.a,p.entry,p.box FROM pend p WHERE p.n=1 AND p.desired=1 AND (p.a,p.entry) IN (SELECT a,id FROM d)),
      wl AS MATERIALIZED(SELECT a,entry,field,desired FROM (SELECT g.a,j.entry,p.field,p.desired,row_number() OVER(PARTITION BY g.a,j.entry,p.field ORDER BY j.j DESC) n FROM d CROSS JOIN write_job j ON j.entry=d.id JOIN write_group g ON g.id=j.op AND g.a=d.a JOIN write_patch p ON p.j=j.j WHERE j.state IN ('queued','handed','sending','uncertain','waiting','accepted') AND p.field LIKE 'box:%') WHERE n=1),
      edge AS MATERIALIZED(SELECT e.a,e.entry,e.box FROM eff e WHERE NOT EXISTS(SELECT 1 FROM wl l WHERE (l.a,l.entry,l.field)=(e.a,e.entry,'box:'||e.box))
        UNION ALL SELECT a,entry,substr(field,5) FROM wl WHERE desired)",
    }
}
/// SQL: the message `e` is one of its conversation's messages: not a draft, unless drafts are all
/// it has. A saved draft (a reply being written) says nothing of who a conversation is from, what
/// it says or when it last moved.
fn real(e: &str) -> String {
    format!("(NOT {} OR NOT EXISTS(SELECT 1 FROM entries o WHERE (o.a,o.conversation)=({e}.a,{e}.conversation) AND NOT {}))", draft(e), draft("o"))
}
/// SQL: the row of a conversation's newest message (`c`: "x.a,x.id"), drafts only when they are all.
pub(crate) fn newest(c: &str, what: &str) -> String {
    format!("coalesce((SELECT {what} FROM entries e WHERE (e.a,e.conversation)=({c}) AND NOT {} ORDER BY date_ms DESC,id DESC LIMIT 1),(SELECT {what} FROM entries e WHERE (e.a,e.conversation)=({c}) ORDER BY date_ms DESC,id DESC LIMIT 1))", draft("e"))
}
pub const INBOXES: &str = "@inboxes";
pub const STARRED: &str = "@starred";
/// The local Inbox shows conversations whose latest message is at most 30 days old.
pub(crate) fn inbox_cutoff(now_ms: i64) -> i64 {
    now_ms.saturating_sub(30 * 86_400_000)
}

#[derive(Clone, Copy)]
pub struct ListScope<'a> {
    pub id: &'a str,
    pub(crate) since: i64,
    /// Treat `fresh_old` as empty while a background `reset_fresh` is pending on the writer.
    pub ignore_fresh: bool,
    /// Exclude pinned conversations from regular day buckets / segments (they are rendered in
    /// their own Pinned group at the top of the list).
    pub exclude_pinned: bool,
    /// Only this account's rows of a scope that holds every account's: one account's Home tabs
    /// are its share of the whole Home's, by the same decisions.
    pub account: Option<&'a str>,
}

/// The accounts whose rows a list shows, as its queries ask.
const SHOWN_ACCOUNTS: &str = "SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')";

impl ListScope<'_> {
    pub fn is_inbox(self) -> bool { self.since != i64::MIN }

    /// A list query held to `account`, where the scope has one. The id goes in as an SQL string
    /// literal (its quotes doubled, all a literal needs), so no query's parameters move.
    fn of_account(self, sql: &str) -> String {
        match self.account {
            None => sql.to_owned(),
            Some(a) => {
                debug_assert!(sql.contains(SHOWN_ACCOUNTS), "a list query that names no accounts");
                sql.replace(SHOWN_ACCOUNTS, &format!("SELECT '{}'", a.replace('\'', "''")))
            }
        }
    }

    /// The oldest date a span of this list holds: one bound, the later of the list's own and the
    /// span's. Given both, SQLite looks the index up by one of them and reads its way to the
    /// other: every conversation older than the span, for a list with no window.
    fn from(self, span: Option<(i64, i64)>) -> i64 { span.map_or(self.since, |(lo, _)| lo.max(self.since)) }

    // slot_date can skip the archive; a returned reminder may sort above its actual last message.
    pub(crate) fn slots(self, parameter: &str, index: &str) -> String {
        let last = if self.since == i64::MIN { String::new() } else {
            format!(" AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(s.a,s.id) AND c.last_ms>={parameter})")
        };
        let pin = if self.exclude_pinned {
            " AND NOT EXISTS(SELECT 1 FROM pinned_conversation pc WHERE (pc.a,pc.conversation)=(s.a,s.id))"
        } else {
            ""
        };
        let only = self.account.map(|a| format!(" AND s.a='{}'", a.replace('\'', "''"))).unwrap_or_default();
        format!("(SELECT s.* FROM scope_slot s {index} WHERE s.scope=?1 AND s.date>={parameter}{last}{pin}{only})")
    }
}

/// Bumped when every conversation must be published again (new scopes, new filing).
const PROJECTION_SCHEMA: i64 = 3;
/// After it: one step of its own, for the conversations it is about (below).
const DRAFTS_IN_PLACE: i64 = 4;
/// Mail in Trash or Spam is listed in no label it keeps.
const LABELS_LIVE: i64 = 5;
/// Archive: Gmail's All mail without its inbox (and without what was only sent), and every
/// folder account's Archive, listed together as `@archive`.
const ARCHIVE_SCOPE: i64 = 6;
pub struct Catalog {
    pub accounts: Vec<AccountInfo>,
    pub boxes: Vec<BoxInfo>,
    /// Unified role scopes across the visible accounts, in sidebar order: Inbox, Starred,
    /// Drafts, Sent, All mail, Spam, Trash. Roles no account has are left out.
    pub unified: Vec<BoxInfo>,
    pub inbox: Count,
    pub starred: Count,
}
/// Unified role scopes: ID, display name and the collection role they gather.
pub const UNIFIED: [(&str, &str, &str); 8] = [
    (INBOXES, "Inbox", "inbox"),
    (STARRED, "Starred", "flagged"),
    ("@drafts", "Drafts", "drafts"),
    ("@sent", "Sent", "sent"),
    ("@live", "All mail", "all"),
    ("@archive", "Archive", "archive"),
    ("@junk", "Spam", "junk"),
    ("@trash", "Trash", "trash"),
];
/// Sidebar order of a role; custom labels and folders follow the standard ones.
pub fn role_rank(role: &str) -> u8 {
    match role {
        "inbox" => 0,
        "flagged" => 1,
        "drafts" => 2,
        "sent" => 3,
        "archive" => 4,
        "all" => 5,
        "junk" => 6,
        "trash" => 7,
        "custom" => 8,
        "important" => 9,
        "unread" => 10,
        "category" => 11,
        _ => 12,
    }
}
/// Gmail lists system labels by their IDs ("SENT", "CATEGORY_UPDATES"); give them the words
/// people know. Everything else keeps its own name.
fn display_name(kind: &str, id: &str, name: &str, role: &str) -> String {
    if kind == "google" && id.rsplit(":g:l:").next() == Some(name) {
        let known = match name {
            "INBOX" => Some("Inbox"),
            "SENT" => Some("Sent"),
            "DRAFT" => Some("Drafts"),
            "TRASH" => Some("Trash"),
            "SPAM" => Some("Spam"),
            "STARRED" => Some("Starred"),
            "IMPORTANT" => Some("Important"),
            "UNREAD" => Some("Unread"),
            "CHAT" => Some("Chat"),
            "CATEGORY_PERSONAL" => Some("Primary"),
            "CATEGORY_SOCIAL" => Some("Social"),
            "CATEGORY_PROMOTIONS" => Some("Promotions"),
            "CATEGORY_UPDATES" => Some("Updates"),
            "CATEGORY_FORUMS" => Some("Forums"),
            _ => None,
        };
        if let Some(k) = known {
            return k.into();
        }
        if role != "custom" && name.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
            let words = name.to_ascii_lowercase().replace('_', " ");
            let mut c = words.chars();
            return c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default();
        }
    }
    if role == "inbox" && name.eq_ignore_ascii_case("inbox") {
        return "Inbox".into();
    }
    name.into()
}
/// Nest one account's boxes by their "/"-separated names and put them in sidebar order.
fn arrange(kind: &str, mut boxes: Vec<BoxInfo>) -> Vec<BoxInfo> {
    let raw: Vec<String> = boxes.iter().map(|b| b.name.clone()).collect();
    let find = |prefix: &str| {
        raw.iter()
            .position(|n| n == prefix)
            .or_else(|| raw.iter().position(|n| n.eq_ignore_ascii_case(prefix)))
    };
    let mut parents = vec![None; boxes.len()];
    for (i, name) in raw.iter().enumerate() {
        let mut end = name.len();
        while let Some(cut) = name[..end].rfind('/') {
            end = cut;
            if end == 0 {
                break;
            }
            if let Some(p) = find(&name[..end]).filter(|&p| p != i) {
                parents[i] = Some(p);
                break;
            }
        }
    }
    for (i, b) in boxes.iter_mut().enumerate() {
        let mut depth = 0;
        let mut at = parents[i];
        while let Some(p) = at {
            depth += 1;
            if depth > 64 {
                break;
            }
            at = parents[p];
        }
        b.depth = depth;
        b.leaf = match parents[i] {
            Some(p) => raw[i][raw[p].len()..].trim_start_matches('/').to_string(),
            None => raw[i].clone(),
        };
        b.hidden = matches!(b.role.as_str(), "category" | "system" | "unread" | "important");
        b.name = display_name(kind, &b.id, &raw[i], &b.role);
        if parents[i].is_none() {
            b.leaf = b.name.clone();
        }
    }
    let ids: Vec<String> = boxes.iter().map(|b| b.id.clone()).collect();
    for (i, b) in boxes.iter_mut().enumerate() {
        b.parent = parents[i].map(|p| ids[p].clone());
    }
    // Order by the top-level ancestor's role, then by the path's segments without case, so a
    // label's children follow it.
    let key = |i: usize| {
        let mut top = i;
        let mut guard = 0;
        while let Some(p) = parents[top] {
            top = p;
            guard += 1;
            if guard > 64 {
                break;
            }
        }
        let path: Vec<String> = raw[i].split('/').map(str::to_lowercase).collect();
        (role_rank(&boxes[top].role), boxes[top].role != "custom" && top != i, path, i)
    };
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    order.sort_by_key(|&i| key(i));
    let mut slots: Vec<Option<BoxInfo>> = boxes.drain(..).map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}
pub struct StackHead {
    pub date: i64,
    pub sender: String,
    pub sender_address: Option<String>,
}

/// The most characters of a message's text `newest_message` gives.
pub const NEWEST_TEXT: usize = 65_536;
/// What the impostor guard reads of a conversation's newest message: the one its row's facts are
/// of (newest: not a draft, unless drafts are all it has), and nothing else.
pub struct NewestMessage {
    pub id: String,
    pub from: Person,
    /// Its own subject, where its headers are here. A conversation's title is its first message's.
    pub subject: Option<String>,
    pub unsubscribe: Option<inbox_api::mail::Unsubscribe>,
    pub preview: String,
    pub text: Option<String>,
}
pub struct Addresses {
    pub from: Vec<Person>,
    pub first_to: Option<Person>,
    /// The newest message's To and Cc, in order (at most 16).
    pub to: Vec<Person>,
    /// To and Cc of the newest message filed in Sent (at most 16).
    pub sent_to: Vec<Person>,
    pub boxes: Vec<String>,
    /// Aplos: the row's triage (Summary.triage), read for the page in one batch.
    pub triage: Option<inbox_api::ThreadTriageRow>,
}
/// Whether a program sent a message, from its headers' evidence, its sender and the provider's
/// category (Header::automated).
pub(crate) fn automated(db: &rusqlite::Connection, a: &str, entry: &str, from: &Option<String>) -> Result<Option<&'static str>> {
    let bits: Option<i64> = db.prepare_cached("SELECT bits FROM mail_signals WHERE a=?1 AND entry=?2")?.query_row([a, entry], |r| r.get(0)).optional()?;
    if let Some(b) = bits.map(inbox_source::Signals::from_bits).filter(|s| s.known) {
        if b.list {
            return Ok(Some("list"));
        }
        if b.auto {
            return Ok(Some("autoSubmitted"));
        }
        if b.bulk {
            return Ok(Some("bulk"));
        }
    }
    let local = from.as_deref().and_then(|v| v.split('@').next()).unwrap_or("").split('+').next().unwrap_or("").to_ascii_lowercase();
    let squashed: String = local.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if ["noreply", "donotreply", "notification", "notifications", "mailerdaemon", "bounce", "bounces", "automated", "postmaster"].contains(&squashed.as_str()) || squashed.starts_with("noreply") {
        return Ok(Some("noReply"));
    }
    let cat: bool = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM memberships WHERE a=?1 AND entry=?2 AND box IN (?1||':g:l:CATEGORY_PROMOTIONS',?1||':g:l:CATEGORY_SOCIAL',?1||':g:l:CATEGORY_UPDATES',?1||':g:l:CATEGORY_FORUMS'))")?.query_row([a, entry], |r| r.get(0))?;
    Ok(cat.then_some("category"))
}
impl Store {
    pub fn conversation_triage(&self, keys: &[inbox_api::Key], now_ms: i64) -> Result<Vec<inbox_api::ConversationTriage>> {
        let own = self.every_own_address()?;
        let waiting = self.waiting(crate::know::Waiting::OnYou, now_ms)?.into_iter()
            .map(|(a, c, _)| (a, c)).collect::<std::collections::HashSet<_>>();
        let mut row = self.db.prepare_cached(&format!(
            "SELECT e.id,e.author,e.endpoint,coalesce(trim(h.unsub),'')!=''
             FROM entries e LEFT JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id)
             WHERE e.row_id={}", newest("?1,?2", "e.row_id")))?;
        let mut triage = Vec::with_capacity(keys.len());
        for key in keys {
            let (entry, author, address, has_unsubscribe): (String, String, Option<String>, bool) =
                row.query_row([&key.account, &key.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            let last_sender_is_me = !crate::text::relayed(&author) && address.as_deref().is_some_and(|a| own.contains(&a.trim().to_lowercase()));
            let is_automated = has_unsubscribe || automated(&self.db, &key.account, &entry, &address)?.is_some();
            triage.push(inbox_api::ConversationTriage {
                key: key.clone(), last_sender_is_me, is_automated, has_unsubscribe,
                awaiting_my_reply: !is_automated && !last_sender_is_me && waiting.contains(&(key.account.clone(), key.id.clone())),
            });
        }
        Ok(triage)
    }

    pub fn demo_complete(&self) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT (SELECT count(*) FROM checkpoints c JOIN accounts a ON a.id=c.a WHERE a.kind='synthetic' AND c.stream='seed/v1' AND c.checkpoint='seed/v1' AND c.continuation IS NULL)=5 AND NOT EXISTS(SELECT 1 FROM ops WHERE state='queued')")?.query_row([],|r|r.get(0))?)
    }
    pub fn ensure_demo(&self, seed: u32, now: i64, offset: i32) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO demo VALUES(1,?1,?2,?3,1)",
            params![seed, now, offset],
        )?;
        Ok(())
    }
    pub fn list_scope<'a>(&self, id: &'a str, now_ms: i64) -> Result<ListScope<'a>> {
        let inbox = id == INBOXES || inbox_api::triage::windowed_scope(id) || self.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1 AND role='inbox')"
        )?.query_row([id], |r| r.get::<_, bool>(0))?;
        Ok(ListScope { id, since: if inbox { inbox_cutoff(now_ms) } else { i64::MIN }, ignore_fresh: false, exclude_pinned: false, account: None })
    }
    /// The accounts shown, as the catalog lists them, without its counts (a row needs only whose
    /// addresses are the person's: the whole catalog takes 20 ms on a large profile).
    fn has_active_writes(&self) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM write_job WHERE state IN ('queued','handed','sending','waiting','accepted','uncertain'))")?.query_row([], |r| r.get(0))?)
    }
    fn has_queued_ops(&self, account: Option<&str>) -> Result<bool> {
        match account {
            Some(a) => Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM ops WHERE a=?1 AND state='queued')")?.query_row([a], |r| r.get(0))?),
            None => Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM ops WHERE state='queued')")?.query_row([], |r| r.get(0))?),
        }
    }
    /// Lightweight single-mailbox metadata for `list::view_page`, avoiding a full `catalog()`
    /// tally aggregation on every list page and tab switch. Returns `(account, display_name, role)`.
    /// The account's inbox collection ID, if it has one (for batched moves back to inbox).
    pub fn account_inbox(&self, a: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .prepare_cached("SELECT id FROM collections WHERE a=?1 AND role='inbox' LIMIT 1")?
            .query_row([a], |r| r.get(0))
            .optional()?)
    }
    pub fn scope_box(&self, id: &str) -> Result<Option<(String, String, String)>> {
        let row: Option<(String, String, String, String)> = self
            .db
            .prepare_cached("SELECT b.a,b.name,b.role,a.kind FROM collections b JOIN accounts a ON a.id=b.a WHERE b.id=?1 AND (a.kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        Ok(row.and_then(|(a, name, role, kind)| {
            if kind == "google"
                && self
                    .db
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM retired_google_label WHERE a=?1 AND id=?2)")
                    .and_then(|mut s| s.query_row([a.as_str(), id], |r| r.get::<_, bool>(0)))
                    .unwrap_or(false)
            {
                return None;
            }
            let shown = display_name(&kind, id, &name, &role);
            Some((a, shown, role))
        }))
    }
    /// Fast 30-day inbox count for one scope using `scope_tally` for full days strictly after
    /// `cutoff_day`, scanning `scope_slot` only for the partial boundary day, and excluding
    /// returned snoozes whose underlying conversation is older than `since`.
    fn inbox_count_since(&self, scope: &str, since: i64, offset_ms: i64, has_snoozes: bool) -> Result<Count> {
        let cutoff_day = since - (since + offset_ms).rem_euclid(86_400_000);
        let next_day = cutoff_day + 86_400_000;
        let (mut total, mut unread): (usize, usize) = self
            .db
            .prepare_cached("SELECT coalesce(sum(n),0),coalesce(sum(n*u),0) FROM scope_tally WHERE scope=?1 AND day>=?2 AND a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))")?
            .query_row(params![scope, next_day], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let (bt, bu): (usize, usize) = self
            .db
            .prepare_cached("SELECT count(*),coalesce(sum(s.u),0) FROM scope_slot s INDEXED BY slot_date WHERE s.scope=?1 AND s.date>=?2 AND s.date<?3 AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(s.a,s.id) AND c.last_ms>=?2) AND s.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))")?
            .query_row(params![scope, since, next_day], |r| Ok((r.get(0)?, r.get(1)?)))?;
        total += bt;
        unread += bu;
        if has_snoozes {
            let (st, su): (usize, usize) = self
                .db
                .prepare_cached("SELECT count(*),coalesce(sum(x.u),0) FROM snoozes z CROSS JOIN scope_slot x ON (x.scope,x.a,x.id)=(?1,z.a,z.conversation) CROSS JOIN conversations c ON (c.a,c.id)=(z.a,z.conversation) WHERE z.state='returned' AND x.date>=?2 AND c.last_ms<?3 AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))")?
                .query_row(params![scope, next_day, since], |r| Ok((r.get(0)?, r.get(1)?)))?;
            total = total.saturating_sub(st);
            unread = unread.saturating_sub(su);
        }
        Ok(Count { total, unread })
    }
    pub fn shown_accounts(&self) -> Result<Vec<AccountInfo>> {
        Ok(self.db.prepare_cached("SELECT id,name,kind,identity_name,endpoint,hue,filing FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic') ORDER BY rowid")?
        .query_map([],|r|Ok(AccountInfo{id:r.get(0)?,name:r.get(1)?,kind:r.get(2)?,owner:r.get(3)?,address:r.get(4)?,hue:r.get(5)?,filing:r.get(6)?}))?.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn catalog(&self) -> Result<Catalog> {
        let accounts=self.shown_accounts()?;
        let mut counts=self.db.prepare_cached("SELECT scope,sum(n),sum(n*u) FROM scope_tally WHERE a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) GROUP BY scope")?
        .query_map([],|r|Ok((r.get::<_,String>(0)?,Count{total:r.get(1)?,unread:r.get(2)?})))?.collect::<rusqlite::Result<std::collections::HashMap<_,_>>>()?;
        let since = inbox_cutoff(inbox_api::LocalClock::now().now_ms);
        let offset_ms: i64 = self.db.prepare_cached("SELECT offset_ms FROM projection_zone")?.query_row([], |r| r.get(0))?;
        let has_snoozes: bool = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='snoozes')")?.query_row([], |r| r.get(0))?;
        let inboxes = self.db.prepare_cached("SELECT id FROM collections WHERE role='inbox'")?
            .query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for scope in inboxes
            .into_iter()
            .chain(std::iter::once(INBOXES.to_owned()))
            .chain(
                inbox_api::triage::BUCKET_SCOPES
                    .iter()
                    .copied()
                    .filter(|s| inbox_api::triage::windowed_scope(s))
                    .map(str::to_owned),
            )
        {
            counts.insert(scope.clone(), self.inbox_count_since(&scope, since, offset_ms, has_snoozes)?);
        }
        let mut boxes = Vec::new();
        let mut q=self.db.prepare_cached(if accounts.iter().any(|a|a.kind=="google"){
             "SELECT id,name,role FROM collections b WHERE a=?1 AND NOT EXISTS(SELECT 1 FROM retired_google_label l WHERE l.a=b.a AND l.id=b.id) ORDER BY rowid"
         }else{"SELECT id,name,role FROM collections WHERE a=?1 ORDER BY rowid"})?;
        let local = self.local_draft_counts()?;
        let mut roles = std::collections::BTreeSet::new();
        let colors: std::collections::HashMap<(String, String), (String, String)> = if self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='label_color')")?.query_row([], |r| r.get::<_, bool>(0))? {
            self.db.prepare_cached("SELECT a,id,bg,fg FROM label_color")?.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?))))?.collect::<rusqlite::Result<_>>()?
        } else {
            Default::default()
        };
        // Round 12: the provider's own counts (a table opened before round 12 has none).
        let provider: std::collections::HashMap<(String, String), (usize, usize, bool)> = if self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='provider_count')")?.query_row([], |r| r.get::<_, bool>(0))? {
            self.db.prepare_cached("SELECT a,box,total,unread,conversations FROM provider_count")?.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), (r.get::<_, i64>(2)? as usize, r.get::<_, i64>(3)? as usize, r.get(4)?))))?.collect::<rusqlite::Result<_>>()?
        } else {
            Default::default()
        };
        for a in &accounts {
            let mut own = vec![];
            for b in q.query_map([&a.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?))
            })? {
                let (id, name, role): (String, String, String) = b?;
                let id_for_color = id.clone();
                let mut count = counts.get(&id).cloned().unwrap_or_default();
                if role == "drafts" {
                    count.total += local.get(&a.id).copied().unwrap_or(0);
                }
                roles.insert(role.clone());
                own.push(BoxInfo {
                    account: a.id.clone(),
                    count,
                    leaf: name.clone(),
                    id,
                    name,
                    role,
                    parent: None,
                    depth: 0,
                    hidden: false,
                    backfill: BoxBackfill::Unknown,
                    refused: false,
                    assigned: false,
                    suggested_role: None,
                    color: colors.get(&(a.id.clone(), id_for_color.clone())).cloned(),
                    provider: provider.get(&(a.id.clone(), id_for_color.clone())).map(|p| Count { total: p.0, unread: p.1 }),
                    provider_unit: provider.get(&(a.id.clone(), id_for_color.clone())).map(|p| if p.2 { "conversations" } else { "messages" }),
                });
            }
            boxes.extend(arrange(&a.kind, own));
        }
        // Archive: any account's Archive folder, or Gmail's All mail without its inbox.
        if roles.contains("archive") || roles.contains("all") {
            roles.insert("archive".into());
        }
        // Folder accounts have no "All mail" collection, but the unified scope still lists.
        roles.extend(["inbox".into(), "flagged".into(), "all".into()]);
        let local_total: usize = accounts.iter().map(|a| local.get(&a.id).copied().unwrap_or(0)).sum();
        if local_total > 0 {
            roles.insert("drafts".into());
        }
        let mut unified: Vec<BoxInfo> = UNIFIED
            .iter()
            .filter(|(_, _, role)| roles.contains(*role))
            .map(|(id, name, role)| {
                let mut count = counts.get(*id).cloned().unwrap_or_default();
                if *role == "drafts" {
                    count.total += local_total;
                }
                BoxInfo {
                    account: String::new(),
                    id: (*id).into(),
                    name: (*name).into(),
                    leaf: (*name).into(),
                    role: (*role).into(),
                    count,
                    parent: None,
                    depth: 0,
                    hidden: false,
                    backfill: BoxBackfill::Unknown,
                    refused: false,
                    assigned: false,
                    suggested_role: None,
                    color: None,
                    provider: None,
                    provider_unit: None,
                }
            })
            .collect();
        for bucket in inbox_api::triage::SidebarBucket::BUCKETS {
            let scope = bucket.scope_str();
            let label = bucket.label();
            let count = counts.get(scope).cloned().unwrap_or_default();
            unified.push(BoxInfo {
                account: String::new(),
                id: scope.into(),
                name: label.into(),
                leaf: label.into(),
                role: "bucket".into(),
                count,
                parent: None,
                depth: 0,
                hidden: false,
                backfill: BoxBackfill::Unknown,
                refused: false,
                assigned: false,
                suggested_role: None,
                color: None,
                provider: None,
                provider_unit: None,
            });
        }
        Ok(Catalog {
            accounts,
            boxes,
            unified,
            inbox: counts.remove(INBOXES).unwrap_or_default(),
            starred: counts.remove(STARRED).unwrap_or_default(),
        })
    }
    /// Cards for given conversations as they appear in one scope, in the order asked (keys not
    /// in it are left out): one statement for up to 500 at a time (a statement and the account's
    /// own addresses per key cost half a millisecond each, 30 ms for a page of search results).
    pub fn cards_for(&self, scope: &str, keys: &[(String, String)]) -> Result<Vec<Card>> {
        let mut found: std::collections::HashMap<(String, String), Card> = std::collections::HashMap::new();
        for chunk in keys.chunks(500) {
            let list = serde_json::to_string(&chunk.iter().map(|(a, id)| [a, id]).collect::<Vec<_>>()).map_err(|_| Error::Invalid("card keys"))?;
            for c in self.read_cards_where(scope, None, None, Some(&list))? {
                found.insert((c.account.clone(), c.id.clone()), c);
            }
        }
        Ok(keys.iter().filter_map(|k| found.remove(k)).collect())
    }
    pub fn matching_cards(&self, scope: &str, id: Option<&str>) -> Result<Vec<Card>> {
        self.read_cards_in(scope, None, id)
    }
    pub fn stack_senders(&self, scope: ListScope<'_>, kind: &str) -> Result<Vec<String>> {
        Ok(self.db.prepare_cached(&format!("SELECT last.author FROM {} x CROSS JOIN entries last ON last.row_id={}
     WHERE x.scope=?1 AND x.kind=?2 AND x.a IN (SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
     GROUP BY last.author ORDER BY max(x.date) DESC,min(x.id) LIMIT 6", scope.slots("?3", ""), newest("x.a,x.id", "e.row_id")))?.query_map(params![scope.id,kind,scope.since],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The stack label needs only the first date and the senders. Read its prefix
    /// on slot_kind in the same order as the cards, without loading card details.
    pub fn top_cards(&self, scope: ListScope<'_>, kind: &str, limit: usize) -> Result<Vec<StackHead>> {
        let sql = format!("SELECT x.date,last.author,last.endpoint
            FROM {} x CROSS JOIN entries last ON last.row_id={}
            WHERE x.scope=?1 AND x.kind=?2 AND x.a IN (
                SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(
                    SELECT 1 FROM accounts WHERE kind!='synthetic'))
            ORDER BY x.date DESC,x.a,x.id LIMIT ?3", scope.slots("?4", ""), newest("x.a,x.id", "e.row_id"));
        Ok(self.db.prepare_cached(&sql)?
            .query_map(params![scope.id, kind, limit, scope.since], |r| {
                Ok(StackHead {
                    date: r.get(0)?,
                    sender: r.get(1)?,
                    sender_address: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }
    fn read_cards_in(&self, scope: &str, account: Option<&str>, id: Option<&str>) -> Result<Vec<Card>> {
        self.read_cards_where(scope, account, id, None)
    }
    /// read_cards_in, or with `keys` (a JSON list of [account, conversation]) those conversations.
    fn read_cards_where(&self, scope: &str, account: Option<&str>, id: Option<&str>, keys: Option<&str>) -> Result<Vec<Card>> {
        let sc = self.list_scope(scope, inbox_api::LocalClock::now().now_ms)?;
        let pred = match (keys, id, account) {
            (Some(_), _, _) => "",
            (None, Some(_), Some(_)) => " AND x.id=?2 AND x.a=?3",
            (None, Some(_), None) => " AND x.id=?2",
            _ => "",
        };
        // Keys drive the join, each looked up by the slot's primary key (an IN list over the
        // scope read the whole scope: 140 ms for a page of search results).
        let (keyed, on) = if keys.is_some() { ("(SELECT value->>0 ka,value->>1 kid FROM json_each(?5)) k CROSS JOIN ", " ON (x.a,x.id)=(k.ka,k.kid)") } else { ("", "") };
        let unread_expr = if self.has_active_writes()? {
            format!("coalesce({},e.unread)", write_latest_expr("e.a", "e.id", "'unread'"))
        } else {
            "e.unread".to_owned()
        };
        let sql=format!("SELECT x.a,x.id,c.title,x.date,x.kind,x.team,x.u,x.f,
     EXISTS(SELECT 1 FROM entries e CROSS JOIN parts p ON (e.a,e.id)=(p.a,p.entry) AND p.filename IS NOT NULL WHERE (e.a,e.conversation)=(c.a,c.id)) OR EXISTS(SELECT 1 FROM entries e CROSS JOIN mail_signals s ON (s.a,s.entry)=(e.a,e.id) WHERE (e.a,e.conversation)=(c.a,c.id) AND s.bits&128 AND EXISTS(SELECT 1 FROM accounts ac WHERE ac.id=e.a AND ac.kind='google')) OR EXISTS(SELECT 1 FROM entries e CROSS JOIN server_attachment g ON (g.a,g.entry)=(e.a,e.id) WHERE (e.a,e.conversation)=(c.a,c.id)),x.invite,
     (SELECT count(*) FROM entries e WHERE (e.a,e.conversation)=(c.a,c.id) AND {real}),last.author,substr(coalesce(nullif(last.preview,''),(SELECT text FROM imap_snippet WHERE (a,entry)=(last.a,last.id)),''),1,2048),last.endpoint,
       CASE WHEN x.u=0 THEN 0 ELSE (SELECT count(*) FROM entries e WHERE (e.a,e.conversation)=(c.a,c.id) AND {unread_expr} AND NOT {draft}) END,
       EXISTS(SELECT 1 FROM entries e CROSS JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) CROSS JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (e.a,e.conversation)=(c.a,c.id) AND b.role='drafts')
        OR EXISTS(SELECT 1 FROM compose_draft d WHERE d.a=c.a AND json_extract(d.data,'$.thread')=c.id),
       coalesce((SELECT basis FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),''),last.id
     FROM {keyed}{slots} x{on} CROSS JOIN conversations c ON (c.a,c.id)=(x.a,x.id) CROSS JOIN entries last ON last.row_id={last}
     WHERE x.scope=?1 {pred} AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
     ORDER BY x.date DESC,x.a,x.id", slots = sc.slots("?4", ""), real = real("e"), draft = draft("e"), last = newest("c.a,c.id", "e.row_id"));
        self
            .db
            .prepare_cached(&sql)?
            .query_map(
                rusqlite::params_from_iter([Some(scope), id, account].into_iter().map(|v| rusqlite::types::Value::from(v.map(str::to_owned))).chain([rusqlite::types::Value::Integer(sc.since)]).chain(keys.map(|k| rusqlite::types::Value::Text(k.to_owned())))),
                |r| {
                    Ok(Card {
                        account: r.get(0)?,
                        id: r.get(1)?,
                        subject: r.get(2)?,
                        date: r.get(3)?,
                        category: r.get(4)?,
                        team: r.get(5)?,
                        unread: r.get(6)?,
                        starred: r.get(7)?,
                        attachment: r.get(8)?,
                        invite: r.get(9)?,
                        messages: r.get(10)?,
                        sender: r.get(11)?,
                        preview: r.get(12)?,
                        sender_address: r.get(13)?,
                        unread_count: r.get(14)?,
                        draft: r.get(15)?,
                        basis: r.get(16)?,
                        arrived_at: r.get(17)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Error::from)
            .and_then(|v| self.card_arrivals(v))
    }
    /// Of conversations as the person saw them, those that unread mail has come to since. Older mail that a
    /// download adds to one isn't news.
    pub fn came_since(&self, seen: &[inbox_api::Shown]) -> Result<Vec<inbox_api::Key>> {
        let mut came = vec![];
        for s in seen.iter().filter(|s| !s.stays) {
            if !self.unseen_mail(s)?.is_empty() {
                came.push(s.key.clone());
            }
        }
        Ok(came)
    }
    /// The unread mail that has come to a conversation since the person saw it so. (Servers date mail to the
    /// second. Of the same second as the newest they saw, it's the one that was stored after another; and only
    /// where they saw how many there were, or two that came together would never have been seen.)
    pub fn unseen_mail(&self, s: &inbox_api::Shown) -> Result<Vec<String>> {
        let unread = if self.has_active_writes()? { format!("coalesce({},e.unread)", write_latest_expr("e.a", "e.id", "'unread'")) } else { "e.unread".to_owned() };
        let sql = format!(
            "SELECT e.id FROM entries e WHERE (e.a,e.conversation)=(?1,?2) AND {unread} AND NOT {draft}
             AND (e.date_ms>?4 OR ?3 IS NOT NULL AND e.date_ms=?4 AND EXISTS(SELECT 1 FROM entries o WHERE (o.a,o.conversation)=(?1,?2) AND o.date_ms=?4 AND o.row_id<e.row_id AND NOT {other}))
             AND (?3 IS NULL OR (SELECT count(*) FROM entries e WHERE (e.a,e.conversation)=(?1,?2) AND {real})>?3)",
            real = real("e"), draft = draft("e"), other = draft("o")
        );
        Ok(self.db.prepare_cached(&sql)?.query_map(params![s.key.account, s.key.id, s.messages.map(|n| n as i64), s.date_ms], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// `action_targets`, for what the person saw: a read mark isn't for mail that came since. None: that is all
    /// there is to mark.
    pub fn targets_seen(&self, scope: &str, act: &MailAction, a: &str, c: &str, seen: &[inbox_api::Shown]) -> Result<Option<Vec<String>>> {
        let ids = self.action_targets(scope, act, a, c)?;
        let Some(s) = seen.iter().find(|s| matches!(act, MailAction::Read(true)) && s.key.account == a && s.key.id == c) else { return Ok(Some(ids)) };
        let came = self.unseen_mail(s)?;
        if came.is_empty() {
            return Ok(Some(ids));
        }
        let ids: Vec<String> = ids.into_iter().filter(|id| !came.contains(id)).collect();
        Ok((!ids.is_empty()).then_some(ids))
    }
    /// The messages of a conversation an action takes when it is asked for in a scope. All of the
    /// scope's, but where a scope lists every live message and is no mailbox (Receipts, All mail and
    /// a search of it, Done on an account with labels). There the person's own mail stays where it
    /// is: Done takes the inbox's alone (a filed receipt is done already); Spam, a star, and on an
    /// account that files in folders a move, are for what came. Delete takes the conversation whole,
    /// as it does in Gmail's All Mail and from a search of all mail.
    pub fn action_targets(&self, scope: &str, act: &MailAction, a: &str, c: &str) -> Result<Vec<String>> {
        Self::action_targets_in(&self.db, scope, act, a, c)
    }
    pub(crate) fn action_targets_in(db: &rusqlite::Connection, scope: &str, act: &MailAction, a: &str, c: &str) -> Result<Vec<String>> {
        let of = |scope: &str| Self::scoped_targets_in(db, scope, a, c);
        if Self::own_mail_stays(db, scope, act, a)? { Self::targets_but_own(act, scope, of) } else { of(scope) }
    }
    /// Whether an action asked for in a scope leaves some of a conversation's messages there alone.
    fn own_mail_stays(db: &rusqlite::Connection, scope: &str, act: &MailAction, a: &str) -> Result<bool> {
        let everything = matches!(scope, inbox_api::BUCKET_RECORDS | "@live" | "@archive")
            || db.prepare_cached("SELECT EXISTS(SELECT 1 FROM collections WHERE a=?1 AND id=?2 AND role='all')")?.query_row([a, scope], |r| r.get(0))?;
        if !everything {
            return Ok(false);
        }
        Ok(match act {
            // (A star comes off all of it, wherever one was put.)
            MailAction::Star(false) | MailAction::Read(_) | MailAction::Trash | MailAction::Spam(false) => false,
            MailAction::Archive | MailAction::Star(true) | MailAction::Spam(true) => true,
            // (A label is added to a sent mail, which stays in Sent; a folder takes it out.)
            MailAction::Move { .. } | MailAction::Label { .. } => db.prepare_cached("SELECT filing='folders' FROM accounts WHERE id=?1")?.query_row([a], |r| r.get(0))?,
        })
    }
    /// The messages an action takes where `own_mail_stays`; `of` gives a scope's.
    fn targets_but_own(act: &MailAction, scope: &str, mut of: impl FnMut(&str) -> Result<Vec<String>>) -> Result<Vec<String>> {
        if matches!(act, MailAction::Archive) {
            return of(INBOXES);
        }
        let mut ids = of(scope)?;
        if ids.is_empty() {
            return Ok(ids);
        }
        let (sent, drafts) = (of("@sent")?, of("@drafts")?);
        if ids.iter().all(|id| sent.contains(id) || drafts.contains(id)) {
            // All of it the person's own: then that is what they mean. A draft stays in Drafts even so.
            if !matches!(act, MailAction::Star(true)) {
                ids.retain(|id| !drafts.contains(id));
            }
        } else {
            ids.retain(|id| !sent.contains(id) && !drafts.contains(id));
        }
        Ok(ids)
    }
    /// Every (conversation, member) an action takes in a scope for an account, as action_targets
    /// gives one.
    pub fn action_targets_all(&self, scope: &str, act: &MailAction, a: &str) -> Result<Vec<(String, Vec<String>)>> {
        let sc = self.list_scope(scope, inbox_api::LocalClock::now().now_ms)?;
        let sql = format!("SELECT id FROM {} WHERE a=?2 ORDER BY date DESC,id", sc.slots("?3", ""));
        let convs: Vec<String> = self.db.prepare_cached(&sql)?.query_map(params![scope, a, sc.since], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        // One statement for every conversation (was built and prepared per conversation).
        let sql = Self::targets_sql_for(&self.db, a)?;
        let mut q = self.db.prepare_cached(&sql)?;
        let own_stays = Self::own_mail_stays(&self.db, scope, act, a)?;
        let mut out = vec![];
        for c in convs {
            let mut of = |scope: &str| -> Result<Vec<String>> { Ok(q.query_map([scope, a, c.as_str()], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?) };
            let ids = if own_stays { Self::targets_but_own(act, scope, of)? } else { of(scope)? };
            if !ids.is_empty() {
                out.push((c, ids));
            }
        }
        Ok(out)
    }
    /// The provider accounts (Gmail, IMAP) with conversations in a scope.
    pub fn scope_accounts(&self, scope: &str) -> Result<Vec<String>> {
        Ok(self.db.prepare_cached("SELECT DISTINCT x.a FROM scope_slot x JOIN accounts ac ON ac.id=x.a WHERE x.scope=?1 AND ac.kind IN ('google','imap') ORDER BY x.a")?.query_map([scope], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    pub fn scoped_targets(&self, scope: &str, a: &str, c: &str) -> Result<Vec<String>> {
        let sql = Self::targets_sql_for(&self.db, a)?;
        Ok(self
            .db
            .prepare_cached(&sql)?
            .query_map([scope, a, c], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn scoped_targets_in(db: &rusqlite::Connection, scope: &str, a: &str, c: &str) -> Result<Vec<String>> {
        let sql = Self::targets_sql_for(db, a)?;
        Ok(db
            .prepare_cached(&sql)?
            .query_map([scope, a, c], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// The query for a conversation's messages an action on a scope takes: ?1 scope, ?2
    /// account, ?3 conversation. Scopes pending membership overlays strictly to this
    /// conversation's entries so bulk writes never scan all memberships.
    /// Home and the sidebar's places take what the rows they are made of do (`publish_aplos`):
    /// the inbox's messages, or every live one for Receipts.
    fn targets_sql_for(db: &rusqlite::Connection, a: &str) -> Result<String> {
        use inbox_api::{BUCKET_EVERYTHING_ELSE, BUCKET_NEWSLETTERS, BUCKET_RECORDS, HOME_SCOPE};
        let writes: bool = db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM write_job WHERE state IN ('queued','handed','sending','waiting','accepted','uncertain'))")?
            .query_row([], |r| r.get(0))?;
        let queued: bool = db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM ops WHERE a=?1 AND state='queued')")?
            .query_row([a], |r| r.get(0))?;
        let edges = scoped_edges_cte(writes, queued);
        let starred = if writes {
            format!("coalesce({},e.starred)", write_latest_expr("e.a", "e.id", "'starred'"))
        } else {
            "e.starred".to_owned()
        };
        let sql = format!(
            "WITH d AS MATERIALIZED(SELECT e.a,e.id,e.conversation,e.starred FROM entries e WHERE e.a=?2 AND e.conversation=?3),
      {edges}
      SELECT e.id FROM d e WHERE EXISTS(
       SELECT 1 FROM scope_slot x WHERE(x.scope,x.a,x.id)=(?1,e.a,e.conversation)) AND (
       EXISTS(SELECT 1 FROM edge m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND (m.box=?1 OR (?1 IN ('@inboxes','{HOME_SCOPE}','{BUCKET_NEWSLETTERS}','{BUCKET_EVERYTHING_ELSE}') AND b.role='inbox') OR (?1 IN ('@sent','@drafts','@junk','@trash','@archive') AND b.role=substr(?1,2))))
       OR ((?1 IN ('@live','{BUCKET_RECORDS}') OR ?1='@starred' AND {starred} OR ?1='@archive' AND EXISTS(SELECT 1 FROM accounts a WHERE a.id=?2 AND a.filing='labels') OR EXISTS(SELECT 1 FROM collections b JOIN accounts a ON a.id=b.a WHERE b.a=?2 AND b.id=?1 AND b.role='all' AND a.filing='labels'))
       AND NOT EXISTS(SELECT 1 FROM edge m JOIN collections b ON(b.a,b.id)=(m.a,m.box) WHERE(m.a,m.entry)=(e.a,e.id) AND (b.role IN ('junk','trash') OR b.id=(SELECT trash FROM write_policy p WHERE p.a=b.a))))) ORDER BY e.id"
        );
        Ok(sql)
    }
    /// The newest `limit` messages before `before` (or the conversation's end), as message_page
    /// gives them, and whether more come before them.
    pub fn message_page_tail(&self, a: &str, c: &str, before: Option<&str>, limit: usize) -> Result<(String, usize, Vec<Header>, bool)> {
        let limit = limit.clamp(1, 200);
        // The message just before the window: the page runs from after it.
        let anchor: Option<String> = self.db.prepare_cached("SELECT id FROM entries WHERE a=?1 AND conversation=?2 AND (?3 IS NULL OR (date_ms,id)<(SELECT date_ms,id FROM entries WHERE a=?1 AND id=?3 AND conversation=?2)) ORDER BY date_ms DESC,id DESC LIMIT 1 OFFSET ?4")?
            .query_row(params![a, c, before, limit as i64], |r| r.get(0)).optional()?;
        let (title, total, mut headers) = self.message_page(a, c, anchor.as_deref(), limit)?;
        if let Some(b) = before
            && let Some(i) = headers.iter().position(|h| h.id == b) {
                headers.truncate(i);
            }
        Ok((title, total, headers, anchor.is_some()))
    }
    /// The guard's fields of a conversation's newest message, by the same rule as the row's facts
    /// (newest): its sender, List-Unsubscribe, preview and stored text.
    pub fn newest_message(&self, a: &str, c: &str) -> Result<Option<NewestMessage>> {
        self.newest_id(a, c)?.map_or(Ok(None), |id| self.message_start(a, id))
    }
    fn newest_id(&self, a: &str, c: &str) -> Result<Option<String>> {
        let id: Option<String> = self
            .db
            .prepare_cached(&format!("SELECT {}", newest("?1,?2", "e.id")))?
            .query_row([a, c], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten();
        Ok(id)
    }
    /// One message as `newest_message` gives it: who from, its preview, the start of its text.
    pub fn message_start(&self, a: &str, id: String) -> Result<Option<NewestMessage>> {
        let Some((from, preview)) = self
            .db
            .prepare_cached("SELECT author,endpoint,coalesce(nullif(preview,''),(SELECT text FROM imap_snippet WHERE (a,entry)=(entries.a,entries.id)),'') FROM entries WHERE a=?1 AND id=?2")?
            .query_row([a, &id], |r| Ok((Person { name: r.get(0)?, address: r.get(1)? }, r.get(2)?)))
            .optional()? else { return Ok(None) };
        let text: Option<String> = self
            .db
            .prepare_cached(&format!("SELECT substr(readable,1,{NEWEST_TEXT}) FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL ORDER BY trim(coalesce(readable,''),' '||char(9,10,13,160))='',mime='text/plain' DESC,id LIMIT 1"))?
            .query_row([a, &id], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten();
        let subject: Option<String> = self.db.prepare_cached("SELECT subject FROM compose_headers WHERE a=?1 AND entry=?2")?.query_row([a, &id], |r| r.get(0)).optional()?.flatten();
        Ok(Some(NewestMessage { unsubscribe: self.unsubscribe(a, &id)?, subject, id, from, preview, text }))
    }
    pub fn message_page(
        &self,
        a: &str,
        c: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<(String, usize, Vec<Header>)> {
        let title=self.db.prepare_cached("SELECT title FROM conversations JOIN accounts ON accounts.id=conversations.a WHERE a=?1 AND conversations.id=?2 AND (kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))")?.query_row([a,c],|r|r.get(0)).optional()?.ok_or(Error::Invalid("unknown conversation"))?;
        let n = self.db.prepare_cached("SELECT count(*) FROM entries WHERE a=?1 AND conversation=?2")?
            .query_row([a, c], |r| r.get(0))?;
        let writes = self.has_active_writes()?;
        let queued = self.has_queued_ops(Some(a))?;
        let (unread_col, starred_col) = if writes {
            (
                format!("coalesce({},unread)", write_latest_expr("entries.a", "entries.id", "'unread'")),
                format!("coalesce({},starred)", write_latest_expr("entries.a", "entries.id", "'starred'")),
            )
        } else {
            ("unread".to_owned(), "starred".to_owned())
        };
        let rows_sql = format!(
            "SELECT id,date_ms,author,endpoint,coalesce(nullif(preview,''),(SELECT text FROM imap_snippet WHERE (a,entry)=(entries.a,entries.id)),''),quote_by,substr(quote_text,1,65536),size_estimate,{unread_col},{starred_col} FROM entries WHERE a=?1 AND conversation=?2 AND (?3 IS NULL OR (date_ms,id)>(SELECT date_ms,id FROM entries WHERE a=?1 AND id=?3 AND conversation=?2)) ORDER BY date_ms,id LIMIT ?4"
        );
        let mut rows=self.db.prepare_cached(&rows_sql)?
       .query_map(params![a,c,after,limit.clamp(1,200)],|r|Ok(Header{automated:None,images_allowed:false,unsubscribe:None,problem:None,arrived_at:None,starred:r.get(9)?,size_estimate:r.get(7)?,unread:r.get(8)?,parts:vec![],mailboxes:vec![],id:r.get(0)?,date:r.get(1)?,from:Person{name:r.get(2)?,address:r.get(3)?},preview:r.get(4)?,
        quoted:r.get::<_,Option<String>>(5)?.zip(r.get(6)?),to:vec![],cc:vec![],attachments:vec![],invite:None,mime:None,fetchable:false,text:None,clipped:false}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let problems = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='entry_problem')")?.query_row([], |r| r.get::<_, bool>(0))?;
        let boxes_sql = if !writes && !queued {
            "SELECT box FROM memberships WHERE a=?1 AND entry=?2 ORDER BY box".to_owned()
        } else {
            format!(
                "WITH d(a,id) AS MATERIALIZED(VALUES(?1,?2)), {} SELECT box FROM edge ORDER BY box",
                scoped_edges_cte(writes, queued)
            )
        };
        for m in &mut rows {
            if problems {
                m.problem = self.db.prepare_cached("SELECT reason FROM entry_problem WHERE a=?1 AND entry=?2")?.query_row([a, &m.id], |r| r.get(0)).optional()?;
            }
            m.unsubscribe = self.unsubscribe(a, &m.id)?;
            // A fact beside the message: never a reason for the page to fail.
            m.arrived_at = self.arrived_at(a, &m.id).ok().flatten();
            m.images_allowed = self.images_allowed(m.from.address.as_deref())?;
            m.parts = self.part_metadata(a, &m.id)?;
            m.mailboxes = self
                .db
                .prepare_cached(&boxes_sql)?
                .query_map([a, &m.id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for x in self.db.prepare_cached("SELECT name,endpoint,role FROM recipients WHERE a=?1 AND entry=?2 ORDER BY role,ordinal LIMIT 512")?.query_map([a,&m.id],|r|Ok((person(r)?,r.get::<_,String>(2)?)))?{let(p,role)=x?;if role=="to"{m.to.push(p)}else{m.cc.push(p)}}
            // An encrypted message's parts are its sealed envelope, not files a person would
            // open: the reader names it once (problem "encrypted").
            if m.problem.as_deref() != Some("encrypted") {
            m.attachments=self.part_facts(a,&m.id)?.into_iter().map(|(id,f)|FileInfo{downloadable:!f.mime.is_empty(),id,name:f.name,size:f.bytes,mime:f.mime,inline:f.inline,cached:f.cached,detected:f.detected,size_estimated:f.size_estimated,too_large:crate::attach::too_large(f.bytes,f.size_estimated),calendar:f.calendar,message:f.message,original_name:f.original}).collect();
            }
            m.invite = self
                .db
                .prepare_cached("SELECT title,start_ms,end_ms,location FROM invites WHERE a=?1 AND entry=?2")?
                .query_row([a, &m.id],
                    |r| {
                        Ok(Invitation {
                            title: r.get(0)?,
                            start: r.get(1)?,
                            end: r.get(2)?,
                            location: r.get(3)?,
                        })
                    },
                )
                .optional()?;
            m.automated = automated(&self.db, a, &m.id, &m.from.address)?;
            if let Some((mime,text,cut,fetchable))=self.db.prepare_cached("SELECT mime,substr(readable,1,65536),coalesce(length(readable)>65536,0),downloadable FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL ORDER BY mime='text/plain' DESC,id LIMIT 1")?.query_row([a,&m.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?{m.mime=Some(mime);m.text=text;m.clipped=cut;m.fetchable=fetchable;}
        }
        Ok((title, n, rows))
    }
    pub fn message_size(&self, a: &str, m: &str) -> Result<Option<u32>> {
        Ok(self
            .db
            .prepare_cached("SELECT size_estimate FROM entries WHERE a=?1 AND id=?2")?
            .query_row([a, m], |r| r.get(0))
            .optional()?
            .flatten())
    }
    /// The stored original of message `m`'s HTML body part in conversation `c`, if it has one
    /// and it has been fetched.
    pub fn html_original(&self, a: &str, c: &str, m: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.html_bundle(a,c,m,false)?.map(|b|b.html.into_bytes()))
    }
    pub fn missing_parts(&self, a: &str, c: &str, m: &str) -> Result<Vec<String>> {
        let valid: bool = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM entries WHERE a=?1 AND conversation=?2 AND id=?3)")?
            .query_row([a, c, m], |r| r.get(0))?;
        if !valid {
            return Err(Error::Invalid("message not in conversation"));
        }
        Ok(self.db.prepare_cached("SELECT id FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND downloadable AND original IS NULL ORDER BY mime='text/plain' DESC,id LIMIT 512")?.query_map([a,m],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// How many of a conversation's messages have text still to download (round 9: many, and
    /// the conversation's bodies come in one call).
    pub fn missing_in_conversation(&self, a: &str, c: &str) -> Result<usize> {
        Ok(self.db.prepare_cached(MISSING_IN_CONVERSATION)?.query_row([a, c], |r| r.get::<_, i64>(0))? as usize)
    }
    pub fn conversation_for(&self, a: &str, entry: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .prepare_cached("SELECT conversation FROM entries WHERE a=?1 AND id=?2")?
            .query_row([a, entry], |r| r.get(0))
            .optional()?)
    }
}
/// CROSS JOIN keeps the order: the conversation's messages, then their parts, not every part of the
/// account.
pub(crate) const MISSING_IN_CONVERSATION: &str = "SELECT count(DISTINCT p.entry) FROM entries e CROSS JOIN parts p ON p.a=e.a AND p.entry=e.id WHERE e.a=?1 AND e.conversation=?2 AND p.filename IS NULL AND p.downloadable AND p.original IS NULL";
fn person(r: &rusqlite::Row<'_>) -> rusqlite::Result<Person> {
    Ok(Person {
        name: r.get(0)?,
        address: r.get(1)?,
    })
}

impl Store {
    pub fn enable_projection(&mut self, offset_s: i32) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS imap_snippet(a TEXT NOT NULL,entry TEXT NOT NULL,text TEXT NOT NULL,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE)")?;
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='scope_slot')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            let tx = self.db.transaction()?;
            tx.execute_batch(include_str!("slots.sql"))?;
            tx.commit()?;
        }
        let offset = i64::from(offset_s) * 1000;
        if self
            .db
            .query_row("SELECT offset_ms FROM projection_zone", [], |r| {
                r.get::<_, i64>(0)
            })?
            != offset
        {
            let tx = self.db.transaction()?;
            tx.execute("UPDATE projection_zone SET offset_ms=?1", [offset])?;
            tx.execute("DELETE FROM scope_tally", [])?;
            tx.execute("INSERT INTO scope_tally SELECT scope,a,kind,team,invite,u,date-(((date+?1)%86400000+86400000)%86400000) day,count(*) FROM scope_slot GROUP BY scope,a,kind,team,invite,u,day",[offset])?;
            tx.commit()?;
        }
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS projection_rev(value INTEGER NOT NULL); INSERT INTO projection_rev SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM projection_rev);
      CREATE TABLE IF NOT EXISTS current_scope(scope TEXT);
      CREATE TABLE IF NOT EXISTS fresh_old(a TEXT,id TEXT,u INTEGER,PRIMARY KEY(a,id)) WITHOUT ROWID;
      CREATE TRIGGER IF NOT EXISTS remember_fresh BEFORE DELETE ON main.scope_slot WHEN old.scope IN(SELECT scope FROM current_scope)
      BEGIN INSERT INTO fresh_old VALUES(old.a,old.id,old.u) ON CONFLICT DO NOTHING; END;")?;
        // Version 2 adds the unified role scopes (@sent, @drafts, @junk, @trash); version 3
        // files provider mail on evidence (`filing`). Each republishes every conversation once.
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS projection_schema(v INTEGER NOT NULL); INSERT INTO projection_schema SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM projection_schema);
      CREATE TABLE IF NOT EXISTS filing(a TEXT,id TEXT,bundle TEXT NOT NULL,basis TEXT NOT NULL,PRIMARY KEY(a,id),FOREIGN KEY(a,id) REFERENCES conversations(a,id) ON DELETE CASCADE) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS filing_override(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,bundle TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation)) WITHOUT ROWID;")?;
        if self.db.query_row("SELECT v FROM projection_schema", [], |r| r.get::<_, i64>(0))? < PROJECTION_SCHEMA {
            let tx = self.db.transaction()?;
            tx.execute("INSERT INTO projection_dirty SELECT a,id FROM conversations WHERE true ON CONFLICT DO NOTHING", [])?;
            tx.execute("UPDATE projection_schema SET v=?1", [PROJECTION_SCHEMA])?;
            tx.commit()?;
        }
        // Version 4: a draft no longer dates its conversation, and mail in Trash or Spam with an
        // Inbox label left on it is listed in no inbox: those conversations alone, once.
        if self.db.query_row("SELECT v FROM projection_schema", [], |r| r.get::<_, i64>(0))? < DRAFTS_IN_PLACE {
            let tx = self.db.transaction()?;
            let drafted: Vec<(String, String)> = tx.prepare("SELECT DISTINCT e.a,e.conversation FROM collections b CROSS JOIN memberships m ON (m.a,m.box)=(b.a,b.id) CROSS JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE b.role='drafts'")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            for (a, c) in drafted {
                crate::imap::refresh_group(&tx, &a, &c)?;
                tx.execute("INSERT INTO projection_dirty VALUES(?1,?2) ON CONFLICT DO NOTHING", [a, c])?;
            }
            tx.execute("INSERT INTO projection_dirty SELECT e.a,e.conversation FROM collections b CROSS JOIN memberships m ON (m.a,m.box)=(b.a,b.id) CROSS JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE b.role IN ('junk','trash') AND EXISTS(SELECT 1 FROM memberships n CROSS JOIN collections i ON (i.a,i.id)=(n.a,n.box) WHERE (n.a,n.entry)=(m.a,m.entry) AND i.role='inbox') ON CONFLICT DO NOTHING", [])?;
            tx.execute("UPDATE projection_schema SET v=?1", [DRAFTS_IN_PLACE])?;
            tx.commit()?;
        }
        // Version 5: nor is it listed in the labels it keeps: those conversations alone, once.
        if self.db.query_row("SELECT v FROM projection_schema", [], |r| r.get::<_, i64>(0))? < LABELS_LIVE {
            let tx = self.db.transaction()?;
            tx.execute("INSERT INTO projection_dirty SELECT e.a,e.conversation FROM collections b CROSS JOIN memberships m ON (m.a,m.box)=(b.a,b.id) CROSS JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE b.role IN ('junk','trash') AND EXISTS(SELECT 1 FROM memberships n CROSS JOIN collections i ON (i.a,i.id)=(n.a,n.box) WHERE (n.a,n.entry)=(m.a,m.entry) AND i.role NOT IN ('junk','trash')) ON CONFLICT DO NOTHING", [])?;
            tx.execute("UPDATE projection_schema SET v=?1", [LABELS_LIVE])?;
            tx.commit()?;
        }
        // Version 6: Archive (`@archive`, and a labels account's All mail as its archive): the
        // conversations of labels accounts and those in an Archive folder, once.
        if self.db.query_row("SELECT v FROM projection_schema", [], |r| r.get::<_, i64>(0))? < ARCHIVE_SCOPE {
            let tx = self.db.transaction()?;
            tx.execute("INSERT INTO projection_dirty SELECT a,id FROM conversations WHERE a IN (SELECT id FROM accounts WHERE filing='labels') ON CONFLICT DO NOTHING", [])?;
            tx.execute("INSERT INTO projection_dirty SELECT DISTINCT e.a,e.conversation FROM collections b CROSS JOIN memberships m ON (m.a,m.box)=(b.a,b.id) CROSS JOIN entries e ON (e.a,e.id)=(m.a,m.entry) WHERE b.role='archive' ON CONFLICT DO NOTHING", [])?;
            tx.execute("UPDATE projection_schema SET v=?1", [ARCHIVE_SCOPE])?;
            tx.commit()?;
        }
        // Aplos: conversations an older build republished without their Home or bucket rows
        // (and, once, every conversation of a profile from before them).
        {
            let tx = self.db.transaction()?;
            crate::triage::reconcile_aplos(&tx)?;
            tx.commit()?;
        }
        self.indexed = true;
        self.reset_fresh(None)?;
        self.refresh_projection()
    }
    pub fn refresh_projection(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        Self::publish(&tx, false)?;
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn publish(tx: &rusqlite::Transaction<'_>, metadata: bool) -> Result<()> {
        Self::publish_inner(tx, metadata, true)
    }
    pub(crate) fn publish_inner(tx: &rusqlite::Transaction<'_>, metadata: bool, index: bool) -> Result<()> {
        if index { Self::index_dirty(tx)?; }
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM projection_dirty)", [], |r| {
            r.get::<_, bool>(0)
        })? {
            if metadata {
                tx.execute("UPDATE projection_rev SET value=value+1", [])?;
            }
            return Ok(());
        }
        crate::filing::file_dirty(tx)?;
        let queued: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM ops WHERE state='queued')",
            [],
            |r| r.get(0),
        )?;
        let writes:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM write_job WHERE state IN ('queued','handed','sending','waiting','accepted','uncertain'))",[],|r|r.get(0))?;
        let (unread, starred) = if writes {
            (
                format!("coalesce({},e.unread)", write_latest_expr("e.a", "e.id", "'unread'")),
                format!("coalesce({},e.starred)", write_latest_expr("e.a", "e.id", "'starred'")),
            )
        } else {
            ("e.unread".to_owned(), "e.starred".to_owned())
        };
        let flags = format!("CASE WHEN {} THEN 0 ELSE {unread} END unread,{starred} starred", draft("e"));
        // The rows as they were, for the change feed.
        tx.execute_batch("CREATE TABLE IF NOT EXISTS slot_change(rev INTEGER NOT NULL,scope TEXT NOT NULL,a TEXT NOT NULL,id TEXT NOT NULL,kind TEXT NOT NULL,date INTEGER,old_date INTEGER,PRIMARY KEY(scope,rev,a,id)) WITHOUT ROWID;
          CREATE INDEX IF NOT EXISTS slot_change_rev ON slot_change(rev);
          CREATE TEMP TABLE IF NOT EXISTS old_slot(scope TEXT,a TEXT,id TEXT,date INTEGER,u INTEGER,f INTEGER,PRIMARY KEY(scope,a,id)) WITHOUT ROWID;
          DELETE FROM temp.old_slot;
          INSERT INTO temp.old_slot SELECT scope,a,id,date,u,f FROM scope_slot WHERE (a,id) IN (SELECT a,id FROM projection_dirty);")?;
        tx.execute(
            "DELETE FROM scope_slot WHERE (a,id) IN (SELECT a,id FROM projection_dirty)",
            [],
        )?;
        // Membership of the dirty messages only. The effective / write_memberships views use window
        // functions, so SQLite cannot narrow them to these messages and read every membership
        // (220 ms an archive at 200,000 messages); the same rules, applied to these messages.
        let edges = scoped_edges_cte(writes, queued);
        // A draft is never unread and never moves its conversation; its own place in Drafts is its
        // date. What is in Trash or Spam is nowhere else (Gmail's are labels over every other): an
        // Inbox label left on it lists it in no inbox, nor any other label it keeps in that label.
        tx.execute(&format!("WITH d AS MATERIALIZED(SELECT e.a,e.id,e.conversation,e.date_ms,{flags} FROM projection_dirty k CROSS JOIN entries e ON(e.a,e.conversation)=(k.a,k.id)),
      {edges},
      m AS MATERIALIZED(SELECT *,max(role IN ('junk','trash')) OVER (PARTITION BY a,id) gone FROM (SELECT d.*,b.id box,CASE WHEN b.id=(SELECT trash FROM write_policy p WHERE p.a=b.a) THEN 'trash' ELSE b.role END role FROM d CROSS JOIN edge ON(edge.a,edge.entry)=(d.a,d.id) CROSS JOIN collections b ON(b.a,b.id)=(edge.a,edge.box))),
      live AS MATERIALIZED(SELECT * FROM d WHERE (a,id) NOT IN(SELECT a,id FROM m WHERE role IN ('junk','trash'))),
      arch AS MATERIALIZED(SELECT l.* FROM live l CROSS JOIN accounts ac ON ac.id=l.a AND ac.filing='labels'
       WHERE (l.a,l.conversation) NOT IN(SELECT a,conversation FROM m WHERE role='inbox' AND NOT gone) AND (l.a,l.id) NOT IN(SELECT a,id FROM m WHERE role IN ('sent','drafts'))),
      slots(scope,a,id,u,f,at) AS (
       SELECT box,a,conversation,unread,starred,CASE WHEN role='drafts' THEN date_ms ELSE 0 END FROM m WHERE role IN ('junk','trash') OR NOT gone UNION ALL SELECT '@inboxes',a,conversation,unread,starred,0 FROM m WHERE role='inbox' AND NOT gone
       UNION ALL SELECT '@live',a,conversation,unread,starred,0 FROM live UNION ALL SELECT '@starred',a,conversation,unread,starred,0 FROM live WHERE starred
       UNION ALL SELECT '@'||role,a,conversation,unread,starred,CASE WHEN role='drafts' THEN date_ms ELSE 0 END FROM m WHERE role IN ('sent','drafts') AND NOT gone
       UNION ALL SELECT '@'||role,a,conversation,unread,starred,0 FROM m WHERE role IN ('junk','trash')
       UNION ALL SELECT '@archive',a,conversation,unread,starred,0 FROM arch UNION ALL SELECT '@archive',a,conversation,unread,starred,0 FROM m WHERE role='archive' AND NOT gone
       UNION ALL SELECT b.id,l.a,l.conversation,l.unread,l.starred,0 FROM arch l CROSS JOIN collections b ON b.a=l.a AND b.role='all')
      INSERT INTO scope_slot SELECT x.scope,x.a,x.id,coalesce((SELECT bundle FROM filing_override fo WHERE (fo.a,fo.conversation)=(c.a,c.id)),(SELECT bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category),c.team,
       EXISTS(SELECT 1 FROM entries e CROSS JOIN invites i ON (i.a,i.entry)=(e.a,e.id) WHERE e.a=x.a AND e.conversation=x.id),max(x.u),max(x.f),CASE WHEN max(x.at)>0 THEN max(x.at) ELSE max(c.last_ms,coalesce((SELECT returned_ms FROM snoozes z WHERE (z.a,z.conversation)=(c.a,c.id) AND z.state='returned'),0)) END
       FROM slots x CROSS JOIN conversations c ON (c.a,c.id)=(x.a,x.id) GROUP BY x.scope,x.a,x.id"),[])?;
        // Aplos: Home (`@home`, kind = its section) and the sidebar buckets, from the rows above.
        crate::triage::publish_aplos(tx)?;
        // What each mailbox's rows did at this revision: appeared, left, moved (date, so place,
        // changed) or changed (facts only). Kept for the last 2,000 revisions.
        tx.execute_batch("INSERT OR REPLACE INTO slot_change SELECT (SELECT value+1 FROM projection_rev),o.scope,o.a,o.id,'left',NULL,o.date FROM temp.old_slot o WHERE NOT EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=(o.scope,o.a,o.id));
          INSERT OR REPLACE INTO slot_change SELECT (SELECT value+1 FROM projection_rev),x.scope,x.a,x.id,CASE WHEN o.scope IS NULL THEN 'appeared' WHEN o.date!=x.date THEN 'moved' ELSE 'changed' END,x.date,o.date
            FROM projection_dirty d CROSS JOIN scope_slot x ON (x.a,x.id)=(d.a,d.id) LEFT JOIN temp.old_slot o ON (o.scope,o.a,o.id)=(x.scope,x.a,x.id);
          DELETE FROM slot_change WHERE rev<(SELECT value FROM projection_rev)-2000;")?;
        tx.execute("DELETE FROM fresh_old WHERE (a,id) IN (SELECT a,id FROM projection_dirty) AND NOT EXISTS
      (SELECT 1 FROM scope_slot x WHERE x.scope IN (SELECT scope FROM current_scope) AND (x.a,x.id)=(fresh_old.a,fresh_old.id) AND x.u!=fresh_old.u)",[])?;
        tx.execute("DELETE FROM projection_dirty", [])?;
        tx.execute("UPDATE projection_rev SET value=value+1", [])?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Facet {
    pub kind: String,
    pub team: bool,
    pub invite: bool,
    pub fresh: bool,
}
pub struct Bin {
    pub facet: Facet,
    pub day: i64,
    pub count: Count,
}
impl Store {
    /// The change feed for a mailbox since a revision: per conversation, its net change, in
    /// the order they happened (oldest first). None when `since` is older than the feed keeps
    /// (reload the list). Each item: (account, id, kind, date, old date).
    #[allow(clippy::type_complexity)]
    pub fn slot_changes(&self, scope: &str, since: u64, limit: usize) -> Result<Option<(u64, Vec<(String, String, String, Option<i64>, Option<i64>)>, bool)>> {
        let now = self.version()?;
        let sc = self.list_scope(scope, inbox_api::LocalClock::now().now_ms)?;
        if !self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='slot_change')")?.query_row([], |r| r.get::<_, bool>(0))? {
            return Ok(None);
        }
        let floor: Option<i64> = self.db.prepare_cached("SELECT min(rev) FROM slot_change")?.query_row([], |r| r.get(0))?;
        if since < now && floor.is_none_or(|f| f as u64 > since + 1) && since + 2000 < now {
            return Ok(None);
        }
        let mut st = self.db.prepare_cached("SELECT a,id,kind,date,old_date,rev FROM slot_change WHERE scope=?1 AND rev>?2 ORDER BY rev,a,id")?;
        let mut net: Vec<(String, String, String, Option<i64>, Option<i64>)> = vec![];
        let mut at: std::collections::BTreeMap<(String, String), usize> = std::collections::BTreeMap::new();
        let mut rows = st.query(params![scope, since as i64])?;
        while let Some(r) = rows.next()? {
            let (a, id, kind, date, old): (String, String, String, Option<i64>, Option<i64>) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            if sc.since != i64::MIN {
                // An old backfill arrival never entered the visible inbox. Ordinary recent
                // updates can still be patched; reload if a row crossed the window or a
                // reminder's sort date could be newer than the actual conversation.
                if kind == "appeared" && date.is_some_and(|d| d < sc.since) {
                    continue;
                }
                if kind == "window" || date.into_iter().chain(old).any(|d| d < sc.since)
                    || self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM snoozes WHERE a=?1 AND conversation=?2 AND returned_ms>=?3)")?
                        .query_row(params![a, id, sc.since], |r| r.get::<_, bool>(0))? {
                    return Ok(None);
                }
            }
            match at.get(&(a.clone(), id.clone())) {
                None => {
                    at.insert((a.clone(), id.clone()), net.len());
                    net.push((a, id, kind, date, old));
                }
                Some(&i) => {
                    let first = net[i].2.clone();
                    let first_old = net[i].4;
                    net[i] = match (first.as_str(), kind.as_str()) {
                        // Came and went in between: nothing for the list.
                        ("appeared", "left") => (a, id, "none".into(), None, None),
                        ("appeared", _) => (a, id, "appeared".into(), date, None),
                        ("none", "left") => (a, id, "none".into(), None, None),
                        ("none", k) => (a, id, if k == "left" { "none".into() } else { "appeared".into() }, date, None),
                        (_, "left") => (a, id, "left".into(), None, first_old),
                        ("left", _) => (a, id, if date == first_old { "changed".into() } else { "moved".into() }, date, first_old),
                        (_, _) => (a, id, if date == first_old { "changed".into() } else { "moved".into() }, date, first_old),
                    };
                }
            }
        }
        net.retain(|v| v.2 != "none");
        let more = net.len() > limit;
        net.truncate(limit);
        Ok(Some((now, net, !more)))
    }
    /// Invalidate open inbox views when the clock alone changes which conversations belong.
    pub fn advance_inbox_window(&mut self, before: i64, now: i64) -> Result<bool> {
        let (from, to) = (inbox_cutoff(before.min(now)), inbox_cutoff(before.max(now)));
        let tx = self.db.transaction()?;
        let crossed: bool = tx.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM conversations c INDEXED BY by_date CROSS JOIN scope_slot x
             ON (x.scope,x.a,x.id)=('@inboxes',c.a,c.id) WHERE c.last_ms>=?1 AND c.last_ms<?2)"
        )?.query_row(params![from, to], |r| r.get(0))?;
        if crossed {
            tx.execute("UPDATE projection_rev SET value=value+1", [])?;
            // A profile without the optional change feed already reloads its lists.
            if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='slot_change')", [], |r| r.get::<_, bool>(0))? {
                tx.execute("INSERT INTO slot_change(rev,scope,a,id,kind)
                    SELECT (SELECT value FROM projection_rev),x.scope,x.a,x.id,'window'
                    FROM conversations c INDEXED BY by_date CROSS JOIN scope_slot x ON (x.a,x.id)=(c.a,c.id)
                    WHERE c.last_ms>=?1 AND c.last_ms<?2 AND (x.scope='@inboxes' OR
                        x.scope IN (SELECT id FROM collections WHERE a=x.a AND role='inbox'))", params![from, to])?;
            }
        }
        tx.commit()?;
        Ok(crossed)
    }
    pub fn version(&self) -> Result<u64> {
        Ok(self
            .db
            .prepare_cached("SELECT value FROM projection_rev")?
            .query_row([], |r| r.get(0))?)
    }
    pub fn snapshot<T, E: From<Error>>(
        &self,
        read: impl FnOnce(&Self, u64) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let tx = self.db.unchecked_transaction().map_err(Error::from)?;
        let version = self.version()?;
        let answer = read(self, version)?;
        tx.commit().map_err(Error::from)?;
        Ok(answer)
    }
    /// Read-only check: whether `reset_fresh(Some(scope))` would actually mutate `fresh_old` or
    /// `current_scope`. Lets the WAL reader skip unnecessary writer wakeups when `fresh_old` is
    /// already empty and `current_scope` already holds `scope`.
    pub fn fresh_needs_reset(&self, scope: &str) -> Result<bool> {
        let dirty: bool = self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM fresh_old) OR (SELECT count(*) FROM current_scope)!=1 OR NOT EXISTS(SELECT 1 FROM current_scope WHERE scope=?1)")?
            .query_row([scope], |r| r.get(0))?;
        Ok(dirty)
    }
    pub fn reset_fresh(&self, scope: Option<&str>) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM fresh_old", [])?;
        tx.execute("DELETE FROM current_scope", [])?;
        if let Some(s) = scope {
            tx.execute("INSERT INTO current_scope VALUES(?1)", [s])?;
        }
        tx.commit()?;
        Ok(())
    }
    /// The inbox's actual section facets for these rows, including freshness held by the
    /// open view. The projection enforces the same date window and tie order as segment().
    pub fn inbox_facets(&self, scope: ListScope<'_>, keys: &[(String, String)]) -> Result<Vec<(inbox_api::Key, Facet, bool)>> {
        let keys = serde_json::to_string(keys).map_err(|_| Error::Invalid("conversation keys"))?;
        let (fresh_col, fresh_join) = if scope.ignore_fresh {
            ("x.u", "")
        } else {
            ("coalesce(o.u,x.u)", "LEFT JOIN fresh_old o ON (o.a,o.id)=(x.a,x.id)")
        };
        let sql = format!("SELECT x.a,x.id,x.kind,x.team,x.invite,{fresh_col},x.u
            FROM json_each(?3) k CROSS JOIN {} x ON (x.a,x.id)=(k.value->>0,k.value->>1)
            {fresh_join}
            WHERE x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
            ORDER BY x.date DESC,x.a,x.id", scope.slots("?2", ""));
        Ok(self.db.prepare_cached(&sql)?.query_map(params![scope.id, scope.since, keys], |r| {
            Ok((inbox_api::Key::new(r.get::<_,String>(0)?,r.get::<_,String>(1)?),
                Facet {kind:r.get(2)?,team:r.get(3)?,invite:r.get(4)?,fresh:r.get(5)?}, r.get(6)?))
        })?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn bins(&self, scope: ListScope<'_>) -> Result<Vec<Bin>> {
        let mut out = std::collections::BTreeMap::<(Facet, i64), Count>::new();
        if scope.since != i64::MIN {
            // Fast 30-day window bins via scope_tally:
            //   1) Full days strictly after cutoff_day from scope_tally (all rows have date >= next_day > since).
            //   2) Partial boundary day (date in [since, next_day)) from scope_slot with conversations.last_ms >= since.
            //   3) Subtract returned snoozes whose slot.date >= next_day but conversations.last_ms < since.
            let offset_ms: i64 = self.db.prepare_cached("SELECT offset_ms FROM projection_zone")?.query_row([], |r| r.get(0))?;
            let cutoff_day = scope.since - (scope.since + offset_ms).rem_euclid(86_400_000);
            let next_day = cutoff_day + 86_400_000;
            let mut q = self.db.prepare_cached(&scope.of_account("SELECT kind,team,invite,u,day,sum(n) FROM scope_tally WHERE scope=?1 AND day>=?2 AND a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) GROUP BY kind,team,invite,u,day"))?;
            for item in q.query_map(params![scope.id, next_day], |r| {
                let u = r.get(3)?;
                let n = r.get(5)?;
                Ok(((Facet { kind: r.get(0)?, team: r.get(1)?, invite: r.get(2)?, fresh: u }, r.get(4)?), Count { total: n, unread: if u { n } else { 0 } }))
            })? {
                let (k, c) = item?;
                out.insert(k, c);
            }
            let mut q = self.db.prepare_cached(&scope.of_account("SELECT s.kind,s.team,s.invite,s.u,count(*) FROM scope_slot s INDEXED BY slot_date WHERE s.scope=?1 AND s.date>=?2 AND s.date<?3 AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(s.a,s.id) AND c.last_ms>=?2) AND s.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) GROUP BY s.kind,s.team,s.invite,s.u"))?;
            for item in q.query_map(params![scope.id, scope.since, next_day], |r| {
                let u = r.get(3)?;
                let n = r.get(4)?;
                Ok((Facet { kind: r.get(0)?, team: r.get(1)?, invite: r.get(2)?, fresh: u }, Count { total: n, unread: if u { n } else { 0 } }))
            })? {
                let (facet, c) = item?;
                let slot = out.entry((facet, cutoff_day)).or_default();
                slot.total += c.total;
                slot.unread += c.unread;
            }
            let has_snoozes: bool = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='snoozes')")?.query_row([], |r| r.get(0))?;
            if has_snoozes {
                let mut q = self.db.prepare_cached(&scope.of_account("SELECT x.kind,x.team,x.invite,x.u,x.date-(((x.date+?3)%86400000+86400000)%86400000) day,count(*) FROM snoozes z CROSS JOIN scope_slot x ON (x.scope,x.a,x.id)=(?1,z.a,z.conversation) CROSS JOIN conversations c ON (c.a,c.id)=(z.a,z.conversation) WHERE z.state='returned' AND x.date>=?2 AND c.last_ms<?4 AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) GROUP BY x.kind,x.team,x.invite,x.u,day"))?;
                for item in q.query_map(params![scope.id, next_day, offset_ms, scope.since], |r| {
                    let u = r.get(3)?;
                    let n: usize = r.get(5)?;
                    Ok(((Facet { kind: r.get(0)?, team: r.get(1)?, invite: r.get(2)?, fresh: u }, r.get(4)?), n, u))
                })? {
                    let (k, n, u) = item?;
                    if let Some(slot) = out.get_mut(&k) {
                        slot.total = slot.total.saturating_sub(n);
                        if u {
                            slot.unread = slot.unread.saturating_sub(n);
                        }
                    }
                }
            }
        } else {
            let mut q = self.db.prepare_cached(&scope.of_account("SELECT kind,team,invite,u,day,sum(n) FROM scope_tally WHERE scope=?1 AND a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) GROUP BY kind,team,invite,u,day"))?;
            for item in q.query_map([scope.id], |r| {
                let u = r.get(3)?;
                let n = r.get(5)?;
                Ok(((Facet { kind: r.get(0)?, team: r.get(1)?, invite: r.get(2)?, fresh: u }, r.get(4)?), Count { total: n, unread: if u { n } else { 0 } }))
            })? {
                let (k, c) = item?;
                out.insert(k, c);
            }
        }
        if !scope.ignore_fresh {
            let fresh_sql = if scope.since != i64::MIN {
                "SELECT x.kind,x.team,x.invite,x.u,o.u,x.date-(((x.date+(SELECT offset_ms FROM projection_zone))%86400000+86400000)%86400000) day,count(*)
       FROM fresh_old o CROSS JOIN scope_slot x ON (x.scope,x.a,x.id)=(?1,o.a,o.id) WHERE o.u!=x.u
       AND x.date>=?2 AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(x.a,x.id) AND c.last_ms>=?2)
       AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) GROUP BY x.kind,x.team,x.invite,x.u,o.u,day"
            } else {
                "SELECT x.kind,x.team,x.invite,x.u,o.u,x.date-(((x.date+(SELECT offset_ms FROM projection_zone))%86400000+86400000)%86400000) day,count(*)
       FROM fresh_old o CROSS JOIN scope_slot x ON (x.scope,x.a,x.id)=(?1,o.a,o.id) WHERE o.u!=x.u AND ?2=?2
       AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) GROUP BY x.kind,x.team,x.invite,x.u,o.u,day"
            };
            let mut q = self.db.prepare_cached(&scope.of_account(fresh_sql))?;
            for r in q.query_map(params![scope.id, scope.since], |r| {
                Ok((
                    Facet {
                        kind: r.get(0)?,
                        team: r.get(1)?,
                        invite: r.get(2)?,
                        fresh: r.get(3)?,
                    },
                    r.get::<_, bool>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, usize>(6)?,
                ))
            })? {
                let (mut facet, was, day, n) = r?;
                let u = if facet.fresh { n } else { 0 };
                let old = out
                    .get_mut(&(facet.clone(), day))
                    .ok_or(Error::Invalid("inconsistent freshness counts"))?;
                old.total -= n;
                old.unread -= u;
                facet.fresh = was;
                let slot = out.entry((facet, day)).or_default();
                slot.total += n;
                slot.unread += u;
            }
        }
        if scope.exclude_pinned
            && self
                .db
                .prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='pinned_conversation')")?
                .query_row([], |r| r.get::<_, bool>(0))?
        {
            let (fresh_col, fresh_join) = if scope.ignore_fresh {
                ("x.u", "")
            } else {
                ("coalesce(o.u,x.u)", "LEFT JOIN fresh_old o ON(o.a,o.id)=(x.a,x.id)")
            };
            let last_cond = if scope.since == i64::MIN {
                ""
            } else {
                " AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(x.a,x.id) AND c.last_ms>=?2)"
            };
            let sql = format!(
                "SELECT x.kind,x.team,x.invite,{fresh_col},x.u,x.date-(((x.date+(SELECT offset_ms FROM projection_zone))%86400000+86400000)%86400000) day,count(*)
                 FROM pinned_conversation pc
                 JOIN scope_slot x ON (x.scope,x.a,x.id)=(?1,pc.a,pc.conversation)
                 {fresh_join}
                 WHERE x.date>=?2{last_cond}
                   AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
                 GROUP BY x.kind,x.team,x.invite,{fresh_col},x.u,day"
            );
            let mut q = self.db.prepare_cached(&scope.of_account(&sql))?;
            for item in q.query_map(params![scope.id, scope.since], |r| {
                Ok((
                    Facet {
                        kind: r.get(0)?,
                        team: r.get(1)?,
                        invite: r.get(2)?,
                        fresh: r.get(3)?,
                    },
                    r.get::<_, bool>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, usize>(6)?,
                ))
            })? {
                let (facet, u, day, n) = item?;
                if let Some(slot) = out.get_mut(&(facet, day)) {
                    slot.total = slot.total.saturating_sub(n);
                    if u {
                        slot.unread = slot.unread.saturating_sub(n);
                    }
                }
            }
        }
        Ok(out
            .into_iter()
            .filter(|(_, c)| c.total != 0)
            .map(|((facet, day), count)| Bin { facet, day, count })
            .collect())
    }
    /// How many of a segment's rows are dated at or after `cutoff` (UTC ms): the ordinal of
    /// the first row older than it, for "Go to date"; from the span's own start, how many it has.
    pub fn segment_newer(&self, scope: ListScope<'_>, facets: Option<&[Facet]>, span: Option<(i64, i64)>, cutoff: i64, unread_only: bool) -> Result<usize> {
        use rusqlite::types::Value;
        let from = scope.from(span).max(cutoff);
        let mut args = vec![Value::Text(scope.id.into()), Value::Integer(from), Value::Integer(scope.since)];
        let mut conditions = if unread_only { String::from(" AND x.u=1") } else { String::new() };
        let single = facets.and_then(|f| f.first().filter(|one| f.iter().all(|v| v.kind == one.kind)));
        if let Some(f) = single {
            conditions.push_str(" AND x.kind=?");
            args.push(f.kind.clone().into());
        }
        if let Some((_, hi)) = span {
            conditions.push_str(" AND x.date<?");
            args.push(hi.into());
        }
        let (fresh_col, fresh_join) = if scope.ignore_fresh {
            ("x.u", "")
        } else {
            ("coalesce(o.u,x.u)", "LEFT JOIN fresh_old o ON(o.a,o.id)=(x.a,x.id)")
        };
        if let Some(facets) = facets {
            if facets.is_empty() {
                return Ok(0);
            }
            conditions.push_str(" AND (");
            for (i, f) in facets.iter().enumerate() {
                if i > 0 {
                    conditions.push_str(" OR ");
                }
                conditions.push_str(&format!("(x.kind=? AND x.team=? AND x.invite=? AND {fresh_col}=?)"));
                args.extend([f.kind.clone().into(), (f.team as i64).into(), (f.invite as i64).into(), (f.fresh as i64).into()]);
            }
            conditions.push(')');
        }
        let mut bind = 3;
        let conditions = conditions.chars().map(|c| if c == '?' { bind += 1; format!("?{bind}") } else { c.to_string() }).collect::<String>();
        let index = if single.is_some() { "slot_kind" } else { "slot_date" };
        let last = if scope.since == i64::MIN { " AND ?3 IS NOT NULL" } else { " AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(x.a,x.id) AND c.last_ms>=?3)" };
        let pin = if scope.exclude_pinned { " AND NOT EXISTS(SELECT 1 FROM pinned_conversation pc WHERE (pc.a,pc.conversation)=(x.a,x.id))" } else { "" };
        let sql = format!("SELECT count(*) FROM scope_slot x INDEXED BY {index} {fresh_join} WHERE x.scope=?1 AND x.date>=?2 AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')){conditions}{last}{pin}");
        Ok(self.db.prepare_cached(&scope.of_account(&sql))?.query_row(rusqlite::params_from_iter(args), |r| r.get::<_, i64>(0))? as usize)
    }
    /// Conversations per local month in a scope, newest first: (year, month 1-12, count), for a
    /// date bubble on the scroll bar.
    pub fn month_counts(&self, scope: ListScope<'_>, offset_ms: i64) -> Result<Vec<(i32, u8, usize)>> {
        Ok(self.db.prepare_cached(&format!("SELECT CAST(strftime('%Y',(date+?2)/1000,'unixepoch') AS INTEGER),CAST(strftime('%m',(date+?2)/1000,'unixepoch') AS INTEGER),count(*) FROM {} GROUP BY 1,2 ORDER BY 1 DESC,2 DESC", scope.slots("?3", "")))?
            .query_map(rusqlite::params![scope.id, offset_ms, scope.since], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i64>(1)? as u8, r.get::<_, i64>(2)? as usize)))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Pinned conversations currently visible in `scope` (matching optional `facets` and
    /// `unread_only`), ordered most-recently-pinned first, then newest first.
    pub fn pinned_in_scope(
        &self,
        scope: ListScope<'_>,
        facets: Option<&[Facet]>,
        unread_only: bool,
    ) -> Result<Vec<(Card, bool)>> {
        if !self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='pinned_conversation')")?
            .query_row([], |r| r.get::<_, bool>(0))?
        {
            return Ok(Vec::new());
        }
        use rusqlite::types::Value;
        let mut args = vec![
            Value::Text(scope.id.into()),
            Value::Integer(scope.since),
        ];
        let mut conditions = if unread_only {
            String::from(" AND x.u=1")
        } else {
            String::new()
        };
        let (fresh_col, fresh_join) = if scope.ignore_fresh {
            ("x.u", "")
        } else {
            ("coalesce(o.u,x.u)", "LEFT JOIN fresh_old o ON(o.a,o.id)=(x.a,x.id)")
        };
        if let Some(facets) = facets {
            if facets.is_empty() {
                return Ok(Vec::new());
            }
            conditions.push_str(" AND (");
            for (i, f) in facets.iter().enumerate() {
                if i > 0 {
                    conditions.push_str(" OR ");
                }
                conditions.push_str(&format!(
                    "(x.kind=? AND x.team=? AND x.invite=? AND {fresh_col}=?)"
                ));
                args.extend([
                    f.kind.clone().into(),
                    (f.team as i64).into(),
                    (f.invite as i64).into(),
                    (f.fresh as i64).into(),
                ]);
            }
            conditions.push(')');
        }
        let mut bind = 2;
        let conditions = conditions
            .chars()
            .map(|c| {
                if c == '?' {
                    bind += 1;
                    format!("?{bind}")
                } else {
                    c.to_string()
                }
            })
            .collect::<String>();
        let unread_expr = if self.has_active_writes()? {
            format!("coalesce({},e.unread)", write_latest_expr("e.a", "e.id", "'unread'"))
        } else {
            "e.unread".to_owned()
        };
        let last_cond = if scope.since == i64::MIN {
            ""
        } else {
            " AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(x.a,x.id) AND c.last_ms>=?2)"
        };
        let sql = format!(
            "WITH batch AS MATERIALIZED(SELECT x.*,{fresh_col} fresh,pc.at_ms pin_at FROM pinned_conversation pc
             JOIN scope_slot x ON (x.scope,x.a,x.id)=(?1,pc.a,pc.conversation)
             {fresh_join}
             WHERE x.date>=?2 AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
             {conditions}{last_cond}
             ORDER BY pc.at_ms DESC,x.date DESC,x.a,x.id)
             SELECT x.a,x.id,c.title,x.date,x.kind,x.team,x.u,x.f,
              EXISTS(SELECT 1 FROM entries e CROSS JOIN parts p ON(e.a,e.id)=(p.a,p.entry) AND p.filename IS NOT NULL WHERE (e.a,e.conversation)=(c.a,c.id)) OR EXISTS(SELECT 1 FROM entries e CROSS JOIN mail_signals s ON (s.a,s.entry)=(e.a,e.id) WHERE (e.a,e.conversation)=(c.a,c.id) AND s.bits&128 AND EXISTS(SELECT 1 FROM accounts ac WHERE ac.id=e.a AND ac.kind='google')) OR EXISTS(SELECT 1 FROM entries e CROSS JOIN server_attachment g ON (g.a,g.entry)=(e.a,e.id) WHERE (e.a,e.conversation)=(c.a,c.id)),x.invite,
              (SELECT count(*) FROM entries e WHERE(e.a,e.conversation)=(c.a,c.id) AND {real}),last.author,substr(coalesce(nullif(last.preview,''),(SELECT text FROM imap_snippet WHERE (a,entry)=(last.a,last.id)),''),1,2048),x.fresh,last.endpoint,
              CASE WHEN x.u=0 THEN 0 ELSE (SELECT count(*) FROM entries e WHERE (e.a,e.conversation)=(c.a,c.id) AND {unread_expr} AND NOT {draft}) END,
              EXISTS(SELECT 1 FROM entries e CROSS JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) CROSS JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (e.a,e.conversation)=(c.a,c.id) AND b.role='drafts')
               OR EXISTS(SELECT 1 FROM compose_draft d WHERE d.a=c.a AND json_extract(d.data,'$.thread')=c.id),
              coalesce((SELECT basis FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),''),last.id
              FROM batch x JOIN conversations c ON(c.a,c.id)=(x.a,x.id) JOIN entries last ON last.row_id={last}
              ORDER BY x.pin_at DESC,x.date DESC,x.a,x.id",
            real = real("e"),
            draft = draft("e"),
            last = newest("x.a,x.id", "e.row_id")
        );
        self.db
            .prepare_cached(&scope.of_account(&sql))?
            .query_map(rusqlite::params_from_iter(args), |r| {
                let fresh: bool = r.get(13)?;
                Ok((
                    Card {
                        account: r.get(0)?,
                        id: r.get(1)?,
                        subject: r.get(2)?,
                        date: r.get(3)?,
                        category: r.get(4)?,
                        team: r.get(5)?,
                        unread: r.get(6)?,
                        starred: r.get(7)?,
                        attachment: r.get(8)?,
                        invite: r.get(9)?,
                        messages: r.get(10)?,
                        sender: r.get(11)?,
                        preview: r.get(12)?,
                        sender_address: r.get(14)?,
                        unread_count: r.get(15)?,
                        draft: r.get(16)?,
                        basis: r.get(17)?,
                        arrived_at: r.get(18)?,
                    },
                    fresh,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }
    /// Select only a visible segment of the virtual list; totals come from bins, not these rows.
    pub fn segment(
        &self,
        scope: ListScope<'_>,
        facets: Option<&[Facet]>,
        span: Option<(i64, i64)>,
        skip: usize,
        limit: usize,
        unread_only: bool,
    ) -> Result<Vec<(Card, bool)>> {
        self.segment_of(scope, facets, span, skip, limit, unread_only, None)
    }
    /// The cards of these conversations that the scope holds, newest first (a folded list's
    /// visible rows: `fold`).
    pub fn segment_keys(&self, scope: ListScope<'_>, keys: &[inbox_api::Key]) -> Result<Vec<(Card, bool)>> {
        if keys.is_empty() {
            return Ok(vec![]);
        }
        self.segment_of(scope, None, None, 0, keys.len(), false, Some(keys))
    }
    #[allow(clippy::too_many_arguments)]
    fn segment_of(
        &self,
        scope: ListScope<'_>,
        facets: Option<&[Facet]>,
        span: Option<(i64, i64)>,
        skip: usize,
        limit: usize,
        unread_only: bool,
        keys: Option<&[inbox_api::Key]>,
    ) -> Result<Vec<(Card, bool)>> {
        use rusqlite::types::Value;
        let mut args = vec![
            Value::Text(scope.id.into()),
            Value::Integer(skip as i64),
            Value::Integer(limit as i64),
            Value::Integer(scope.since),
            Value::Integer(scope.from(span)),
        ];
        let mut conditions = if unread_only { String::from(" AND x.u=1") } else { String::new() };
        let single =
            facets.and_then(|f| f.first().filter(|one| f.iter().all(|v| v.kind == one.kind)));
        if let Some(f) = single {
            conditions.push_str(" AND x.kind=?");
            args.push(f.kind.clone().into());
        }
        if let Some((_, hi)) = span {
            conditions.push_str(" AND x.date<?");
            args.push(hi.into());
        }
        if let Some(keys) = keys {
            let keys: Vec<(&str, &str)> = keys.iter().map(|k| (k.account.as_str(), k.id.as_str())).collect();
            conditions.push_str(" AND (x.a,x.id) IN (SELECT value->>0,value->>1 FROM json_each(?))");
            args.push(serde_json::to_string(&keys).map_err(|_| Error::Invalid("conversation keys"))?.into());
        }
        let (fresh_col, fresh_join) = if scope.ignore_fresh {
            ("x.u", "")
        } else {
            ("coalesce(o.u,x.u)", "LEFT JOIN fresh_old o ON(o.a,o.id)=(x.a,x.id)")
        };
        if let Some(facets) = facets {
            if facets.is_empty() {
                return Ok(vec![]);
            }
            conditions.push_str(" AND (");
            for (i, f) in facets.iter().enumerate() {
                if i > 0 {
                    conditions.push_str(" OR ");
                }
                conditions
                    .push_str(&format!("(x.kind=? AND x.team=? AND x.invite=? AND {fresh_col}=?)"));
                args.extend([
                    f.kind.clone().into(),
                    (f.team as i64).into(),
                    (f.invite as i64).into(),
                    (f.fresh as i64).into(),
                ]);
            }
            conditions.push(')');
        }
        let mut bind = 5;
        let conditions = conditions
            .chars()
            .map(|c| {
                if c == '?' {
                    bind += 1;
                    format!("?{bind}")
                } else {
                    c.to_string()
                }
            })
            .collect::<String>();
        let index = if keys.is_some() {
            ""
        } else if single.is_some() {
            "INDEXED BY slot_kind"
        } else {
            "INDEXED BY slot_date"
        };
        let unread_expr = if self.has_active_writes()? {
            format!("coalesce({},e.unread)", write_latest_expr("e.a", "e.id", "'unread'"))
        } else {
            "e.unread".to_owned()
        };
        let last_cond = if scope.since == i64::MIN {
            ""
        } else {
            " AND EXISTS(SELECT 1 FROM conversations c WHERE (c.a,c.id)=(x.a,x.id) AND c.last_ms>=?4)"
        };
        let pin_cond = if scope.exclude_pinned {
            " AND NOT EXISTS(SELECT 1 FROM pinned_conversation pc WHERE (pc.a,pc.conversation)=(x.a,x.id))"
        } else {
            ""
        };
        let sql=format!("WITH batch AS MATERIALIZED(SELECT x.*,{fresh_col} fresh FROM scope_slot x {index}
      {fresh_join} WHERE x.scope=?1 AND x.date>=?5 AND x.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
      {conditions}{last_cond}{pin_cond} ORDER BY x.date DESC,x.a,x.id LIMIT ?3 OFFSET ?2)
      SELECT x.a,x.id,c.title,x.date,x.kind,x.team,x.u,x.f,
       EXISTS(SELECT 1 FROM entries e CROSS JOIN parts p ON(e.a,e.id)=(p.a,p.entry) AND p.filename IS NOT NULL WHERE (e.a,e.conversation)=(c.a,c.id)) OR EXISTS(SELECT 1 FROM entries e CROSS JOIN mail_signals s ON (s.a,s.entry)=(e.a,e.id) WHERE (e.a,e.conversation)=(c.a,c.id) AND s.bits&128 AND EXISTS(SELECT 1 FROM accounts ac WHERE ac.id=e.a AND ac.kind='google')) OR EXISTS(SELECT 1 FROM entries e CROSS JOIN server_attachment g ON (g.a,g.entry)=(e.a,e.id) WHERE (e.a,e.conversation)=(c.a,c.id)),x.invite,
       (SELECT count(*) FROM entries e WHERE(e.a,e.conversation)=(c.a,c.id) AND {real}),last.author,substr(coalesce(nullif(last.preview,''),(SELECT text FROM imap_snippet WHERE (a,entry)=(last.a,last.id)),''),1,2048),x.fresh,last.endpoint,
       CASE WHEN x.u=0 THEN 0 ELSE (SELECT count(*) FROM entries e WHERE (e.a,e.conversation)=(c.a,c.id) AND {unread_expr} AND NOT {draft}) END,
       EXISTS(SELECT 1 FROM entries e CROSS JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) CROSS JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (e.a,e.conversation)=(c.a,c.id) AND b.role='drafts')
        OR EXISTS(SELECT 1 FROM compose_draft d WHERE d.a=c.a AND json_extract(d.data,'$.thread')=c.id),
       coalesce((SELECT basis FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),''),last.id
       FROM batch x JOIN conversations c ON(c.a,c.id)=(x.a,x.id) JOIN entries last ON last.row_id={last}
       ORDER BY x.date DESC,x.a,x.id", real = real("e"), draft = draft("e"), last = newest("x.a,x.id", "e.row_id"));
        self
            .db
            .prepare_cached(&scope.of_account(&sql))?
            .query_map(rusqlite::params_from_iter(args), |r| {
                Ok((
                    Card {
                        account: r.get(0)?,
                        id: r.get(1)?,
                        subject: r.get(2)?,
                        date: r.get(3)?,
                        category: r.get(4)?,
                        team: r.get(5)?,
                        unread: r.get(6)?,
                        starred: r.get(7)?,
                        attachment: r.get(8)?,
                        invite: r.get(9)?,
                        messages: r.get(10)?,
                        sender: r.get(11)?,
                        preview: r.get(12)?,
                        sender_address: r.get(14)?,
                        unread_count: r.get(15)?,
                        draft: r.get(16)?,
                        basis: r.get(17)?,
                        arrived_at: r.get(18)?,
                    },
                    r.get(13)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<(Card, bool)>>>()
            .map_err(Error::from)
            .and_then(|v| {
                let (cards, fresh): (Vec<Card>, Vec<bool>) = v.into_iter().unzip();
                self.card_arrivals(cards).map(|c| c.into_iter().zip(fresh).collect())
            })
    }
    /// Round 12: each card's arrived_at from the newest message's ID the query put there,
    /// batched across the whole page (2 SQL queries instead of 3 per card).
    fn card_arrivals(&self, mut cards: Vec<Card>) -> Result<Vec<Card>> {
        let mut own: std::collections::HashMap<String, (Vec<String>, Option<String>)> = Default::default();
        let mut targets: Vec<(usize, String, String)> = Vec::with_capacity(cards.len());
        for (i, c) in cards.iter_mut().enumerate() {
            let Some(entry) = c.arrived_at.take() else { continue };
            if !own.contains_key(&c.account) {
                let addrs = self.own_addresses(&c.account).unwrap_or_default();
                let primary = self.identity(&c.account).ok().map(|v| v.1);
                own.insert(c.account.clone(), (addrs, primary));
            }
            if !own[&c.account].0.is_empty() {
                targets.push((i, c.account.clone(), entry));
            }
        }
        if targets.is_empty() {
            return Ok(cards);
        }
        for chunk in targets.chunks(200) {
            let mut parts = Vec::with_capacity(chunk.len());
            let mut args: Vec<&str> = Vec::with_capacity(chunk.len() * 2);
            for (_, a, e) in chunk {
                parts.push("(?,?)");
                args.push(a.as_str());
                args.push(e.as_str());
            }
            let with = format!("WITH keys(a,e) AS (VALUES {}) ", parts.join(","));
            let q1 = with.clone() + "SELECT k.a,k.e,e.endpoint,h.delivery_addresses FROM keys k JOIN entries e ON (e.a,e.id)=(k.a,k.e) LEFT JOIN compose_headers h ON (h.a,h.entry)=(k.a,k.e)";
            let mut heads: std::collections::HashMap<(String, String), (Option<String>, Vec<String>)> = Default::default();
            if let Ok(mut stmt) = self.db.prepare_cached(&q1)
                && let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok((
                        (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                })
            {
                for row in rows.flatten() {
                    let (k, from, delivery) = row;
                    let delivery: Vec<String> = delivery.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
                    heads.insert(k, (from, delivery));
                }
            }
            let q2 = with + "SELECT k.a,k.e,r.role,r.endpoint FROM keys k JOIN recipients r ON (r.a,r.entry)=(k.a,k.e) WHERE r.role IN ('to','cc') AND r.endpoint IS NOT NULL ORDER BY k.a,k.e,r.role,r.ordinal";
            let mut recips: std::collections::HashMap<(String, String), (Vec<String>, Vec<String>)> = Default::default();
            if let Ok(mut stmt) = self.db.prepare_cached(&q2)
                && let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok((
                        (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
            {
                for row in rows.flatten() {
                    let (k, role, ep) = row;
                    let entry = recips.entry(k).or_default();
                    if role == "to" {
                        entry.0.push(ep);
                    } else {
                        entry.1.push(ep);
                    }
                }
            }
            for (idx, a, e) in chunk {
                let (addrs, primary) = &own[a];
                let k = (a.clone(), e.clone());
                let Some((from, delivery)) = heads.get(&k) else { continue };
                if from.as_deref().is_some_and(|f| addrs.iter().any(|x| x.eq_ignore_ascii_case(f))) {
                    continue;
                }
                let empty = (Vec::new(), Vec::new());
                let (to, cc) = recips.get(&k).unwrap_or(&empty);
                cards[*idx].arrived_at = inbox_mail::arrived_at(addrs, primary.as_deref(), delivery, to, cc);
            }
        }
        Ok(cards)
    }
    pub fn page_addresses(
        &self,
        cards: &[(Card, bool)],
    ) -> Result<std::collections::HashMap<(String, String), Addresses>> {
        let mut out = std::collections::HashMap::new();
        if cards.is_empty() {
            return Ok(out);
        }
        for (c, _) in cards {
            out.insert(
                (c.account.clone(), c.id.clone()),
                Addresses {
                    from: vec![],
                    first_to: None,
                    to: vec![],
                    sent_to: vec![],
                    boxes: vec![],
                    triage: None,
                },
            );
        }
        let writes = self.has_active_writes()?;
        let queued = self.has_queued_ops(None)?;
        // Chunk `WITH keys(a,c) AS (VALUES ...)` at 200 tuples so large Receipts snapshots (up to
        // 2,000 rows) stay well below SQLite's SQLITE_MAX_COMPOUND_SELECT (500) and reuse cached
        // prepared statements cleanly.
        for chunk in cards.chunks(200) {
            let mut parts = Vec::with_capacity(chunk.len());
            let mut args = Vec::with_capacity(chunk.len() * 2);
            for (c, _) in chunk {
                parts.push("(?,?)");
                args.extend([c.account.as_str(), c.id.as_str()]);
            }
            let with = format!("WITH keys(a,c) AS (VALUES {}) ", parts.join(","));
            let q = with.clone()
                + &format!("SELECT e.a,e.conversation,e.author,e.endpoint FROM keys k CROSS JOIN entries e ON(e.a,e.conversation)=(k.a,k.c) WHERE {} GROUP BY e.a,e.conversation,coalesce(e.endpoint,e.author) ORDER BY min(e.date_ms),min(e.id)", real("e"));
            for r in self
                .db
                .prepare_cached(&q)?
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok((
                        (r.get(0)?, r.get(1)?),
                        Person {
                            name: r.get(2)?,
                            address: r.get(3)?,
                        },
                    ))
                })?
            {
                let (k, p) = r?;
                if let Some(x) = out.get_mut(&k)
                    && x.from.len() < 64
                {
                    x.from.push(p);
                }
            }
            let q = with.clone()
                + "SELECT k.a,k.c,r.name,r.endpoint FROM keys k CROSS JOIN recipients r ON r.a=k.a AND r.entry=(SELECT e.id FROM entries e WHERE e.a=k.a AND e.conversation=k.c ORDER BY date_ms,id LIMIT 1) AND r.role='to' AND r.ordinal=0";
            for r in self
                .db
                .prepare_cached(&q)?
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok((
                        (r.get(0)?, r.get(1)?),
                        Person {
                            name: r.get(2)?,
                            address: r.get(3)?,
                        },
                    ))
                })?
            {
                let (k, p) = r?;
                if let Some(x) = out.get_mut(&k) {
                    x.first_to = Some(p);
                }
            }
            let q = with.clone()
                + &format!("SELECT k.a,k.c,r.name,r.endpoint FROM keys k CROSS JOIN recipients r ON r.a=k.a AND r.entry={} AND r.role IN ('to','cc') ORDER BY k.a,k.c,r.role DESC,r.ordinal", newest("k.a,k.c", "e.id"));
            for r in self
                .db
                .prepare_cached(&q)?
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok(((r.get(0)?, r.get(1)?), Person { name: r.get(2)?, address: r.get(3)? }))
                })?
            {
                let (k, p) = r?;
                if let Some(x) = out.get_mut(&k)
                    && x.to.len() < 16
                {
                    x.to.push(p);
                }
            }
            let q = with.clone()
                + "SELECT k.a,k.c,r.name,r.endpoint FROM keys k CROSS JOIN recipients r ON r.a=k.a AND r.entry=(SELECT e.id FROM entries e WHERE e.a=k.a AND e.conversation=k.c AND EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND b.role='sent') ORDER BY date_ms DESC,id DESC LIMIT 1) AND r.role IN ('to','cc') ORDER BY k.a,k.c,r.role DESC,r.ordinal";
            for r in self
                .db
                .prepare_cached(&q)?
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok(((r.get(0)?, r.get(1)?), Person { name: r.get(2)?, address: r.get(3)? }))
                })?
            {
                let (k, p) = r?;
                if let Some(x) = out.get_mut(&k)
                    && x.sent_to.len() < 16
                {
                    x.sent_to.push(p);
                }
            }
            let q = if !writes && !queued {
                with + "SELECT DISTINCT k.a,k.c,m.box FROM keys k CROSS JOIN entries e ON(e.a,e.conversation)=(k.a,k.c) CROSS JOIN memberships m ON(m.a,m.entry)=(e.a,e.id) ORDER BY m.box"
            } else {
                format!(
                    "WITH keys(a,c) AS (VALUES {}), d AS MATERIALIZED(SELECT k.a,k.c,e.id FROM keys k CROSS JOIN entries e ON(e.a,e.conversation)=(k.a,k.c)), {} SELECT DISTINCT d.a,d.c,m.box FROM d CROSS JOIN edge m ON(m.a,m.entry)=(d.a,d.id) ORDER BY m.box",
                    parts.join(","),
                    scoped_edges_cte(writes, queued)
                )
            };
            for r in self
                .db
                .prepare_cached(&q)?
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    Ok(((r.get(0)?, r.get(1)?), r.get(2)?))
                })?
            {
                let (k, b) = r?;
                if let Some(x) = out.get_mut(&k)
                    && x.boxes.len() < 256
                {
                    x.boxes.push(b);
                }
            }
        }
        let keys: Vec<(String, String)> = cards.iter().map(|(c, _)| (c.account.clone(), c.id.clone())).collect();
        for (k, row) in self.triage_rows(&keys)? {
            if let Some(x) = out.get_mut(&k) {
                x.triage = Some(row);
            }
        }
        Ok(out)
    }
}

impl Store {
    pub fn group_keys(
        &self,
        sc: ListScope<'_>,
        kinds: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<(String, String)>> {
        let mut keys = vec![];
        for kind in kinds {
            keys.extend(self.db.prepare_cached(&format!("SELECT a,id FROM {} WHERE scope=?1 AND kind=?2 AND a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) ORDER BY date DESC,a,id", sc.slots("?3", "")))?.query_map(params![sc.id,kind,sc.since],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        Ok(keys)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;
    const A: &str = "me@x.test";
    /// Another account, with a name SQL has to be told apart from its own quotes.
    const B: &str = "o'neil@x.test";

    /// Three years of an account, a conversation a day or so: some unread, pinned,
    /// brought back by a reminder, or read since the list was opened.
    fn three_years(now: i64) -> (std::path::PathBuf, Store) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inbox-segments-{}-{n}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&dir);
        let mut st = Store::create(&dir, None, true).unwrap();
        st.init_credentials().unwrap();
        st.init_google().unwrap();
        st.init_outbox().unwrap();
        st.init_submissions().unwrap();
        st.init_attachments().unwrap();
        st.init_search().unwrap();
        // One save for all of it: one each took most of a minute.
        st.db.execute_batch("BEGIN").unwrap();
        for a in [A, B] {
            st.db.execute("INSERT INTO accounts VALUES(?1,?1,'imap',?1,?1,0,'folders',0)", [a]).unwrap();
            for (id, role) in [("in", "inbox"), ("ar", "archive")] {
                st.db.execute("INSERT INTO collections VALUES(?1,?1||?2,?2,?3)", params![a, id, role]).unwrap();
            }
        }
        for (a, i) in (0..1100i64).flat_map(|i| [(A, i), (B, i)]).filter(|(a, i)| *a == A || i % 3 == 1) {
            let (c, date) = (format!("c{i:04}"), now - i * DAY - i * i % 3_600_000);
            let kind = ["People", "Receipts", "Newsletters"][(i % 3) as usize];
            st.db.execute("INSERT INTO conversations VALUES(?1,?2,?2,?3,?4,?5)", params![a, c, date, kind, i % 7 == 0]).unwrap();
            st.db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES(?1,?2,?2,'Ann','ann@y.test',?3,'',?4,0)", params![a, c, date, i % 4 == 0]).unwrap();
            st.db.execute("INSERT INTO memberships VALUES(?1,?2,?3)", params![a, c, format!("{a}{}", if i % 5 == 4 { "ar" } else { "in" })]).unwrap();
        }
        st.db.execute_batch("COMMIT").unwrap();
        st.enable_projection(0).unwrap();
        let key = |i: i64| (A.to_owned(), format!("c{i:04}"));
        st.pin_set(&[key(3), key(40), key(900)], true, now).unwrap();
        for i in [120, 1000] {
            st.snooze_add(A, &key(i).1, now - DAY, "", now - 9 * DAY).unwrap();
            st.snooze_returned(A, &key(i).1, now - DAY / 2).unwrap();
        }
        for i in [0, 5, 60, 700] {
            st.db.execute("INSERT OR REPLACE INTO fresh_old SELECT a,id,1-u FROM scope_slot WHERE scope='@live' AND id=?1", [key(i).1]).unwrap();
        }
        (dir, st)
    }

    /// Every way a list asks for a part of itself, against the rows read whole and picked by hand.
    #[test]
    fn a_part_of_a_list_is_the_rows_that_belong_in_it() {
        let now = inbox_api::LocalClock::now().now_ms;
        let (dir, st) = three_years(now);
        let mut looked = 0;
        for id in ["@live", INBOXES, "@archive"] {
            for (ignore_fresh, exclude_pinned, account) in [(false, false, None), (true, false, None), (false, true, Some(A)), (false, true, None), (false, false, Some(B))] {
                let sc = ListScope { ignore_fresh, exclude_pinned, account, ..st.list_scope(id, now).unwrap() };
                // date, account and conversation, its kind, unread, unread as the list shows it
                let mut all: Vec<(i64, (String, String), Facet, bool)> = st
                    .db
                    .prepare("SELECT s.date,s.id,s.kind,s.team,s.invite,s.u,coalesce((SELECT u FROM fresh_old o WHERE (o.a,o.id)=(s.a,s.id)),s.u),c.last_ms,EXISTS(SELECT 1 FROM pinned_conversation p WHERE (p.a,p.conversation)=(s.a,s.id)),s.a FROM scope_slot s JOIN conversations c ON (c.a,c.id)=(s.a,s.id) WHERE s.scope=?1")
                    .unwrap()
                    .query_map([id], |r| {
                        let u: bool = r.get(5)?;
                        let fresh = if ignore_fresh { u } else { r.get(6)? };
                        let shown = r.get::<_, i64>(0)? >= sc.since && r.get::<_, i64>(7)? >= sc.since && !(exclude_pinned && r.get::<_, bool>(8)?) && account.is_none_or(|a| r.get::<_, String>(9).is_ok_and(|x| x == a));
                        Ok(shown.then_some((r.get(0)?, (r.get(9)?, r.get(1)?), Facet { kind: r.get(2)?, team: r.get(3)?, invite: r.get(4)?, fresh }, u)))
                    })
                    .unwrap()
                    .filter_map(|r| r.unwrap())
                    .collect();
                all.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                assert!(all.len() > 3, "{id} {account:?}: {}", all.len());
                let facets: std::collections::BTreeSet<Facet> = all.iter().map(|r| r.2.clone()).collect();
                let people: Vec<Facet> = facets.iter().filter(|f| f.kind == "People").cloned().collect();
                let some: Vec<Facet> = facets.iter().step_by(2).cloned().collect();
                // The 700th conversation's own date: the first of its span.
                let old = now - 700 * DAY - 490_000;
                for f in [None, Some(&people), Some(&some), Some(&vec![])] {
                    for span in [None, Some((old, old + 3_600_000)), Some((old, old + 40 * DAY)), Some((now - 20 * DAY, now - 3 * DAY)), Some((now - 90 * DAY, now + DAY)), Some((i64::MIN, old)), Some((old, old))] {
                        for unread in [false, true] {
                            let want: Vec<&(i64, (String, String), Facet, bool)> = all
                                .iter()
                                .filter(|(date, _, facet, u)| f.is_none_or(|f| f.contains(facet)) && span.is_none_or(|(lo, hi)| (lo..hi).contains(date)) && (!unread || *u))
                                .collect();
                            let f = f.map(Vec::as_slice);
                            let got = |skip, limit| st.segment(sc, f, span, skip, limit, unread).unwrap().into_iter().map(|(c, fresh)| (c.date, (c.account, c.id), fresh)).collect::<Vec<_>>();
                            let named = |v: &[&(i64, (String, String), Facet, bool)]| v.iter().map(|r| (r.0, r.1.clone(), r.2.fresh)).collect::<Vec<_>>();
                            assert_eq!(got(0, 60), named(&want[..want.len().min(60)]), "{id} {account:?} {f:?} {span:?}");
                            let skip = want.len() / 2;
                            assert_eq!(got(skip, 7), named(&want[skip..want.len().min(skip + 7)]), "{id} {account:?} {f:?} {span:?} from {skip}");
                            assert_eq!(st.segment_newer(sc, f, span, i64::MIN, unread).unwrap(), want.len(), "{id} {account:?} {f:?} {span:?}");
                            for cutoff in [now - 10 * DAY, old + 1_800_000] {
                                assert_eq!(st.segment_newer(sc, f, span, cutoff, unread).unwrap(), want.iter().filter(|r| r.0 >= cutoff).count(), "{id} {account:?} {f:?} {span:?} from {cutoff}");
                            }
                            looked += want.len();
                        }
                    }
                }
            }
        }
        assert!(looked > 10_000, "only {looked} rows were compared");
        drop(st);
        let _gone = std::fs::remove_dir_all(&dir);
    }
}
