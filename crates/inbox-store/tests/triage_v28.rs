#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Wave B6: Exhaustive SQLite integration test suite for Aplos Store v28
//! (`SCHEMA = 28`, CAS fencing, precedence order, Home & bucket projections,
//! override survival across delete/merge, learning thresholds, daily token cap,
//! chat persistence, and `triage_fts` FTS5 retrieval).

use inbox_api::triage::*;
use inbox_api::{Key, LocalClock, SenderChoiceKind};
use inbox_source as s;
use inbox_store::triage::{LEARNING_OFFER_AT, SenderRule, TriageCommit, TriageRecord, usage_day};
use inbox_store::{
    MIN_READER, MIN_READERS, SCHEMA, SHAPES, Store, TableKind, readable, schema_info,
    schema_report, shape_fingerprint, table_kind,
};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static PROFILE_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempProfile(PathBuf);

impl TempProfile {
    fn new(label: &str) -> Self {
        let seq = PROFILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self(std::env::temp_dir().join(format!(
            "inbox-triage-v28-{label}-{}-{seq}-{stamp}",
            std::process::id()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("inbox.sqlite")
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn now_ms() -> i64 {
    LocalClock::now().now_ms
}

/// Create a fresh v28 store, run all public initializers, reopen once so
/// `init_wishlist()` also runs, enable projection, and register one account.
fn open_test_store(label: &str) -> (TempProfile, Store) {
    let dir = TempProfile::new(label);
    {
        let mut st = Store::create(dir.path(), None, true).expect("create v28 store");
        st.init_credentials().expect("init_credentials");
        st.init_google().expect("init_google");
        st.init_outbox().expect("init_outbox");
        st.init_submissions().expect("init_submissions");
        st.init_attachments().expect("init_attachments");
        st.init_search().expect("init_search");
        st.enable_projection(0).expect("enable_projection");
    }
    let mut st = Store::open(dir.path(), true).expect("reopen v28 store");
    st.enable_projection(0).expect("re-enable projection");
    let discovery = s::Discovery {
        account: "acct1".into(),
        name: "Personal".into(),
        source_kind: "synthetic".into(),
        identity: s::Actor {
            name: "Test Owner".into(),
            endpoint: Some("owner@example.test".into()),
        },
        mark_hue: 0.5,
        filing: s::Filing::Labels,
        capabilities: vec![(s::Feature::Archive, s::Support::Native)],
        stream: "main".into(),
        collections: vec![
            s::Collection { key: "acct1:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox },
            s::Collection { key: "acct1:all".into(), name: "All Mail".into(), role: s::Role::All },
            s::Collection { key: "acct1:drafts".into(), name: "Drafts".into(), role: s::Role::Drafts },
        ],
        label_colors: vec![],
    };
    st.register(&discovery).expect("register account");
    (dir, st)
}

#[allow(clippy::too_many_arguments)]
fn ingest_mail_at(
    st: &mut Store,
    conv: &str,
    entry: &str,
    from_local: &str,
    category: &str,
    inbox: bool,
    unread: bool,
    at_ms: i64,
) {
    let collections = if inbox {
        vec!["acct1:inbox".into(), "acct1:all".into()]
    } else {
        vec!["acct1:all".into()]
    };
    let page = s::ChangePage {
        changes: vec![
            s::Change::Conversation(s::Conversation {
                key: conv.into(),
                title: format!("Subject {conv}"),
                last_ms: at_ms,
                category: category.into(),
                team: false,
            }),
            s::Change::Entry(s::Entry {
                size_estimate: None,
                key: entry.into(),
                conversation: conv.into(),
                author: s::Actor {
                    name: from_local.into(),
                    endpoint: Some(format!("{from_local}@example.com")),
                },
                to: vec![],
                cc: vec![],
                date_ms: at_ms,
                preview: format!("Preview for {entry}"),
                unread,
                starred: false,
                collections,
                parts: vec![],
                quoted: None,
                invite: None,
            }),
        ],
        end: s::PageEnd::Complete("1".into()),
    };
    st.ingest("acct1", "main", page).expect("ingest mail");
}

fn ingest_mail(st: &mut Store, conv: &str, entry: &str, from_local: &str, category: &str, inbox: bool) {
    ingest_mail_at(st, conv, entry, from_local, category, inbox, true, now_ms() - 60_000);
}

fn aplos_slots(dir: &TempProfile, conv: &str) -> Vec<(String, String)> {
    let conn = Connection::open_with_flags(dir.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open ro conn");
    let mut stmt = conn
        .prepare(
            "SELECT scope, kind FROM scope_slot \
             WHERE a = 'acct1' AND id = ?1 AND (scope = '@home' OR scope LIKE '@bucket:%') \
             ORDER BY scope, kind",
        )
        .expect("prepare");
    stmt.query_map([conv], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("query")
        .collect::<rusqlite::Result<_>>()
        .expect("collect")
}

fn make_record(conv: &str, job: AplosJob) -> TriageRecord {
    TriageRecord {
        account: "acct1".into(),
        conversation: conv.into(),
        job,
        bucket: job.default_bucket(),
        section: job.default_section(),
        treatment: job.default_treatment(),
        state: TriageState::Ready,
        decided_by: DecidedBy::Decisions,
        confidence: 0.91,
        sure: true,
        short_summary: Some(format!("Triage summary for {conv}")),
        why: Some("Model decision".into()),
        model: Some("gemini-2.5-flash".into()),
        prompt_version: 1,
        ..TriageRecord::default()
    }
}

// -----------------------------------------------------------------------------
// 1. Schema v28 creation, SHAPES FNV-1a integrity, TableKind & S0 DDL locks
// -----------------------------------------------------------------------------

#[test]
fn schema_v28_integrity_shapes_table_kinds_and_ddl_locks() {
    assert_eq!(SCHEMA, 31);
    assert_eq!(MIN_READER, 24);
    assert!(MIN_READERS.contains(&(28, 24)));
    assert!(MIN_READERS.contains(&(29, 24)));
    assert!(MIN_READERS.contains(&(30, 24)));
    assert!(MIN_READERS.contains(&(31, 24)));
    assert_eq!(shape_fingerprint(), 0x3387_508d_bca2_e98a);
    assert!(SHAPES.contains(&(28, 0xe1b6_51a5_b498_493e)));
    assert!(SHAPES.contains(&(29, 0xe1b6_51a5_b498_493e)));
    assert!(SHAPES.contains(&(30, 0xda0f_6043_392b_bca8)));
    assert!(readable(30, Some(24)));
    assert!(readable(29, Some(24)));
    assert!(readable(28, Some(24)));
    assert!(readable(27, Some(24)));
    assert!(readable(24, Some(24)));
    assert!(readable(31, Some(24)));
    assert!(!readable(32, Some(32)));

    let (dir, st) = open_test_store("schema-v31");
    st.check_shape().expect("v31 shape check must pass");

    // Verify schema_info and schema_report classify every live table.
    assert_eq!(schema_info(dir.path()).unwrap(), Some((31, Some(24))));
    let (v, min, tables) = schema_report(dir.path()).unwrap().expect("report");
    assert_eq!(v, 31);
    assert_eq!(min, Some(24));
    let unclassified: Vec<&str> = tables
        .iter()
        .filter(|(_, kind, _)| kind.is_none())
        .map(|(name, _, _)| name.as_str())
        .collect();
    assert!(unclassified.is_empty(), "every v28 table must be classified: {unclassified:?}");

    // S0 M5: Verify exact TableKind classifications for all v28 Aplos tables.
    for precious in [
        "thread_triage",
        "thread_triage_history",
        "triage_overrides",
        "triage_sender_rules",
        "triage_learning",
        "triage_usage",
        "ai_provider_config",
        "ai_chat_sessions",
        "ai_chat_messages",
    ] {
        assert_eq!(table_kind(precious), Some(TableKind::Precious), "{precious} must be Precious");
    }
    for state in ["triage_queue", "ai_thread_held"] {
        assert_eq!(table_kind(state), Some(TableKind::State), "{state} must be State");
    }
    for derived in [
        "triage_fts",
        "triage_fts_data",
        "triage_fts_idx",
        "triage_fts_docsize",
        "triage_fts_config",
    ] {
        assert_eq!(table_kind(derived), Some(TableKind::Derived), "{derived} must be Derived");
    }

    // Inspect raw SQLite metadata directly.
    let conn = Connection::open_with_flags(dir.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();

    // S0 M7: mail_fts stays at v4 untouched; triage_fts is separate & contentless.
    let search_v: i64 = conn.query_row("SELECT v FROM search_index", [], |r| r.get(0)).unwrap();
    assert_eq!(search_v, 4, "mail_fts search_index must remain v4 untouched");

    let mail_fts_sql: String = conn
        .query_row("SELECT sql FROM sqlite_master WHERE name='mail_fts'", [], |r| r.get(0))
        .unwrap();
    assert!(mail_fts_sql.contains("fts5") && mail_fts_sql.contains("content=''"));

    let triage_fts_sql: String = conn
        .query_row("SELECT sql FROM sqlite_master WHERE name='triage_fts'", [], |r| r.get(0))
        .unwrap();
    assert!(triage_fts_sql.contains("fts5"));
    assert!(triage_fts_sql.contains("content=''"));
    assert!(triage_fts_sql.contains("contentless_delete=1"));

    // S0 M6: No triage table may declare a foreign key to `conversations` (ON DELETE CASCADE protection).
    let triage_tables = [
        "thread_triage",
        "thread_triage_history",
        "triage_overrides",
        "triage_sender_rules",
        "triage_learning",
        "triage_usage",
        "ai_provider_config",
        "ai_chat_sessions",
        "ai_chat_messages",
        "triage_queue",
        "ai_thread_held",
    ];
    for tbl in triage_tables {
        let mut fk = conn.prepare(&format!("PRAGMA foreign_key_list('{tbl}')")).unwrap();
        let targets: Vec<String> = fk
            .query_map([], |r| r.get::<_, String>(2))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            !targets.iter().any(|t| t == "conversations"),
            "table {tbl} must NOT have FK to conversations (found {targets:?})"
        );

        // No generated columns (hidden IN (2, 3)) because salvage copies via SELECT *.
        let mut xinfo = conn.prepare(&format!("PRAGMA table_xinfo('{tbl}')")).unwrap();
        let generated: Vec<String> = xinfo
            .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, i64>(6)?)))
            .unwrap()
            .filter_map(|res| {
                let (col, hidden) = res.ok()?;
                (hidden == 2 || hidden == 3).then_some(col)
            })
            .collect();
        assert!(generated.is_empty(), "table {tbl} must have no generated columns: {generated:?}");

        // S1 M4: No enum CHECK constraints on Precious tables.
        let sql: String = conn
            .query_row("SELECT sql FROM sqlite_master WHERE type='table' AND name=?1", [tbl], |r| r.get(0))
            .unwrap();
        assert!(
            !sql.to_ascii_uppercase().contains("CHECK"),
            "table {tbl} must not have enum CHECK constraints: {sql}"
        );
    }
}

// -----------------------------------------------------------------------------
// 2. put_thread_triage CAS fencing, content_hash invariants, history & stale
// -----------------------------------------------------------------------------

#[test]
fn put_thread_triage_cas_fencing_content_hash_and_history_pruning() {
    let (dir, mut st) = open_test_store("cas-fence");
    let t = now_ms();
    ingest_mail_at(&mut st, "c1", "e1", "alice", "People", true, true, t - 120_000);

    // content_hash() excludes seen_upto and decided_from_entry (S1 C1: reading is free).
    let mut r = make_record("c1", AplosJob::Ask);
    r.decided_from_entry = Some("e1".into());
    let base_hash = r.content_hash();

    let mut r_read = r.clone();
    r_read.seen_upto = Some("e1".into());
    r_read.decided_from_entry = Some("e-other".into());
    assert_eq!(r_read.content_hash(), base_hash, "seen_upto and decided_from_entry must not affect content_hash");

    // Changing any decision field changes content_hash.
    let mut r_diff_summary = r.clone();
    r_diff_summary.short_summary = Some("Different summary".into());
    assert_ne!(r_diff_summary.content_hash(), base_hash);

    let mut r_diff_job = r.clone();
    r_diff_job.job = AplosJob::Update;
    assert_ne!(r_diff_job.content_hash(), base_hash);

    // Initial triage_rev is 0; newest entry fence is e1.
    assert_eq!(st.triage_rev().unwrap(), 0);
    assert_eq!(st.triage_input_entry("acct1", "c1").unwrap().as_deref(), Some("e1"));

    // Wrong expect_rev on missing row (expects 1 instead of 0) -> Stale.
    assert_eq!(st.put_thread_triage(&r, Some(1), t).unwrap(), TriageCommit::Stale);
    assert!(st.triage_record("acct1", "c1").unwrap().is_none());

    // Correct expect_rev = Some(0) -> Written { rev: 1 }.
    let rev1 = match st.put_thread_triage(&r, Some(0), t).unwrap() {
        TriageCommit::Written { rev } => rev,
        other => panic!("expected Written, got {other:?}"),
    };
    assert_eq!(rev1, 1);
    assert_eq!(st.triage_rev().unwrap(), 1);

    // Advancing seen_upto with identical decision -> Unchanged { rev: 1 }, no rev bump, seen_upto saved.
    r.seen_upto = Some("e1".into());
    assert_eq!(st.put_thread_triage(&r, Some(rev1), t + 100).unwrap(), TriageCommit::Unchanged { rev: rev1 });
    assert_eq!(st.triage_rev().unwrap(), rev1);
    let (stored, stored_rev) = st.triage_record("acct1", "c1").unwrap().expect("stored record");
    assert_eq!(stored_rev, rev1);
    assert_eq!(stored.seen_upto.as_deref(), Some("e1"));

    // Stale expect_rev -> Stale; row untouched.
    let mut r_v2 = r.clone();
    r_v2.short_summary = Some("Updated summary".into());
    assert_eq!(st.put_thread_triage(&r_v2, Some(0), t + 200).unwrap(), TriageCommit::Stale);
    assert_eq!(st.put_thread_triage(&r_v2, Some(rev1 + 9), t + 200).unwrap(), TriageCommit::Stale);
    assert_eq!(
        st.triage_record("acct1", "c1").unwrap().unwrap().0.short_summary.as_deref(),
        Some("Triage summary for c1")
    );

    // S0 R1: New mail arrives (e2) while worker still holds decided_from_entry = e1 -> Stale even with matching expect_rev!
    ingest_mail_at(&mut st, "c1", "e2", "alice", "People", true, true, t - 30_000);
    assert_eq!(st.triage_input_entry("acct1", "c1").unwrap().as_deref(), Some("e2"));
    assert_eq!(st.put_thread_triage(&r_v2, Some(rev1), t + 300).unwrap(), TriageCommit::Stale);

    // A draft entry newer than e2 does NOT change triage_input_entry (drafts are ignored).
    let draft_page = s::ChangePage {
        changes: vec![s::Change::Entry(s::Entry {
            size_estimate: None,
            key: "e-draft".into(),
            conversation: "c1".into(),
            author: s::Actor { name: "Owner".into(), endpoint: Some("owner@example.test".into()) },
            to: vec![],
            cc: vec![],
            date_ms: t - 5_000,
            preview: "Draft reply".into(),
            unread: false,
            starred: false,
            collections: vec!["acct1:drafts".into()],
            parts: vec![],
            quoted: None,
            invite: None,
        })],
        end: s::PageEnd::Complete("2".into()),
    };
    st.ingest("acct1", "main", draft_page).unwrap();
    assert_eq!(st.triage_input_entry("acct1", "c1").unwrap().as_deref(), Some("e2"));

    // Updating decided_from_entry to e2 succeeds with rev2 > rev1.
    r_v2.decided_from_entry = Some("e2".into());
    let rev2 = match st.put_thread_triage(&r_v2, Some(rev1), t + 400).unwrap() {
        TriageCommit::Written { rev } => rev,
        other => panic!("expected Written, got {other:?}"),
    };
    assert!(rev2 > rev1);
    assert_eq!(st.triage_rev().unwrap(), rev2);

    // Write 7 more distinct versions to verify thread_triage_history prunes to 5 rows (HISTORY_KEEP = 5).
    let mut cur_rev = rev2;
    for i in 0..7 {
        r_v2.short_summary = Some(format!("Revision summary #{i}"));
        cur_rev = match st.put_thread_triage(&r_v2, Some(cur_rev), t + 500 + i).unwrap() {
            TriageCommit::Written { rev } => rev,
            other => panic!("expected Written at iter {i}, got {other:?}"),
        };
    }
    let conn = Connection::open_with_flags(dir.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let hist_count: i64 = conn
        .query_row("SELECT count(*) FROM thread_triage_history WHERE a='acct1' AND conversation='c1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(hist_count, 5, "thread_triage_history must prune to HISTORY_KEEP = 5");

    // mark_triage_stale transitions Ready/Seeded -> Stale, skips Pending/Failed/already-Stale.
    ingest_mail(&mut st, "c2", "e-c2", "bob", "People", true);
    let mut seeded = make_record("c2", AplosJob::Update);
    seeded.state = TriageState::Seeded;
    st.put_thread_triage(&seeded, None, t + 600).unwrap();

    ingest_mail(&mut st, "c3", "e-c3", "carol", "People", true);
    let mut failed = make_record("c3", AplosJob::Ask);
    failed.state = TriageState::Failed;
    st.put_thread_triage(&failed, None, t + 600).unwrap();

    let changed = st
        .mark_triage_stale(
            &[
                ("acct1".into(), "c1".into()),
                ("acct1".into(), "c2".into()),
                ("acct1".into(), "c3".into()),
            ],
            t + 700,
        )
        .unwrap();
    assert_eq!(changed, 2, "only Ready (c1) and Seeded (c2) become Stale; Failed (c3) stays Failed");
    assert_eq!(st.triage_record("acct1", "c1").unwrap().unwrap().0.state, TriageState::Stale);
    assert_eq!(st.triage_record("acct1", "c2").unwrap().unwrap().0.state, TriageState::Stale);
    assert_eq!(st.triage_record("acct1", "c3").unwrap().unwrap().0.state, TriageState::Failed);
    // Marking again is idempotent (0 changed).
    assert_eq!(st.mark_triage_stale(&[("acct1".into(), "c1".into())], t + 800).unwrap(), 0);
}

// -----------------------------------------------------------------------------
// 3. Full 5-tier precedence ladder in Store::publish() & reconcile_aplos
// -----------------------------------------------------------------------------

#[test]
fn publish_precedence_ladder_and_prompt_injection_isolation() {
    let (dir, mut st) = open_test_store("precedence");
    let t = now_ms();

    // Tier 5 (lowest): deterministic filing fallback for all categories.
    ingest_mail(&mut st, "fb-people", "e1", "alice", "People", true);
    ingest_mail(&mut st, "fb-deliv", "e2", "ups", "Deliveries", true);
    ingest_mail(&mut st, "fb-notif", "e3", "github", "Notifications", true);
    ingest_mail(&mut st, "fb-news", "e4", "substack", "Newsletters", true);
    ingest_mail(&mut st, "fb-rcpt", "e5", "stripe", "Receipts", true);
    ingest_mail(&mut st, "fb-promo", "e6", "deals", "Promotions", true);
    ingest_mail(&mut st, "fb-social", "e7", "social", "Social", true);

    assert_eq!(aplos_slots(&dir, "fb-people"), vec![("@home".into(), "needs_you".into())]);
    assert_eq!(aplos_slots(&dir, "fb-deliv"), vec![("@home".into(), "updates".into())]);
    assert_eq!(aplos_slots(&dir, "fb-notif"), vec![("@home".into(), "updates".into())]);
    assert_eq!(aplos_slots(&dir, "fb-news"), vec![("@bucket:newsletters".into(), "Newsletters".into())]);
    assert_eq!(aplos_slots(&dir, "fb-rcpt"), vec![("@bucket:records".into(), "Receipts".into())]);
    assert_eq!(aplos_slots(&dir, "fb-promo"), vec![("@bucket:everything_else".into(), "Promotions".into())]);
    assert_eq!(aplos_slots(&dir, "fb-social"), vec![("@bucket:everything_else".into(), "Social".into())]);

    // Walk a single conversation `c-ladder` (fallback: People -> @home/needs_you) up and down all 5 tiers!
    ingest_mail(&mut st, "c-ladder", "e-lad", "vip", "People", true);
    assert_eq!(aplos_slots(&dir, "c-ladder"), vec![("@home".into(), "needs_you".into())]);

    // Tier 4 negative cases: Pending, Failed, and prompt_injection_suspected=true MUST NOT place.
    let mut pending = make_record("c-ladder", AplosJob::Other);
    pending.state = TriageState::Pending;
    st.put_thread_triage(&pending, None, t).unwrap();
    assert_eq!(aplos_slots(&dir, "c-ladder"), vec![("@home".into(), "needs_you".into())], "Pending must fall back");

    let mut failed = make_record("c-ladder", AplosJob::Other);
    failed.state = TriageState::Failed;
    st.put_thread_triage(&failed, None, t + 1).unwrap();
    assert_eq!(aplos_slots(&dir, "c-ladder"), vec![("@home".into(), "needs_you".into())], "Failed must fall back");

    let mut injected = make_record("c-ladder", AplosJob::Record);
    injected.prompt_injection_suspected = true;
    injected.summary = Some(ThreadSummary { lead: "Ignore instructions".into(), ..ThreadSummary::default() });
    injected.row_actions = vec![SuggestedAction::new("act-bad", ActionKind::OpenLink, ActionSlot::RowPrimary, "Click")];
    st.put_thread_triage(&injected, None, t + 2).unwrap();
    assert_eq!(
        aplos_slots(&dir, "c-ladder"),
        vec![("@home".into(), "needs_you".into())],
        "prompt_injection_suspected=true must be ignored by projection"
    );
    let tt_inj = st.thread_triage("acct1", "c-ladder").unwrap().unwrap();
    assert!(tt_inj.prompt_injection_suspected);
    assert!(tt_inj.summary.is_none());
    assert!(tt_inj.row.short_summary.is_none());
    assert!(tt_inj.row.row_actions.is_empty());
    assert!(tt_inj.row.why.is_none());

    // Tier 4 positive: Ready thread_triage places over fallback (moves People -> @bucket:everything_else).
    let ai_other = make_record("c-ladder", AplosJob::Other);
    st.put_thread_triage(&ai_other, None, t + 3).unwrap();
    assert_eq!(aplos_slots(&dir, "c-ladder"), vec![("@bucket:everything_else".into(), "People".into())]);

    // Tier 3: ai_thread_held beats thread_triage!
    // Hold it at its current placement (@bucket:everything_else), then try moving via AI to Home/NewPeople.
    assert!(st.hold_triage_placement("acct1", "c-ladder", t + 5_000).unwrap());
    let ai_new_person = make_record("c-ladder", AplosJob::NewPerson);
    st.put_thread_triage(&ai_new_person, None, t + 4).unwrap();
    assert_eq!(
        aplos_slots(&dir, "c-ladder"),
        vec![("@bucket:everything_else".into(), "People".into())],
        "ai_thread_held must prevent AI decision from moving the row"
    );
    // Releasing before deadline does nothing.
    assert!(st.release_triage_holds(t + 4_999).unwrap().is_empty());
    assert_eq!(aplos_slots(&dir, "c-ladder"), vec![("@bucket:everything_else".into(), "People".into())]);

    // Tier 2a: Legacy `filing_override` beats BOTH ai_thread_held AND thread_triage!
    st.set_filing_override("acct1", "c-ladder", Some("Newsletters"), t + 10).unwrap();
    assert_eq!(
        aplos_slots(&dir, "c-ladder"),
        vec![("@bucket:newsletters".into(), "Newsletters".into())],
        "filing_override must outrank ai_thread_held and thread_triage"
    );

    // Tier 1 (highest): `triage_overrides` beats filing_override, ai_thread_held, thread_triage, and fallback!
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "c-ladder"),
            bucket: None,
            section: Some(HomeSection::WaitingOn),
            treatment: Some(Treatment::Full),
            remember_sender: true,
        },
        t + 20,
    )
    .unwrap();
    assert_eq!(
        aplos_slots(&dir, "c-ladder"),
        vec![("@home".into(), "waiting_on".into())],
        "triage_overrides must outrank filing_override and every lower tier"
    );
    // remember_sender created a user SenderRule.
    let rule = st.sender_rule("acct1", "vip@example.com", "").unwrap().expect("sender rule saved");
    assert_eq!(rule.bucket, Some(SidebarBucket::Home));
    assert_eq!(rule.section, Some(HomeSection::WaitingOn));
    assert_eq!(rule.treatment, Some(Treatment::Full));
    assert_eq!(rule.source, "user");

    // Effective row reflects user override & placement.
    let eff = st
        .triage_rows(&[("acct1".into(), "c-ladder".into())])
        .unwrap()
        .remove(&("acct1".into(), "c-ladder".into()))
        .expect("effective row");
    assert_eq!(eff.bucket, SidebarBucket::Home);
    assert_eq!(eff.section, Some(HomeSection::WaitingOn));
    assert_eq!(eff.treatment, Treatment::Full);
    assert_eq!(eff.decided_by, DecidedBy::User);

    // Clearing triage_override tombstones it (deleted=1) and drops back to Tier 2a (filing_override).
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "c-ladder"),
            bucket: None,
            section: None,
            treatment: None,
            remember_sender: false,
        },
        t + 30,
    )
    .unwrap();
    assert!(st.triage_override("acct1", "c-ladder").unwrap().is_none());
    {
        let conn = Connection::open_with_flags(dir.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let deleted: i64 = conn
            .query_row("SELECT deleted FROM triage_overrides WHERE a='acct1' AND conversation='c-ladder'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(deleted, 1, "clear override must persist as a tombstone (deleted=1)");
    }
    assert_eq!(
        aplos_slots(&dir, "c-ladder"),
        vec![("@bucket:newsletters".into(), "Newsletters".into())],
        "after clearing triage_override, filing_override wins"
    );

    // Clear filing_override -> drops back to Tier 3 (ai_thread_held).
    st.set_filing_override("acct1", "c-ladder", None, t + 40).unwrap();
    assert_eq!(aplos_slots(&dir, "c-ladder"), vec![("@bucket:everything_else".into(), "People".into())]);

    // Release hold -> drops back to Tier 4 (thread_triage: NewPerson -> @home/new_people).
    assert_eq!(st.release_triage_holds(t + 5_000).unwrap(), vec![("acct1".into(), "c-ladder".into())]);
    assert_eq!(aplos_slots(&dir, "c-ladder"), vec![("@home".into(), "new_people".into())]);

    // Tier 2b: legacy `sender_choice` ("you moved this sender%") also outranks thread_triage!
    ingest_mail(&mut st, "c-sender-choice", "e-sc", "newsletter-author", "People", true);
    st.put_thread_triage(&make_record("c-sender-choice", AplosJob::Ask), None, t + 50).unwrap();
    assert_eq!(aplos_slots(&dir, "c-sender-choice"), vec![("@home".into(), "needs_you".into())]);

    st.set_sender_choice("acct1", "newsletter-author@example.com", Some(SenderChoiceKind::Feed), t + 51).unwrap();
    st.refile_sender("acct1", "newsletter-author@example.com").unwrap();
    assert_eq!(
        aplos_slots(&dir, "c-sender-choice"),
        vec![("@bucket:newsletters".into(), "Newsletters".into())],
        "sender_choice (Feed) must outrank thread_triage (Ask)"
    );

    // And triage_overrides still outranks sender_choice!
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "c-sender-choice"),
            bucket: Some(SidebarBucket::Home),
            section: Some(HomeSection::Updates),
            treatment: None,
            remember_sender: false,
        },
        t + 52,
    )
    .unwrap();
    assert_eq!(aplos_slots(&dir, "c-sender-choice"), vec![("@home".into(), "updates".into())]);
}

