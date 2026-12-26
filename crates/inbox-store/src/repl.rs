//! Mail between servers: the feed one server gives of an account it fetches, and the changes another
//! hands it to make. Marks and mail are written in the same SQLite transaction.
//!
//! A page carries the base alone (never an overlay) and names its columns: no sign-in, no path, no
//! server of the account's, and no row of the person's own but the write policy, and the tables
//! ValueTable names.
use crate::{Error, Result, Store};
use serde::{Deserialize, Serialize};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::io::{Read, Write};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};

/// Maximum conversations on the wire; independent changes commit in smaller chunks.
pub const PAGE_CONVERSATIONS: usize = 200;
/// The bodies a copy is seeded with, all together.
pub const SEED_BODIES: u64 = 256 * 1024 * 1024;

/// One answer of the feed: every key changed in (after, to], at a transaction's boundary.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub term: u64,
    pub after: u64,
    /// Opaque continuation of the initial copy, at fixed sequence S.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<String>,
    /// The seed request this response answers. Reject stale responses even though after=0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    /// Half-open item ranges that must commit together (merge, rebind, receipt and base).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub atomic: Vec<(usize, usize)>,
    pub to: u64,
    /// The feed's newest seq: `to` below it means there is more.
    pub head: u64,
    /// The lead has read the provider to its end in this term: before that a copy applies nothing.
    pub caught_up: bool,
    /// In the order they are applied.
    pub items: Vec<Item>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant, reason = "moved, not stored")]
pub enum Item {
    /// An IMAP message moved: the same message under its new id, so its body and what waits on it
    /// stay. Before the conversations that name the new id.
    Rebind {
        from: String,
        to: String,
    },
    /// How a conversation stands; None: gone.
    Conversation {
        id: String,
        state: Option<Conversation>,
    },
    Body {
        entry: String,
        part: String,
        #[serde(with = "inbox_api::bytes")]
        original: Vec<u8>,
        readable: Option<String>,
    },
    Catalog(Catalog),
    /// What became of a handed job, beside the base it changed.
    Outcome {
        /// The server that handed it, its own id for the job, and the term it was handed in.
        origin: String,
        j: i64,
        term: u64,
        state: Outcome,
        reason: Option<String>,
        /// The message's new id (an IMAP move).
        replacement: Option<String>,
    },
    /// What the person set (kind `v`), both ways between every two servers.
    Value(Value),
    Draft(DraftItem),
    /// What became of a message another server relayed here to send (kind `s`): for that server
    /// alone, keyed by the message's Message-ID.
    Sent {
        origin: String,
        mid: String,
        state: SentState,
        failure: Option<inbox_source::SendFailure>,
    },
}
/// A relayed message's end on the server that sent it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentState {
    Accepted,
    Unconfirmed,
    Rejected,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub important: bool,
    pub kind: String,
    pub confidence: f64,
    pub model: String,
    pub at_ms: i64,
}
/// One row of the person's own: the last writer's stands (`at_ms`, then `server`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Value {
    pub table: ValueTable,
    /// The row's key in its table, less the account.
    pub key: Vec<String>,
    /// Its other columns by name, an object; None when deleted. Who applies it takes the columns it
    /// knows and no others.
    pub row: Option<serde_json::Value>,
    pub at_ms: i64,
    /// Where it was written.
    pub server: String,
    pub deleted: bool,
}
/// The tables that follow; nothing else of the person's does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueTable {
    Snoozes,
    ImageSender,
    Unsubscribed,
    DefaultFrom,
    RoleOverride,
    Pins,
    /// A waiting message's facts (where it waits, when it goes), never the message.
    Outbox,
}
/// A draft as one server has it. The higher revision stands; the same revision with other words is
/// two drafts. A newer edit of one sent elsewhere is SentElsewhere.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftItem {
    pub id: String,
    pub revision: i64,
    /// None when deleted or sent. Its attachments' `blob` is the giver's own name for them: never a
    /// path here.
    pub draft: Option<inbox_mail::Draft>,
    pub at_ms: i64,
    pub server: String,
    pub deleted: bool,
    /// Frozen to be sent at this revision, by `server`.
    pub sent: Option<i64>,
}
/// A handed job's end, by write_job's names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Applied,
    Satisfied,
    Conflict,
    Rejected,
    Gone,
    Canceled,
    /// Never begun and given back: its origin queues it again.
    Returned,
}
impl Outcome {
    /// write_job.state's word; Returned is never one.
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Applied => "applied",
            Outcome::Satisfied => "satisfied",
            Outcome::Conflict => "conflict",
            Outcome::Rejected => "rejected",
            Outcome::Gone => "gone",
            Outcome::Canceled => "canceled",
            Outcome::Returned => "returned",
        }
    }
}
/// A conversation and all its entries: they replace what the copy has of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub title: String,
    pub last_ms: i64,
    pub category: String,
    pub team: bool,
    /// thread_alias rows that lead to it.
    pub aliases: Vec<String>,
    /// In the lead's row order.
    pub entries: Vec<Entry>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// The lead's row order, over the whole account: what is copied later keeps it.
    pub order: i64,
    pub author: String,
    pub endpoint: Option<String>,
    pub date_ms: i64,
    pub preview: String,
    pub unread: bool,
    pub starred: bool,
    pub quote_by: Option<String>,
    pub quote_text: Option<String>,
    pub size_estimate: Option<i64>,
    pub boxes: Vec<String>,
    pub recipients: Vec<Recipient>,
    pub parts: Vec<Part>,
    pub invite: Option<Invite>,
    pub headers: Option<ComposeHeaders>,
    /// mail_signals.bits, mail_auth.domain.
    pub signals: Option<i64>,
    pub auth: Option<String>,
    pub problem: Option<Problem>,
    #[serde(default)]
    pub verdict: Option<Verdict>,
    /// Gmail's has:attachment scan can set the list paperclip before the MIME parts are known.
    /// The reader gets its file rows from parts with a filename or Content-ID.
    pub server_attachment: bool,
    /// google_seen.generation.
    pub generation: Option<String>,
    /// Kept apart on a copy (peer_label_*), for a takeover alone.
    pub label_seen: Option<LabelSeen>,
    pub label_due: Vec<LabelDue>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipient {
    /// "to", "cc"…
    pub role: String,
    pub ordinal: i64,
    pub name: String,
    pub endpoint: Option<String>,
}
/// A part's facts, never its bytes (Item::Body).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub id: String,
    pub mime: String,
    pub filename: Option<String>,
    pub size: u64,
    pub downloadable: bool,
    /// part_size_estimate, part_cut.
    pub size_estimated: bool,
    pub cut: bool,
    /// Its mime_descriptor row, which can be there with nothing in it.
    pub descriptor: Option<Descriptor>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Descriptor {
    pub charset: Option<String>,
    pub cid: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub title: Option<String>,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub location: Option<String>,
}
/// compose_headers, the lists as it keeps them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposeHeaders {
    pub mid: String,
    pub refs: String,
    pub reply_to: String,
    pub subject: String,
    pub delivery_addresses: String,
    pub delivered_to: Option<String>,
    pub unsub: Option<String>,
    pub unsub_post: bool,
    pub bcc: Option<String>,
}
/// entry_problem, without the retries: those are the lead's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub reason: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSeen {
    pub h: i64,
    pub at_ms: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelDue {
    pub label: String,
    /// The lead's job: their order alone means anything elsewhere.
    pub j: i64,
    pub desired: bool,
    pub at_ms: i64,
    pub said: Option<bool>,
}
/// An account as its lead has it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    /// "google" or "imap".
    pub kind: String,
    pub name: String,
    pub identity_name: String,
    pub endpoint: Option<String>,
    pub hue: f64,
    pub filing: String,
    pub archivable: bool,
    /// imap_accounts.server_caps, what the server can do (never which server).
    pub server_caps: Option<String>,
    /// Fingerprint of the canonical IMAP host, port and case-sensitive username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imap_mailbox: Option<[u8; 32]>,
    pub collections: Vec<Collection>,
    /// retired_google_label.
    pub retired: Vec<String>,
    pub label_colors: Vec<LabelColor>,
    pub send_as: Vec<SendAs>,
    pub write: WritePolicy,
    /// inventory_estimate.messages.
    pub estimate: Option<u64>,
    pub counts: Vec<ProviderCount>,
    /// Every checkpoints row: Gmail's three streams, or every IMAP folder.
    pub checkpoints: Vec<Checkpoint>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub role: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelColor {
    pub id: String,
    pub bg: String,
    pub fg: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendAs {
    pub address: String,
    pub name: String,
    pub preferred: bool,
    pub verified: bool,
    pub signature_html: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WritePolicy {
    /// Changes are allowed there (modify_grant, or a write_policy row).
    pub enabled: bool,
    pub archive: Option<String>,
    pub trash: Option<String>,
    pub folders: Vec<WriteFolder>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteFolder {
    pub id: String,
    pub flags: bool,
    pub star: bool,
}
/// provider_count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCount {
    pub collection: String,
    pub total: u64,
    pub unread: u64,
    pub conversations: bool,
    pub at_ms: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub stream: String,
    pub checkpoint: Option<String>,
    pub continuation: Option<String>,
}
impl Page {
    /// As it travels: JSON, deflated.
    pub fn pack(&self) -> Result<Vec<u8>> {
        let mut writer = DeflateEncoder::new(Vec::new(), Compression::fast());
        serde_json::to_writer(&mut writer, self).map_err(|_| Error::Invalid("invalid page"))?;
        writer.flush()?;
        Ok(writer.finish()?)
    }
    /// From what travelled; Invalid when it isn't one, or would be more than `max_bytes` opened out.
    pub fn unpack(bytes: &[u8], max_bytes: usize) -> Result<Page> {
        let mut decoded = Vec::new();
        let mut decoder = DeflateDecoder::new(bytes);
        (&mut decoder)
            .take((max_bytes as u64).saturating_add(1))
            .read_to_end(&mut decoded)
            .map_err(|_| Error::Invalid("deflated page"))?;
        if decoded.len() > max_bytes || decoder.total_in() != bytes.len() as u64 {
            return Err(Error::Invalid("page size"));
        }
        serde_json::from_slice(&decoded).map_err(|_| Error::Invalid("invalid page"))
    }
}
/// One write job, given to the server that fetches the account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedJob {
    /// The origin's own id for it. They rise: a message's jobs are done in their order.
    pub j: i64,
    /// Its write_group there.
    pub group: i64,
    pub entry: String,
    pub thread: String,
    /// SubmitMail's alone.
    pub verb: String,
    pub dest: String,
    /// (field, before, desired).
    pub patches: Vec<(String, bool, bool)>,
    /// The origin's job it undoes, and the one it waits for.
    pub inverse: Option<i64>,
    pub wait_for: Option<i64>,
    pub created_ms: i64,
    /// The lead's term it is handed in; its outcome says it back.
    pub term: u64,
}
/// A frozen message for a server that has a sign-in: the origin has none for the account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayedSend {
    /// Unique: again is the same message.
    pub mid: String,
    pub account: String,
    #[serde(with = "inbox_api::bytes")]
    pub raw: Vec<u8>,
    pub envelope: Vec<String>,
    pub from: String,
    pub name: String,
    pub draft: inbox_mail::Draft,
}
/// Answered once it is kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayAck {
    pub mid: String,
    /// The receiver's submission state for it ("held"…).
    pub state: String,
}
/// Who leads an account, as last known here: kept, so a term is never taken twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Led {
    pub term: u64,
    pub server: String,
}
/// How far this copy is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    /// The lead it is from.
    pub server: String,
    pub term: u64,
    pub seq: u64,
    /// Pass back with seq on the next request; stored only at a committed page boundary.
    pub seed: Option<String>,
    /// When that was applied (UTC ms).
    pub at_ms: i64,
}
/// What applying a page did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub seq: u64,
    pub accounts_changed: bool,
    pub threads: Vec<String>,
    /// (entry, part): bodies the person would miss.
    pub want_bodies: Vec<(String, String)>,
    /// A message this server relayed has ended: its outgoing list changed.
    pub sends: bool,
}
// Created on the first import. SQLite's schema metadata lookup adds no statement to
// single-server reads and also works on reader connections opened before the first copy.
pub(crate) const IMPORT_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS repl_import(a TEXT PRIMARY KEY,seed TEXT) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS copy_ordinal ON peer_entry_order(a,ordinal);
    CREATE TRIGGER IF NOT EXISTS copy_next_ordinal AFTER INSERT ON entries
    WHEN EXISTS(SELECT 1 FROM peer_entry_order WHERE a=new.a)
    BEGIN INSERT INTO peer_entry_order VALUES(new.a,new.id,max(new.row_id,1+(SELECT max(ordinal) FROM peer_entry_order WHERE a=new.a))); END;";

