//! Durable, account-scoped replica. Reads do not create or mutate a profile.
pub mod adaptive;
pub mod addresses;
pub mod arrivals;
pub mod attach;
pub mod blobs;
pub mod labels;
pub mod markup;
pub mod draft_remote;
mod echo;
pub mod google_clients;
pub mod ms_registrations;
pub mod salvage;
pub mod body;
pub mod continued;
pub mod later;
pub mod identity;
pub mod problems;
pub mod plan;
pub mod roles;
pub mod repl;
pub mod request;
mod google;
mod imap;
mod journal;
pub mod outbox;
pub mod payer;
pub mod people;
pub mod search;
pub mod intent;
pub mod submission;
pub mod text;
pub mod unsubscribe;
pub mod reading;
pub mod senders;
pub mod screener;
pub mod filing;
pub mod fold;
pub mod image_cache;
pub mod images;
pub mod know;
mod watcher;
pub use google::{GoogleAccount, PartMeta, same_google_address};
pub mod local;
pub mod projection;
pub mod verdict;
pub mod followup;
pub mod quiet;
pub mod writing;
pub mod autopilot;
pub mod pins;
pub mod promises;
pub mod between;
pub mod files;
pub mod triage;
pub mod demo_triage;
pub use imap::ImapAccount;
mod query;
mod impostor;
pub mod invites;
#[cfg(test)]
mod unsent_tests;