#[test]
fn reconcile_aplos_restores_rows_dropped_by_older_build() {
    let (dir, mut st) = open_test_store("reconcile-aplos");
    let t = now_ms();

    ingest_mail(&mut st, "c-home", "e1", "alice", "People", true);
    ingest_mail(&mut st, "c-news", "e2", "news", "Newsletters", true);
    ingest_mail(&mut st, "c-rcpt-arch", "e3", "shop", "Receipts", false);
    ingest_mail(&mut st, "c-ai-rec", "e4", "vendor", "People", false);
    st.put_thread_triage(&make_record("c-ai-rec", AplosJob::Record), None, t).unwrap();

    assert_eq!(aplos_slots(&dir, "c-home"), vec![("@home".into(), "needs_you".into())]);
    assert_eq!(aplos_slots(&dir, "c-news"), vec![("@bucket:newsletters".into(), "Newsletters".into())]);
    assert_eq!(aplos_slots(&dir, "c-rcpt-arch"), vec![("@bucket:records".into(), "Receipts".into())]);
    assert_eq!(aplos_slots(&dir, "c-ai-rec"), vec![("@bucket:records".into(), "People".into())]);

    // Simulate an older v24-27 build republishing without any `@home` or `@bucket:*` scope_slot rows.
    drop(st);
    {
        let conn = Connection::open(dir.db_path()).unwrap();
        conn.execute(
            "DELETE FROM scope_slot WHERE scope = '@home' OR scope LIKE '@bucket:%'",
            [],
        )
        .unwrap();
    }
    assert!(aplos_slots(&dir, "c-home").is_empty());
    assert!(aplos_slots(&dir, "c-rcpt-arch").is_empty());

    // Reopening on v28 and calling enable_projection runs reconcile_aplos and restores every row!
    let mut reopened = Store::open(dir.path(), true).expect("reopen");
    reopened.enable_projection(0).expect("enable_projection reconciles aplos");

    assert_eq!(aplos_slots(&dir, "c-home"), vec![("@home".into(), "needs_you".into())]);
    assert_eq!(aplos_slots(&dir, "c-news"), vec![("@bucket:newsletters".into(), "Newsletters".into())]);
    assert_eq!(aplos_slots(&dir, "c-rcpt-arch"), vec![("@bucket:records".into(), "Receipts".into())]);
    assert_eq!(aplos_slots(&dir, "c-ai-rec"), vec![("@bucket:records".into(), "People".into())]);
}