impl Store {
    pub(crate) fn has_imports(&self) -> Result<bool> {
        Ok(self.db.table_exists(Some(c"main"), c"repl_import")?)
    }
    #[cfg(test)]
    pub(crate) fn catalog_json(&self, a: &str) -> Result<String> {
        Ok(self.db.query_row(CATALOG, [a], |r| r.get(0))?)
    }
    pub(crate) fn unsigned_catalog(db: &Connection, a: &str) -> Result<Option<Catalog>> {
        if !db.table_exists(Some(c"main"), c"repl_import")? {
            return Ok(None);
        }
        let data: Option<String> = db
            .query_row(
                "SELECT c.data FROM peer_catalog c JOIN accounts ac ON ac.id=c.a
                 WHERE c.a=?1 AND ac.kind=c.data->>'kind'
                 AND NOT EXISTS(SELECT 1 FROM google_accounts WHERE a=?1)
                 AND NOT EXISTS(SELECT 1 FROM imap_accounts WHERE a=?1)",
                [a],
                |r| r.get(0),
            )
            .optional()?;
        data.as_deref().map(parse).transpose()
    }
    /// This very mailbox, here only as a copy from another of the person's computers: its account, its
    /// name, and its user name as it is there. A copy says of its mailbox only the mark of server, port
    /// and user name as typed there; what was typed here in other capitals, or in another of Gmail's
    /// spellings, is tried as the copy's address has it.
    pub fn copied_mailbox(&self, host: &str, port: u16, user: &str) -> Result<Option<(String, String, String)>> {
        if !self.has_imports()? {
            return Ok(None);
        }
        let copies: Vec<(String, String)> = self
            .db
            .prepare("SELECT c.a,ac.name FROM peer_catalog c JOIN accounts ac ON ac.id=c.a ORDER BY c.a")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (a, name) in copies {
            let Some(c) = Self::unsigned_catalog(&self.db, &a)?.filter(|c| c.kind == "imap") else { continue };
            let there = c.endpoint.filter(|mine| crate::same_google_address(mine, user));
            for user in [Some(user.to_owned()), Some(user.to_lowercase()), there].into_iter().flatten() {
                if c.imap_mailbox == Some(crate::imap::mailbox_digest(host, port, &user)) {
                    return Ok(Some((a, name, user)));
                }
            }
        }
        Ok(None)
    }
    /// Whether an account with this address is here only as a copy from another of the person's
    /// computers, whatever it signs in with there.
    pub fn copied_address(&self, address: &str) -> Result<bool> {
        if !self.has_imports()? {
            return Ok(false);
        }
        let copies: Vec<String> = self.db.prepare("SELECT a FROM peer_catalog")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for a in copies {
            if Self::unsigned_catalog(&self.db, &a)?.and_then(|c| c.endpoint).is_some_and(|mine| crate::same_google_address(&mine, address)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub fn peer_account_id(&self, name: &str) -> Result<Option<String>> {
        if !self.has_imports()? {
            return Ok(None);
        }
        Ok(self
            .db
            .query_row(
                "SELECT c.a FROM peer_catalog c JOIN accounts ac ON ac.id=c.a
            WHERE c.a=?1 OR (ac.name=?1 AND (SELECT count(*) FROM accounts WHERE name=?1)=1)
            ORDER BY c.a=?1 DESC LIMIT 1",
                [name],
                |r| r.get(0),
            )
            .optional()?)
    }
}
/// The mesh's additive schema. A reader from before version 17 need not know these tables.
impl Store {
    pub(crate) fn init_mesh_store(&self) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute_batch("
          CREATE TABLE IF NOT EXISTS label_color(a TEXT NOT NULL,id TEXT NOT NULL,bg TEXT NOT NULL,fg TEXT NOT NULL,PRIMARY KEY(a,id)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS inventory_estimate(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,messages INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS repl_mark(seq INTEGER PRIMARY KEY AUTOINCREMENT,a TEXT NOT NULL,kind TEXT NOT NULL,id TEXT NOT NULL,UNIQUE(a,kind,id));
          CREATE INDEX IF NOT EXISTS repl_after ON repl_mark(a,seq);

          CREATE TABLE IF NOT EXISTS repl_state(a TEXT PRIMARY KEY,server TEXT NOT NULL,term INTEGER NOT NULL,seq INTEGER NOT NULL,at_ms INTEGER NOT NULL,head INTEGER NOT NULL) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS mesh_account(a TEXT PRIMARY KEY,server TEXT NOT NULL,term INTEGER NOT NULL) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS peer_catalog(a TEXT PRIMARY KEY,data TEXT NOT NULL) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS peer_checkpoint(a TEXT,stream TEXT,checkpoint TEXT,continuation TEXT,PRIMARY KEY(a,stream)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS peer_label_due(a TEXT,entry TEXT,box TEXT,j INTEGER,desired INTEGER NOT NULL,at_ms INTEGER NOT NULL,said INTEGER,PRIMARY KEY(a,entry,box,j)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS peer_label_seen(a TEXT,entry TEXT,h INTEGER NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,entry)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS peer_entry_order(a TEXT,entry TEXT,ordinal INTEGER NOT NULL,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON UPDATE CASCADE ON DELETE CASCADE) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS write_origin(a TEXT,origin TEXT,j INTEGER,term INTEGER NOT NULL,local_j INTEGER NOT NULL UNIQUE,origin_group INTEGER NOT NULL,state TEXT,replacement TEXT,PRIMARY KEY(a,origin,j)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS handed_term(j INTEGER PRIMARY KEY,term INTEGER NOT NULL);
          CREATE TABLE IF NOT EXISTS relay_origin(mid TEXT PRIMARY KEY,a TEXT NOT NULL,origin TEXT NOT NULL,state TEXT,failure TEXT) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS request_done(who TEXT,key TEXT,at_ms INTEGER NOT NULL,answer TEXT,PRIMARY KEY(who,key)) WITHOUT ROWID;
          CREATE INDEX IF NOT EXISTS requests_by_age ON request_done(at_ms);
          CREATE TABLE IF NOT EXISTS mail_verdict(a TEXT NOT NULL,entry TEXT NOT NULL,important INTEGER NOT NULL,kind TEXT NOT NULL,confidence REAL NOT NULL,model TEXT NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,entry)) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS body_cache_bytes(singleton INTEGER PRIMARY KEY CHECK(singleton=1),bytes INTEGER NOT NULL CHECK(bytes>=0));
          INSERT INTO body_cache_bytes SELECT 1,coalesce((SELECT sum(length(original)+coalesce(length(cast(readable AS blob)),0)) FROM parts),0) WHERE NOT EXISTS(SELECT 1 FROM body_cache_bytes);
          CREATE TRIGGER IF NOT EXISTS body_bytes_i AFTER INSERT ON parts WHEN new.original IS NOT NULL BEGIN
            UPDATE body_cache_bytes SET bytes=bytes+length(new.original)+coalesce(length(cast(new.readable AS blob)),0); END;
          CREATE TRIGGER IF NOT EXISTS body_bytes_d AFTER DELETE ON parts WHEN old.original IS NOT NULL BEGIN
            UPDATE body_cache_bytes SET bytes=bytes-length(old.original)-coalesce(length(cast(old.readable AS blob)),0); END;
          CREATE TRIGGER IF NOT EXISTS body_bytes_u AFTER UPDATE OF original,readable ON parts WHEN new.original IS NOT NULL OR old.original IS NOT NULL BEGIN
            UPDATE body_cache_bytes SET bytes=bytes+coalesce(length(new.original)+coalesce(length(cast(new.readable AS blob)),0),0)-coalesce(length(old.original)+coalesce(length(cast(old.readable AS blob)),0),0); END;
        ")?;
        if !tx
            .prepare("SELECT 1 FROM pragma_table_info('handed_term') WHERE name='returned'")?
            .exists([])?
        {
            tx.execute_batch(
                "ALTER TABLE handed_term ADD COLUMN returned INTEGER NOT NULL DEFAULT 0",
            )?;
        }
        if tx
            .prepare("SELECT 1 FROM peer_catalog LIMIT 1")?
            .exists([])?
        {
            tx.execute_batch(IMPORT_SCHEMA)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn json<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| Error::Invalid("page data"))
}
fn parse<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(|_| Error::Invalid("page data"))
}

/// Triggers are installed only for an enabled feed. No disabled writer has to query a flag,
/// and a crash between the base change and its mark rolls both back. UPSERT takes the newly
/// allocated seq even when this key was already marked.
const RENEW: &str = " ON CONFLICT(a,kind,id) DO UPDATE SET seq=excluded.seq";
fn install_marks(tx: &Transaction) -> Result<()> {
    let mut triggers = String::from(
        "CREATE TRIGGER IF NOT EXISTS mesh_entry_removed BEFORE DELETE ON entries BEGIN
        DELETE FROM mail_verdict WHERE a=old.a AND entry=old.id;
        DELETE FROM server_attachment WHERE a=old.a AND entry=old.id;
        DELETE FROM label_seen WHERE a=old.a AND entry=old.id;
        DELETE FROM label_due WHERE a=old.a AND entry=old.id; END;",
    );
    for (table, column, kind) in [
        ("conversations", "id", "c"),
        ("entries", "conversation", "c"),
        ("thread_alias", "cid", "c"),
        ("projection_dirty", "id", "c"),
        ("collections", "a", "k"),
        ("label_color", "a", "k"),
        ("accounts", "id", "k"),
        ("imap_accounts", "a", "k"),
        ("send_as", "a", "k"),
        ("send_as_signature", "a", "k"),
        ("modify_grant", "a", "k"),
        ("write_policy", "a", "k"),
        ("write_folder", "a", "k"),
        ("provider_count", "a", "k"),
        ("inventory_estimate", "a", "k"),
        ("retired_google_label", "a", "k"),
        ("checkpoints", "a", "k"),
        ("parts", "entry", "e"),
        ("mime_descriptor", "entry", "e"),
        ("part_cut", "entry", "e"),
        ("part_size_estimate", "entry", "e"),
        ("memberships", "entry", "e"),
        ("recipients", "entry", "e"),
        ("invites", "entry", "e"),
        ("mail_signals", "entry", "e"),
        ("mail_auth", "entry", "e"),
        ("compose_headers", "entry", "e"),
        ("entry_problem", "entry", "e"),
        ("google_seen", "entry", "e"),
        ("label_due", "entry", "e"),
        ("label_seen", "entry", "e"),
        ("server_attachment", "entry", "e"),
        ("mail_verdict", "entry", "e"),
    ] {
        if table == "projection_dirty" && !tx.table_exists(Some(c"main"), c"projection_dirty")? {
            // No projection yet; canonical tables below are marked independently.
            continue;
        }
        for (event, row) in [("INSERT", "new"), ("UPDATE", "new"), ("DELETE", "old")] {
            if table == "projection_dirty" && event != "INSERT" {
                continue;
            }
            let account = if table == "accounts" {
                format!("{row}.id")
            } else {
                format!("{row}.a")
            };
            let key = format!("{row}.{column}");
            let select = match kind {
                "k" => format!("SELECT {account},'k','' WHERE true"),
                "c" => format!("SELECT {account},'c',{key} WHERE true"),
                _ => {
                    format!("SELECT a,'c',conversation FROM entries WHERE a={account} AND id={key}")
                }
            };
            triggers.push_str(&format!("CREATE TRIGGER IF NOT EXISTS mesh_{table}_{event} AFTER {event} ON {table} BEGIN INSERT INTO repl_mark(a,kind,id) {select}{RENEW}; END;"));
        }
    }
    for event in ["INSERT", "UPDATE OF original,readable"] {
        let name = if event == "INSERT" { "i" } else { "u" };
        triggers.push_str(&format!("CREATE TRIGGER IF NOT EXISTS mesh_body_{name} AFTER {event} ON parts WHEN new.original IS NOT NULL BEGIN INSERT INTO repl_mark(a,kind,id) SELECT new.a,'b',json_array(new.entry,new.id) WHERE true{RENEW}; END;"));
    }
    triggers.push_str(&format!("CREATE TRIGGER IF NOT EXISTS mesh_rebind AFTER UPDATE OF id ON entries WHEN old.id!=new.id BEGIN INSERT INTO repl_mark(a,kind,id) SELECT new.a,'r',json_array(old.id,new.id) WHERE true{RENEW}; END;"));
    triggers.push_str(&format!("CREATE TRIGGER IF NOT EXISTS mesh_merge AFTER UPDATE OF conversation ON entries WHEN old.conversation!=new.conversation BEGIN
        INSERT INTO repl_mark(a,kind,id) SELECT new.a,'m',json_array(old.conversation,new.conversation) WHERE true{RENEW};
        INSERT INTO repl_mark(a,kind,id) SELECT old.a,'c',old.conversation WHERE true{RENEW};
        INSERT INTO repl_mark(a,kind,id) SELECT new.a,'c',new.conversation WHERE true{RENEW}; END;"));
    // Includes batch completions and terminal dependency cascades, not just finish_in.
    triggers.push_str(&format!("CREATE TRIGGER IF NOT EXISTS mesh_job_finished AFTER UPDATE OF state ON write_job
        WHEN new.state IN('applied','satisfied','conflict','rejected','gone','canceled')
        BEGIN UPDATE write_origin SET state=new.state WHERE local_j=new.j AND state IS NULL; END;
        CREATE TRIGGER IF NOT EXISTS mesh_outcome AFTER UPDATE OF state ON write_origin WHEN new.state IS NOT NULL BEGIN
        INSERT INTO repl_mark(a,kind,id) SELECT new.a,'j',cast(new.local_j AS text) WHERE true{RENEW}; END;
        CREATE TRIGGER IF NOT EXISTS mesh_outcome_i AFTER INSERT ON write_origin WHEN new.state IS NOT NULL BEGIN
        INSERT INTO repl_mark(a,kind,id) SELECT new.a,'j',cast(new.local_j AS text) WHERE true{RENEW}; END;"));
    tx.execute_batch(&triggers)?;
    Ok(())
}
/// The marks an account's own tables make on its catalog. Made apart from the rest: a computer that
/// was linked before a table was there has the others already.
fn install_account_marks(tx: &Transaction) -> Result<()> {
    for table in ["account_address", "default_from"] {
        for (event, row) in [("INSERT", "new"), ("UPDATE", "new"), ("DELETE", "old")] {
            tx.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS mesh_{table}_{event} AFTER {event} ON {table} BEGIN INSERT INTO repl_mark(a,kind,id) SELECT {row}.a,'k','' WHERE true{RENEW}; END;"))?;
        }
    }
    Ok(())
}
impl Store {
    pub fn repl_enable(&mut self) -> Result<u64> {
        let tx = self.db.transaction()?;
        if tx.table_exists(Some(c"main"),c"repl_mark")? && tx.prepare("SELECT 1 FROM sqlite_master WHERE name='mesh_rebind' AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name='repl_seed_date')")?.exists([])? {
            tx.execute("INSERT OR IGNORE INTO repl_mark(a,kind,id) SELECT a,'b',json_array(entry,id) FROM parts WHERE original IS NOT NULL",[])?;
        }
        tx.execute_batch("CREATE INDEX IF NOT EXISTS repl_seed_date ON conversations(a,last_ms);
            CREATE INDEX IF NOT EXISTS repl_rebind_target ON repl_mark(a,id->>1,seq) WHERE kind='r';
            CREATE TABLE IF NOT EXISTS inventory_estimate(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,messages INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS label_color(a TEXT NOT NULL,id TEXT NOT NULL,bg TEXT NOT NULL,fg TEXT NOT NULL,PRIMARY KEY(a,id)) WITHOUT ROWID;")?;
        if !tx
            .prepare("SELECT 1 FROM sqlite_master WHERE name='mesh_rebind'")?
            .exists([])?
        {
            tx.execute(
                "INSERT INTO repl_mark(a,kind,id) SELECT id,'k','' FROM accounts",
                [],
            )?;
            tx.execute("INSERT INTO repl_mark(a,kind,id) SELECT a,'c',id FROM conversations ORDER BY last_ms DESC,id",[])?;
            tx.execute("INSERT INTO repl_mark(a,kind,id) SELECT a,'b',json_array(entry,id) FROM parts WHERE original IS NOT NULL",[])?;
            install_marks(&tx)?;
        }
        install_account_marks(&tx)?;
        tx.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS mesh_body_resorted AFTER UPDATE OF date_ms ON entries WHEN old.date_ms!=new.date_ms BEGIN
            INSERT INTO repl_mark(a,kind,id) SELECT a,'b',json_array(entry,id) FROM parts WHERE a=new.a AND entry=new.id AND original IS NOT NULL{RENEW}; END;"))?;
        // A relayed message's end, for the server that relayed it. Accepted and rejected are final;
        // unconfirmed may still become either.
        tx.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS mesh_relay_state AFTER UPDATE OF state ON submission WHEN new.state IN('accepted','unconfirmed','rejected') BEGIN
            UPDATE relay_origin SET state=new.state,failure=new.failure WHERE mid=new.mid AND a=new.a AND state IS NOT 'accepted' AND state IS NOT 'rejected'; END;
            CREATE TRIGGER IF NOT EXISTS mesh_relay_outcome AFTER UPDATE OF state ON relay_origin WHEN new.state IS NOT NULL BEGIN
            INSERT INTO repl_mark(a,kind,id) SELECT new.a,'s',new.mid WHERE true{RENEW}; END;"))?;
        // Tell an already-seeded copy about its mailbox fingerprint once, even if
        // the IMAP account has not otherwise changed since upgrading the lead.
        tx.execute("INSERT INTO repl_mark(a,kind,id) SELECT a,'k','imap-mailbox-v1' FROM imap_accounts
            WHERE NOT EXISTS(SELECT 1 FROM repl_mark m WHERE m.a=imap_accounts.a AND m.kind='k' AND m.id='imap-mailbox-v1')", [])?;
        let head = tx.query_row("SELECT coalesce(max(seq),0) FROM repl_mark", [], |r| {
            r.get(0)
        })?;
        tx.commit()?;
        Ok(head)
    }
    pub fn repl_position(&self, a: &str) -> Result<Option<Position>> {
        let query = if self.has_imports()? {
            "SELECT server,term,seq,at_ms,(SELECT seed FROM repl_import WHERE a=?1) FROM repl_state WHERE a=?1"
        } else {
            "SELECT server,term,seq,at_ms,NULL FROM repl_state WHERE a=?1"
        };
        Ok(self
            .db
            .query_row(query, [a], |r| {
                Ok(Position {
                    server: r.get(0)?,
                    term: r.get(1)?,
                    seq: r.get(2)?,
                    at_ms: r.get(3)?,
                    seed: r.get(4)?,
                })
            })
            .optional()?)
    }
    pub fn led(&self, a: &str) -> Result<Option<Led>> {
        Ok(self
            .db
            .query_row(
                "SELECT term,server FROM mesh_account WHERE a=?1",
                [a],
                |r| {
                    Ok(Led {
                        term: r.get(0)?,
                        server: r.get(1)?,
                    })
                },
            )
            .optional()?)
    }
    pub fn set_led(&mut self, a: &str, led: &Led) -> Result<()> {
        let n=self.db.execute("INSERT INTO mesh_account VALUES(?1,?2,?3) ON CONFLICT(a) DO UPDATE SET term=excluded.term,server=excluded.server WHERE excluded.term>=term",params![a,led.server,led.term])?;
        if n == 0 {
            return Err(Error::Invalid("older term"));
        }
        Ok(())
    }
    pub fn adopt_peer_checkpoints(&mut self, a: &str, now: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        if !tx
            .prepare("SELECT 1 FROM repl_state WHERE a=?1 AND seq=head")?
            .exists([a])?
        {
            return Err(Error::Invalid("incomplete copy"));
        }
        for (table, query) in [
            (
                "checkpoints",
                "INSERT INTO checkpoints SELECT a,stream,checkpoint,continuation FROM peer_checkpoint WHERE a=?1",
            ),
            (
                "label_due",
                "INSERT INTO label_due SELECT a,entry,box,j,desired,?2,said FROM peer_label_due WHERE a=?1",
            ),
            (
                "label_seen",
                "INSERT INTO label_seen SELECT a,entry,h,?2 FROM peer_label_seen WHERE a=?1",
            ),
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE a=?1"), [a])?;
            if table == "checkpoints" {
                tx.execute(query, [a])?;
            } else {
                tx.execute(query, params![a, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

/// Gmail's echo queue orders changes by job number. Imported guards keep their source
/// numbers; a local job after takeover must sort after them even if it is job 1 here.
pub(crate) fn expect_label(
    tx: &Transaction,
    a: &str,
    entry: &str,
    job: i64,
    field: &str,
    desired: bool,
    now: i64,
) -> Result<()> {
    let Some(label) = field.strip_prefix("box:") else {
        return Ok(());
    };
    let floor: i64 = tx.query_row(
        "SELECT coalesce(max(j),0) FROM peer_label_due WHERE (a,entry,box)=(?1,?2,?3)",
        params![a, entry, label],
        |r| r.get(0),
    )?;
    let ordered = floor
        .checked_add(job)
        .ok_or(Error::Invalid("label guard order"))?;
    crate::echo::expect(tx, a, entry, ordered, field, desired, now)
}

fn conversation(stmt: &mut rusqlite::Statement, a: &str, id: &str) -> Result<Item> {
    let data: Option<String> = stmt.query_row([a, id], |r| r.get(0)).optional()?;
    Ok(Item::Conversation {
        id: id.into(),
        state: data.as_deref().map(parse).transpose()?,
    })
}
pub(crate) fn catalog(db: &Connection, a: &str) -> Result<Item> {
    let data: String = db.prepare(CATALOG)?.query_row([a], |r| r.get(0))?;
    let mut c: Catalog = parse(&data)?;
    if c.kind == "imap" {
        c.imap_mailbox = db
            .query_row("SELECT host,port,username FROM imap_accounts WHERE a=?1", [a], |r| {
                let host = r.get_ref(0)?.as_str()?;
                let user = r.get_ref(2)?.as_str()?;
                Ok(crate::imap::mailbox_digest(host, r.get(1)?, user))
            })
            .optional()?;
        if c.imap_mailbox.is_none() && let Some(copy) = Store::unsigned_catalog(db, a)? {
            c.imap_mailbox = copy.imap_mailbox;
        }
    }
    Ok(Item::Catalog(c))
}
/// Keyset continuation over rows whose latest mark is still at or below the start
/// sequence. A changed/deleted row is omitted here and supplied by the tail after S.
/// Numeric tie breakers avoid putting a potentially long message id in the cursor.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
enum SeedPhase {
    Threads,
    Bodies,
    Receipts,
}
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct SeedCursor {
    version: u8,
    account: u64,
    term: u64,
    upper: u64,
    phase: SeedPhase,
    date: i64,
    seq: i64,
    remaining: u64,
}
impl SeedCursor {
    fn first(a: &str, term: u64, upper: u64) -> Self {
        let account = a.bytes().fold(0xcbf29ce484222325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
        Self {
            version: 1,
            account,
            term,
            upper,
            phase: SeedPhase::Threads,
            date: i64::MAX,
            seq: i64::MAX,
            remaining: SEED_BODIES,
        }
    }
    fn read(s: &str, a: &str, term: u64, head: u64) -> Result<Self> {
        if s.len() > 256 {
            return Err(Error::Invalid("seed cursor"));
        }
        let c: Self = serde_json::from_str(s).map_err(|_| Error::Invalid("seed cursor"))?;
        if c.version != 1
            || c.account != Self::first(a, term, head).account
            || c.term != term
            || c.upper > head
            || c.seq < 0
            || (c.seq as u64 > c.upper
                && (c.seq != i64::MAX || c.date != i64::MAX || c.phase == SeedPhase::Receipts))
            || (c.phase == SeedPhase::Receipts && c.date != i64::MAX)
            || c.remaining > SEED_BODIES
            || c.phase == SeedPhase::Threads && c.remaining != SEED_BODIES
            || json(&c)? != s
        {
            return Err(Error::Invalid("seed cursor"));
        }
        Ok(c)
    }
    fn advance(&mut self, phase: SeedPhase) {
        self.phase = phase;
        self.date = i64::MAX;
        self.seq = if phase == SeedPhase::Receipts {
            0
        } else {
            i64::MAX
        };
    }
}

fn seed_page(
    tx: &Transaction,
    a: &str,
    resume: Option<&str>,
    max_bytes: usize,
    has_body: &dyn Fn(&str, &str) -> bool,
    mut page: Page,
) -> Result<Page> {
    let mut cursor = match resume {
        Some(s) => SeedCursor::read(s, a, page.term, page.head)?,
        None => SeedCursor::first(a, page.term, page.head),
    };
    if resume.is_none() && page.head != 0 {
        page.items.push(catalog(tx, a)?);
    }
    let mut used = json(&page)?.len();
    // A singleton larger than the target travels alone: a conversation cannot be truncated.
    let mut count = 0;
    let mut conversations = tx.prepare(CONVERSATION)?;
    'page: loop {
        match cursor.phase {
            SeedPhase::Threads => {
                let mut q = tx.prepare(
                    "SELECT c.id,c.last_ms,k.seq FROM conversations c
                  CROSS JOIN repl_mark k ON k.a=c.a AND k.kind='c' AND k.id=c.id
                  WHERE c.a=?1 AND k.seq<=?2 AND c.last_ms<=?3 AND (c.last_ms,k.seq)<(?3,?4)
                  ORDER BY c.last_ms DESC,k.seq DESC LIMIT 201",
                )?;
                let mut rows = q.query(params![a, cursor.upper, cursor.date, cursor.seq])?;
                while let Some(r) = rows.next()? {
                    if count == PAGE_CONVERSATIONS {
                        break 'page;
                    }
                    let id: String = r.get(0)?;
                    let raw: String = conversations.query_row([a, &id], |r| r.get(0))?;
                    let size = raw.len() + id.len() + 48;
                    if !page.items.is_empty() && used.saturating_add(size) > max_bytes {
                        break 'page;
                    }
                    page.items.push(Item::Conversation {
                        id,
                        state: Some(parse(&raw)?),
                    });
                    cursor.date = r.get(1)?;
                    cursor.seq = r.get(2)?;
                    used += size;
                    count += 1;
                }
                cursor.advance(SeedPhase::Bodies);
            }
            SeedPhase::Bodies => {
                let mut q=tx.prepare("SELECT p.entry,p.id,e.date_ms,k.seq,length(p.original)+coalesce(length(cast(p.readable AS blob)),0)
                  FROM repl_mark k JOIN parts p ON (p.a,p.entry,p.id)=(k.a,k.id->>0,k.id->>1)
                  JOIN entries e ON (e.a,e.id)=(p.a,p.entry)
                  WHERE k.a=?1 AND k.kind='b' AND k.seq<=?2 AND p.original IS NOT NULL
                  AND (e.date_ms,k.seq)<(?3,?4) ORDER BY e.date_ms DESC,k.seq DESC")?;
                let mut rows = q.query(params![a, cursor.upper, cursor.date, cursor.seq])?;
                while let Some(r) = rows.next()? {
                    let (entry, part, size): (String, String, u64) =
                        (r.get(0)?, r.get(1)?, r.get(4)?);
                    if !has_body(&entry, &part) && size <= cursor.remaining {
                        if !page.items.is_empty() && size > max_bytes.saturating_sub(used) as u64 {
                            break 'page;
                        }
                        let (original, readable) = tx.query_row(
                            "SELECT original,readable FROM parts WHERE (a,entry,id)=(?1,?2,?3)",
                            params![a, entry, part],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )?;
                        let item = Item::Body {
                            entry: entry.clone(),
                            part,
                            original,
                            readable,
                        };
                        let mut bytes = json(&item)?.len();
                        let changed=tx.query_row("SELECT e.conversation FROM entries e JOIN repl_mark k ON (k.a,k.id,k.kind)=(e.a,e.conversation,'c') WHERE e.a=?1 AND e.id=?2 AND k.seq>?3",params![a,entry,cursor.upper],|r|r.get::<_,String>(0)).optional()?;
                        let parent = changed
                            .map(|id| conversation(&mut conversations, a, &id))
                            .transpose()?;
                        if let Some(c) = &parent {
                            bytes += json(c)?.len();
                        }
                        if !page.items.is_empty()
                            && (used + bytes > max_bytes
                                || (parent.is_some() && count == PAGE_CONVERSATIONS))
                        {
                            break 'page;
                        }
                        if let Some(c) = parent {
                            count += 1;
                            page.atomic.push((page.items.len(), page.items.len() + 2));
                            page.items.push(c);
                        }
                        used += bytes;
                        cursor.remaining -= size;
                        page.items.push(item);
                    }
                    cursor.date = r.get(2)?;
                    cursor.seq = r.get(3)?;
                    if cursor.remaining == 0 {
                        break;
                    }
                }
                cursor.advance(SeedPhase::Receipts);
            }
            SeedPhase::Receipts => {
                let mut q=tx.prepare("SELECT seq,id,kind FROM repl_mark WHERE a=?1 AND kind IN('j','s') AND seq>?2 AND seq<=?3 ORDER BY seq")?;
                let mut rows = q.query(params![a, cursor.seq, cursor.upper])?;
                while let Some(r) = rows.next()? {
                    let mut group = Vec::new();
                    if r.get::<_, String>(2)? == "s" {
                        sent_items(tx, a, &r.get::<_, String>(1)?, &mut group)?;
                    } else {
                        outcome_items(tx, a, &r.get::<_, String>(1)?, &mut group)?;
                    }
                    let bytes = json(&group)?.len();
                    if count == PAGE_CONVERSATIONS
                        || (!page.items.is_empty() && used + bytes > max_bytes)
                    {
                        break 'page;
                    }
                    used += bytes;
                    count += 1;
                    if group.len() > 1 {
                        page.atomic
                            .push((page.items.len(), page.items.len() + group.len()));
                    }
                    page.items.extend(group);
                    cursor.seq = r.get(0)?;
                }
                page.to = cursor.upper;
                return Ok(page);
            }
        }
    }
    page.seed = Some(json(&cursor)?);
    Ok(page)
}

/// Conversation snapshots are current even when an older mark selected them. Carry every
/// outstanding rename leading to an entry in that snapshot before replacing its old rows.
fn before_snapshot(
    query: &mut rusqlite::Statement<'_>,
    a: &str,
    after: u64,
    group: &mut Vec<Item>,
) -> Result<()> {
    let mut moves = std::collections::BTreeMap::new();
    for item in group.iter() {
        if let Item::Conversation { id, state: Some(_) } = item {
            let mut rows = query.query(params![a, id, after])?;
            while let Some(row) = rows.next()? {
                moves.insert(
                    row.get::<_, u64>(0)?,
                    (row.get::<_, String>(1)?, row.get::<_, String>(2)?),
                );
            }
        }
    }
    if !moves.is_empty() {
        group.splice(
            0..0,
            moves
                .into_values()
                .map(|(from, to)| Item::Rebind { from, to }),
        );
    }
    Ok(())
}

impl Store {
    pub fn repl_page(
        &self,
        a: &str,
        after: u64,
        seed: Option<&str>,
        max_bytes: usize,
        has_body: &dyn Fn(&str, &str) -> bool,
    ) -> Result<Page> {
        if seed.is_some_and(|s| s.len() > 256 || after != 0) {
            return Err(Error::Invalid("seed position"));
        }
        // Copy out of a short WAL snapshot; deflate and the socket run after it closes.
        let tx = self.db.unchecked_transaction()?;
        let head = tx.query_row(
            "SELECT coalesce(max(seq),0) FROM repl_mark WHERE a=?1",
            [a],
            |r| r.get(0),
        )?;
        let term = self.led(a)?.map_or(0, |l| l.term);
        if after > head {
            return Err(Error::Invalid("feed position"));
        }
        let mut page = Page {
            term,
            after,
            seed: None,
            resume: seed.map(str::to_owned),
            atomic: Vec::new(),
            to: after,
            head,
            caught_up: true,
            items: Vec::new(),
        };
        if after == 0 {
            let page = seed_page(&tx, a, seed, max_bytes, has_body, page)?;
            tx.commit()?;
            return Ok(page);
        }
        let mut named = std::collections::BTreeSet::new();
        let mut conversation_count = 0;

        // The catalog supplies FKs even if newer changes moved its key to the end. Its
        // checkpoints cannot be adopted until ALL keys through this snapshot have arrived.
        if after < head
            && tx
                .prepare("SELECT 1 FROM repl_mark WHERE a=?1 AND kind='k' AND seq>?2")?
                .exists(params![a, after])?
        {
            page.items.push(catalog(&tx, a)?);
        }
        let mut bytes = json(&page)?.len();
        {
            let mut stmt =
                tx.prepare("SELECT seq,kind,id FROM repl_mark WHERE a=?1 AND seq>?2 ORDER BY seq")?;
            let mut rows = stmt.query(params![a, after])?;
            let mut threads = tx.prepare(CONVERSATION)?;
            let mut rebinds = if tx
                .prepare("SELECT 1 FROM repl_mark WHERE a=?1 AND kind='r' AND seq>?2")?
                .exists(params![a, after])?
            {
                Some(tx.prepare("WITH RECURSIVE moves(seq,src,dst) AS (
                  SELECT k.seq,k.id->>0,k.id->>1 FROM entries e CROSS JOIN repl_mark k
                    WHERE e.a=?1 AND e.conversation=?2 AND k.a=?1 AND k.kind='r' AND k.id->>1=e.id AND k.seq>?3
                  UNION SELECT k.seq,k.id->>0,k.id->>1 FROM moves m CROSS JOIN repl_mark k
                    WHERE k.a=?1 AND k.kind='r' AND k.id->>1=m.src AND k.seq>?3 AND k.seq<m.seq)
                  SELECT seq,src,dst FROM moves")?)
            } else {
                None
            };
            while let Some(r) = rows.next()? {
                let (seq, kind, key): (u64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
                let mut group = Vec::new();
                match kind.as_str() {
                    "k" => {}
                    "c" => group.push(conversation(&mut threads, a, &key)?),
                    "b" => {
                        let (entry, part): (String, String) = parse(&key)?;
                        if !has_body(&entry,&part) && let Some((original,readable))=tx.prepare("SELECT original,readable FROM parts WHERE a=?1 AND entry=?2 AND id=?3 AND original IS NOT NULL")?.query_row(params![a,entry,part],|r|Ok((r.get(0)?,r.get(1)?))).optional()? {
                            if let Some(thread)=tx.query_row("SELECT e.conversation FROM entries e JOIN repl_mark k ON k.a=e.a AND k.kind='c' AND k.id=e.conversation WHERE e.a=?1 AND e.id=?2 AND k.seq>?3",params![a,entry,seq],|r|r.get::<_,String>(0)).optional()? {
                                group.push(conversation(&mut threads,a,&thread)?);
                            }
                            group.push(Item::Body{entry,part,original,readable});
                        }
                    }
                    "r" => {
                        let (from, to) = parse(&key)?;
                        let thread: Option<String> = tx
                            .query_row(
                                "SELECT conversation FROM entries WHERE a=?1 AND id=?2",
                                params![a, to],
                                |r| r.get(0),
                            )
                            .optional()?;
                        group.push(Item::Rebind { from, to });
                        if let Some(id) = thread {
                            group.push(conversation(&mut threads, a, &id)?);
                        }
                    }
                    "m" => {
                        let (old, new): (String, String) = parse(&key)?;
                        group.push(conversation(&mut threads, a, &new)?);
                        group.push(conversation(&mut threads, a, &old)?);
                    }
                    "j" => outcome_items(&tx, a, &key, &mut group)?,
                    "s" => sent_items(&tx, a, &key, &mut group)?,
                    _ => return Err(Error::Invalid("unknown feed key")),
                }
                // A receipt repeats its base even if another change in the same page
                // already mentioned it: batching cannot separate the overlay transition.
                if kind != "j" {
                    group.retain(
                        |item| !matches!(item,Item::Conversation{id,..} if named.contains(id)),
                    );
                }
                if let Some(q) = &mut rebinds {
                    before_snapshot(q, a, after, &mut group)?;
                }
                let count = group
                    .iter()
                    .filter(|i| matches!(i, Item::Conversation { .. }))
                    .count();
                let size = serde_json::to_vec(&group)
                    .map_err(|_| Error::Invalid("invalid page"))?
                    .len();
                if conversation_count + count > PAGE_CONVERSATIONS
                    || (page.to != after && bytes + size > max_bytes)
                {
                    break;
                }
                for item in &group {
                    if let Item::Conversation { id, .. } = item {
                        named.insert(id.clone());
                    }
                }
                if group.len() > 1 {
                    page.atomic
                        .push((page.items.len(), page.items.len() + group.len()));
                }
                page.items.extend(group);

                conversation_count += count;
                bytes += size;
                page.to = seq;
            }
        }
        tx.commit()?;
        Ok(page)
    }
}
fn put_catalog(tx: &Transaction, a: &str, c: &Catalog) -> Result<()> {
    tx.execute_batch(IMPORT_SCHEMA)?;
    let data = json(c)?;
    if tx
        .prepare("SELECT 1 FROM peer_catalog WHERE a=?1 AND data=?2")?
        .exists(params![a, data])?
    {
        return Ok(());
    }
    tx.execute("INSERT INTO accounts(id,kind,name,identity_name,endpoint,hue,filing,archivable) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
        ON CONFLICT(id) DO UPDATE SET name=excluded.name,identity_name=CASE WHEN EXISTS(SELECT 1 FROM imap_accounts WHERE a=?1) OR EXISTS(SELECT 1 FROM google_accounts WHERE a=?1) THEN accounts.identity_name ELSE excluded.identity_name END,
        endpoint=CASE WHEN EXISTS(SELECT 1 FROM imap_accounts WHERE a=?1) OR EXISTS(SELECT 1 FROM google_accounts WHERE a=?1) THEN accounts.endpoint ELSE excluded.endpoint END,hue=excluded.hue,filing=excluded.filing,archivable=excluded.archivable WHERE accounts.kind=excluded.kind",params![a,c.kind,c.name,c.identity_name,c.endpoint,c.hue,c.filing,c.archivable])?;
    if !tx
        .prepare("SELECT 1 FROM accounts WHERE id=?1 AND kind=?2")?
        .exists(params![a, c.kind])?
    {
        return Err(Error::Invalid("account kind changed"));
    }
    tx.execute(
        "INSERT INTO peer_catalog VALUES(?1,?2) ON CONFLICT(a) DO UPDATE SET data=excluded.data",
        params![a, data],
    )?;
    for x in &c.collections {
        tx.prepare("INSERT INTO collections(a,id,name,role) VALUES(?1,?2,?3,?4) ON CONFLICT(a,id) DO UPDATE SET name=excluded.name,role=excluded.role WHERE name!=excluded.name OR role!=excluded.role")?.execute(params![a,x.id,x.name,x.role])?;
    }
    let removed=tx.prepare("SELECT id FROM collections WHERE a=?1 AND id NOT IN (SELECT value->>'id' FROM json_each(?2,'$.collections'))")?.query_map(params![a,data],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in removed {
        tx.execute("DELETE FROM memberships WHERE a=?1 AND box=?2", [a, &id])?;
        tx.execute("DELETE FROM collections WHERE a=?1 AND id=?2", [a, &id])?;
    }
    for table in [
        "label_color",
        "retired_google_label",
        "provider_count",
        "inventory_estimate",
        "peer_checkpoint",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE a=?1"), [a])?;
    }
    for x in &c.retired {
        tx.prepare("INSERT INTO retired_google_label VALUES(?1,?2)")?
            .execute(params![a, x])?;
    }
    for x in &c.label_colors {
        tx.prepare("INSERT INTO label_color VALUES(?1,?2,?3,?4)")?
            .execute(params![a, x.id, x.bg, x.fg])?;
    }
    for x in &c.counts {
        tx.prepare("INSERT INTO provider_count VALUES(?1,?2,?3,?4,?5,?6)")?
            .execute(params![
                a,
                x.collection,
                x.total,
                x.unread,
                x.conversations,
                x.at_ms
            ])?;
    }
    for x in &c.checkpoints {
        tx.prepare("INSERT INTO peer_checkpoint VALUES(?1,?2,?3,?4)")?
            .execute(params![a, x.stream, x.checkpoint, x.continuation])?;
    }
    if let Some(n) = c.estimate {
        tx.execute(
            "INSERT INTO inventory_estimate VALUES(?1,?2)",
            params![a, n],
        )?;
    }
    Ok(())
}

fn put_conversations(
    tx: &Transaction,
    a: &str,
    items: &[(String, Option<Conversation>)],
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    // Stage the bounded page, not the mailbox. Upsert entries before deleting their old
    // conversation: a merge within this page preserves local cached parts and row ids.
    tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS incoming_thread(id TEXT PRIMARY KEY,data BLOB) WITHOUT ROWID;
        CREATE TEMP TABLE IF NOT EXISTS incoming_entry(id TEXT PRIMARY KEY,thread TEXT,data BLOB NOT NULL) WITHOUT ROWID;
        CREATE TEMP TABLE IF NOT EXISTS incoming_kept(id TEXT PRIMARY KEY,thread TEXT NOT NULL) WITHOUT ROWID;
        CREATE TEMP TABLE IF NOT EXISTS incoming_part(entry TEXT,id TEXT,data BLOB NOT NULL,PRIMARY KEY(entry,id)) WITHOUT ROWID;
        DELETE FROM incoming_kept; DELETE FROM incoming_thread; DELETE FROM incoming_entry; DELETE FROM incoming_part;")?;
    // A month of merges can mention the same long destination in successive pages.
    // Compare its canonical state (using this copy's guard tables) before rewriting it.
    let copy_columns = |sql: &str| {
        sql.replace("FROM label_seen ", "FROM peer_label_seen ")
            .replace("FROM label_due ", "FROM peer_label_due ")
    };
    let mut existing = tx.prepare(&copy_columns(CONVERSATION))?;
    let mut stage = tx.prepare("INSERT OR REPLACE INTO incoming_thread VALUES(?1,jsonb(?2))")?;
    let mut staged = false;
    for (id, c) in items {
        if let Some(c) = c
            && c.entries.len() > 32
            && let Item::Conversation {
                state: Some(here), ..
            } = conversation(&mut existing, a, id)?
            && here == *c
        {
            continue;
        }
        if let Some(c) = c
            && c.entries.len() > 32
        {
            // Reparent unchanged messages without rewriting their parts, recipients,
            // memberships or guards. Compare while only TEMP holds a writer lock.
            let mut old = tx.prepare(&copy_columns(ENTRY))?;
            let mut keep = tx.prepare("INSERT OR REPLACE INTO incoming_kept VALUES(?1,?2)")?;
            for e in &c.entries {
                let row: Option<String> = old.query_row([a, &e.id], |r| r.get(0)).optional()?;
                if let Some(row) = row
                    && parse::<Entry>(&row)? == *e
                {
                    keep.execute([&e.id, id])?;
                }
            }
        }
        stage.execute(params![id, c.as_ref().map(json).transpose()?])?;
        staged = true;
    }
    if !staged {
        return Ok(());
    }
    tx.execute_batch("INSERT INTO incoming_entry SELECT v.value->>'id',t.id,jsonb(v.value) FROM incoming_thread t,json_each(t.data,'$.entries') v WHERE v.value->>'id' NOT IN (SELECT id FROM incoming_kept);
        INSERT INTO incoming_part SELECT m.id,p.value->>'id',jsonb(p.value) FROM incoming_entry m,json_each(m.data,'$.parts') p;")?;
    tx.execute("INSERT INTO conversations(a,id,title,last_ms,category,team) SELECT ?1,id,data->>'title',data->>'last_ms',data->>'category',data->>'team' FROM incoming_thread WHERE data IS NOT NULL
        ON CONFLICT(a,id) DO UPDATE SET title=excluded.title,last_ms=excluded.last_ms,category=excluded.category,team=excluded.team",[a])?;
    tx.execute("UPDATE entries AS e SET conversation=k.thread FROM incoming_kept k
        WHERE e.a=?1 AND e.id IN (SELECT id FROM incoming_kept) AND e.id=k.id AND e.conversation!=k.thread",[a])?;
    // Keep the update and insertion separate: an outer SQLite DO UPDATE forces ABORT
    // inside the older search-dirty trigger, even for its INSERT OR IGNORE.
    tx.execute("UPDATE entries AS e SET conversation=m.thread,author=m.data->>'author',endpoint=m.data->>'endpoint',date_ms=m.data->>'date_ms',preview=m.data->>'preview',
        unread=m.data->>'unread',starred=m.data->>'starred',quote_by=m.data->>'quote_by',quote_text=m.data->>'quote_text',size_estimate=m.data->>'size_estimate'
        FROM incoming_entry m WHERE e.a=?1 AND e.id=m.id AND e.id IN (SELECT id FROM incoming_entry)",[a])?;
    tx.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred,quote_by,quote_text,size_estimate)
        SELECT ?1,id,thread,data->>'author',data->>'endpoint',data->>'date_ms',data->>'preview',data->>'unread',data->>'starred',data->>'quote_by',data->>'quote_text',data->>'size_estimate'
        FROM incoming_entry m WHERE NOT EXISTS(SELECT 1 FROM entries e WHERE e.a=?1 AND e.id=m.id) ORDER BY data->>'order'",[a])?;
    for table in [
        "peer_label_due",
        "peer_label_seen",
        "mail_verdict",
        "server_attachment",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE a=?1 AND entry IN(SELECT id FROM entries WHERE a=?1 AND conversation IN (SELECT id FROM incoming_thread) AND id NOT IN (SELECT id FROM incoming_kept))"),[a])?;
    }
    tx.execute("DELETE FROM entries WHERE a=?1 AND conversation IN (SELECT id FROM incoming_thread) AND id NOT IN (SELECT id FROM incoming_entry) AND id NOT IN (SELECT id FROM incoming_kept)",[a])?;
    tx.execute("DELETE FROM conversations WHERE a=?1 AND id IN (SELECT id FROM incoming_thread WHERE data IS NULL)",[a])?;
    tx.execute(
        "DELETE FROM thread_alias WHERE a=?1 AND cid IN (SELECT id FROM incoming_thread)",
        [a],
    )?;
    tx.execute("INSERT INTO thread_alias SELECT ?1,v.value,t.id FROM incoming_thread t,json_each(t.data,'$.aliases') v WHERE true ON CONFLICT(a,alias) DO UPDATE SET cid=excluded.cid",[a])?;
    for table in [
        "peer_entry_order",
        "recipients",
        "invites",
        "compose_headers",
        "memberships",
        "google_seen",
        "mail_signals",
        "mail_auth",
        "entry_problem",
        "mime_descriptor",
        "part_cut",
        "part_size_estimate",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE a=?1 AND entry IN (SELECT id FROM incoming_entry)"),
            [a],
        )?;
    }
    tx.execute("DELETE FROM parts WHERE a=?1 AND entry IN (SELECT id FROM incoming_entry) AND (entry,id) NOT IN(SELECT entry,id FROM incoming_part)",[a])?;
    tx.execute("UPDATE parts AS p SET mime=x.data->>'mime',filename=x.data->>'filename',size=x.data->>'size',downloadable=x.data->>'downloadable',
        original=CASE WHEN p.mime=x.data->>'mime' AND p.size=x.data->>'size' THEN p.original END,readable=CASE WHEN p.mime=x.data->>'mime' AND p.size=x.data->>'size' THEN p.readable END
        FROM incoming_part x WHERE p.a=?1 AND (p.entry,p.id)=(x.entry,x.id) AND (p.entry,p.id) IN (SELECT entry,id FROM incoming_part) AND (p.mime,p.filename,p.size,p.downloadable) IS NOT (x.data->>'mime',x.data->>'filename',x.data->>'size',x.data->>'downloadable')",[a])?;
    tx.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable) SELECT ?1,entry,id,data->>'mime',data->>'filename',data->>'size',data->>'downloadable' FROM incoming_part x WHERE NOT EXISTS(SELECT 1 FROM parts p WHERE p.a=?1 AND (p.entry,p.id)=(x.entry,x.id))",[a])?;
    for sql in [
        "INSERT INTO peer_entry_order SELECT ?1,id,data->>'order' FROM incoming_entry",
        "INSERT INTO memberships SELECT ?1,m.id,x.value FROM incoming_entry m,json_each(m.data,'$.boxes') x",
        "INSERT INTO recipients SELECT ?1,m.id,x.value->>'role',x.value->>'ordinal',x.value->>'name',x.value->>'endpoint' FROM incoming_entry m,json_each(m.data,'$.recipients') x",
        "INSERT INTO invites SELECT ?1,id,data->>'$.invite.title',data->>'$.invite.start_ms',data->>'$.invite.end_ms',data->>'$.invite.location' FROM incoming_entry WHERE data->>'invite' IS NOT NULL",
        "INSERT INTO compose_headers(a,entry,mid,refs,reply_to,subject,delivery_addresses,delivered_to,unsub,unsub_post,bcc) SELECT ?1,id,data->>'$.headers.mid',data->>'$.headers.refs',data->>'$.headers.reply_to',data->>'$.headers.subject',data->>'$.headers.delivery_addresses',data->>'$.headers.delivered_to',data->>'$.headers.unsub',data->>'$.headers.unsub_post',data->>'$.headers.bcc' FROM incoming_entry WHERE data->>'headers' IS NOT NULL",
        "INSERT INTO google_seen SELECT ?1,id,data->>'generation' FROM incoming_entry WHERE data->>'generation' IS NOT NULL",
        "INSERT INTO mail_signals SELECT ?1,id,data->>'signals' FROM incoming_entry WHERE data->>'signals' IS NOT NULL",
        "INSERT INTO mail_auth SELECT ?1,id,data->>'auth' FROM incoming_entry WHERE data->>'auth' IS NOT NULL",
        "INSERT INTO server_attachment SELECT ?1,id FROM incoming_entry WHERE data->>'server_attachment'",
        "INSERT INTO entry_problem(a,entry,reason) SELECT ?1,id,data->>'$.problem.reason' FROM incoming_entry WHERE data->>'problem' IS NOT NULL",
        "INSERT INTO mail_verdict SELECT ?1,id,data->>'$.verdict.important',data->>'$.verdict.kind',data->>'$.verdict.confidence',data->>'$.verdict.model',data->>'$.verdict.at_ms' FROM incoming_entry WHERE data->>'verdict' IS NOT NULL",
        "INSERT INTO peer_label_seen SELECT ?1,id,data->>'$.label_seen.h',data->>'$.label_seen.at_ms' FROM incoming_entry WHERE data->>'label_seen' IS NOT NULL",
        "INSERT INTO peer_label_due SELECT ?1,m.id,x.value->>'label',x.value->>'j',x.value->>'desired',x.value->>'at_ms',x.value->>'said' FROM incoming_entry m,json_each(m.data,'$.label_due') x",
        "INSERT INTO mime_descriptor SELECT ?1,entry,id,data->>'$.descriptor.charset',data->>'$.descriptor.cid' FROM incoming_part WHERE data->>'descriptor' IS NOT NULL",
        "INSERT INTO part_cut SELECT ?1,entry,id FROM incoming_part WHERE data->>'cut'",
        "INSERT INTO part_size_estimate SELECT ?1,entry,id FROM incoming_part WHERE data->>'size_estimated'",
    ] {
        tx.prepare(sql)?.execute([a])?;
    }
    Ok(())
}

impl Store {
    pub fn repl_apply(&mut self, a: &str, me: &str, from: &str, page: Page) -> Result<Applied> {
        let position = self.repl_position(a)?;
        let led = self.led(a)?;
        let initial = if page.after == 0 && page.resume.is_none() {
            Some(json(&SeedCursor::first(a, page.term, page.head))?)
        } else {
            None
        };
        if me.is_empty()
            || from.is_empty()
            || !page.caught_up
            || page.to < page.after
            || page.to > page.head
            || page.to == page.after && page.seed.is_none() && !page.items.is_empty()
            || led
                .as_ref()
                .is_some_and(|l| page.term < l.term || page.term == l.term && from != l.server)
            || position.as_ref().map_or(page.after != 0, |p| {
                p.server != from || page.term < p.term || p.seq != page.after
            })
        {
            return Err(Error::Invalid("stale or incomplete page"));
        }
        let expected = position.as_ref().and_then(|p| p.seed.as_deref());
        let retry_first = initial
            .as_deref()
            .is_some_and(|start| expected == Some(start));
        if (expected != page.resume.as_deref() && !retry_first)
            || page
                .items
                .iter()
                .filter(|i| matches!(i, Item::Conversation { .. }))
                .count()
                > PAGE_CONVERSATIONS
            || page
                .items
                .iter()
                .any(|i| matches!(i, Item::Value(_) | Item::Draft(_)))
        {
            return Err(Error::Invalid("unexpected page"));
        }
        if let Some(s) = &page.seed {
            if page.after != 0 || page.to != 0 {
                return Err(Error::Invalid("seed position"));
            }
            SeedCursor::read(s, a, page.term, page.head)?;
        }
        let mut previous_end = 0;
        for &(start, end) in &page.atomic {
            if start < previous_end || end <= start || end > page.items.len() {
                return Err(Error::Invalid("feed group"));
            }
            previous_end = end;
        }
        let receive_outcomes = me != from && !led.is_some_and(|l| l.server == me);
        let mut applied = Applied {
            seq: page.to,
            ..Applied::default()
        };
        // Tail updates can dirty old and new projection slots scattered throughout
        // the database. Newest-first inserts have substantially better locality.
        let batch_messages = if page.after == 0 { 24 } else { 8 };
        let mut groups = page.atomic.into_iter().peekable();
        let mut items = page.items.into_iter().enumerate().peekable();
        // Bound independent changes by actual messages. Only the group is indivisible;
        // the durable cursor advances on the final commit, so a crash replays prior chunks.
        loop {
            let mut chunk = Vec::new();
            let mut messages = 0;
            while let Some(&(start, _)) = items.peek() {
                let end = groups.next_if(|r| r.0 == start).map_or(start + 1, |r| r.1);
                for (_, item) in items.by_ref().take(end - start) {
                    messages += match &item {
                        Item::Conversation { state: Some(c), .. } => c.entries.len().max(1),
                        Item::Body { original, .. } => 1 + original.len() / 65536,
                        _ => 1,
                    };
                    chunk.push(item);
                }
                if messages >= batch_messages {
                    break;
                }
                // Start a known dependency group on a fresh writer budget.
                if groups.peek().is_some_and(|r| r.0 == end) {
                    break;
                }
            }
            let last = items.peek().is_none();
            let tx = self.db.transaction()?;
            let metadata =
                apply_chunk(&tx, a, me, receive_outcomes, page.term, chunk, &mut applied)?;
            if last {
                tx.execute_batch(IMPORT_SCHEMA)?;
                tx.execute("INSERT INTO repl_import VALUES(?1,?2) ON CONFLICT(a) DO UPDATE SET seed=excluded.seed",params![a,page.seed])?;
                tx.execute("INSERT INTO repl_state VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(a) DO UPDATE SET server=excluded.server,term=excluded.term,seq=excluded.seq,at_ms=excluded.at_ms,head=excluded.head",params![a,from,page.term,page.to,crate::echo::now_ms(),page.head])?;
            } else if let Some(start) = &initial {
                // The first page has no previous position. Remember its *starting* S;
                // a restart must not choose a new S and miss a deletion in the meantime.
                tx.execute_batch(IMPORT_SCHEMA)?;
                tx.execute(
                    "INSERT INTO repl_import VALUES(?1,?2) ON CONFLICT(a) DO NOTHING",
                    params![a, start],
                )?;
                tx.execute(
                    "INSERT INTO repl_state VALUES(?1,?2,?3,0,?4,?5) ON CONFLICT(a) DO NOTHING",
                    params![a, from, page.term, crate::echo::now_ms(), page.head],
                )?;
            } else {
                // An earlier complete checkpoint cannot be adopted partway through this page.
                tx.execute(
                    "UPDATE repl_state SET head=max(head,?2) WHERE a=?1",
                    params![a, page.head],
                )?;
            }
            if self.indexed {
                Self::publish_inner(&tx, metadata, false)?;
            }
            tx.commit()?;
            if last {
                break;
            }
        }
        Ok(applied)
    }
    pub fn repl_reset(&mut self, a: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        if tx.table_exists(Some(c"main"), c"repl_import")? {
            tx.execute("DELETE FROM repl_import WHERE a=?1", [a])?;
        }
        for table in [
            "peer_catalog",
            "peer_checkpoint",
            "peer_label_seen",
            "peer_label_due",
            "label_due",
            "label_seen",
            "server_attachment",
            "mail_verdict",
            "provider_count",
            "inventory_estimate",
            "label_color",
            "conversations",
            "checkpoints",
            "repl_state",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE a=?1"), [a])?;
        }
        // A precious patch can still refer to a collection. Never cascade that intent away.
        tx.execute(
            "DELETE FROM collections WHERE a=?1 AND id NOT IN(SELECT box FROM patches WHERE a=?1)",
            [a],
        )?;
        if self.indexed {
            Self::publish_inner(&tx, true, false)?;
        }
        tx.commit()?;
        Ok(())
    }
}

fn apply_chunk(
    tx: &Transaction,
    a: &str,
    me: &str,
    receive_outcomes: bool,
    following: u64,
    items: Vec<Item>,
    applied: &mut Applied,
) -> Result<bool> {
    let mut metadata = false;
    let (mut conversations, mut bodies, mut outcomes) = (Vec::new(), Vec::new(), Vec::new());
    let mut sent = Vec::new();

    for item in items {
        match item {
            Item::Catalog(c) => {
                put_catalog(tx, a, &c)?;
                metadata = true;
                applied.accounts_changed = true;
            }
            Item::Conversation { id, state } => {
                applied.threads.push(id.clone());
                conversations.push((id, state));
            }
            Item::Rebind { from, to } => {
                if tx
                    .prepare("SELECT 1 FROM entries WHERE a=?1 AND id=?2")?
                    .exists([a, &from])?
                {
                    crate::outbox::rebind(tx, a, &from, &to)?;
                }
            }
            Item::Body {
                entry,
                part,
                original,
                readable,
            } => bodies.push((entry, part, original, readable)),
            Item::Outcome {
                origin,
                j,
                term,
                state,
                reason,
                ..
            } => outcomes.push((origin, j, term, state, reason)),
            Item::Sent {
                origin,
                mid,
                state,
                failure,
            } => sent.push((origin, mid, state, failure)),
            Item::Value(_) | Item::Draft(_) => {
                return Err(Error::Invalid("unsupported feed item"));
            }
        }
    }
    put_conversations(tx, a, &conversations)?;
    for (entry, part, original, readable) in bodies {
        let size = original.len() + readable.as_ref().map_or(0, String::len);
        if size > crate::body::MESSAGE_BODY_LIMIT
            || crate::body::make_body_cache_room(
                tx,
                size,
                a,
                &entry,
                None,
                false,
                crate::body::CacheLimits::DEFAULT,
            )?
            .is_none()
        {
            continue;
        }
        tx.prepare("UPDATE parts SET original=?4,readable=?5 WHERE a=?1 AND entry=?2 AND id=?3 AND original IS NULL")?.execute(params![a,entry,part,original,readable])?;
    }
    for (origin, j, term, state, reason) in outcomes {
        if origin == me && receive_outcomes {
            settle_outcome(tx, a, j, term, following, state, reason.as_deref())?;
        }
    }
    for (origin, mid, state, failure) in sent {
        if origin == me && receive_outcomes {
            applied.sends |= settle_sent(tx, a, &mid, state, failure.as_ref())?;
        }
    }
    Ok(metadata)
}

/// A message this server relayed, as the server that took it says it ended. Only a row still
/// relayed, being relayed (its answer may come after the feed), or unconfirmed (which the lead may
/// still settle) changes; a rejected one is the draft here again, with the reason.
fn settle_sent(
    tx: &Transaction,
    a: &str,
    mid: &str,
    state: SentState,
    failure: Option<&inbox_source::SendFailure>,
) -> Result<bool> {
    let n = match state {
        SentState::Accepted => tx.execute(
            "UPDATE submission SET state='accepted',filing='none' WHERE a=?1 AND mid=?2 AND state IN('relayed','submitting','unconfirmed')",
            params![a, mid],
        )?,
        SentState::Unconfirmed => tx.execute(
            "UPDATE submission SET state='unconfirmed' WHERE a=?1 AND mid=?2 AND state IN('relayed','submitting')",
            params![a, mid],
        )?,
        SentState::Rejected => {
            let Some((data, id)) = tx
                .query_row(
                    "SELECT draft,id FROM submission WHERE a=?1 AND mid=?2 AND state IN('relayed','submitting','unconfirmed')",
                    params![a, mid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .optional()?
            else {
                return Ok(false);
            };
            let d: inbox_mail::Draft = parse(&data)?;
            // An invitation's answer is given again from the invitation (`reject_submission`).
            if !d.is_invitation_answer() {
                tx.execute(
                    "INSERT OR IGNORE INTO compose_draft VALUES(?1,?2,?3,?4)",
                    params![d.id, d.account, d.revision, data],
                )?;
            }
            crate::identity::forget_answer(tx, id)?;
            let failure = failure.cloned().unwrap_or(inbox_source::SendFailure::ServerSaidNo {
                code: None,
                text: String::new(),
            });
            tx.execute(
                "UPDATE submission SET state='rejected',failure=?3 WHERE a=?1 AND mid=?2",
                params![a, mid, json(&failure)?],
            )?
        }
    };
    Ok(n > 0)
}

fn sent_items(tx: &Transaction, a: &str, mid: &str, out: &mut Vec<Item>) -> Result<()> {
    let row: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT origin,state,failure FROM relay_origin WHERE a=?1 AND mid=?2",
            params![a, mid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((origin, Some(state), failure)) = row else {
        return Ok(());
    };
    let state = match state.as_str() {
        "accepted" => SentState::Accepted,
        "unconfirmed" => SentState::Unconfirmed,
        "rejected" => SentState::Rejected,
        _ => return Err(Error::Invalid("relayed outcome")),
    };
    out.push(Item::Sent {
        origin,
        mid: mid.to_owned(),
        state,
        failure: failure.as_deref().map(parse).transpose()?,
    });
    Ok(())
}

/// Change the origin receipt only: the page already supplied the canonical mail. In
/// particular this never calls finish_write, which would create a local Gmail echo.
fn settle_outcome(
    tx: &Transaction,
    a: &str,
    j: i64,
    term: u64,
    following: u64,
    outcome: Outcome,
    reason: Option<&str>,
) -> Result<()> {
    let target: Option<(String, Option<String>, bool, bool)> = tx
        .query_row(
            "SELECT w.thread,p.state,w.inverse IS NOT NULL,EXISTS(SELECT 1 FROM write_job o WHERE o.j=p.inverse AND o.state IN ('canceled','rejected')) FROM write_job w JOIN write_group g ON g.id=w.op
         LEFT JOIN handed_term h ON h.j=w.j LEFT JOIN write_job p ON p.j=w.wait_for
         WHERE g.a=?1 AND w.j=?2 AND NOT EXISTS(SELECT 1 FROM write_origin o WHERE o.local_j=w.j)
         AND ((w.state='handed' AND h.term=?3) OR
              (w.state IN ('queued','waiting') AND ?3=?4 AND (h.term IS NULL OR h.term<=?3)))",
            params![a, j, term, following],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((thread, parent, undo, still_there)) = target else {
        return Ok(());
    };
    let state = if outcome == Outcome::Returned {
        match parent.as_deref() {
            None | Some("applied") => "queued",
            Some("satisfied") if !undo => "queued",
            Some("canceled" | "conflict") if !undo && still_there => "queued",
            Some("satisfied" | "canceled") if undo => "canceled",
            Some("canceled" | "conflict" | "rejected" | "gone") => "conflict",
            Some(_) => "waiting",
        }
    } else {
        outcome.as_str()
    };
    tx.execute(
        "UPDATE write_job SET state=?2,reason=?3 WHERE j=?1",
        params![j, state, reason],
    )?;
    tx.execute("INSERT INTO handed_term(j,term,returned) VALUES(?1,?2,?3) ON CONFLICT(j) DO UPDATE SET term=excluded.term,returned=excluded.returned",params![j,term,outcome==Outcome::Returned])?;
    if !matches!(state, "queued" | "waiting") {
        crate::outbox::settle_waiting(tx, &[j], state)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO projection_dirty VALUES(?1,?2)",
        [a, &thread],
    )?;
    Ok(())
}

fn outcome_items(tx: &Transaction, a: &str, local_j: &str, out: &mut Vec<Item>) -> Result<()> {
    let row=tx.query_row("SELECT o.origin,o.j,o.term,o.state,w.reason,o.replacement,w.thread FROM write_origin o JOIN write_job w ON w.j=o.local_j WHERE o.a=?1 AND o.local_j=?2",params![a,local_j],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get::<_,Option<String>>(3)?,r.get(4)?,r.get(5)?,r.get::<_,String>(6)?))).optional()?;
    if let Some((origin, j, term, Some(state), reason, replacement, thread)) = row {
        let outcome = match state.as_str() {
            "applied" => Outcome::Applied,
            "satisfied" => Outcome::Satisfied,
            "gone" => Outcome::Gone,
            "conflict" => Outcome::Conflict,
            "rejected" => Outcome::Rejected,
            "canceled" => Outcome::Canceled,
            "returned" => Outcome::Returned,
            _ => return Err(Error::Invalid("job outcome")),
        };
        out.push(conversation(&mut tx.prepare(CONVERSATION)?, a, &thread)?);
        out.push(Item::Outcome {
            origin,
            j,
            term,
            state: outcome,
            reason,
            replacement,
        });
    }
    Ok(())
}
impl Store {
    pub fn jobs_to_hand(&self, a: &str, max: usize) -> Result<Vec<HandedJob>> {
        let term = self.led(a)?.map_or(0, |l| l.term);
        let rows=self.db.prepare("SELECT j.j,g.id,j.entry,j.thread,j.verb,j.dest,j.inverse,j.wait_for,g.created FROM write_group g JOIN write_job j ON j.op=g.id WHERE g.a=?1 AND j.state IN('queued','waiting') AND NOT EXISTS(SELECT 1 FROM write_origin o WHERE o.local_j=j.j) ORDER BY j.j LIMIT ?2")?.query_map(params![a,max],|r|Ok(HandedJob{j:r.get(0)?,group:r.get(1)?,entry:r.get(2)?,thread:r.get(3)?,verb:r.get(4)?,dest:r.get(5)?,inverse:r.get(6)?,wait_for:r.get(7)?,created_ms:r.get(8)?,patches:Vec::new(),term}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut jobs = rows;
        for j in &mut jobs {
            self.db.execute(
                "UPDATE handed_term SET returned=0,term=?2 WHERE j=?1 AND term<=?2 AND returned",
                params![j.j, term],
            )?;
            j.patches = self
                .db
                .prepare(
                    "SELECT field,before_value,desired FROM write_patch WHERE j=?1 ORDER BY field",
                )?
                .query_map([j.j], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(jobs)
    }
    pub fn mark_handed(&mut self, js: &[i64], term: u64) -> Result<()> {
        let tx = self.db.transaction()?;
        for j in js {
            if tx.execute(
                "UPDATE write_job SET state='handed' WHERE j=?1 AND state IN('queued','waiting')
                 AND NOT EXISTS(SELECT 1 FROM handed_term h WHERE h.j=?1 AND (h.term>?2 OR (h.term=?2 AND h.returned)))",
                params![j,term],
            )? != 0
            {
                tx.execute("INSERT INTO handed_term(j,term) VALUES(?1,?2) ON CONFLICT(j) DO UPDATE SET term=excluded.term,returned=0",params![j,term])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
    pub fn unhand(&mut self, a: &str, term: u64) -> Result<usize> {
        let tx = self.db.transaction()?;
        tx.execute("UPDATE handed_term SET term=?2 WHERE term<=?2 AND j IN(SELECT j FROM write_job JOIN write_group g ON op=g.id WHERE a=?1 AND state='handed')",params![a,term])?;
        let n=tx.execute("UPDATE write_job SET state=CASE WHEN EXISTS(SELECT 1 FROM write_job p WHERE p.j=write_job.wait_for AND p.state IN('handed','queued','sending','uncertain','waiting')) THEN 'waiting' ELSE 'queued' END WHERE state='handed' AND op IN(SELECT id FROM write_group WHERE a=?1) AND j IN(SELECT j FROM handed_term WHERE term=?2)",params![a,term])?;
        tx.commit()?;
        Ok(n)
    }
    pub fn return_jobs(&mut self, a: &str, origin: Option<&str>) -> Result<usize> {
        let tx = self.db.transaction()?;
        let n=tx.execute("UPDATE write_origin SET state='returned' WHERE a=?1 AND (?2 IS NULL OR origin=?2) AND state IS NULL AND local_j IN(SELECT j FROM write_job WHERE state IN('queued','waiting'))",params![a,origin])?;
        tx.execute("UPDATE write_job SET state='canceled' WHERE state IN('queued','waiting') AND j IN(SELECT local_j FROM write_origin WHERE a=?1 AND state='returned')",[a])?;
        if self.indexed && n > 0 {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(n)
    }
    /// The first folder or label these jobs name that isn't known here: one just made on the server
    /// that hands them.
    pub fn unknown_box(&self, a: &str, jobs: &[HandedJob]) -> Result<Option<String>> {
        let mut known = self.db.prepare_cached("SELECT 1 FROM collections WHERE a=?1 AND id=?2")?;
        for j in jobs {
            for b in j.patches.iter().filter_map(|(f, _, _)| f.strip_prefix("box:")).chain((!j.dest.is_empty()).then_some(j.dest.as_str())) {
                if !known.exists([a, b])? {
                    return Ok(Some(b.to_owned()));
                }
            }
        }
        Ok(None)
    }
    pub fn accept_jobs(
        &mut self,
        a: &str,
        origin: &str,
        jobs: &[HandedJob],
        now: i64,
    ) -> Result<Vec<i64>> {
        let term = self.led(a)?.ok_or(Error::Invalid("no lead"))?.term;
        let tx = self.db.transaction()?;
        let mut ids = Vec::new();
        for j in jobs {
            if j.term != term
                || j.j <= 0
                || j.group <= 0
                || ids.last().is_some_and(|last| *last >= j.j)
                || !matches!(
                    j.verb.as_str(),
                    "flag" | "labels" | "move" | "trash" | "untrash"
                )
            {
                return Err(Error::Invalid("handed job"));
            }
            if tx.prepare("SELECT 1 FROM write_origin WHERE a=?1 AND origin=?2 AND j=?3 AND state IS NOT 'returned'")?.exists(params![a,origin,j.j])? {
                ids.push(j.j);
                continue;
            }
            if tx.prepare("SELECT 1 FROM write_origin o JOIN write_job earlier ON earlier.j=o.local_j WHERE o.a=?1 AND o.origin=?2 AND o.j>?3 AND earlier.entry=?4 AND o.state IS NOT 'returned'")?.exists(params![a,origin,j.j,j.entry])? {
                return Err(Error::Invalid("handed jobs out of order"));
            }
            if !tx
                .prepare("SELECT 1 FROM entries WHERE a=?1 AND id=?2 AND conversation=?3")?
                .exists(params![a, j.entry, j.thread])?
            {
                return Err(Error::Invalid("handed target"));
            }
            if !j.dest.is_empty()
                && !tx
                    .prepare("SELECT 1 FROM collections WHERE a=?1 AND id=?2")?
                    .exists(params![a, j.dest])?
            {
                return Err(Error::Invalid("handed destination"));
            }
            for (field, _, _) in &j.patches {
                if !matches!(field.as_str(), "unread" | "starred")
                    && !match field.strip_prefix("box:") {
                        Some(b) => tx
                            .prepare("SELECT 1 FROM collections WHERE a=?1 AND id=?2")?
                            .exists([a, b])?,
                        None => false,
                    }
                {
                    return Err(Error::Invalid("handed field"));
                }
            }
            let dependency = |foreign: i64| -> Result<i64> {
                if foreign >= j.j {
                    return Err(Error::Invalid("handed order"));
                }
                Ok(tx.query_row(
                    "SELECT local_j FROM write_origin WHERE a=?1 AND origin=?2 AND j=?3",
                    params![a, origin, foreign],
                    |r| r.get(0),
                )?)
            };
            let wait = j.wait_for.map(dependency).transpose()?;
            let inverse = j.inverse.map(dependency).transpose()?;
            let prior:Option<i64>=tx.query_row("SELECT w.op FROM write_origin o JOIN write_job w ON w.j=o.local_j WHERE o.a=?1 AND origin=?2 AND origin_group=?3 LIMIT 1",params![a,origin,j.group],|r|r.get(0)).optional()?;
            let still_there = tx.query_row("SELECT EXISTS(SELECT 1 FROM write_job p JOIN write_job o ON o.j=p.inverse WHERE p.j=?1 AND o.state IN ('canceled','rejected'))", [wait], |r| r.get::<_, bool>(0))?;
            let op = if let Some(op) = prior {
                op
            } else {
                tx.execute(
                    "INSERT INTO write_group(a,created) VALUES(?1,?2)",
                    params![a, now],
                )?;
                tx.last_insert_rowid()
            };
            tx.execute("INSERT INTO write_job(op,entry,thread,verb,dest,inverse,wait_for,state) VALUES(?1,?2,?3,?4,?5,?6,?7,CASE (SELECT state FROM write_job WHERE j=?7) WHEN 'applied' THEN 'queued' WHEN 'satisfied' THEN iif(?6 IS NULL,'queued','canceled') WHEN 'canceled' THEN iif(?6 IS NOT NULL,'canceled',iif(?8,'queued','conflict')) WHEN 'gone' THEN 'conflict' WHEN 'rejected' THEN 'conflict' WHEN 'conflict' THEN iif(?6 IS NULL AND ?8,'queued','conflict') ELSE iif(?7 IS NULL,'queued','waiting') END)",params![op,j.entry,j.thread,j.verb,j.dest,inverse,wait,still_there])?;
            let local = tx.last_insert_rowid();
            for (field, before, desired) in &j.patches {
                tx.prepare("INSERT INTO write_patch VALUES(?1,?2,?3,?4)")?
                    .execute(params![local, field, before, desired])?;
            }
            tx.execute("INSERT INTO write_origin(a,origin,j,term,local_j,origin_group,state) SELECT ?1,?2,?3,?4,?5,?6,CASE WHEN state IN('canceled','conflict') THEN state END FROM write_job WHERE j=?5 ON CONFLICT(a,origin,j) DO UPDATE SET term=excluded.term,local_j=excluded.local_j,state=excluded.state,replacement=NULL",params![a,origin,j.j,j.term,local,j.group])?;
            ids.push(j.j);
        }
        tx.commit()?;
        Ok(ids)
    }
}

impl Store {
    pub fn accept_send(&mut self, origin: &str, send: &RelayedSend, now: i64) -> Result<i64> {
        if origin.is_empty()
            || send.account != send.draft.account
            || send.mid.is_empty()
            || send.raw.is_empty()
            || send.envelope.is_empty()
        {
            return Err(Error::Invalid("invalid frozen message"));
        }
        let mut draft = send.draft.clone();
        // (Whether it is to go though it may have gone already was asked where it was written.)
        draft.went = None;
        // The frozen MIME is complete. Attachment file identifiers on another server do
        // not refer to files here and must not be used by cleanup or an undo.
        for file in &mut draft.attachments {
            file.blob.clear();
        }
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO submission(a,state,due,mid,draft,raw,envelope,sender,name,reply) VALUES(?1,'held',?2,?3,?4,?5,?6,?7,?8,0) ON CONFLICT(mid) DO NOTHING",params![send.account,now,send.mid,json(&draft)?,send.raw,json(&send.envelope)?,send.from,send.name])?;
        let id=tx.query_row("SELECT id FROM submission WHERE mid=?1 AND a=?2 AND raw=?3 AND envelope=?4 AND sender=?5",params![send.mid,send.account,send.raw,json(&send.envelope)?,send.from],|r|r.get(0))?;
        // Who it is for: its end goes back to that server by the feed. Given again, an end already
        // known is told again.
        if tx.execute("INSERT INTO relay_origin(mid,a,origin) VALUES(?1,?2,?3) ON CONFLICT(mid) DO NOTHING",params![send.mid,send.account,origin])? == 0 {
            tx.execute("UPDATE relay_origin SET state=state WHERE mid=?1 AND a=?2 AND origin=?3 AND state IS NOT NULL",params![send.mid,send.account,origin])?;
        }
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(id)
    }
    pub fn mark_relayed(&mut self, id: i64, to: &str) -> Result<()> {
        if to.is_empty() {
            return Err(Error::Invalid("missing sending server"));
        }
        let tx = self.db.transaction()?;
        if tx.execute(
            "UPDATE submission SET state='relayed' WHERE id=?1 AND state IN('held','submitting','relayed')",
            [id],
        )? != 1
        {
            return Err(Error::Invalid("send no longer held"));
        }
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
}

// One definition of the wire columns, for export and for comparing an incoming merge.
macro_rules! entry_columns { () => { "json_object('id',id,
      'author',author,
      'endpoint',endpoint,
      'date_ms',date_ms,
      'preview',preview,
      'quote_by',quote_by,
      'quote_text',quote_text,
      'size_estimate',size_estimate,
      'unread',json(iif(unread,'true','false')),
      'starred',json(iif(starred,'true','false')),
      'order',coalesce((SELECT ordinal FROM peer_entry_order WHERE (a,entry)=(e.a,e.id)),e.row_id),
      'boxes',json((SELECT json_group_array(box ORDER BY box) FROM memberships WHERE (a,entry)=(e.a,e.id))),
      'recipients',json((SELECT json_group_array(json_object('role',role,
      'ordinal',ordinal,
      'name',name,
      'endpoint',endpoint) ORDER BY role,ordinal) FROM recipients WHERE (a,entry)=(e.a,e.id))),
      'parts',json((SELECT json_group_array(json_object('id',id,
      'mime',mime,
      'filename',filename,
      'size',size,
      'downloadable',json(iif(downloadable,'true','false')),
      'size_estimated',json(iif(EXISTS(SELECT 1 FROM part_size_estimate WHERE (a,entry,part)=(p.a,p.entry,p.id)),'true','false')),
      'cut',json(iif(EXISTS(SELECT 1 FROM part_cut WHERE (a,entry,part)=(p.a,p.entry,p.id)),'true','false')),
      'descriptor',json((SELECT json_object('charset',charset,
      'cid',cid) FROM mime_descriptor WHERE (a,entry,part)=(p.a,p.entry,p.id)))) ORDER BY p.id) FROM parts p WHERE (a,entry)=(e.a,e.id))),
      'invite',json((SELECT json_object('title',title,
      'start_ms',start_ms,
      'end_ms',end_ms,
      'location',location) FROM invites WHERE (a,entry)=(e.a,e.id))),
      'headers',json((SELECT json_object('mid',mid,
      'refs',refs,
      'reply_to',reply_to,
      'subject',subject,
      'delivery_addresses',delivery_addresses,
      'delivered_to',delivered_to,
      'unsub',unsub,
      'bcc',bcc,
      'unsub_post',json(iif(unsub_post,'true','false'))) FROM compose_headers WHERE (a,entry)=(e.a,e.id))),
      'signals',(SELECT bits FROM mail_signals WHERE (a,entry)=(e.a,e.id)),
      'auth',(SELECT domain FROM mail_auth WHERE (a,entry)=(e.a,e.id)),
      'problem',json((SELECT json_object('reason',reason) FROM entry_problem WHERE (a,entry)=(e.a,e.id))),
      'verdict',json((SELECT json_object('important',json(iif(important,'true','false')),
      'kind',kind,
      'confidence',confidence,
      'model',model,
      'at_ms',at_ms) FROM mail_verdict WHERE (a,entry)=(e.a,e.id))),
      'server_attachment',json(iif(EXISTS(SELECT 1 FROM server_attachment WHERE (a,entry)=(e.a,e.id)),'true','false')),
      'generation',(SELECT generation FROM google_seen WHERE (a,entry)=(e.a,e.id)),
      'label_seen',json((SELECT json_object('h',h,
      'at_ms',at_ms) FROM label_seen WHERE (a,entry)=(e.a,e.id))),
      'label_due',json((SELECT json_group_array(json_object('label',box,
      'j',j,
      'at_ms',at_ms,
      'desired',json(iif(desired,'true','false')),
      'said',json(CASE said WHEN 1 THEN 'true' WHEN 0 THEN 'false' END)) ORDER BY box,j) FROM label_due WHERE (a,entry)=(e.a,e.id))))" }; }
const ENTRY: &str = concat!(
    "SELECT ",
    entry_columns!(),
    " FROM entries e WHERE e.a=?1 AND e.id=?2"
);
const CONVERSATION: &str = concat!("
    SELECT json_object('title',title,
      'last_ms',last_ms,
      'category',category,
      'team',json(iif(team,'true','false')),
      'aliases',json((SELECT json_group_array(alias ORDER BY alias) FROM thread_alias WHERE (a,cid)=(c.a,c.id))),
      'entries',json((SELECT json_group_array(",entry_columns!()," ORDER BY coalesce((SELECT ordinal FROM peer_entry_order WHERE (a,entry)=(e.a,e.id)),e.row_id)) FROM entries e WHERE (e.a,e.conversation)=(c.a,c.id)))) FROM conversations c WHERE (a,id)=(?1,?2)");

const CATALOG: &str = "
    SELECT json_object('kind',kind,
      'name',name,
      'identity_name',identity_name,
      'endpoint',endpoint,
      'hue',hue,
      'filing',filing,
      'archivable',json(iif(archivable,'true','false')),
      'server_caps',(SELECT server_caps FROM imap_accounts WHERE a=ac.id),
      'collections',json((SELECT json_group_array(json_object('id',id,
      'name',name,
      'role',role) ORDER BY id) FROM collections WHERE a=ac.id)),
      'retired',json((SELECT json_group_array(id ORDER BY id) FROM retired_google_label WHERE a=ac.id)),
      'label_colors',json((SELECT json_group_array(json_object('id',id,
      'bg',bg,
      'fg',fg) ORDER BY id) FROM label_color WHERE a=ac.id)),
      'send_as',json((SELECT json_group_array(json_object('address',address,
      'name',name,
      'preferred',json(iif(preferred,'true','false')),
      'verified',json(iif(verified,'true','false')),
      'signature_html',(SELECT html FROM send_as_signature s WHERE (s.a,s.address)=(i.a,i.address))) ORDER BY address) FROM (SELECT a,address,name,preferred,verified FROM send_as UNION ALL
      SELECT d.a,d.address,d.name,EXISTS(SELECT 1 FROM default_from f WHERE f.a=d.a AND f.address=d.address),1 FROM account_address d WHERE d.confirmed) i WHERE a=ac.id)),
      'write',json_object('enabled',json(iif(EXISTS(SELECT 1 FROM modify_grant WHERE a=ac.id AND enabled) OR EXISTS(SELECT 1 FROM write_policy WHERE a=ac.id),'true','false')),
      'archive',(SELECT archive FROM write_policy WHERE a=ac.id),
      'trash',(SELECT trash FROM write_policy WHERE a=ac.id),
      'folders',json((SELECT json_group_array(json_object('id',box,
      'flags',json(iif(flags,'true','false')),
      'star',json(iif(star,'true','false'))) ORDER BY box) FROM write_folder WHERE a=ac.id))),
      'estimate',(SELECT messages FROM inventory_estimate WHERE a=ac.id),
      'counts',json((SELECT json_group_array(json_object('collection',box,
      'total',total,
      'unread',unread,
      'at_ms',at_ms,
      'conversations',json(iif(conversations,'true','false'))) ORDER BY box) FROM provider_count WHERE a=ac.id)),
      'checkpoints',json((SELECT json_group_array(json_object('stream',stream,
      'checkpoint',checkpoint,
      'continuation',continuation) ORDER BY stream) FROM checkpoints WHERE a=ac.id))) FROM accounts ac WHERE id=?1";