use inbox_source as s;
pub use query::{BodyView, ReaderEntry, Row};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, params};
use std::{
    fs::{self, File},
    path::Path,
    time::Duration,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("profile already has a writer")]
    Busy,
    #[error("{0}")]
    Invalid(&'static str),
    #[error("profile I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite: {0}")]
    Sql(#[from] rusqlite::Error),
}
pub type Result<T> = std::result::Result<T, Error>;

/// A test's way to prove each net (`inbox_domain::caught`): `INBOX_TEST_PANIC=<places>` breaks the reading of a
/// mail that says "panic-test" there, as the reader's own nets are proven in the app.
pub fn break_on_purpose(place: &str, words: &str) {
    if cfg!(feature = "lab") && words.contains("panic-test") && inbox_source::lab_var!("INBOX_TEST_PANIC").is_ok_and(|places| places.split(',').any(|p| p == place)) {
        panic!("broken on purpose: {place}");
    }
}
/// What the engine says of a store failure (here, beside the error: inbox-api has no store).
impl From<Error> for inbox_api::Fault {
    fn from(e: Error) -> Self {
        use inbox_source::{FailureKind, ProviderFailure};
        // Diagnostics: the store's own words on stderr (the fault keeps only its kind).
        if let Some(v) = std::env::var_os("INBOX_DEBUG_STORE_ERRORS") {
            eprintln!("store error: {e}");
            // =trace: where (debug builds name the call sites).
            if v == "trace" {
                eprintln!("{}", std::backtrace::Backtrace::force_capture());
            }
        }
        if e.is_full() {
            inbox_api::state::DISK_FULL.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if e.is_corrupt() {
            inbox_api::state::note_damage();
        }
        match e {
            Error::Busy => Self::Busy,
            Error::Invalid(
                "action not available"
                | "source not writable"
                | "filing not available"
                | "folder not writable",
            ) => Self::Provider(ProviderFailure::local(
                FailureKind::Permission,
                "actionUnavailable",
            )),
            // Round 12: an IMAP server with no Trash (or Archive) known by special-use or chosen
            // by the person: the app says so (SetMailboxRole chooses one); nothing is expunged.
            Error::Invalid("no trash folder") => Self::Provider(ProviderFailure::local(FailureKind::Permission, "noTrashFolder")),
            Error::Invalid("no archive folder") => Self::Provider(ProviderFailure::local(FailureKind::Permission, "noArchiveFolder")),
            Error::Invalid("no junk folder") => Self::Provider(ProviderFailure::local(FailureKind::Permission, "noSpamFolder")),
            Error::Invalid("no inbox folder") => Self::Provider(ProviderFailure::local(FailureKind::Permission, "noInboxFolder")),
            // Why an undo didn't happen: "can't do that here" left a person to guess.
            Error::Invalid("newer placement prevents undo" | "newer change prevents undo") => Self::Provider(ProviderFailure::local(FailureKind::InvalidRequest, "changedSince")),
            Error::Invalid("operation is not undoable" | "expired or already undone" | "unknown or already undone action" | "unknown or already undone pin action") => {
                Self::Provider(ProviderFailure::local(FailureKind::InvalidRequest, "undoTooLate"))
            }
            // Not an action for where the mail is (nothing to see would change): said so.
            Error::Invalid(outbox::ARCHIVE_IN_TRASH) => Self::Provider(ProviderFailure::local(FailureKind::InvalidRequest, "archiveInTrash")),
            Error::Invalid(outbox::ARCHIVE_IN_SPAM) => Self::Provider(ProviderFailure::local(FailureKind::InvalidRequest, "archiveInSpam")),
            Error::Invalid(outbox::ALREADY_IN_TRASH) => Self::Provider(ProviderFailure::local(FailureKind::InvalidRequest, "alreadyInTrash")),
            Error::Invalid("from not verified") => Self::Provider(
                ProviderFailure::local(FailureKind::Permission, "fromNotVerified"),
            ),
            // Round 12: an address this account had in From that Gmail no longer lists.
            Error::Invalid("from gone") => Self::Provider(
                ProviderFailure::local(FailureKind::Permission, "fromGone"),
            ),
            // An IMAP account: an address the person hasn't confirmed there, or took off again; one
            // its server would put another in place of; one that is an account of its own.
            Error::Invalid("from not confirmed") => Self::Provider(ProviderFailure::local(FailureKind::Permission, "fromNotConfirmed")),
            Error::Invalid("from rewritten") => Self::Provider(ProviderFailure::local(FailureKind::Permission, "fromRewritten")),
            Error::Invalid("address elsewhere") => Self::Provider(ProviderFailure::local(FailureKind::InvalidRequest, "addressElsewhere")),
            Error::Invalid("stale draft" | "pending server binding") => Self::Stale,
            Error::Invalid("hydrate original first") => Self::Provider(
                ProviderFailure::local(FailureKind::InvalidRequest, "hydrateOriginal"),
            ),
            Error::Invalid("body exceeds message limit") => Self::Provider(
                ProviderFailure::local(FailureKind::Limit, "responseLimit"),
            ),
            Error::Invalid("body cache budget exceeded") => Self::Storage,
            Error::Invalid(_) => Self::Invalid,
            _ => Self::Storage,
        }
    }
}
impl Error {
    /// The disk (or the database's own size limit) is full: nothing is lost, writes wait.
    /// The database file is damaged (SQLite's "malformed" or "not a database").
    pub fn is_corrupt(&self) -> bool {
        matches!(self, Self::Sql(rusqlite::Error::SqliteFailure(e, _)) if matches!(e.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase))
    }
    /// Trash asked of mail that is in Trash.
    pub fn already_in_trash(&self) -> bool {
        matches!(self, Self::Invalid(outbox::ALREADY_IN_TRASH))
    }
    pub fn is_full(&self) -> bool {
        match self {
            Self::Sql(rusqlite::Error::SqliteFailure(e, _)) => e.code == rusqlite::ErrorCode::DiskFull,
            Self::Io(e) => e.raw_os_error() == Some(28) || e.kind() == std::io::ErrorKind::StorageFull,
            _ => false,
        }
    }
}
impl Store {
    /// Free pages left by an older shape (round 3 dropped an index): (bytes free, file bytes).
    pub fn free_space(&self) -> Result<(u64, u64)> {
        let page: i64 = self.db.pragma_query_value(None, "page_size", |r| r.get(0))?;
        let count: i64 = self.db.pragma_query_value(None, "page_count", |r| r.get(0))?;
        let free: i64 = self.db.pragma_query_value(None, "freelist_count", |r| r.get(0))?;
        Ok(((free * page).max(0) as u64, (count * page).max(0) as u64))
    }
    /// Rewrite the file without its free pages (VACUUM), then fold the log back. Seconds at
    /// 200,000 messages (3.3 s, 641 MB to 380 MB); readers go on meanwhile (WAL).
    pub fn compact(&mut self) -> Result<()> {
        self.db.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
}
/// What a table holds, for tools that compare a profile before and after (check-migration):
/// - Derived: worked out from the mail here (indexes, caches, projections, completion); the
///   engine may rebuild, shrink or drop it. A shrink is never a loss.
/// - Mail: the local copy of the provider's mail (re-downloadable from the server, so a shrink
///   is a loss until a sync, and a sign of trouble).
/// - State: sync positions and settings fetched from the provider (rebuildable by syncing).
/// - Precious: the person's own work and settings that exist nowhere else: drafts, the outbox,
///   pending actions, account settings. Any shrink not explained by sending or the person is a loss.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    Derived,
    Mail,
    State,
    Precious,
}
impl TableKind {
    pub fn name(self) -> &'static str {
        match self {
            TableKind::Derived => "derived",
            TableKind::Mail => "mail",
            TableKind::State => "state",
            TableKind::Precious => "precious",
        }
    }
}
/// Every table this build knows, by kind. A table not listed (a newer build's) is Precious to a
/// tool, as it can't know better. FTS5 shadow tables of mail_fts count with it.
pub const TABLES: &[(&str, TableKind)] = {
    use TableKind::*;
    &[
        ("accounts", Precious), ("imap_accounts", Precious), ("google_accounts", Precious), ("smtp_settings", Precious),
        ("write_policy", Precious), ("write_folder", Precious), ("modify_grant", Precious), ("send_verified", Precious),
        ("send_check_floor", Precious), ("pending_credential", Precious), ("profile", Precious), ("schema_compat", Precious),
        ("compose_draft", Precious), ("discarded_draft", Precious), ("draft_saved", Precious), ("draft_continues", Precious),
        ("draft_cleanup", Precious), ("draft_migration", Precious), ("submission", Precious), ("write_group", Precious),
        ("write_job", Precious), ("write_patch", Precious), ("write_bundle", Precious), ("move_witness", Precious),
        ("ops", Precious), ("patches", Precious), ("local_actions", Precious), ("local_fields", Precious),
        ("image_sender", Precious), ("label_undo", Precious), ("role_override", Precious), ("demo", Precious), ("retired_google_label", Precious),
        ("entries", Mail), ("parts", Mail), ("recipients", Mail), ("conversations", Mail), ("memberships", Mail),
        ("collections", Mail), ("compose_headers", Mail), ("thread_alias", Mail), ("invites", Mail),
        ("imap_location", State), ("checkpoints", State), ("account_check_time", State), ("account_sync_time", State), ("imap_signin_needed", State),
        ("send_as", State), ("send_as_refresh", State), ("send_as_signature", State), ("smtp_size", State),
        ("google_budget", State), ("google_cooldown", State), ("google_seen", State), ("google_replica_migration", State),
        ("server_scan", State), ("arrival_base", State), ("profile_repair", State), ("label_color", Mail), ("unsubscribed", Precious),
        ("correspondent", Derived), ("correspondent_term", Derived), ("correspondent_sent", Derived), ("people_version", Derived),
        ("mail_fts", Derived), ("search_index", Derived), ("search_dirty", Derived), ("scope_slot", Derived),
        ("scope_tally", Derived), ("projection_dirty", Derived), ("projection_rev", Derived), ("projection_schema", Derived),
        ("projection_zone", Derived), ("current_scope", Derived), ("fresh_old", Derived), ("entry_tally", Derived),
        ("slot_change", Derived), ("imap_snippet", Derived), ("attachment_cache", Derived), ("part_size_estimate", Derived),
        ("part_cut", Derived), ("mime_descriptor", Derived), ("mail_signals", Derived), ("server_attachment", Derived),
        ("filing", Derived), ("google_warm", Derived), ("google_warm_skip", Derived), ("file_facts", Derived), ("invite_fact", Derived),
        ("inventory_estimate", Derived), ("entry_problem", Derived), ("arrival", Derived), ("watcher_event", State),
        ("mail_markup", Derived), ("markup_scan", Derived), ("mail_auth", Derived), ("draft_remote", Precious), ("google_clients", Precious),
        ("google_adoption", Precious), ("google_revoke_offer", Precious), ("snoozes", Precious), ("identity_seen", State), ("identity_check", State), ("provider_count", State), ("default_from", Precious), ("account_address", Precious), ("step_check", State), ("invite_answer", Precious), ("send_blocked", State), ("ms_registrations", Precious),
        ("label_due", State), ("label_seen", State),
        ("repl_mark", Derived), ("body_cache_bytes", Derived), ("repl_state", State), ("repl_import", State),
        ("peer_catalog", State), ("peer_checkpoint", State), ("peer_label_due", State),
        ("peer_label_seen", State), ("peer_entry_order", State), ("mail_verdict", State),
        ("request_done", State), ("write_origin", Precious), ("handed_term", Precious), ("mesh_account", Precious), ("relay_origin", Precious),
        ("mail_verdict_held", State), ("opencode", State),
        ("followups", Precious), ("muted_conversation", Precious), ("blocked_sender", Precious), ("quiet_seen", State),
        ("autopilot_rule", Precious), ("autopilot_run", State), ("autopilot_firing", State), ("autopilot_seen", State),
        ("sender_choice", Precious), ("screener", Precious), ("screened", Precious),
        ("sender_signal", Precious), ("conversation_viewed", State), ("adaptive_dismissal", Precious),
        ("pinned_conversation", Precious), ("pin_undo", State), ("watched_conversation", Precious),
        ("signin_auto_archived", State), ("filing_override", Precious),
        // Aplos (28): paid model output, the person's moves and rules, the spend ledger and the
        // AI settings are precious (an engine may never drop them); the queue and the hover holds
        // are state; the summaries' index is derived (its FTS5 shadows count with it).
        ("thread_triage", Precious), ("thread_triage_history", Precious), ("triage_overrides", Precious),
        ("triage_sender_rules", Precious), ("triage_learning", Precious), ("triage_usage", Precious),
        ("ai_provider_config", Precious), ("ai_chat_sessions", Precious), ("ai_chat_messages", Precious),
        ("triage_queue", State), ("ai_thread_held", State), ("triage_fts", Derived),
    ]
};
/// Tables older versions made that this build drops when it opens their profile (all derived):
/// round 2's search index (entry_fts and its shadows) and the search index's text copy before it
/// kept none (mail_fts_content). `inboxctl schema` names them with rows=gone, so a migration
/// check can tell them from unknown tables.
pub const RETIRED: &[&str] = &["entry_fts", "entry_fts_data", "entry_fts_idx", "entry_fts_content", "entry_fts_docsize", "entry_fts_config", "mail_fts_content"];
/// A table's kind: listed, or an FTS shadow of a listed one, else None (unknown).
pub fn table_kind(name: &str) -> Option<TableKind> {
    // entry_fts: round 2's search index, dropped by round 3 (derived; its removal is no loss).
    TABLES.iter().find(|(n, _)| *n == name).map(|(_, k)| *k).or_else(|| (name.starts_with("mail_fts_") || name.starts_with("triage_fts_") || name == "entry_fts" || name.starts_with("entry_fts_")).then_some(TableKind::Derived))
}
/// A profile's shape, read-only (no owner lock, nothing written): its version, oldest reader,
/// and every table with its kind (None: unknown to this build) and row count.
#[allow(clippy::type_complexity)]
pub fn schema_report(dir: &Path) -> Result<Option<(i32, Option<i32>, Vec<(String, Option<TableKind>, i64)>)>> {
    let Some((v, min)) = schema_info(dir)? else { return Ok(None) };
    let db = open_quiet(&inbox_platform::long_path(&dir.join("inbox.sqlite")))?;
    let names: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut out = vec![];
    for n in names {
        let kind = table_kind(&n);
        // FTS shadow tables are counted with their table; the virtual table itself isn't counted.
        let rows = if n == "mail_fts" || n == "triage_fts" { -1 } else { db.query_row(&format!("SELECT count(*) FROM \"{}\"", n.replace('"', "\"\"")), [], |r| r.get(0)).unwrap_or(-1) };
        out.push((n, kind, rows));
    }
    Ok(Some((v, min, out)))
}
/// The oldest shape that can read each version (schema_compat.min_reader): 1: 1, 2: 2, 3: 3, 4: 3.
pub const MIN_READERS: &[(i32, i32)] = &[(1, 1), (2, 2), (3, 3), (4, 3), (5, 3), (6, 3), (7, 3), (8, 3), (9, 3), (10, 3), (11, 3), (12, 3), (13, 3), (14, 3), (15, 3), (16, 3), (17, 3), (18, 3), (19, 3), (20, 3), (21, 3), (22, 3), (23, 3), (24, 24), (25, 24), (26, 24), (27, 24), (28, 24), (29, 24), (30, 24), (31, 24)];
/// Each schema version's table set, as a fingerprint of TABLES' names (shape_fingerprint).
/// A build whose TABLES differ from its SCHEMA's entry refuses to start in debug builds: a
/// table added or removed must raise SCHEMA and record the new shape here.
pub const SHAPES: &[(i32, u64)] = &[(5, 0x7810_96f3_22a7_ad40), (6, 0xe1f8_9f92_3c97_82b3), (7, 0xb397_95c4_9f89_260f), (8, 0x478e_4950_21fd_e6e9), (9, 0x526c_06f0_298a_bbe6), (10, 0xd049_6202_c656_7b7b), (11, 0x0a10_15ac_58d8_0522), (12, 0xed63_fad8_6731_7e15), (13, 0x6c0c_4211_0a65_374f), (14, 0xab64_91e1_063f_816e), (15, 0xab64_91e1_063f_816e), (16, 0xa3fe_a29b_944e_e147), (17, 0xe27d_b621_7c7b_7c2a), (18, 0x0ee2_e595_9b78_d906), (19, 0xff78_01a1_014c_6e5a), (20, 0xeeb2_6e64_8a19_3f3a), (21, 0xeeb2_6e64_8a19_3f3a), (22, 0x5c39_efdc_a7a5_5c05), (23, 0xe133_d5b0_6ee2_d1da), (24, 0x77da_7980_d0df_ae29), (25, 0x7254_e4ca_c302_e70c), (26, 0x909d_374c_b89d_e120), (27, 0x08aa_182a_974c_41ed), (28, 0xe1b6_51a5_b498_493e), (29, 0xe1b6_51a5_b498_493e), (30, 0xda0f_6043_392b_bca8), (31, 0x3387_508d_bca2_e98a)];
/// FNV-1a over TABLES' names, sorted, one per line.
pub fn shape_fingerprint() -> u64 {
    let mut names: Vec<&str> = TABLES.iter().map(|(n, _)| *n).collect();
    names.sort_unstable();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in names.join("\n").bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
/// Whether the profile's disk takes another megabyte now (written, flushed and removed). False
/// only when the disk or quota is full; other errors don't block.
pub fn space_probe(dir: &Path) -> bool {
    use std::io::Write;
    let p = dir.join(".space-probe");
    let full = |e: &std::io::Error| e.kind() == std::io::ErrorKind::StorageFull || matches!(e.raw_os_error(), Some(28 | 69));
    let r = (|| {
        let mut f = std::fs::File::create(&p)?;
        f.write_all(&vec![0u8; 1024 * 1024])?;
        f.sync_all()
    })();
    // Best effort: a file left behind is harmless and swept later.
    let _gone = std::fs::remove_file(&p);
    !r.is_err_and(|e| full(&e))
}
/// The profile shape this build writes. The rule: it rises with every change to the shape
/// (a table, column, index, trigger or meaning added, changed or removed). MIN_READER is the
/// oldest shape a build must know to open a profile of this shape: it rises with a change an
/// older build would trip over (a table it writes removed, a column it needs changed); an
/// additive change it would ignore leaves MIN_READER where it was.
///
/// 1, 2: rounds 1-2. 3: round 3 (entry_fts removed, which older builds write: breaking).
/// 4: round 4 (tables added that a version-3 build ignores: compatible, MIN_READER stays 3).
/// 9: round 10 (google_adoption, google_revoke_offer added: compatible, MIN_READER stays 3).
/// 10: round 11 (snoozes; submission.scheduled_ms and released_ms: compatible, MIN_READER
/// stays 3; a build of schema 9 or older never sends a 'scheduled' message).
/// 11: round 12 (identity_seen, identity_check; entry_problem.tries and next_ms: compatible,
/// MIN_READER stays 3).
/// 12: round 12 (provider_count: the provider's own counts during a first pass; compatible,
/// MIN_READER stays 3). 13: round 12 (default_from: the person's default From address in Inbox;
/// compatible, MIN_READER stays 3). 14: round 13 (step_check: the last check of an account
/// against the provider's own counts; compatible, MIN_READER stays 3). 15: imap_accounts.public_only
/// (a server another device named: reached at public addresses only; a column older builds ignore,
/// the same tables: compatible, MIN_READER stays 3). 16: label_due and label_seen (what Gmail's
/// history is still to say back, and where in it a message stands; tables older builds ignore:
/// compatible, MIN_READER stays 3). 17: mail_verdict and mail_verdict_held (OpenCode's
/// reading of new mail, and the ones not filed yet) and opencode (the connection it came
/// from), with the feed's marks, imported pages, peers, request keys and handed ids:
/// tables older builds ignore, MIN_READER stays 3. 18: relay_origin (which server a relayed
/// message is for, and its end there, for the feed): a table older builds ignore, MIN_READER
/// stays 3. 19: followups ("Remind me if no reply"), muted_conversation, blocked_sender and
/// quiet_seen (mute and block): tables older builds ignore, MIN_READER stays 3. 20 (night/flow;
/// 25 on its branch, renumbered at merge): autopilot_rule, autopilot_run and autopilot_seen (the
/// person's rules, what they did, the arrivals looked at): tables older builds ignore,
/// MIN_READER stays 3. 21 (night/files; 26 on its branch, renumbered at merge): files_by_entry, a
/// partial index of the parts that are files (the attachment browser, files.rs): an index older
/// builds ignore, the same tables (so 21's shape is 20's), MIN_READER stays 3. 22:
/// autopilot_firing (which run each of autopilot_run's rows belongs to: one
/// time a rule acted, over one conversation or many): a table older builds ignore, MIN_READER stays 3.
/// 23 (night/unsub): sender_choice (Cleanup's keep and the screener's yes and no, per account and
/// sender), screener (on since when, and the last arrival it looked at) and screened (the senders'
/// conversations it holds out of the inbox): tables older builds ignore, MIN_READER stays 3.
/// 24: Gmail IMAP entries are keyed by message rather than folder UID.
/// 25: durable watcher transitions and exact Delivered-To evidence (additive).
/// 26: on-device adaptive sender triage tables (sender_signal, conversation_viewed, adaptive_dismissal; additive).
/// 27: pinned conversations + undo, watched threads, expired sign-in auto-archive, and filing overrides (additive).
/// 28 (Aplos): AI triage (thread_triage, thread_triage_history, triage_overrides,
/// triage_sender_rules, triage_learning, triage_usage, triage_queue, ai_thread_held, triage_fts),
/// AI settings (ai_provider_config) and the chat sidebar (ai_chat_sessions, ai_chat_messages):
/// tables older builds ignore, with no foreign key to conversations and no generated columns,
/// mail_fts untouched; MIN_READER stays 24. The `@home` and `@bucket:*` list scopes are rows of
/// scope_slot (derived), refilled on open when an older build republished without them.
/// 29 (Aplos): thread_triage.due_date_only (civil date-only deadline flag, additive; MIN_READER
/// stays 24; same tables as 28) and typed HeroFact in detail_json.
/// 30 (Aplos): account_address (an IMAP account's other addresses, as the person confirmed them,
/// and the ones they said are not theirs): a table older builds ignore, MIN_READER stays 24.
/// 31 (Aplos): invite_fact (what the calendar files of recent mail ask, read again when lost): a
/// table older builds ignore, MIN_READER stays 24.
pub const SCHEMA: i32 = 31;
pub const MIN_READER: i32 = 24;
/// A profile's schema version and the oldest version that can read it (None: no record, so
/// only its own version can), read without taking ownership or changing it. None when the
/// directory has no profile.
pub fn schema_version(dir: &Path) -> Result<Option<i32>> {
    Ok(schema_info(dir)?.map(|v| v.0))
}
/// A profile's database opened to read without changing anything in its folder (round 10): with
/// a write-ahead log present (the app has it open), read-only as any reader; without one, the
/// file alone (immutable), so no -wal or -shm file is made where there was none.
pub(crate) fn open_quiet(path: &Path) -> Result<Connection> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if Path::new(&wal).exists() {
        return Ok(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?);
    }
    let mut uri = url_path(path);
    uri.push_str("?immutable=1");
    Ok(Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?)
}
/// file: URI of a path, each byte outside the unreserved set percent-encoded.
fn url_path(path: &Path) -> String {
    let mut s = String::from("file:");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}
pub fn schema_info(dir: &Path) -> Result<Option<(i32, Option<i32>)>> {
    let path = inbox_platform::long_path(&dir.join("inbox.sqlite"));
    if !path.is_file() {
        return Ok(None);
    }
    let db = open_quiet(&path)?;
    let v = db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))?;
    Ok(Some((v, min_reader(&db)?)))
}
fn min_reader(db: &Connection) -> Result<Option<i32>> {
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='schema_compat')", [], |r| r.get::<_, bool>(0))? {
        return Ok(None);
    }
    Ok(db.query_row("SELECT min_reader FROM schema_compat", [], |r| r.get(0)).optional()?)
}
/// Mail accounts this profile holds (Google and IMAP; the demo isn't one), read-only: safe while
/// another process has the profile open. 0 when there is no profile yet.
pub fn account_count(dir: &Path) -> Result<usize> {
    let path = inbox_platform::long_path(&dir.join("inbox.sqlite"));
    if !path.is_file() {
        return Ok(0);
    }
    let db = open_quiet(&path)?;
    let mut n = 0;
    for t in ["google_accounts", "imap_accounts"] {
        if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)", [t], |r| r.get::<_, bool>(0))? {
            n += db.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get::<_, i64>(0))? as usize;
        }
    }
    Ok(n)
}
/// Whether this build can open a profile of version `v` (and its recorded oldest reader).
pub fn readable(v: i32, min: Option<i32>) -> bool {
    (1..=SCHEMA).contains(&v) || v > SCHEMA && min.is_some_and(|m| m <= SCHEMA)
}
/// Record the shape this build leaves the profile in (never lowers it).
fn stamp(db: &Connection) -> Result<()> {
    let v = db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))?;
    if v >= SCHEMA {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    if v < 24 {
        tx.execute_batch("CREATE TABLE imap_location(a TEXT NOT NULL, location TEXT NOT NULL, entry TEXT NOT NULL, folder TEXT NOT NULL,
          PRIMARY KEY(a,location), FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE) WITHOUT ROWID;
          CREATE INDEX imap_location_entry ON imap_location(a,entry);
          UPDATE accounts SET filing='labels' WHERE id IN (SELECT a FROM imap_accounts WHERE instr(' '||upper(server_caps)||' ', ' X-GM-EXT-1 ')>0);
          DELETE FROM checkpoints WHERE a IN (SELECT a FROM imap_accounts WHERE instr(' '||upper(server_caps)||' ', ' X-GM-EXT-1 ')>0);")?;
    }
    tx.execute_batch(&format!("CREATE TABLE IF NOT EXISTS schema_compat(min_reader INTEGER NOT NULL);
        DELETE FROM schema_compat; INSERT INTO schema_compat VALUES({MIN_READER}); PRAGMA user_version={SCHEMA};"))?;
    tx.commit()?;
    Ok(())
}

pub struct Demo {
    pub seed: u32,
    pub epoch_ms: i64,
    pub offset_s: i32,
    pub scale: usize,
}
pub struct Store {
    db: Connection,
    _owner: Option<File>,
    indexed: bool,
}
/// Makes a profile's folder, 0700 from the moment it exists: the mail inside is nobody else's to
/// read. A profile's made before that was so (0755) is closed to others; a folder that is something
/// else's is left as it is.
pub fn private_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        let Some(found) = fs::metadata(dir).ok().filter(fs::Metadata::is_dir) else {
            return fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
        };
        let mode = found.permissions().mode();
        let a_profile = || ["inbox.sqlite", "owner.lock", "service.lock"].iter().any(|name| dir.join(name).exists()) || fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none());
        if mode & 0o077 != 0 && a_profile() {
            // Not the owner's to change (a shared disk): as it was.
            let _as_it_was = fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o7700));
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let lp = inbox_platform::long_path(dir);
        let Some(found) = fs::metadata(&lp).ok().filter(fs::Metadata::is_dir) else {
            return inbox_platform::restrict_owner_dir(dir);
        };
        let _ = found;
        let a_profile = || ["inbox.sqlite", "owner.lock", "service.lock"].iter().any(|name| lp.join(name).exists()) || fs::read_dir(&lp).is_ok_and(|mut entries| entries.next().is_none());
        if a_profile() {
            let _as_it_was = inbox_platform::restrict_owner_dir(dir);
        }
        Ok(())
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    fs::create_dir_all(dir)
}
/// Hold the profile's owner lock without opening its database (round 11: inboxctl
/// keychain-orphans --remove, while nothing else may have the profile open). Busy when the app
/// or another inboxctl has it.
pub fn hold_owner(dir: &Path) -> Result<File> {
    owner(dir)
}
fn owner(dir: &Path) -> Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(inbox_platform::long_path(&dir.join("owner.lock")))?;
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => Error::Busy,
        std::fs::TryLockError::Error(e) => Error::Io(e),
    })?;
    Ok(file)
}
impl Store {
    pub fn init(dir: &Path, config: &Demo) -> Result<Self> {
        Self::create(dir, Some(config), false)
    }
    pub fn create(dir: &Path, demo: Option<&Demo>, fixture: bool) -> Result<Self> {
        if demo.is_some_and(|d| !(1..=20).contains(&d.scale)) {
            return Err(Error::Invalid("scale must be in 1..=20"));
        }
        private_folder(dir)?;
        let lock = owner(dir)?;
        let mut db = Connection::open(inbox_platform::long_path(&dir.join("inbox.sqlite")))?;
        if db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))? != 0 {
            return Err(Error::Invalid("profile already initialized"));
        }
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("schema.sql"))?;
        tx.execute_batch(include_str!("imap-schema.sql"))?;
        tx.execute("UPDATE profile SET fixture=?1", [fixture])?;
        if let Some(config) = demo {
            tx.execute(
                "INSERT INTO demo VALUES(1,?1,?2,?3,?4)",
                params![config.seed, config.epoch_ms, config.offset_s, config.scale],
            )?;
        }
        tx.commit()?;
        let store = Self {
            db,
            _owner: Some(lock),
            indexed: false,
        };
        store.init_addresses()?;
        store.init_invite_facts()?;
        store.init_people()?;
        store.init_body()?;
        store.init_arrivals()?;
        store.init_image_senders()?;
        store.init_blobs()?;
        store.init_labels()?;
        store.init_markup()?;
        store.init_draft_remote()?;
        store.init_google_clients()?;
        store.init_ms_registrations()?;
        store.init_later()?;
        store.init_problems()?;
        store.init_echo()?;
        store.init_mesh_store()?;
        store.init_identity_facts()?;
        store.init_profile_id()?;
        store.init_oauth()?;
        store.init_unsubscribed()?;
        store.init_senders()?;
        store.init_adaptive()?;
        store.init_screener()?;
        store.init_verdicts()?;
        store.init_followups()?;
        store.init_quiet()?;
        store.init_autopilot()?;
        store.init_files()?;
        store.init_repairs()?;
        store.init_wishlist()?;
        store.init_triage()?;
        stamp(&store.db)?;
        Ok(store)
    }
    pub fn open(dir: &Path, write: bool) -> Result<Self> {
        if !inbox_platform::long_path(&dir.join("inbox.sqlite")).is_file() {
            return Err(Error::Invalid("profile not initialized"));
        }
        let lock = if write { Some(owner(dir)?) } else { None };
        Self::open_with(dir, write, lock, None)
    }
    /// `read` sees the mailbox as it is now, whatever comes meanwhile: what it finds out of a mail stays true of
    /// what it reads of it. For a store opened to read.
    pub fn as_it_is<T>(&self, read: impl FnOnce(&Self) -> T) -> Result<T> {
        let now = self.db.unchecked_transaction()?;
        let found = read(self);
        now.finish()?;
        Ok(found)
    }
    /// Damage met while running: close this writer's connection, repair the file under the
    /// owner lock it keeps holding (every reader must have closed its connection), and open it
    /// again, the report recorded for last_repair as at a start. A repair that fails leaves the
    /// repair-failed marker and this store closed (every call then fails).
    pub fn repair_in_place(&mut self, dir: &Path) -> Result<salvage::Repair> {
        let lock = self._owner.take().ok_or(Error::Invalid("not the writer"))?;
        let old = std::mem::replace(&mut self.db, Connection::open_in_memory()?);
        let _closed = old.close(); // the connection being replaced is dropped either way
        let report = match salvage::repair(dir) {
            Ok(r) => r,
            Err(e) => {
                salvage::mark_failed(dir, &e);
                return Err(Error::Invalid("profileUnrepairable"));
            }
        };
        *self = Self::open_with(dir, true, Some(lock), Some(report.clone()))?;
        Ok(report)
    }
    fn open_with(dir: &Path, write: bool, lock: Option<File>, mut repaired: Option<salvage::Repair>) -> Result<Self> {
        let path = inbox_platform::long_path(&dir.join("inbox.sqlite"));
        // After an unclean stop (or corruption seen while running): SQLite's quick check, and a
        // repair when it fails (salvage::repair), reported once by last_repair.
        if write && repaired.is_none() && salvage::check_due(dir) {
            let ok = salvage::quick_ok(&Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?);
            if ok {
                // This was the same whole-file check the engine schedules daily after Ready.
                let _stamped = fs::write(dir.join(salvage::LAST_CHECK), b"");
                // Best effort: a file left behind is harmless and swept later.
                let _gone = fs::remove_file(dir.join(salvage::CHECK_MARKER));
            } else {
                // Any failure to repair is the same to the person: this profile can't be opened
                // as it is. Said by a marker (salvage::FAILED_MARKER) beside the check marker.
                repaired = Some(match salvage::repair(dir) {
                    Ok(r) => r,
                    Err(e) => {
                        salvage::mark_failed(dir, &e);
                        return Err(Error::Invalid("profileUnrepairable"));
                    }
                });
            }
        }
        if write {
            // Best effort: a file left behind is harmless and swept later.
            let _gone = fs::remove_file(dir.join(salvage::FAILED_MARKER));
        }
        let mut db = Connection::open_with_flags(
            path,
            if write {
                OpenFlags::SQLITE_OPEN_READ_WRITE
            } else {
                OpenFlags::SQLITE_OPEN_READ_ONLY
            },
        )?;
        if !write {
            // The list and reader alternate on this connection. Keep their base
            // statements plus a few page-size and facet variants resident.
            db.set_prepared_statement_cache_capacity(96);
        }
        db.busy_timeout(Duration::from_secs(2))?;
        db.pragma_update(None, "foreign_keys", true)?;
        if write {
            db.pragma_update(None, "synchronous", "FULL")?;
            // Truncate the write-ahead log to 4 MiB after each checkpoint instead of keeping its
            // high-water size.
            db.pragma_update(None, "journal_size_limit", 4 * 1024 * 1024)?;
        }
        let version = db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0))?;
        if version == 1 && write {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("imap-schema.sql"))?;
            tx.commit()?;
        }
        if write && matches!(version,1|2) && !db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('entries') WHERE name='size_estimate')",[],|r|r.get::<_,bool>(0))?{db.execute_batch("ALTER TABLE entries ADD COLUMN size_estimate INTEGER")?;}
        if version > SCHEMA && !readable(version, min_reader(&db)?) {
            return Err(Error::Invalid("profile from a newer version"));
        }
        if !readable(version, min_reader(&db)?) {
            return Err(Error::Invalid("unsupported profile schema"));
        }
        if write {
            stamp(&db)?;
        }
        let store = Self {
            db,
            _owner: lock,
            indexed: false,
        };
        if write {
            store.init_addresses()?;
            store.init_invite_facts()?;
            store.init_people()?;
            store.init_body()?;
            store.init_arrivals()?;
            store.init_image_senders()?;
            store.init_blobs()?;
            store.init_labels()?;
        store.init_markup()?;
        store.init_draft_remote()?;
        store.init_google_clients()?;
        store.init_ms_registrations()?;
            store.init_later()?;
            store.init_problems()?;
            store.init_echo()?;
            store.init_mesh_store()?;
            store.init_identity_facts()?;
            store.init_profile_id()?;
            store.init_oauth()?;
            store.init_unsubscribed()?;
            store.init_senders()?;
            store.init_adaptive()?;
            store.init_screener()?;
            store.init_verdicts()?;
            store.init_followups()?;
            store.init_quiet()?;
            store.init_autopilot()?;
            store.init_wishlist()?;
            store.init_files()?;
            store.init_repairs()?;
            store.init_triage()?;
            if let Some(r) = repaired {
                store.db.execute("INSERT OR REPLACE INTO profile_repair(at_ms,report) VALUES(?1,?2)", rusqlite::params![r.at_ms, serde_json::to_string(&r).map_err(|_| Error::Invalid("repair report"))?])?;
            }
        }
        Ok(store)
    }
    fn init_repairs(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS profile_repair(at_ms INTEGER PRIMARY KEY,report TEXT NOT NULL,seen INTEGER NOT NULL DEFAULT 0)")?;
        Ok(())
    }
    /// The last repair of this profile's database not yet acknowledged (DismissRepair).
    pub fn last_repair(&self) -> Result<Option<salvage::Repair>> {
        let has: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='profile_repair')", [], |r| r.get(0))?;
        if !has {
            return Ok(None);
        }
        let r: Option<String> = self.db.query_row("SELECT report FROM profile_repair WHERE seen=0 ORDER BY at_ms DESC LIMIT 1", [], |r| r.get(0)).optional()?;
        Ok(r.and_then(|r| serde_json::from_str(&r).ok()))
    }
    pub fn repair_seen(&self) -> Result<()> {
        self.db.execute("UPDATE profile_repair SET seen=1", [])?;
        Ok(())
    }
    /// The shape check (debug builds, once every table is made): TABLES matches what SCHEMA
    /// recorded, and every table in this build's profile is one TABLES classifies. A profile a
    /// newer build wrote may hold tables this one doesn't know: those are left alone.
    pub fn check_shape(&self) -> std::result::Result<(), String> {
        let recorded = SHAPES.iter().find(|(v, _)| *v == SCHEMA).map(|(_, f)| *f);
        let now = shape_fingerprint();
        if recorded != Some(now) {
            return Err(format!("the table set changed but SCHEMA is still {SCHEMA}: raise SCHEMA, add its oldest reader to MIN_READERS, and record ({}, {now:#x}) in SHAPES", SCHEMA + i32::from(recorded.is_some())));
        }
        let v = self.db.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0)).map_err(|e| e.to_string())?;
        if v > SCHEMA {
            return Ok(());
        }
        let live: Vec<String> = self.db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'").and_then(|mut s| s.query_map([], |r| r.get(0))?.collect()).map_err(|e| e.to_string())?;
        let unknown: Vec<&String> = live.iter().filter(|n| table_kind(n).is_none() && n.as_str() != "mail_fts").collect();
        if !unknown.is_empty() {
            return Err(format!("tables not in inbox_store::TABLES (classify them, raise SCHEMA): {unknown:?}"));
        }
        Ok(())
    }
    /// Copy the write-ahead log into the database and truncate it to zero bytes. Called by the
    /// writer on orderly shutdown once every reader has closed.
    pub fn checkpoint(&self) -> Result<()> {
        let _busy: (i64, i64, i64) = self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(())
    }
    pub fn demo(&self) -> Result<Demo> {
        Ok(self.db.query_row(
            "SELECT seed,epoch_ms,offset_s,scale FROM demo WHERE singleton=1",
            [],
            |r| {
                Ok(Demo {
                    seed: r.get(0)?,
                    epoch_ms: r.get(1)?,
                    offset_s: r.get(2)?,
                    scale: r.get(3)?,
                })
            },
        )?)
    }
    pub fn register(&mut self, d: &s::Discovery) -> Result<()> {
        let tx = self.db.transaction()?;
        // Label colours as the provider has them now (Gmail): replaced whole, only when they differ
        // (each write is a change of the account's catalog for the other servers).
        tx.execute_batch("CREATE TABLE IF NOT EXISTS label_color(a TEXT NOT NULL,id TEXT NOT NULL,bg TEXT NOT NULL,fg TEXT NOT NULL,PRIMARY KEY(a,id)) WITHOUT ROWID")?;
        let want: std::collections::BTreeMap<&str, (&str, &str)> = d.label_colors.iter().map(|(id, bg, fg)| (id.as_str(), (bg.as_str(), fg.as_str()))).collect();
        let have: Vec<(String, String, String)> = tx.prepare("SELECT id,bg,fg FROM label_color WHERE a=?1 ORDER BY id")?.query_map([&d.account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        if have.len() != want.len() || !have.iter().zip(&want).all(|((i, b, f), (wi, (wb, wf)))| i == wi && b == wb && f == wf) {
            tx.execute("DELETE FROM label_color WHERE a=?1", [&d.account])?;
            for (id, (bg, fg)) in &want {
                tx.execute("INSERT INTO label_color VALUES(?1,?2,?3,?4)", params![d.account, id, bg, fg])?;
            }
        }
        let filing = match d.filing {
            s::Filing::Labels => "labels",
            s::Filing::Folders => "folders",
            s::Filing::None => "none",
        };
        let mut updated=tx.execute(
            "INSERT INTO accounts VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT(id) DO UPDATE SET name=CASE WHEN accounts.kind IN ('imap','google') THEN accounts.name ELSE excluded.name END,archivable=excluded.archivable WHERE accounts.archivable!=excluded.archivable OR (accounts.kind NOT IN ('imap','google') AND accounts.name!=excluded.name)",
            params![
                d.account,
                d.name,
                d.source_kind,
                d.identity.name,
                d.identity.endpoint,
                d.mark_hue,
                filing,
                matches!(
                    d.support(s::Feature::Archive),
                    s::Support::Native | s::Support::LocalOnly
                )
            ],
        )?;
        updated += register_collections(&tx, d)?;
        if d.source_kind == "google" {
            updated += google::catalog_labels(&tx, d)?;
        }
        if self.indexed {
            Self::publish(&tx, updated != 0)?;
        }
        tx.commit()?;
        Ok(())
    }
    /// An IMAP account's folders that have been read to their end, whose counts can be held against
    /// the server's.
    pub fn read_folders(&self, a: &str) -> Result<Vec<String>> {
        Ok(self.db.prepare("SELECT p.stream FROM checkpoints p JOIN collections b ON b.a=p.a AND b.id=p.stream WHERE p.a=?1 AND p.checkpoint IS NOT NULL AND p.continuation IS NULL ORDER BY p.stream")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The next round reads every mark of this folder, not only what the server says has changed
    /// (its checkpoint, "generation:high:modseq", without the modseq). False: it does so anyway, or
    /// a round there isn't over.
    pub fn read_marks_again(&self, a: &str, stream: &str) -> Result<bool> {
        let p = self.progress(a, stream)?;
        let Some(checkpoint) = p.checkpoint.filter(|_| p.continuation.is_none()) else { return Ok(false) };
        let mut parts = checkpoint.split(':');
        let (Some(generation), Some(high), Some(_), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Ok(false) };
        Ok(self.db.execute("UPDATE checkpoints SET checkpoint=?3 WHERE a=?1 AND stream=?2 AND checkpoint=?4 AND continuation IS NULL", params![a, stream, format!("{generation}:{high}"), checkpoint])? == 1)
    }
    pub fn progress(&self, a: &str, stream: &str) -> Result<s::Progress> {
        Ok(self
            .db
            .query_row(
                "SELECT checkpoint,continuation FROM checkpoints WHERE a=?1 AND stream=?2",
                [a, stream],
                |r| {
                    Ok(s::Progress {
                        checkpoint: r.get(0)?,
                        continuation: r.get(1)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }
    pub fn ingest(&mut self, a: &str, stream: &str, page: s::ChangePage) -> Result<bool> {
        Ok(self.ingest_page(a, stream, page)?.0)
    }
    /// ingest, with the messages whose labels it really changed (Change::Labels that say what
    /// was already so here are not among them).
    pub fn ingest_page(&mut self, a: &str, stream: &str, page: s::ChangePage) -> Result<(bool, Vec<String>)> {
        let tx = self.db.transaction()?;
        let moved = Self::apply_changes(&tx, a, page.changes)?;
        let done = match page.end {
            s::PageEnd::More(p) => {
                tx.execute("INSERT INTO checkpoints(a,stream,continuation) VALUES(?1,?2,?3) ON CONFLICT(a,stream) DO UPDATE SET continuation=excluded.continuation WHERE continuation IS NOT excluded.continuation",[a,stream,&p])?;
                false
            }
            s::PageEnd::Window(cursor) => {
                let receipt = format!("partial:{cursor}");
                tx.execute("INSERT INTO checkpoints VALUES(?1,?2,?3,?4) ON CONFLICT(a,stream) DO UPDATE SET checkpoint=excluded.checkpoint,continuation=excluded.continuation", params![a,stream,receipt,cursor])?;
                false
            }
            s::PageEnd::Deferred(_) => {
                tx.execute(
                    "INSERT INTO checkpoints(a,stream,continuation) VALUES(?1,?2,'retry') ON CONFLICT(a,stream) DO UPDATE SET continuation=coalesce(continuation,'retry')",
                    params![a, stream],
                )?;
                false
            }
            s::PageEnd::Complete(p) => {
                // The same place again (a look that found nothing): not written, so not a change.
                tx.execute("INSERT INTO checkpoints VALUES(?1,?2,?3,NULL) ON CONFLICT(a,stream) DO UPDATE SET checkpoint=excluded.checkpoint,continuation=NULL WHERE checkpoint IS NOT excluded.checkpoint OR continuation IS NOT NULL",[a,stream,&p])?;
                if stream == "gmail-history-v1" {
                    echo::settle(&tx, a, p.parse().ok())?;
                }
                true
            }
        };
        if self.indexed {
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok((done, moved))
    }
    pub fn ingest_target(&mut self, a: &str, changes: Vec<s::Change>) -> Result<()> {
        let tx = self.db.transaction()?;
        Self::apply_changes(&tx, a, changes)?;
        if self.indexed {
            Self::publish(&tx, true)?;
        }
        tx.commit()?;
        Ok(())
    }
    /// The messages whose labels Change::Labels changed.
    fn apply_changes(tx: &Transaction<'_>, a: &str, changes: Vec<s::Change>) -> Result<Vec<String>> {
        let mut moved = vec![];
        // The server's mark comes with the headers, after the message.
        let drafts: std::collections::BTreeSet<String> = changes.iter().filter_map(|c| if let s::Change::MailHeaders { entry, headers } = c { headers.signals.draft.then(|| entry.clone()) } else { None }).collect();
        let mut changes = changes.into_iter().peekable();
        while let Some(change) = changes.next() {
            match change {
                s::Change::Conversation(c) => {
                    // As its message's draft saves it (the message follows): a draft makes its
                    // conversation when it is the first of it, and else leaves its subject, date
                    // and place alone. (A conversation that was a draft alone takes its first
                    // message's, whatever its date.)
                    let boxes = match changes.peek() {
                        Some(s::Change::Entry(e)) => e.collections.as_slice(),
                        Some(s::Change::Placements { collections, .. }) => collections.as_slice(),
                        _ => &[],
                    };
                    let mut draft = false;
                    let (mut away, mut inbox, mut sent) = (false, false, false);
                    for b in boxes {
                        let role: Option<String> = tx.prepare_cached(&format!("SELECT {} FROM collections b WHERE a=?1 AND id=?2", projection::role_of(tx, "b")?))?.query_row([a, b], |r| r.get(0)).optional()?;
                        match role.as_deref() {
                            Some("drafts") => draft = true,
                            Some("trash" | "junk") => away = true,
                            Some("inbox") => inbox = true,
                            Some("sent") => sent = true,
                            _ => {}
                        }
                    }
                    // Nor does one the server marks as a draft elsewhere, or that was put away, name a
                    // conversation that has mail: it may be the person's own, never sent (`projection::unsent`).
                    let marked = match changes.peek() {
                        Some(s::Change::Entry(e)) if drafts.contains(&e.key) => match e.author.endpoint.as_deref().map(str::trim) {
                            Some(from) if inbox && !from.is_empty() => people::own(tx, a, from)?,
                            _ => !sent,
                        },
                        _ => false,
                    };
                    let unnamed = (marked || away) && tx.query_row(&format!("SELECT {}", projection::mail_is_here(tx, "?1", "?2")?), [a, &c.key], |r| r.get::<_, bool>(0))?;
                    let newest: Option<i64> = tx.query_row(&format!("SELECT max(date_ms) FROM entries e WHERE a=?1 AND conversation=?2 AND NOT {}", projection::draft("e")), [a, &c.key], |r| r.get(0))?;
                    if draft && newest.is_some() {
                        continue;
                    }
                    tx.execute("INSERT INTO conversations VALUES(?1,?2,?3,?4,?5,?6)
                    ON CONFLICT(a,id) DO UPDATE SET title=CASE WHEN ?8 THEN conversations.title ELSE excluded.title END,last_ms=excluded.last_ms,category=excluded.category,team=excluded.team WHERE ?7 OR excluded.last_ms>=conversations.last_ms OR ((SELECT kind FROM accounts WHERE id=excluded.a)!='google' AND substr(excluded.id,length(excluded.a)+1,5)!=':gmt:')",
                    params![a,c.key,c.title,c.last_ms,c.category,c.team,!draft && newest.is_none(),unnamed])?;
                }
                s::Change::Collection(c) => {
                    tx.execute(
                        "INSERT INTO collections VALUES(?1,?2,?3,?4) ON CONFLICT(a,id) DO NOTHING",
                        params![a, c.key, c.name, role_code(c.role)],
                    )?;
                }
                s::Change::ProviderCount { collection, total, unread, conversations } => {
                    // when the counts are what they were, at_ms stays: the row is the same count.
                    tx.execute("INSERT INTO provider_count VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(a,box) DO UPDATE SET total=excluded.total,unread=excluded.unread,conversations=excluded.conversations,at_ms=excluded.at_ms WHERE (total,unread,conversations) IS NOT (excluded.total,excluded.unread,excluded.conversations)", params![a, collection, total as i64, unread as i64, conversations, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)])?;
                }
                s::Change::SizeEstimate { entry, bytes } => {
                    tx.execute("UPDATE entries SET size_estimate=?3 WHERE a=?1 AND id=?2 AND size_estimate IS NULL",params![a,entry,bytes])?;
                }
                s::Change::MailHeaders { entry, headers } => {
                    submission::headers(tx, a, &entry, &headers)?;
                    submission::reconcile_copy(tx, a, &entry, &headers.mid)?;
                }
                s::Change::Entry(m) => insert_entry(tx, a, &m, drafts.contains(&m.key))?,
                s::Change::Placements {
                    entry,
                    collections,
                    unread,
                    starred,
                } => {
                    echo::place(tx, a, &entry, collections, unread, starred)?;
                }
                s::Change::Labels { entry, collections, unread, starred, read, at, events } => {
                    if echo::labels(tx, a, &entry, collections, unread, starred, read, at, &events)? {
                        moved.push(entry);
                    }
                }
                s::Change::Observed { entry, generation } => {
                    tx.execute("INSERT INTO google_seen VALUES(?1,?2,?3) ON CONFLICT(a,entry) DO UPDATE SET generation=excluded.generation",params![a,entry,generation])?;
                }
                s::Change::Flags {
                    entry,
                    unread,
                    starred,
                } => {
                    tx.execute(
                        "UPDATE entries SET unread=?3,starred=?4 WHERE a=?1 AND id=?2",
                        params![a, entry, unread, starred],
                    )?;
                }
                s::Change::ThreadLinks {
                    conversation,
                    related,
                } => imap::link(tx, a, &conversation, &related)?,
                s::Change::ImapLocation { location, entry, folder } => {
                    tx.execute("INSERT INTO imap_location VALUES(?1,?2,?3,?4) ON CONFLICT(a,location) DO UPDATE SET entry=excluded.entry WHERE entry!=excluded.entry",
                        params![a, location, entry, folder])?;
                    imap::fold_legacy_location(tx,a,&location,&entry)?;
                }
                s::Change::ForgetImapLocation(location) => {
                    tx.execute("DELETE FROM imap_location WHERE a=?1 AND location=?2", [a,&location])?;
                }
                s::Change::RemoveEntry(id) => {
                    let cid = tx
                        .query_row(
                            "SELECT conversation FROM entries WHERE a=?1 AND id=?2",
                            [a, &id],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()?;
                    tx.execute("DELETE FROM entries WHERE a=?1 AND id=?2", [a, &id])?;
                    if let Some(cid) = cid {
                        imap::refresh_group(tx, a, &cid)?;
                    }
                }
                s::Change::Problem { entry, reason } => {
                    tx.execute(problems::PROBLEM_TABLE, [])?;
                    tx.execute("INSERT INTO entry_problem(a,entry,reason) SELECT a,id,?3 FROM entries WHERE a=?1 AND id=?2 ON CONFLICT(a,entry) DO UPDATE SET reason=excluded.reason", params![a, entry, reason])?;
                    // Round 12: a message that couldn't be read is read again on a schedule.
                    let retry = reason.split_once(" at IMAP ").map_or_else(|| s::UNREADABLE.contains(&reason.as_str()), |(code, _)| {
                        s::UNREADABLE.contains(&code) || matches!(code, "unreadableStructure" | "unreadableHeader")
                    });
                    if retry {
                        tx.execute("UPDATE entry_problem SET next_ms=coalesce(next_ms,CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)+60000) WHERE a=?1 AND entry=?2", params![a, entry])?;
                    }
                }
                s::Change::Estimate { messages } => {
                    tx.execute("CREATE TABLE IF NOT EXISTS inventory_estimate(a TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,messages INTEGER NOT NULL)", [])?;
                    tx.execute("INSERT INTO inventory_estimate VALUES(?1,?2) ON CONFLICT(a) DO UPDATE SET messages=excluded.messages WHERE messages!=excluded.messages", params![a, messages as i64])?;
                }
                s::Change::RemoveConversation(id) => {
                    tx.execute("DELETE FROM conversations WHERE a=?1 AND id=?2", [a, &id])?;
                }
            }
        }
        Ok(moved)
    }
    /// Only attempt the newest 200 recent Inbox bodies, even on repeated syncs.
    pub fn warm_parts(&self, a: &str, since: i64) -> Result<Vec<(String, String)>> {
        let mut q=self.db.prepare("WITH recent AS (SELECT DISTINCT e.id,e.date_ms FROM entries e JOIN effective m ON (m.a,m.entry)=(e.a,e.id)
            JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE e.a=?1 AND b.role='inbox' AND e.date_ms>=?2 ORDER BY e.date_ms DESC,e.id LIMIT 200)
            SELECT p.entry,p.id FROM recent r JOIN parts p ON p.a=?1 AND p.entry=r.id WHERE p.original IS NULL AND p.filename IS NULL
            AND p.downloadable AND p.size<=8388608 ORDER BY r.date_ms DESC,r.id,p.id LIMIT 200")?;
        Ok(
            q.query_map(params![a, since], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?,
        )
    }
    pub fn cache_body(
        &mut self,
        a: &str,
        e: &str,
        id: &str,
        bytes: &[u8],
        text: Option<&str>,
    ) -> Result<bool> {
        Ok(self
            .cache_message_parts(
                a,
                e,
                None,
                vec![(id.into(), bytes.to_vec(), text.map(str::to_owned))],
                None,
                false,
            )?
            .is_some())
    }
}

/// `draft`: the server marks it as one, whatever folder it is in.
fn insert_entry(tx: &Transaction<'_>, a: &str, m: &s::Entry, draft: bool) -> Result<()> {
    // A seed replay must not replace accepted local filing or discard a hydrated body.
    let inserted=tx.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred,quote_by,quote_text,size_estimate)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12) ON CONFLICT(a,id) DO NOTHING",params![
        a,m.key,m.conversation,m.author.name,m.author.endpoint,m.date_ms,m.preview,m.unread,m.starred,
        m.quoted.as_ref().map(|q| &q.0),m.quoted.as_ref().map(|q| &q.1),m.size_estimate])?;
    if inserted == 0 {
        // Replace a previously unreadable Gmail header in place: deleting its entry
        // would also discard every other mailbox's UID binding and cached part.
        if !m.key.strip_prefix(a).is_some_and(|k| k.starts_with(":gm:"))
            || tx.execute("DELETE FROM entry_problem WHERE a=?1 AND entry=?2", [a,&m.key])? == 0 {
            return Ok(());
        }
        tx.execute("UPDATE entries SET author=?3,endpoint=?4,date_ms=?5,preview=?6,size_estimate=?7,quote_by=?8,quote_text=?9 WHERE a=?1 AND id=?2",
            params![a,m.key,m.author.name,m.author.endpoint,m.date_ms,m.preview,m.size_estimate,m.quoted.as_ref().map(|q| &q.0),m.quoted.as_ref().map(|q| &q.1)])?;
        for table in ["recipients","invites"] {
            tx.execute(&format!("DELETE FROM {table} WHERE a=?1 AND entry=?2"), [a,&m.key])?;
        }
    }
    for (role, actors) in [("to", &m.to), ("cc", &m.cc)] {
        for (i, actor) in actors.iter().enumerate() {
            tx.execute(
                "INSERT INTO recipients VALUES(?1,?2,?3,?4,?5,?6)",
                params![a, m.key, role, i, actor.name, actor.endpoint],
            )?;
        }
    }
    if let Some(i) = &m.invite {
        tx.execute(
            "INSERT INTO invites VALUES(?1,?2,?3,?4,?5,?6)",
            params![a, m.key, i.title, i.start_ms, i.end_ms, i.location],
        )?;
    }
    for p in &m.parts {
        tx.execute("INSERT INTO parts(a,entry,id,mime,filename,size,downloadable) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(a,entry,id) DO UPDATE SET mime=excluded.mime,filename=excluded.filename,size=excluded.size,downloadable=excluded.downloadable",params![a,m.key,p.key,p.media_type,p.filename,p.bytes,p.downloadable])?;
        body::descriptor(tx, a, &m.key, p)?;
        if p.size_estimated {
            tx.execute("INSERT OR IGNORE INTO part_size_estimate VALUES(?1,?2,?3)", params![a, m.key, p.key])?;
        }
    }
    for b in m.collections.iter().filter(|_| inserted != 0) {
        tx.execute(
            "INSERT INTO memberships VALUES(?1,?2,?3)",
            params![a, m.key, b],
        )?;
    }
    if inserted != 0 {
        arrivals::note(tx, a, &m.key, &m.conversation, m.date_ms)?;
    }
    people::observe(tx, a, m, draft)?;
    Ok(())
}

fn register_collections(tx: &Transaction<'_>, d: &s::Discovery) -> Result<usize> {
    let mut updated = 0;
    let assigned = roles::assigned(tx, &d.account)?;
    for b in &d.collections {
        // As the person's (or a suggestion's) assignments have it, so that a server which names a
        // folder otherwise changes nothing each time it is listed.
        let role = match assigned.iter().find(|(_, id)| *id == b.key) {
            Some((role, _)) if b.role != s::Role::Inbox => role.as_str(),
            _ if assigned.iter().any(|(role, _)| role == role_code(b.role)) => "custom",
            _ => role_code(b.role),
        };
        updated+=tx.execute("INSERT INTO collections VALUES(?1,?2,?3,?4) ON CONFLICT(a,id) DO UPDATE SET name=excluded.name,role=excluded.role WHERE collections.name!=excluded.name OR collections.role!=excluded.role",
                params![d.account,b.key,b.name,role])?;
    }
    roles::apply(tx, &d.account)?;

    Ok(updated)
}

fn role_code(value: s::Role) -> &'static str {
    match value {
        s::Role::Inbox => "inbox",
        s::Role::Archive => "archive",
        s::Role::All => "all",
        s::Role::Trash => "trash",
        s::Role::Drafts => "drafts",
        s::Role::Flagged => "flagged",
        s::Role::Junk => "junk",
        s::Role::Sent => "sent",
        s::Role::Important => "important",
        s::Role::Unread => "unread",
        s::Role::Category => "category",
        s::Role::System => "system",
        s::Role::Custom => "custom",
    }
}

#[cfg(test)]
mod deferred_checkpoint_tests {
    use super::*;

    #[test]
    fn deferred_page_preserves_checkpoint() {
        let dir = std::env::temp_dir().join(format!("inbox-deferred-cp-{}", inbox_mail::new_id()));
        let mut st = Store::create(&dir, None, true).expect("create store");
        st.register(&s::Discovery {
            account: "acct1".into(),
            name: "iCloud".into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Owner".into(), endpoint: Some("owner@icloud.test".into()) },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![],
            stream: "acct1:box:SU5CT1g".into(),
            collections: vec![
                s::Collection { key: "acct1:box:SU5CT1g".into(), name: "INBOX".into(), role: s::Role::Inbox },
                s::Collection { key: "acct1:box:UmVjZWlwdHM".into(), name: "Receipts".into(), role: s::Role::Custom },
            ],
            label_colors: vec![],
        })
        .expect("register");

        let stream = "acct1:box:UmVjZWlwdHM";
        st.ingest("acct1", stream, s::ChangePage { changes: vec![], end: s::PageEnd::Complete("7:1:2".into()) })
            .expect("complete");
        let before = st.progress("acct1", stream).expect("progress before");
        assert_eq!(before.checkpoint.as_deref(), Some("7:1:2"));
        assert_eq!(before.continuation, None);

        let err = s::ProviderFailure::local(s::FailureKind::Refused, "serverRefused");
        st.ingest("acct1", stream, s::ChangePage { changes: vec![], end: s::PageEnd::Deferred(err) })
            .expect("deferred");
        let after = st.progress("acct1", stream).expect("progress after");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(after.checkpoint.as_deref(), Some("7:1:2"), "Deferred must not overwrite the folder checkpoint");
        assert_eq!(after.continuation.as_deref(), Some("retry"));
    }
}