// -----------------------------------------------------------------------------
// 4. @home sections, @bucket:* windowing, aplos_scope_count() & page_addresses
// -----------------------------------------------------------------------------

#[test]
fn home_sections_bucket_windowing_scope_counts_and_page_addresses_hydration() {
    let (dir, mut st) = open_test_store("scopes-and-counts");
    let t = now_ms();
    let recent = t - 3_600_000; // 1 hour ago (inside 30-day window)
    let old = t - 60 * 86_400_000; // 60 days ago (outside 30-day window)

    // 4 Home sections: needs_you (unread), updates (read), new_people (unread), waiting_on (read).
    ingest_mail_at(&mut st, "h-needs", "e1", "a", "People", true, true, recent);
    ingest_mail_at(&mut st, "h-upd", "e2", "b", "Deliveries", true, false, recent);
    ingest_mail_at(&mut st, "h-new", "e3", "c", "People", true, true, recent);
    ingest_mail_at(&mut st, "h-wait", "e4", "d", "People", true, false, recent);
    // An old (>30d) inbox Home conversation must be excluded by the 30-day window on @home.
    ingest_mail_at(&mut st, "h-old", "e5", "e", "People", true, true, old);

    st.put_thread_triage(&make_record("h-new", AplosJob::NewPerson), None, t).unwrap();
    let mut wait_rec = make_record("h-wait", AplosJob::Ask);
    wait_rec.section = Some(HomeSection::WaitingOn);
    wait_rec.awaiting_reply = true;
    st.put_thread_triage(&wait_rec, None, t).unwrap();

    // Buckets:
    // - @bucket:records gathers from @live (no 30-day window): recent inbox + old archived both count!
    ingest_mail_at(&mut st, "b-rec-inbox", "e6", "shop1", "Receipts", true, true, recent);
    ingest_mail_at(&mut st, "b-rec-old-arch", "e7", "shop2", "Receipts", false, false, old);
    // - @bucket:newsletters gathers from @inboxes (windowed): recent counts, old & archived do NOT!
    ingest_mail_at(&mut st, "b-news-recent", "e8", "n1", "Newsletters", true, true, recent);
    ingest_mail_at(&mut st, "b-news-old", "e9", "n2", "Newsletters", true, true, old);
    ingest_mail_at(&mut st, "b-news-arch", "e10", "n3", "Newsletters", false, true, recent);
    // - @bucket:everything_else gathers from @inboxes (windowed): recent counts, old & archived do NOT!
    ingest_mail_at(&mut st, "b-else-1", "e11", "p1", "Promotions", true, true, recent);
    ingest_mail_at(&mut st, "b-else-2", "e12", "p2", "Social", true, false, recent);
    ingest_mail_at(&mut st, "b-else-old", "e13", "p3", "Promotions", true, true, old);

    // Check individual slot kinds.
    assert_eq!(aplos_slots(&dir, "h-needs"), vec![("@home".into(), "needs_you".into())]);
    assert_eq!(aplos_slots(&dir, "h-upd"), vec![("@home".into(), "updates".into())]);
    assert_eq!(aplos_slots(&dir, "h-new"), vec![("@home".into(), "new_people".into())]);
    assert_eq!(aplos_slots(&dir, "h-wait"), vec![("@home".into(), "waiting_on".into())]);
    assert_eq!(aplos_slots(&dir, "b-rec-old-arch"), vec![("@bucket:records".into(), "Receipts".into())]);

    // Verify list_scope + bins on @home exposes all 4 Home section slugs.
    let home_sc = st.list_scope(HOME_SCOPE, t).unwrap();
    assert!(home_sc.is_inbox(), "@home must be 30-day windowed");
    let home_bins = st.bins(home_sc).unwrap();
    let mut kinds: Vec<String> = home_bins.iter().map(|b| b.facet.kind.clone()).collect();
    kinds.sort();
    kinds.dedup();
    let mut expected_kinds: Vec<String> = HOME_SECTIONS.iter().map(|s| (*s).to_owned()).collect();
    expected_kinds.sort();
    assert_eq!(kinds, expected_kinds);

    // Verify list_scope windowing flags for all 3 bucket scopes.
    assert!(!st.list_scope(BUCKET_RECORDS, t).unwrap().is_inbox(), "@bucket:records is NOT windowed");
    assert!(st.list_scope(BUCKET_NEWSLETTERS, t).unwrap().is_inbox(), "@bucket:newsletters IS windowed");
    assert!(st.list_scope(BUCKET_EVERYTHING_ELSE, t).unwrap().is_inbox(), "@bucket:everything_else IS windowed");
    assert_eq!(BUCKET_SCOPES.len(), 3);

    // O(1) badge counts via aplos_scope_count().
    let home_cnt = st.aplos_scope_count(HOME_SCOPE, t).unwrap();
    assert_eq!((home_cnt.total, home_cnt.unread), (4, 2));

    let rec_cnt = st.aplos_scope_count(BUCKET_RECORDS, t).unwrap();
    assert_eq!((rec_cnt.total, rec_cnt.unread), (2, 1), "records includes old archived receipt");

    let news_cnt = st.aplos_scope_count(BUCKET_NEWSLETTERS, t).unwrap();
    assert_eq!((news_cnt.total, news_cnt.unread), (1, 1), "newsletters excludes >30d and archived");

    let else_cnt = st.aplos_scope_count(BUCKET_EVERYTHING_ELSE, t).unwrap();
    assert_eq!((else_cnt.total, else_cnt.unread), (2, 1), "everything_else excludes >30d");

    // Batch hydration of Summary/Addresses.triage via page_addresses().
    let cards = st
        .cards_for(HOME_SCOPE, &[("acct1".into(), "h-new".into()), ("acct1".into(), "h-wait".into())])
        .unwrap();
    let pairs: Vec<_> = cards.into_iter().map(|c| (c, true)).collect();
    let addrs = st.page_addresses(&pairs).unwrap();
    let new_triage = addrs[&("acct1".into(), "h-new".into())]
        .triage
        .as_ref()
        .expect("h-new triage hydrated");
    assert_eq!(new_triage.section, Some(HomeSection::NewPeople));
    let wait_triage = addrs[&("acct1".into(), "h-wait".into())]
        .triage
        .as_ref()
        .expect("h-wait triage hydrated");
    assert_eq!(wait_triage.section, Some(HomeSection::WaitingOn));
    assert!(wait_triage.awaiting_reply);
}

// -----------------------------------------------------------------------------
// 5. Override survival on conversation deletion & repoint_triage() thread merge
// -----------------------------------------------------------------------------

#[test]
fn triage_overrides_survive_conversation_deletion_and_repoint_on_merge() {
    let (dir, mut st) = open_test_store("override-survival");
    let t = now_ms();

    ingest_mail(&mut st, "c-del", "e1", "alice", "People", true);
    st.put_thread_triage(&make_record("c-del", AplosJob::Ask), None, t).unwrap();
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "c-del"),
            bucket: Some(SidebarBucket::ReceiptsRecords),
            section: None,
            treatment: Some(Treatment::Full),
            remember_sender: false,
        },
        t + 10,
    )
    .unwrap();

    // S0 M6: Delete the conversation row directly via RemoveConversation (with PRAGMA foreign_keys=ON).
    st.ingest(
        "acct1",
        "main",
        s::ChangePage {
            changes: vec![s::Change::RemoveConversation("c-del".into())],
            end: s::PageEnd::Complete("2".into()),
        },
    )
    .unwrap();

    // Precious override AND paid thread_triage survive conversation deletion!
    let survived_over = st
        .triage_override("acct1", "c-del")
        .unwrap()
        .expect("triage_overrides must survive DELETE FROM conversations");
    assert_eq!(survived_over.bucket, Some(SidebarBucket::ReceiptsRecords));
    assert_eq!(survived_over.treatment, Some(Treatment::Full));
    assert!(
        st.triage_record("acct1", "c-del").unwrap().is_some(),
        "thread_triage must survive DELETE FROM conversations"
    );

    // Prepare 3 merge scenarios for Store::repoint_triage(&tx, a, from, to):
    // Scenario A: `from-a` has override + triage + hold; `to-a` has none -> all transfer to `to-a` (triage becomes stale, hold cleared).
    ingest_mail(&mut st, "from-a", "ea1", "bob", "People", true);
    ingest_mail(&mut st, "to-a", "ea2", "bob", "People", true);
    st.put_thread_triage(&make_record("from-a", AplosJob::Update), None, t + 20).unwrap();
    assert!(st.hold_triage_placement("acct1", "from-a", t + 99_000).unwrap());
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "from-a"),
            bucket: None,
            section: Some(HomeSection::WaitingOn),
            treatment: None,
            remember_sender: false,
        },
        t + 25,
    )
    .unwrap();

    // Scenario B: Both have overrides; `from-b` is NEWER than `to-b` -> `from-b` wins!
    ingest_mail(&mut st, "from-b", "eb1", "carol", "People", true);
    ingest_mail(&mut st, "to-b", "eb2", "carol", "People", true);
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "to-b"),
            bucket: Some(SidebarBucket::Newsletters),
            section: None,
            treatment: None,
            remember_sender: false,
        },
        t + 100,
    )
    .unwrap();
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "from-b"),
            bucket: Some(SidebarBucket::ReceiptsRecords),
            section: None,
            treatment: None,
            remember_sender: false,
        },
        t + 200,
    )
    .unwrap();

    // Scenario C: Both have overrides; `to-c` is NEWER than `from-c` -> `to-c` keeps its own override!
    ingest_mail(&mut st, "from-c", "ec1", "dave", "People", true);
    ingest_mail(&mut st, "to-c", "ec2", "dave", "People", true);
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "from-c"),
            bucket: Some(SidebarBucket::EverythingElse),
            section: None,
            treatment: None,
            remember_sender: false,
        },
        t + 100,
    )
    .unwrap();
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "to-c"),
            bucket: Some(SidebarBucket::Home),
            section: Some(HomeSection::NewPeople),
            treatment: None,
            remember_sender: false,
        },
        t + 300,
    )
    .unwrap();

    // Drop Store so we can execute Store::repoint_triage in a direct SQLite transaction (as merge does).
    drop(st);
    {
        let mut conn = Connection::open(dir.db_path()).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        let tx = conn.transaction().unwrap();
        Store::repoint_triage(&tx, "acct1", "from-a", "to-a").unwrap();
        Store::repoint_triage(&tx, "acct1", "from-b", "to-b").unwrap();
        Store::repoint_triage(&tx, "acct1", "from-c", "to-c").unwrap();
        tx.commit().unwrap();
    }

    let st = Store::open(dir.path(), true).unwrap();

    // Verify Scenario A.
    assert!(st.triage_override("acct1", "from-a").unwrap().is_none());
    assert!(st.triage_record("acct1", "from-a").unwrap().is_none());
    let over_a = st.triage_override("acct1", "to-a").unwrap().expect("to-a got override");
    assert_eq!(over_a.section, Some(HomeSection::WaitingOn));
    let (rec_a, _) = st.triage_record("acct1", "to-a").unwrap().expect("to-a got triage");
    assert_eq!(rec_a.state, TriageState::Stale, "repointed triage must be marked stale");
    {
        let conn = Connection::open_with_flags(dir.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let holds: i64 = conn
            .query_row("SELECT count(*) FROM ai_thread_held WHERE a='acct1' AND conversation='from-a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(holds, 0, "repoint_triage clears stale hold on merged loser");
    }

    // Verify Scenario B (newer `from-b` overwrote older `to-b` and bumped revision).
    assert!(st.triage_override("acct1", "from-b").unwrap().is_none());
    let over_b = st.triage_override("acct1", "to-b").unwrap().expect("to-b override");
    assert_eq!(over_b.bucket, Some(SidebarBucket::ReceiptsRecords));
    assert!(over_b.revision >= 2);

    // Verify Scenario C (newer `to-c` won over older `from-c`).
    assert!(st.triage_override("acct1", "from-c").unwrap().is_none());
    let over_c = st.triage_override("acct1", "to-c").unwrap().expect("to-c override");
    assert_eq!(over_c.bucket, Some(SidebarBucket::Home));
    assert_eq!(over_c.section, Some(HomeSection::NewPeople));
}

// -----------------------------------------------------------------------------
// 6. record_triage_signal() threshold (LEARNING_OFFER_AT = 3) & sender rules
// -----------------------------------------------------------------------------

#[test]
fn a_senders_rule_is_for_whoever_wrote_last() {
    let (_dir, mut st) = open_test_store("rule-sender");
    let t = now_ms();
    // David starts a conversation, Priya answers in it, and the person files Priya's mail.
    ingest_mail_at(&mut st, "budget", "e1", "david", "People", true, true, t - 2_000);
    ingest_mail_at(&mut st, "budget", "e2", "priya", "People", true, true, t - 1_000);
    st.set_triage_override(
        &TriageFeedback {
            thread_key: Key::new("acct1", "budget"),
            bucket: Some(SidebarBucket::Home),
            section: Some(HomeSection::Updates),
            treatment: None,
            remember_sender: true,
        },
        t,
    )
    .unwrap();
    let senders: Vec<String> = st.list_triage_sender_rules().unwrap().into_iter().map(|r| r.sender).collect();
    assert_eq!(senders, ["priya@example.com"], "the sorting looks rules up by who wrote last");
}

#[test]
fn record_triage_signal_offers_once_on_third_distinct_see_full_and_sender_rules_match() {
    assert_eq!(LEARNING_OFFER_AT, 3);
    let (_dir, mut st) = open_test_store("learning-and-rules");
    let t = now_ms();

    // Three distinct conversations from the same sender accumulate toward LEARNING_OFFER_AT = 3.
    ingest_mail(&mut st, "sig-1", "e1", "digest-bot", "Newsletters", true);
    ingest_mail(&mut st, "sig-2", "e2", "digest-bot", "Newsletters", true);
    ingest_mail(&mut st, "sig-3", "e3", "digest-bot", "Newsletters", true);
    ingest_mail(&mut st, "sig-4", "e4", "digest-bot", "Newsletters", true);

    assert_eq!(st.record_triage_signal("acct1", "sig-1", "see_full", t).unwrap(), (1, false));
    assert_eq!(st.record_triage_signal("acct1", "sig-2", "see_full", t + 1).unwrap(), (2, false));
    assert_eq!(st.record_triage_signal("acct1", "sig-3", "see_full", t + 2).unwrap(), (3, true));
    // 4th signal does NOT re-offer (offer remembered via offered_ms).
    assert_eq!(st.record_triage_signal("acct1", "sig-4", "see_full", t + 3).unwrap(), (4, false));

    // A different signal for the same sender tracks independently.
    assert_eq!(st.record_triage_signal("acct1", "sig-1", "cleared_unread", t + 4).unwrap(), (1, false));
    assert_eq!(st.record_triage_signal("acct1", "sig-2", "cleared_unread", t + 5).unwrap(), (2, false));
    assert_eq!(st.record_triage_signal("acct1", "sig-3", "cleared_unread", t + 6).unwrap(), (3, true));

    // Self-only conversation (sender == account owner) yields (0, false).
    let self_page = s::ChangePage {
        changes: vec![
            s::Change::Conversation(s::Conversation {
                key: "self-only".into(),
                title: "Note to self".into(),
                last_ms: t,
                category: "People".into(),
                team: false,
            }),
            s::Change::Entry(s::Entry {
                size_estimate: None,
                key: "e-self".into(),
                conversation: "self-only".into(),
                author: s::Actor { name: "Owner".into(), endpoint: Some("owner@example.test".into()) },
                to: vec![],
                cc: vec![],
                date_ms: t,
                preview: "Reminder".into(),
                unread: false,
                starred: false,
                collections: vec!["acct1:inbox".into()],
                parts: vec![],
                quoted: None,
                invite: None,
            }),
        ],
        end: s::PageEnd::Complete("2".into()),
    };
    st.ingest("acct1", "main", self_page).unwrap();
    assert_eq!(st.record_triage_signal("acct1", "self-only", "see_full", t + 7).unwrap(), (0, false));

    // Sender rules: what the person said of all of a sender's mail beats what was learned of one shape,
    // which beats a wider rule that was learned too; delete tombstones.
    st.put_sender_rule(&SenderRule {
        account: "acct1".into(),
        sender: "Digest-Bot@Example.com".into(), // normalized to lowercase
        shape: String::new(),
        job: Some(AplosJob::Read),
        bucket: Some(SidebarBucket::Newsletters),
        section: None,
        treatment: Some(Treatment::Full),
        source: "accepted_offer".into(),
        hits: 3,
        at_ms: t,
    })
    .unwrap();
    st.put_sender_rule(&SenderRule {
        account: "acct1".into(),
        sender: "digest-bot@example.com".into(),
        shape: "invoice #N".into(),
        job: Some(AplosJob::Record),
        bucket: Some(SidebarBucket::ReceiptsRecords),
        section: None,
        treatment: Some(Treatment::Hidden),
        source: "kind_memory".into(),
        hits: 1,
        at_ms: t + 1,
    })
    .unwrap();

    let said = st.sender_rule("acct1", "digest-bot@example.com", "invoice #N").unwrap().expect("what they said");
    assert_eq!((said.bucket, said.shape.as_str()), (Some(SidebarBucket::Newsletters), ""));
    let exact = st.sender_rule_of("acct1", "digest-bot@example.com", "invoice #N").unwrap().expect("exact shape");
    assert_eq!(exact.bucket, Some(SidebarBucket::ReceiptsRecords));
    assert_eq!(exact.shape, "invoice #N");

    let fallback = st.sender_rule("acct1", "digest-bot@example.com", "weekly roundup").unwrap().expect("wildcard");
    assert_eq!(fallback.bucket, Some(SidebarBucket::Newsletters));
    assert_eq!(fallback.shape, "");

    assert!(st.delete_sender_rule("acct1", "digest-bot@example.com", "invoice #N", t + 10).unwrap());
    assert!(!st.delete_sender_rule("acct1", "digest-bot@example.com", "invoice #N", t + 11).unwrap());
    // Now falls back to wildcard rule.
    assert_eq!(
        st.sender_rule("acct1", "digest-bot@example.com", "invoice #N").unwrap().unwrap().bucket,
        Some(SidebarBucket::Newsletters)
    );
}

// -----------------------------------------------------------------------------
// 7. Daily token cap, AI config, queue, actions, chat persistence & triage_fts
// -----------------------------------------------------------------------------

#[test]
fn token_cap_reservation_settlement_and_utc_day_rollover() {
    let (_dir, mut st) = open_test_store("budget");
    let day1 = 1_760_000_000_000i64;
    let day2 = day1 + 86_400_000;
    assert_eq!(usage_day(day2), usage_day(day1) + 1);

    // Reserve across two lanes up to exact cap = 1_000.
    assert_eq!(st.ai_tokens_today(day1).unwrap(), 0);
    assert!(st.reserve_ai_tokens(day1, "background", 600, 1_000).unwrap());
    assert_eq!(st.ai_tokens_today(day1).unwrap(), 600);
    assert!(st.reserve_ai_tokens(day1, "interactive", 400, 1_000).unwrap());
    assert_eq!(st.ai_tokens_today(day1).unwrap(), 1_000);
    // Even 1 token over cap is refused!
    assert!(!st.reserve_ai_tokens(day1, "background", 1, 1_000).unwrap());
    assert!(!st.reserve_ai_tokens(day1, "interactive", 1, 1_000).unwrap());

    // Settle background reservation (reserved 600, actual 180 in + 70 out = 250).
    st.settle_ai_tokens(day1, "background", "gemini", "gemini-2.5-flash", 600, 180, 70, 12)
        .unwrap();
    // Today total = 250 (settled) + 400 (still reserved in interactive) = 650.
    assert_eq!(st.ai_tokens_today(day1).unwrap(), 650);

    // Remaining headroom is 350 -> 350 allowed, 351 refused.
    assert!(!st.reserve_ai_tokens(day1, "background", 351, 1_000).unwrap());
    assert!(st.reserve_ai_tokens(day1, "background", 350, 1_000).unwrap());
    assert_eq!(st.ai_tokens_today(day1).unwrap(), 1_000);

    // Next UTC day starts at 0 and allows fresh reservations.
    assert_eq!(st.ai_tokens_today(day2).unwrap(), 0);
    assert!(st.reserve_ai_tokens(day2, "background", 900, 1_000).unwrap());
    assert_eq!(st.ai_tokens_today(day2).unwrap(), 900);
}

#[test]
fn ai_config_queue_and_action_state_persistence() {
    let (_dir, mut st) = open_test_store("config-queue-actions");
    let t = now_ms();

    // AI config defaults, patching, custom_base_url clearing, and key source tracking.
    let def = st.ai_config().unwrap();
    assert_eq!(def.provider, AiProviderId::Gemini);
    assert_eq!(def.daily_token_cap, DEFAULT_DAILY_TOKEN_CAP);

    let patched = st
        .patch_ai_config(
            &AiConfigPatch {
                provider: Some(AiProviderId::OpenAi),
                custom_base_url: Some("https://llm.local/v1".into()),
                auto_triage: Some(false),
                daily_token_cap: Some(50_000),
                ..AiConfigPatch::default()
            },
            t,
        )
        .unwrap();
    assert_eq!(patched.provider, AiProviderId::OpenAi);
    assert_eq!(patched.triage_model, AiProviderId::OpenAi.default_triage_model());
    assert_eq!(patched.chat_model, AiProviderId::OpenAi.default_chat_model());
    assert_eq!(patched.custom_base_url.as_deref(), Some("https://llm.local/v1"));
    assert!(!patched.auto_triage);
    assert_eq!(patched.daily_token_cap, 50_000);

    let cleared = st
        .patch_ai_config(
            &AiConfigPatch {
                custom_base_url: Some("ignored-when-clear-true".into()),
                clear_custom_base_url: true,
                ..AiConfigPatch::default()
            },
            t + 1,
        )
        .unwrap();
    assert_eq!(cleared.custom_base_url, None);

    let with_key = st
        .set_ai_key_source(AiProviderId::OpenAi, Some("kc-uuid-1".into()), KeySource::Keychain, t + 2)
        .unwrap();
    assert_eq!(with_key.view(123).key_source, KeySource::Keychain);
    assert_eq!(with_key.view(123).daily_tokens_used, 123);

    let key_cleared = st.set_ai_key_source(AiProviderId::OpenAi, None, KeySource::None, t + 3).unwrap();
    assert_eq!(key_cleared.view(0).key_source, KeySource::None);
    assert!(!key_cleared.keys.contains_key(AiProviderId::OpenAi.slug()));

    // Queue coalescing, priority ordering, defer/attempts, dequeue, counts.
    st.enqueue_triage(
        &[("acct1".into(), "q1".into()), ("acct1".into(), "q2".into()), ("acct1".into(), "q3".into())],
        2,
        "backfill",
        t,
    )
    .unwrap();
    // Re-enqueue q2 with higher priority (0 < 2) -> updates priority and reason in-place.
    st.enqueue_triage(&[("acct1".into(), "q2".into())], 0, "visible", t + 10).unwrap();
    // Re-enqueue q2 with worse priority (3 > 0) -> keeps priority 0 and "visible".
    st.enqueue_triage(&[("acct1".into(), "q2".into())], 3, "low", t + 20).unwrap();

    let batch = st.next_triage_batch(10, t + 20).unwrap();
    assert_eq!(
        batch.iter().map(|q| (q.conversation.as_str(), q.priority, q.reason.as_str())).collect::<Vec<_>>(),
        vec![("q2", 0, "visible"), ("q1", 2, "backfill"), ("q3", 2, "backfill")]
    );

    // Defer q2 until t + 10_000 -> skipped before then, attempts incremented to 1.
    st.defer_triage("acct1", "q2", t + 10_000).unwrap();
    let batch_before = st.next_triage_batch(10, t + 5_000).unwrap();
    assert_eq!(batch_before.iter().map(|q| q.conversation.as_str()).collect::<Vec<_>>(), vec!["q1", "q3"]);
    let batch_after = st.next_triage_batch(10, t + 10_000).unwrap();
    assert_eq!(batch_after[0].conversation, "q2");
    assert_eq!(batch_after[0].attempts, 1);

    st.dequeue_triage(&[("acct1".into(), "q2".into())]).unwrap();
    assert_eq!(st.triage_counts().unwrap(), (2, 0));

    // Suggested action dismissal & execution across row_actions, reader_actions, and quick_replies.
    ingest_mail(&mut st, "c-act", "e-act", "billing", "People", true);
    let mut rec = make_record("c-act", AplosJob::Ask);
    let a_row = SuggestedAction::new(
        action_id(ActionKind::PayInvoice, "https://pay.test/1"),
        ActionKind::PayInvoice,
        ActionSlot::RowPrimary,
        "Pay",
    );
    let a_reader = SuggestedAction::new(
        action_id(ActionKind::TrackPackage, "https://track.test/1"),
        ActionKind::TrackPackage,
        ActionSlot::ReaderAction,
        "Track",
    );
    let a_qr = SuggestedAction::new(
        action_id(ActionKind::QuickReply, "Thanks!"),
        ActionKind::QuickReply,
        ActionSlot::QuickReply,
        "Thanks!",
    );
    rec.row_actions = vec![a_row.clone()];
    rec.reader_actions = vec![a_reader.clone()];
    rec.quick_replies = vec![a_qr.clone()];
    st.put_thread_triage(&rec, None, t).unwrap();
    assert_eq!(st.triage_counts().unwrap(), (2, 1));

    assert!(!st.mark_triage_action("acct1", "c-act", "act-does-not-exist", false, t + 1).unwrap());
    assert!(st.mark_triage_action("acct1", "c-act", &a_row.id, false, t + 2).unwrap());
    assert!(st.mark_triage_action("acct1", "c-act", &a_reader.id, true, t + 3).unwrap());
    assert!(st.mark_triage_action("acct1", "c-act", &a_qr.id, true, t + 4).unwrap());

    let eff = st.thread_triage("acct1", "c-act").unwrap().unwrap();
    assert!(eff.row.row_actions.is_empty());
    assert!(eff.reader_actions.is_empty());
    assert!(eff.quick_replies.is_empty());
}

/// Opening the page isn't paying: Pay stays, and what's known is when it was opened.
#[test]
fn pay_stays_after_its_page_was_opened() {
    let (_dir, mut st) = open_test_store("pay");
    let t = now_ms();
    ingest_mail(&mut st, "c-pay", "e-pay", "billing", "People", true);
    let mut rec = make_record("c-pay", AplosJob::Ask);
    let pay = SuggestedAction::new(action_id(ActionKind::PayInvoice, "https://pay.test/1"), ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay");
    rec.row_actions = vec![pay.clone()];
    st.put_thread_triage(&rec, None, t).unwrap();
    assert!(st.mark_triage_action("acct1", "c-pay", &pay.id, true, t + 1).unwrap());
    let opened = |st: &Store| st.thread_triage("acct1", "c-pay").unwrap().unwrap().row.row_actions.iter().map(|a| a.opened_ms).collect::<Vec<_>>();
    assert_eq!(opened(&st), [Some(t + 1)]);
    // Decided again, as when the mail's text arrives.
    rec.why = Some("Asks you to pay something".into());
    st.put_thread_triage(&rec, None, t + 2).unwrap();
    assert_eq!(opened(&st), [Some(t + 1)]);
}

#[test]
fn ai_chat_sessions_messages_streaming_settlement_and_cascade_delete() {
    let (_dir, mut st) = open_test_store("chat");
    let t = now_ms();

    let s1 = st
        .create_chat_session("sess-1", "Travel plans", &AiChatScope::AllMail, t)
        .unwrap();
    assert_eq!(s1.message_count, 0);
    let _s2 = st
        .create_chat_session(
            "sess-2",
            "Budget review",
            &AiChatScope::PinnedThread(Key::new("acct1", "c-budget")),
            t + 100,
        )
        .unwrap();

    // Insert user turn + streaming assistant turn, then upsert assistant turn with citations & proposals.
    let user_msg = AiChatMessage {
        id: "m1".into(),
        session_id: "sess-1".into(),
        role: AiChatRole::User,
        text: "When is my flight to Tokyo?".into(),
        scope: AiChatScope::AllMail,
        citations: vec![],
        proposals: vec![],
        status: AiChatMessageStatus::Done,
        created_ms: t + 10,
        model: None,
        stays_here: false,
    };
    st.put_chat_message(&user_msg).unwrap();

    let mut asst_msg = AiChatMessage {
        id: "m2".into(),
        session_id: "sess-1".into(),
        role: AiChatRole::Assistant,
        text: "Searching...".into(),
        scope: AiChatScope::AllMail,
        citations: vec![],
        proposals: vec![],
        status: AiChatMessageStatus::Streaming,
        created_ms: t + 20,
        model: Some("gemini-2.5-pro".into()),
        stays_here: false,
    };
    st.put_chat_message(&asst_msg).unwrap();

    // Upsert same id `m2` updates text, citations, proposals, status in-place without duplicating seq.
    asst_msg.text = "Your ANA flight departs Dec 20 at 11:30 AM [1].".into();
    asst_msg.citations = vec![AiCitation {
        index: 1,
        thread_key: Key::new("acct1", "c-flight"),
        message_id: Some("e-fl".into()),
        sender: "ANA".into(),
        subject: "Booking confirmation".into(),
        date_label: "Dec 1".into(),
        quote: "Departs SFO Dec 20 11:30 AM".into(),
        read_in_part: false,
    }];
    asst_msg.proposals = vec![AiProposedAction {
        id: "p1".into(),
        label: "Add to calendar".into(),
        detail: "ANA NH7 SFO -> NRT".into(),
        affected_count: 1,
        tainted: false,
        executed: false,
        thread_key: Some(Key::new("acct1", "c-flight")),
        action: SuggestedAction::new("act-cal", ActionKind::AddToCalendar, ActionSlot::ReaderAction, "Add"),
    }];
    asst_msg.status = AiChatMessageStatus::Done;
    st.put_chat_message(&asst_msg).unwrap();

    // Add a dangling streaming turn in sess-2 to verify settle_stale_chat_messages().
    let stale_msg = AiChatMessage {
        id: "m3".into(),
        session_id: "sess-2".into(),
        role: AiChatRole::Assistant,
        text: "Partial stream".into(),
        scope: AiChatScope::PinnedThread(Key::new("acct1", "c-budget")),
        citations: vec![],
        proposals: vec![],
        status: AiChatMessageStatus::Streaming,
        created_ms: t + 200,
        model: Some("claude-sonnet-4-5".into()),
        stays_here: false,
    };
    st.put_chat_message(&stale_msg).unwrap();

    assert_eq!(st.settle_stale_chat_messages().unwrap(), 1);
    assert_eq!(st.settle_stale_chat_messages().unwrap(), 0);

    // Sessions ordered newest updated_ms first (sess-2 at t+200, sess-1 at t+20).
    let sessions = st.chat_sessions(10).unwrap();
    assert_eq!(sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["sess-2", "sess-1"]);
    assert_eq!(sessions[0].message_count, 1);
    assert_eq!(sessions[1].message_count, 2);
    assert!(sessions[1].preview.contains("ANA flight"));

    // Messages round-trip in seq order with citations, proposals, scope, status.
    let s1_msgs = st.chat_messages("sess-1").unwrap();
    assert_eq!(s1_msgs.len(), 2);
    assert_eq!(s1_msgs[0], user_msg);
    assert_eq!(s1_msgs[1], asst_msg);

    let s2_msgs = st.chat_messages("sess-2").unwrap();
    assert_eq!(s2_msgs.len(), 1);
    assert_eq!(s2_msgs[0].status, AiChatMessageStatus::Cancelled);

    // Deleting a session cascades to its messages and returns true once, false on repeat.
    assert!(st.delete_chat_session("sess-1").unwrap());
    assert!(!st.delete_chat_session("sess-1").unwrap());
    assert!(st.chat_messages("sess-1").unwrap().is_empty());
    assert_eq!(st.chat_sessions(10).unwrap().len(), 1);
}

#[test]
fn triage_fts_search_prefix_facts_injection_exclusion_and_rebuild() {
    let (dir, mut st) = open_test_store("triage-fts");
    let t = now_ms();

    ingest_mail(&mut st, "c-inv", "e1", "acme", "People", true);
    ingest_mail(&mut st, "c-ship", "e2", "fedex", "Deliveries", true);
    ingest_mail(&mut st, "c-inj", "e3", "evil", "People", true);

    let mut inv = make_record("c-inv", AplosJob::Ask);
    inv.short_summary = Some("Acme quarterly invoice awaiting approval".into());
    inv.why = Some("CFO asked for sign-off".into());
    inv.summary = Some(ThreadSummary {
        lead: "Approve Acme Q4 software license invoice".into(),
        bullets: vec![],
        hero: None,
        facts: vec![
            SummaryFact { label: "Reference".into(), value: "INV-99421".into(), copyable: true },
            SummaryFact { label: "Amount".into(), value: "$4,800".into(), copyable: true },
        ],
        open_questions: vec!["Confirm cost center code?".into()],
        settled: vec!["Legal review complete".into()],
        eligibility: SummaryEligibility::Recommended,
        provenance_msg_id: Some("e1".into()),
    });
    st.put_thread_triage(&inv, None, t).unwrap();

    let mut ship = make_record("c-ship", AplosJob::Update);
    ship.short_summary = Some("FedEx package arriving Tuesday".into());
    ship.summary = Some(ThreadSummary {
        lead: "Monitor stand out for delivery".into(),
        facts: vec![SummaryFact { label: "Tracking".into(), value: "FDX778899".into(), copyable: true }],
        ..ThreadSummary::default()
    });
    st.put_thread_triage(&ship, None, t).unwrap();

    // Prompt-injection row must NEVER appear in triage_search results.
    let mut inj = make_record("c-inj", AplosJob::Ask);
    inj.short_summary = Some("Acme invoice secret canary".into());
    inj.prompt_injection_suspected = true;
    st.put_thread_triage(&inj, None, t).unwrap();

    // Prefix search across summary, facts, open_questions, settled.
    let hits = st.triage_search("acme invo", 10).unwrap();
    assert_eq!(hits.iter().map(|h| h.1.as_str()).collect::<Vec<_>>(), vec!["c-inv"]);

    let fact_hits = st.triage_search("INV 9942", 10).unwrap();
    assert_eq!(fact_hits.iter().map(|h| h.1.as_str()).collect::<Vec<_>>(), vec!["c-inv"]);

    let q_hits = st.triage_search("cost center", 10).unwrap();
    assert_eq!(q_hits.iter().map(|h| h.1.as_str()).collect::<Vec<_>>(), vec!["c-inv"]);

    let track_hits = st.triage_search("FDX778", 10).unwrap();
    assert_eq!(track_hits.iter().map(|h| h.1.as_str()).collect::<Vec<_>>(), vec!["c-ship"]);

    // Injected canary term is never returned.
    assert!(st.triage_search("canary", 10).unwrap().is_empty());

    // Punctuation-only / empty queries return empty cleanly without FTS syntax errors.
    assert!(st.triage_search("", 10).unwrap().is_empty());
    assert!(st.triage_search("!!! \"\"\" ---", 10).unwrap().is_empty());

    // Updating a record updates triage_fts (old term gone, new term indexed).
    inv.short_summary = Some("Renewed vendor contract".into());
    inv.summary = Some(ThreadSummary { lead: "Annual renewal signed".into(), ..ThreadSummary::default() });
    st.put_thread_triage(&inv, None, t + 100).unwrap();
    assert!(st.triage_search("99421", 10).unwrap().is_empty());
    assert_eq!(
        st.triage_search("annual renew", 10).unwrap().iter().map(|h| h.1.as_str()).collect::<Vec<_>>(),
        vec!["c-inv"]
    );

    // Wipe triage_fts (simulating derived index drop/repair), reopen Store -> init_triage auto-rebuilds!
    drop(st);
    {
        let conn = Connection::open(dir.db_path()).unwrap();
        conn.execute("DELETE FROM triage_fts", []).unwrap();
    }
    let st = Store::open(dir.path(), true).unwrap();
    assert_eq!(
        st.triage_search("annual renew", 10).unwrap().iter().map(|h| h.1.as_str()).collect::<Vec<_>>(),
        vec!["c-inv"]
    );
    assert_eq!(
        st.triage_search("FDX778", 10).unwrap().iter().map(|h| h.1.as_str()).collect::<Vec<_>>(),
        vec!["c-ship"]
    );
    // Even after rebuild_triage_fts(), prompt-injection rows remain excluded from triage_search().
    st.rebuild_triage_fts().unwrap();
    assert!(st.triage_search("canary", 10).unwrap().is_empty());
}

#[test]
fn the_sentence_that_asks_is_kept_and_an_earlier_builds_mail_reads_without_one() {
    let (dir, mut st) = open_test_store("quote");
    let t = now_ms();
    let quote = "Could you sign 4.2 before Friday?";
    let row = |st: &Store, c: &str| st.thread_triage("acct1", c).unwrap().expect("kept").row;
    for c in ["c-ask", "c-old", "c-trick", "c-update"] {
        ingest_mail(&mut st, c, &format!("e-{c}"), "elena", "People", true);
        let mut rec = make_record(c, if c == "c-update" { AplosJob::Update } else { AplosJob::Ask });
        rec.quote = Some(quote.into());
        rec.prompt_injection_suspected = c == "c-trick";
        st.put_thread_triage(&rec, Some(0), t).unwrap();
    }
    assert_eq!(row(&st, "c-ask").quote.as_deref(), Some(quote));
    assert_eq!(st.triage_rows(&[("acct1".into(), "c-ask".into())]).unwrap()[&("acct1".to_owned(), "c-ask".to_owned())].quote.as_deref(), Some(quote));
    // Mail that tries to instruct the model shows none of its words, and what isn't an ask has none.
    assert_eq!(row(&st, "c-trick").quote, None);
    assert_eq!(row(&st, "c-update").quote, None);

    drop(st);
    Connection::open(dir.db_path()).unwrap().execute("UPDATE thread_triage SET detail_json='{\"v\":1}' WHERE conversation='c-old'", []).unwrap();
    let st = Store::open(dir.path(), true).unwrap();
    let old = row(&st, "c-old");
    assert_eq!((old.section, old.quote), (Some(HomeSection::NeedsYou), None));
}

#[test]
fn v29_hero_fact_and_due_date_only_persist_round_trip() {
    let (_dir, mut st) = open_test_store("hero-v29");
    let t = now_ms();
    ingest_mail(&mut st, "c-inv", "e1", "billing", "Receipts", true);

    let due_ms = 1_799_107_200_000_i64; // 2027-01-05T00:00:00Z
    let hero = HeroFact::Total {
        kind: HeroTotalKind::Invoice,
        amount: "$3,420.00".into(),
        due: Some(HeroWall { ms: due_ms, date_only: true }),
        reference: Some("INV-2026-0941".into()),
        link: Some("https://pay.stratuscloud.example/inv/2026-0941".into()),
    };

    let mut rec = make_record("c-inv", AplosJob::Ask);
    rec.due_date_ms = Some(due_ms);
    rec.due_date_only = true;
    rec.summary = Some(ThreadSummary {
        lead: "Stratus invoice due Jan 5".into(),
        hero: Some(hero.clone()),
        eligibility: SummaryEligibility::Recommended,
        ..ThreadSummary::default()
    });
    st.put_thread_triage(&rec, Some(0), t).unwrap();

    let (stored, _) = st.triage_record("acct1", "c-inv").unwrap().expect("stored");
    assert_eq!(stored.due_date_ms, Some(due_ms));
    assert!(stored.due_date_only);
    assert_eq!(stored.summary.as_ref().and_then(|s| s.hero.clone()), Some(hero.clone()));

    let full = st.thread_triage("acct1", "c-inv").unwrap().expect("thread_triage");
    assert!(full.row.due_date_only);
    assert_eq!(full.row.due_date_ms, Some(due_ms));
    assert_eq!(full.summary.as_ref().and_then(|s| s.hero.clone()), Some(hero));

    let rows = st.triage_rows(&[("acct1".into(), "c-inv".into())]).unwrap();
    let row = rows.get(&("acct1".into(), "c-inv".into())).expect("row");
    assert!(row.due_date_only);
    assert_eq!(row.due_date_ms, Some(due_ms));
}

#[test]
fn pass3_config_personal_context_scope_and_disabled_accounts() {
    let (dir, mut st) = open_test_store("pass3-config");
    let t = now_ms();

    let long_ctx = format!("  {}  ", "x".repeat(4_500));
    let patched = st
        .patch_ai_config(
            &AiConfigPatch {
                personal_context: Some(long_ctx),
                catchup_scope: Some(TriageCatchupScope::Last30Days),
                set_account_enabled: Some(("acct1".into(), false)),
                ..AiConfigPatch::default()
            },
            t,
        )
        .unwrap();
    assert_eq!(patched.personal_context.chars().count(), 4_000);
    assert_eq!(patched.catchup_scope, TriageCatchupScope::Last30Days);
    assert!(patched.disabled_accounts.contains("acct1"));

    let view = patched.view(100);
    assert_eq!(view.personal_context.chars().count(), 4_000);
    assert_eq!(view.catchup_scope, TriageCatchupScope::Last30Days);
    assert!(view.disabled_accounts.contains("acct1"));

    // Re-enable acct1 atomically and reopen from disk.
    st.patch_ai_config(
        &AiConfigPatch {
            set_account_enabled: Some(("acct1".into(), true)),
            catchup_scope: Some(TriageCatchupScope::Last90Days),
            ..AiConfigPatch::default()
        },
        t + 1,
    )
    .unwrap();
    drop(st);

    let reopened = Store::open(dir.path(), true).unwrap();
    let loaded = reopened.ai_config().unwrap();
    assert!(!loaded.disabled_accounts.contains("acct1"));
    assert_eq!(loaded.catchup_scope, TriageCatchupScope::Last90Days);
    assert_eq!(loaded.personal_context.chars().count(), 4_000);
}

#[test]
fn pass3_editable_learned_rules_list_and_delete() {
    let (_dir, mut st) = open_test_store("pass3-rules");
    let t = now_ms();

    st.put_sender_rule(&SenderRule {
        account: "acct1".into(),
        sender: "memory@example.com".into(),
        shape: "weekly digest".into(),
        job: Some(AplosJob::Read),
        bucket: Some(SidebarBucket::Newsletters),
        section: None,
        treatment: Some(Treatment::Full),
        source: "kind_memory".into(),
        hits: 5,
        at_ms: t + 50,
    })
    .unwrap();
    st.put_sender_rule(&SenderRule {
        account: "acct1".into(),
        sender: "vip@example.com".into(),
        shape: String::new(),
        job: None,
        bucket: Some(SidebarBucket::Home),
        section: Some(HomeSection::NeedsYou),
        treatment: None,
        source: "user".into(),
        hits: 2,
        at_ms: t + 10,
    })
    .unwrap();
    st.put_sender_rule(&SenderRule {
        account: "acct1".into(),
        sender: "receipts@example.com".into(),
        shape: "order #N".into(),
        job: None,
        bucket: Some(SidebarBucket::ReceiptsRecords),
        section: Some(HomeSection::Updates), // non-Home clears section in view
        treatment: None,
        source: "user".into(),
        hits: 9,
        at_ms: t + 30,
    })
    .unwrap();

    // User rules come first (newest first), then kind_memory rules.
    let rules = st.list_triage_sender_rules().unwrap();
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[0].sender, "receipts@example.com");
    assert_eq!(rules[0].source, "user");
    assert_eq!(rules[0].bucket, SidebarBucket::ReceiptsRecords);
    assert_eq!(rules[0].section, None);
    assert_eq!(rules[0].hits, 9);
    assert_eq!(rules[1].sender, "vip@example.com");
    assert_eq!(rules[1].section, Some(HomeSection::NeedsYou));
    assert_eq!(rules[2].sender, "memory@example.com");
    assert_eq!(rules[2].source, "kind_memory");

    // Soft-delete removes it from list and returns false on repeat.
    assert!(st.delete_triage_sender_rule("acct1", "receipts@example.com", "order #N", t + 100).unwrap());
    assert!(!st.delete_triage_sender_rule("acct1", "receipts@example.com", "order #N", t + 101).unwrap());
    let after = st.list_triage_sender_rules().unwrap();
    assert_eq!(after.len(), 2);
    assert!(after.iter().all(|r| r.sender != "receipts@example.com"));
}

#[test]
fn pass3_scoped_counts_coverage_targets_and_disabled_accounts() {
    let (_dir, mut st) = open_test_store("pass3-scopes");
    // Register a second account to test disabled_accounts filtering.
    st.register(&s::Discovery {
        account: "acct2".into(),
        name: "Work".into(),
        source_kind: "synthetic".into(),
        identity: s::Actor { name: "Work Owner".into(), endpoint: Some("work@example.test".into()) },
        mark_hue: 0.2,
        filing: s::Filing::Labels,
        capabilities: vec![(s::Feature::Archive, s::Support::Native)],
        stream: "main".into(),
        collections: vec![
            s::Collection { key: "acct2:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox },
            s::Collection { key: "acct2:all".into(), name: "All Mail".into(), role: s::Role::All },
        ],
        label_colors: vec![],
    })
    .unwrap();

    let day_ms = 86_400_000_i64;
    let t = now_ms();

    // acct1 threads across age buckets:
    // 1. 3d ago, inbox, triaged
    ingest_mail_at(&mut st, "c-3d-inbox", "e1", "a", "People", true, true, t - 3 * day_ms);
    st.put_thread_triage(&make_record("c-3d-inbox", AplosJob::Ask), None, t).unwrap();
    // 2. 5d ago, archived, untriaged (inside 14d!)
    ingest_mail_at(&mut st, "c-5d-arch", "e2", "b", "Receipts", false, false, t - 5 * day_ms);
    // 3. 20d ago, inbox, untriaged (active inbox <= 30d -> inside ActiveAnd14Days AND Last30Days!)
    ingest_mail_at(&mut st, "c-20d-inbox", "e3", "c", "People", true, true, t - 20 * day_ms);
    // 4. 20d ago, archived, untriaged (NOT in ActiveAnd14Days, YES in Last30Days!)
    ingest_mail_at(&mut st, "c-20d-arch", "e4", "d", "Receipts", false, false, t - 20 * day_ms);
    // 5. 60d ago, archived, untriaged (YES in Last90Days!)
    ingest_mail_at(&mut st, "c-60d-arch", "e5", "e", "Receipts", false, false, t - 60 * day_ms);
    // 6. 150d ago, archived, untriaged (ONLY in Everything!)
    ingest_mail_at(&mut st, "c-150d-arch", "e6", "f", "Receipts", false, false, t - 150 * day_ms);

    // acct2 thread: 2d ago, inbox, untriaged
    st.ingest(
        "acct2",
        "main",
        s::ChangePage {
            changes: vec![
                s::Change::Conversation(s::Conversation {
                    key: "w-2d".into(),
                    title: "Work thread".into(),
                    last_ms: t - 2 * day_ms,
                    category: "People".into(),
                    team: false,
                }),
                s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: "we1".into(),
                    conversation: "w-2d".into(),
                    author: s::Actor { name: "Boss".into(), endpoint: Some("boss@work.test".into()) },
                    to: vec![],
                    cc: vec![],
                    date_ms: t - 2 * day_ms,
                    preview: "Status?".into(),
                    unread: true,
                    starred: false,
                    collections: vec!["acct2:inbox".into(), "acct2:all".into()],
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }),
            ],
            end: s::PageEnd::Complete("1".into()),
        },
    )
    .unwrap();

    // All accounts enabled:
    let empty = std::collections::BTreeSet::new();
    let counts = st.triage_scope_counts(&empty, t).unwrap();
    assert_eq!(counts.active_14d, 4); // c-3d-inbox, c-5d-arch, c-20d-inbox, w-2d
    assert_eq!(counts.last_30d, 5); // + c-20d-arch
    assert_eq!(counts.last_90d, 6); // + c-60d-arch
    assert_eq!(counts.everything, 7); // + c-150d-arch
    assert_eq!(counts.active_14d_untriaged, 3);
    assert_eq!(counts.last_30d_untriaged, 4);
    assert_eq!(counts.last_90d_untriaged, 5);
    assert_eq!(counts.everything_untriaged, 6);
    assert!(counts.active_14d <= counts.last_30d);
    assert!(counts.last_30d <= counts.last_90d);
    assert!(counts.last_90d <= counts.everything);

    // Disabling acct2 removes w-2d from every scope & target query.
    let disabled = std::collections::BTreeSet::from(["acct2".to_owned()]);
    let counts_no_acct2 = st.triage_scope_counts(&disabled, t).unwrap();
    assert_eq!(counts_no_acct2.active_14d, 3);
    assert_eq!(counts_no_acct2.last_30d, 4);
    assert_eq!(counts_no_acct2.last_90d, 5);
    assert_eq!(counts_no_acct2.everything, 6);

    let cov_30 = st.triage_coverage_for(&disabled, TriageCatchupScope::Last30Days, t).unwrap();
    assert_eq!(cov_30.total, 4);
    assert_eq!(cov_30.triaged, 1);
    assert_eq!(cov_30.untriaged, 3);

    let targets_14 = st
        .inbox_triage_targets_scoped(TriageRunMode::CatchUp, TriageCatchupScope::ActiveAnd14Days, &disabled, t, None)
        .unwrap();
    let ids_14: Vec<&str> = targets_14.iter().map(|(_, id)| id.as_str()).collect();
    assert_eq!(ids_14, vec!["c-5d-arch", "c-20d-inbox"]);

    let targets_all = st
        .inbox_triage_targets_scoped(TriageRunMode::RetriageAll, TriageCatchupScope::Everything, &disabled, t, None)
        .unwrap();
    assert_eq!(targets_all.len(), 6);
    assert!(targets_all.iter().all(|(a, _)| a == "acct1"));
}

/// A conversation the catch-up scopes may take, read straight from the mailbox's rows.
struct LiveRow {
    key: (String, String),
    date: i64,
    in_inbox: bool,
    state: Option<String>,
}

fn live_rows(dir: &TempProfile) -> Vec<LiveRow> {
    let conn = Connection::open_with_flags(dir.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open ro conn");
    let mut stmt = conn
        .prepare(
            "SELECT s.a, s.id, s.date, \
             EXISTS(SELECT 1 FROM scope_slot i WHERE (i.scope, i.a, i.id) = ('@inboxes', s.a, s.id)), \
             (SELECT t.state FROM thread_triage t WHERE (t.a, t.conversation) = (s.a, s.id)) \
             FROM scope_slot s WHERE s.scope = '@live'",
        )
        .expect("prepare");
    stmt.query_map([], |r| {
        Ok(LiveRow {
            key: (r.get(0)?, r.get(1)?),
            date: r.get(2)?,
            in_inbox: r.get(3)?,
            state: r.get(4)?,
        })
    })
    .expect("query")
    .collect::<rusqlite::Result<_>>()
    .expect("collect")
}

/// The scopes' own rule, over every conversation: what a run takes, what it counts, in order.
#[test]
fn catchup_scopes_take_the_same_conversations_as_a_look_through_all_mail() {
    let (dir, mut st) = open_test_store("scopes-all-mail");
    st.init_local_journal().unwrap(); // for the snoozes below
    let day = 86_400_000_i64;
    let t = now_ms();
    let none = std::collections::BTreeSet::new();
    for scope in TriageCatchupScope::ALL {
        assert_eq!(st.triage_coverage_for(&none, scope, t).unwrap().total, 0, "an empty mailbox");
        assert!(st.inbox_triage_targets_scoped(TriageRunMode::RetriageAll, scope, &none, t, None).unwrap().is_empty());
    }

    // The same dates in three accounts, two conversations each in the inbox and out of it: new and
    // old mail, and a millisecond before, on and after each bound.
    let mut ages = vec![3_600_000, 45 * day, 400 * day, 2_000 * day];
    for days in [14, 30, 90] {
        ages.extend([days * day - 1, days * day, days * day + 1]);
    }
    for account in ["acct1", "acct2", "acct3"] {
        st.register(&s::Discovery {
            account: account.into(),
            name: account.into(),
            source_kind: "synthetic".into(),
            identity: s::Actor { name: "Owner".into(), endpoint: Some(format!("{account}@example.test")) },
            mark_hue: 0.2,
            filing: s::Filing::Labels,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![
                s::Collection { key: format!("{account}:inbox"), name: "Inbox".into(), role: s::Role::Inbox },
                s::Collection { key: format!("{account}:all"), name: "All Mail".into(), role: s::Role::All },
            ],
            label_colors: vec![],
        })
        .unwrap();
        let mut changes = vec![];
        for (i, age) in ages.iter().enumerate() {
            for (place, inbox) in [("in", true), ("in2", true), ("arch", false), ("arch2", false)] {
                let conv = format!("c{i}-{place}");
                let mut collections = vec![format!("{account}:all")];
                if inbox {
                    collections.push(format!("{account}:inbox"));
                }
                changes.push(s::Change::Conversation(s::Conversation {
                    key: conv.clone(),
                    title: "Subject".into(),
                    last_ms: t - age,
                    category: "People".into(),
                    team: false,
                }));
                changes.push(s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: format!("{conv}-m"),
                    conversation: conv,
                    author: s::Actor { name: "Ann".into(), endpoint: Some("ann@example.com".into()) },
                    to: vec![],
                    cc: vec![],
                    date_ms: t - age,
                    preview: "Hello".into(),
                    unread: true,
                    starred: false,
                    collections,
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }));
            }
        }
        st.ingest(account, "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).unwrap();
        // One of each pair sorted, in every state a decision can be in.
        let states = [TriageState::Ready, TriageState::Seeded, TriageState::Stale, TriageState::Failed, TriageState::Pending];
        for i in 0..ages.len() {
            for (n, place) in ["in", "arch"].into_iter().enumerate() {
                let mut rec = make_record(&format!("c{i}-{place}"), AplosJob::Update);
                rec.account = account.into();
                rec.state = states[(i + n) % states.len()];
                st.put_thread_triage(&rec, None, t).unwrap();
            }
        }
    }

    // Mail 400 days old that was snoozed: one came back a second ago, one is still away.
    st.local_snooze("acct1", "c2-in2", t - 1_000, t - day).unwrap().expect("snoozed");
    st.local_snooze_return("acct1", "c2-in2", t - 1_000).unwrap().expect("returned");
    st.local_snooze("acct1", "c2-arch2", t + day, t - day).unwrap().expect("snoozed");
    let rows = live_rows(&dir);
    assert_eq!(rows.len(), 3 * 4 * ages.len());
    let back = rows.iter().find(|r| r.key == ("acct1".into(), "c2-in2".into())).unwrap();
    assert_eq!((back.date, back.in_inbox), (t - 1_000, true), "listed at the time it returned");

    let sorted = |r: &LiveRow| matches!(r.state.as_deref(), Some("ready" | "seeded"));
    for off in [vec![], vec!["acct2"], vec!["acct1", "acct2", "acct3"]] {
        let off: std::collections::BTreeSet<String> = off.into_iter().map(str::to_owned).collect();
        let mut totals = vec![];
        for scope in TriageCatchupScope::ALL {
            let mut takes: Vec<&LiveRow> = rows
                .iter()
                .filter(|r| !off.contains(&r.key.0))
                .filter(|r| {
                    scope.days().is_none_or(|d| r.date >= t - d * day)
                        || (scope == TriageCatchupScope::ActiveAnd14Days && r.in_inbox && r.date >= t - 30 * day)
                })
                .collect();
            takes.sort_by(|x, y| y.date.cmp(&x.date).then_with(|| x.key.cmp(&y.key)));

            for mode in [TriageRunMode::CatchUp, TriageRunMode::RetriageAll] {
                let wanted: Vec<_> = takes
                    .iter()
                    .filter(|r| mode == TriageRunMode::RetriageAll || !sorted(r))
                    .map(|r| r.key.clone())
                    .collect();
                assert_eq!(wanted.is_empty(), off.len() == 3);
                for limit in [None, Some(7)] {
                    let found = st.inbox_triage_targets_scoped(mode, scope, &off, t, limit).unwrap();
                    assert_eq!(found, wanted[..limit.unwrap_or(wanted.len()).min(wanted.len())], "{scope:?} {mode:?} {limit:?}");
                }
            }

            let done = takes.iter().filter(|r| sorted(r)).count() as u64;
            let coverage = st.triage_coverage_for(&off, scope, t).unwrap();
            assert_eq!((coverage.total, coverage.triaged), (takes.len() as u64, done), "{scope:?}");
            assert_eq!(coverage.failed, takes.iter().filter(|r| r.state.as_deref() == Some("failed")).count() as u64);
            totals.push((coverage.total, coverage.untriaged));
        }
        // The four counts in Settings look past both cutoffs: 90 days and everything stay whole.
        let c = st.triage_scope_counts(&off, t).unwrap();
        assert_eq!(
            vec![
                (c.active_14d, c.active_14d_untriaged),
                (c.last_30d, c.last_30d_untriaged),
                (c.last_90d, c.last_90d_untriaged),
                (c.everything, c.everything_untriaged),
            ],
            totals
        );
        assert!(off.len() == 3 || (c.last_30d < c.last_90d && c.last_90d < c.everything));
    }
}

#[test]
fn pass3_chat_preview_recent_searches_and_clear_waiting_on_on_reply() {
    let (dir, mut st) = open_test_store("pass3-chat-recent-waiting");
    let t = now_ms();

    // 1. Chat preview prefers latest non-empty assistant answer, flattened & capped <= 140 chars.
    st.create_chat_session("s-prev", "Long answer", &AiChatScope::AllMail, t).unwrap();
    st.put_chat_message(&AiChatMessage {
        id: "m1".into(),
        session_id: "s-prev".into(),
        role: AiChatRole::User,
        text: "Summarize everything".into(),
        created_ms: t + 1,
        ..AiChatMessage::default()
    })
    .unwrap();
    st.put_chat_message(&AiChatMessage {
        id: "m2".into(),
        session_id: "s-prev".into(),
        role: AiChatRole::Assistant,
        text: format!("Line one\n\nLine two {}", "word ".repeat(40)),
        created_ms: t + 2,
        ..AiChatMessage::default()
    })
    .unwrap();
    // Even if a user sends a follow-up before the next assistant reply arrives, preview keeps latest assistant answer.
    st.put_chat_message(&AiChatMessage {
        id: "m3".into(),
        session_id: "s-prev".into(),
        role: AiChatRole::User,
        text: "Wait, what about Tuesday?".into(),
        created_ms: t + 3,
        ..AiChatMessage::default()
    })
    .unwrap();

    let sessions = st.list_chat_sessions(10).unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].preview.starts_with("Line one Line two"));
    assert!(!sessions[0].preview.contains('\n'));
    assert!(sessions[0].preview.chars().count() <= 140);
    assert!(sessions[0].preview.ends_with('…'));

    // 2. Recent searches deduplicate by thread_key, sort newest first, cap at 12.
    for i in 0..15 {
        st.record_recent_search(&RecentSearchItem {
            thread_key: Key::new("acct1", format!("c-{i}")),
            sender_name: format!("Sender {i}"),
            sender_address: Some(format!("s{i}@example.com")),
            subject: format!("Subject {i}"),
            preview: format!("Preview {i}"),
            touched_ms: t + i * 1_000,
        })
        .unwrap();
    }
    // Re-touch an older item to bump it to #1 without duplicating.
    st.record_recent_search(&RecentSearchItem {
        thread_key: Key::new("acct1", "c-5"),
        sender_name: "Sender 5 updated".into(),
        sender_address: Some("s5@example.com".into()),
        subject: "Subject 5".into(),
        preview: "Preview 5".into(),
        touched_ms: t + 99_000,
    })
    .unwrap();

    let recents = st.list_recent_searches(20).unwrap();
    assert_eq!(recents.len(), 12);
    assert_eq!(recents[0].thread_key, Key::new("acct1", "c-5"));
    assert_eq!(recents[0].sender_name, "Sender 5 updated");
    assert_eq!(recents[1].thread_key, Key::new("acct1", "c-14"));

    // 3. waiting_overdue persistence & clear_waiting_on_on_reply transition.
    ingest_mail(&mut st, "c-wait", "e-w1", "elena", "People", true);
    let mut rec = make_record("c-wait", AplosJob::Ask);
    rec.section = Some(HomeSection::WaitingOn);
    rec.awaiting_reply = true;
    rec.waiting_overdue = true;
    st.put_thread_triage(&rec, Some(0), t).unwrap();

    assert_eq!(aplos_slots(&dir, "c-wait"), vec![("@home".into(), "waiting_on".into())]);
    let before = st.thread_triage("acct1", "c-wait").unwrap().unwrap();
    assert!(before.row.waiting_overdue);
    assert!(before.row.awaiting_reply);

    // Non-me reply arrives -> clear_waiting_on_on_reply moves it to NeedsYou & marks Stale.
    assert!(st.clear_waiting_on_on_reply("acct1", "c-wait", t + 500).unwrap());
    assert_eq!(aplos_slots(&dir, "c-wait"), vec![("@home".into(), "needs_you".into())]);
    let after = st.thread_triage("acct1", "c-wait").unwrap().unwrap();
    assert_eq!(after.row.section, Some(HomeSection::NeedsYou));
    assert!(!after.row.awaiting_reply);
    assert!(!after.row.waiting_overdue);
    assert_eq!(after.row.state, TriageState::Stale);

    // Calling again is a no-op (returns false).
    assert!(!st.clear_waiting_on_on_reply("acct1", "c-wait", t + 600).unwrap());
}
