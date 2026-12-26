//! Pre-seeded, handcrafted-quality AI triage for synthetic demo accounts (`INBOX_DEMO=1`).
//!
//! Populates `thread_triage`, `triage_fts`, and the Aplos projection scopes (`@home` with its
//! four tabs + `@bucket:records`, `@bucket:newsletters`, `@bucket:everything_else`) so the demo
//! mailbox launches immediately rich, balanced, and searchable with zero API keys.
use crate::triage::{TriageCommit, TriageRecord};
use crate::{Result, Store};
use inbox_api::{Key, LocalClock};
use inbox_api::triage::{
    ActionEmphasis, ActionKind, ActionSlot, AiChatMessage, AiChatMessageStatus, AiChatRole,
    AiChatScope, AiCitation, AplosJob, ConfirmationPolicy, DecidedBy, HeroBookingKind, HeroFact,
    HeroPackageStage, HeroTotalKind, HeroWall, HomeSection, RecentSearchItem,
    SHORT_SUMMARY_MAX_CHARS, SidebarBucket, SuggestedAction, SummaryEligibility, SummaryFact,
    ThreadSummary, Treatment, TriageRunMode, TriageState, action_id,
};
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;

const DEMO_MODEL: &str = "aplos-demo-seed-v1";
const DEMO_PROMPT_VERSION: u32 = 1;
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

impl Store {
    /// Seeds realistic AI triage records for every un-triaged conversation in `synthetic`
    /// accounts, rebuilds `triage_fts`, and reconciles Aplos projection scopes.
    pub fn seed_demo_triage(&mut self, now_ms: i64) -> Result<usize> {
        seed_demo_triage(self, now_ms)
    }

    /// Re-triages specific conversations belonging to `synthetic` demo accounts using the
    /// handcrafted demo generator (`model = "aplos-demo-seed-v1"`, `state = Seeded`).
    /// Preserves `triage_overrides`, `triage_sender_rules`, `triage_learning`, and pins;
    /// dequeues processed keys from `triage_queue`; and republishes Aplos projection scopes.
    pub fn retriage_demo_keys(&mut self, keys: &[(String, String)], now_ms: i64) -> Result<Vec<(String, String)>> {
        if keys.is_empty() || !self.has_table("thread_triage")? {
            return Ok(Vec::new());
        }
        let candidates = load_synthetic_by_keys(self, keys)?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let mut updated = Vec::with_capacity(candidates.len());
        let mut any_written = false;
        let day = demo_clock(self, now_ms);
        for conv in &candidates {
            let mut rec = build_record(conv, &day);
            rec.decided_from_entry = self.triage_input_entry(&conv.account, &conv.id)?;
            match self.put_thread_triage(&rec, None, now_ms)? {
                TriageCommit::Written { .. } => {
                    any_written = true;
                    updated.push((conv.account.clone(), conv.id.clone()));
                }
                TriageCommit::Unchanged { .. } => {
                    updated.push((conv.account.clone(), conv.id.clone()));
                }
                TriageCommit::Stale => {}
            }
        }

        if !updated.is_empty() {
            self.dequeue_triage(&updated)?;
            if any_written {
                self.rebuild_triage_fts()?;
            }
            if self.indexed {
                let tx = self.db.transaction()?;
                for (a, c) in &updated {
                    tx.execute("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)", params![a, c])?;
                }
                crate::triage::reconcile_aplos(&tx)?;
                Store::publish(&tx, false)?;
                tx.commit()?;
            }
        }

        Ok(updated)
    }

    /// Runs demo triage across synthetic inbox conversations.
    /// - `CatchUp`: processes only synthetic inbox conversations without a fresh (`ready`/`seeded`)
    ///   triage decision, skipping already-triaged threads.
    /// - `RetriageAll`: refreshes all synthetic inbox conversations with handcrafted demo records
    ///   while preserving `triage_overrides`, `triage_sender_rules`, `triage_learning`, and pins.
    ///
    /// Returns `(processed_count, skipped_count, updated_pairs)`.
    #[allow(clippy::type_complexity)]
    pub fn retriage_demo_inbox(&mut self, mode: TriageRunMode, now_ms: i64) -> Result<(u64, u64, Vec<(String, String)>)> {
        if !self.has_table("thread_triage")? {
            return Ok((0, 0, Vec::new()));
        }

        let rows: Vec<(String, String, Option<String>)> = if self.has_table("scope_slot")? {
            let mut st = self.db.prepare(
                "SELECT s.a, s.id, t.state
                 FROM scope_slot s
                 JOIN accounts ac ON ac.id = s.a
                 LEFT JOIN thread_triage t ON (t.a, t.conversation) = (s.a, s.id)
                 WHERE s.scope = '@inboxes' AND ac.kind = 'synthetic'
                 ORDER BY s.date DESC, s.a, s.id",
            )?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?
        } else {
            let mut st = self.db.prepare(
                "SELECT c.a, c.id, t.state
                 FROM conversations c
                 JOIN accounts ac ON ac.id = c.a
                 LEFT JOIN thread_triage t ON (t.a, t.conversation) = (c.a, c.id)
                 WHERE ac.kind = 'synthetic'
                   AND EXISTS(
                       SELECT 1 FROM entries e
                       JOIN memberships m ON (m.a, m.entry) = (e.a, e.id)
                       JOIN collections b ON (b.a, b.id) = (m.a, m.box)
                       WHERE e.a = c.a AND e.conversation = c.id AND b.role = 'inbox'
                         AND NOT EXISTS(
                             SELECT 1 FROM memberships m2
                             JOIN collections b2 ON (b2.a, b2.id) = (m2.a, m2.box)
                             WHERE (m2.a, m2.entry) = (e.a, e.id) AND b2.role IN ('junk', 'trash')
                         )
                   )
                 ORDER BY c.last_ms DESC, c.a, c.id",
            )?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?
        };

        let mut to_process = Vec::new();
        let mut skipped = 0u64;
        for (a, id, state) in rows {
            match mode {
                TriageRunMode::CatchUp => {
                    if matches!(state.as_deref(), Some("ready" | "seeded" | "done")) {
                        skipped += 1;
                    } else {
                        to_process.push((a, id));
                    }
                }
                TriageRunMode::RetriageAll => {
                    to_process.push((a, id));
                }
            }
        }

        let updated = self.retriage_demo_keys(&to_process, now_ms)?;
        Ok((updated.len() as u64, skipped, updated))
    }
}

/// Inspects all conversations in `synthetic` accounts and writes handcrafted-quality
/// `TriageRecord`s (`TriageState::Seeded`, `DecidedBy::Decisions`) for any conversation that
/// does not yet have a `thread_triage` row. Idempotent: calling twice returns `Ok(0)` on the
/// second call.
pub fn seed_demo_triage(store: &mut Store, now_ms: i64) -> Result<usize> {
    if !store.has_table("thread_triage")? {
        return Ok(0);
    }

    let candidates = load_untriaged_synthetic(store)?;
    let mut written = 0usize;
    let day = demo_clock(store, now_ms);
    for conv in &candidates {
        let mut rec = build_record(conv, &day);
        rec.decided_from_entry = store.triage_input_entry(&conv.account, &conv.id)?;
        let commit = store.put_thread_triage(&rec, Some(0), now_ms)?;
        if matches!(commit, TriageCommit::Written { .. }) {
            written += 1;
        }
    }

    if written > 0 {
        store.rebuild_triage_fts()?;
        if store.indexed {
            let tx = store.db.transaction()?;
            crate::triage::reconcile_aplos(&tx)?;
            Store::publish(&tx, true)?;
            tx.commit()?;
        }
    }

    seed_demo_chats_and_searches(store, now_ms)?;

    Ok(written)
}

/// Seeds 5 realistic multi-turn demo chats (only when `ai_chat_sessions` is empty) and 5 real
/// `Last searched` entries (only when recent searches is empty) for profiles with synthetic demo
/// accounts. Idempotent on subsequent calls.
fn seed_demo_chats_and_searches(store: &mut Store, now_ms: i64) -> Result<()> {
    let has_synthetic: bool = store
        .db
        .query_row("SELECT EXISTS(SELECT 1 FROM accounts WHERE kind = 'synthetic')", [], |r| r.get(0))?;
    if !has_synthetic {
        return Ok(());
    }

    // 1. Seed 5 realistic multi-turn demo chats when ai_chat_sessions is empty.
    if store.has_table("ai_chat_sessions")? {
        let existing_chats: i64 =
            store.db.query_row("SELECT count(*) FROM ai_chat_sessions", [], |r| r.get(0))?;
        if existing_chats == 0 {
            seed_demo_chat_sessions(store, now_ms)?;
        }
    }

    // 2. Seed 5 real Last searched items pointing to real synthetic conversations when empty.
    if store.list_recent_searches(1)?.is_empty() {
        seed_demo_recent_searches(store, now_ms)?;
    }

    Ok(())
}

fn lookup_demo_conv(store: &Store, conv_id: &str) -> Result<Option<(String, String, String, String)>> {
    Ok(store
        .db
        .prepare_cached(
            "SELECT c.a, c.title,
                    coalesce(
                        (SELECT e.author FROM entries e LEFT JOIN accounts ac ON ac.id=e.a
                         WHERE e.a=c.a AND e.conversation=c.id
                           AND lower(trim(coalesce(e.endpoint,''))) != lower(trim(coalesce(ac.endpoint,'')))
                         ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                        (SELECT e.author FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                        ''
                    ),
                    coalesce((SELECT e.id FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1), '')
             FROM conversations c
             JOIN accounts ac ON ac.id = c.a
             WHERE ac.kind = 'synthetic' AND c.id = ?1
             LIMIT 1",
        )?
        .query_row([conv_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?)
}

fn make_demo_citation(
    store: &Store,
    index: u8,
    conv_id: &str,
    date_label: &str,
    quote: &str,
) -> Result<Option<AiCitation>> {
    let Some((account, subject, sender, msg_id)) = lookup_demo_conv(store, conv_id)? else {
        return Ok(None);
    };
    Ok(Some(AiCitation {
        index,
        thread_key: Key::new(account, conv_id),
        message_id: (!msg_id.is_empty()).then_some(msg_id),
        sender,
        subject,
        date_label: date_label.to_owned(),
        quote: quote.to_owned(),
        read_in_part: false,
    }))
}

fn seed_demo_chat_sessions(store: &mut Store, now_ms: i64) -> Result<()> {
    let min_ms: i64 = 60_000;

    // Chat 1: Unpaid invoices this month (multi-turn, 2 user + 2 assistant)
    {
        let t0 = now_ms - 42 * min_ms;
        store.create_chat_session("demo-chat-invoices", "unpaid invoices this month", &AiChatScope::AllMail, t0)?;
        let mut c1 = Vec::new();
        if let Some(c) = make_demo_citation(store, 1, "aplos-stratus-invoice", "Today", "Amount due: $3,420.00 (#INV-2026-0941)")? {
            c1.push(c);
        }
        if let Some(c) = make_demo_citation(store, 2, "aplos-vendor-credits", "3d ago", "Q4 committed-use credit of $600.00")? {
            c1.push(c);
        }
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-invoices-m1".into(),
            session_id: "demo-chat-invoices".into(),
            role: AiChatRole::User,
            text: "What unpaid invoices do I have this month?".into(),
            scope: AiChatScope::AllMail,
            citations: vec![],
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0,
            model: None,
            stays_here: false,
        })?;
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-invoices-m2".into(),
            session_id: "demo-chat-invoices".into(),
            role: AiChatRole::Assistant,
            text: "You have two unpaid invoices: Stratus Cloud #INV-2026-0941 for $3,420.00 (due in 3 days; awaiting Elena's $600.00 credit for $2,820.00 net) [1][2], and Studio North INV-2041 for €1.204,00.".into(),
            scope: AiChatScope::AllMail,
            citations: c1,
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0 + min_ms,
            model: Some(DEMO_MODEL.into()),
            stays_here: false,
        })?;
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-invoices-m3".into(),
            session_id: "demo-chat-invoices".into(),
            role: AiChatRole::User,
            text: "Should I wait for Elena's credit before paying Stratus?".into(),
            scope: AiChatScope::AllMail,
            citations: vec![],
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0 + 5 * min_ms,
            model: None,
            stays_here: false,
        })?;
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-invoices-m4".into(),
            session_id: "demo-chat-invoices".into(),
            role: AiChatRole::Assistant,
            text: "Yes — Elena confirmed the $600.00 Q4 credit 3 days ago, so nudge her for the revised #INV-2026-0941 PDF ($2,820.00 net) before paying.".into(),
            scope: AiChatScope::AllMail,
            citations: vec![],
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0 + 6 * min_ms,
            model: Some(DEMO_MODEL.into()),
            stays_here: false,
        })?;
    }

    // Chat 2: Flight confirmation for next week
    {
        let t0 = now_ms - 3 * HOUR_MS;
        store.create_chat_session("demo-chat-flight", "flight confirmation for next week", &AiChatScope::AllMail, t0)?;
        let mut cites = Vec::new();
        if let Some(c) = make_demo_citation(store, 1, "aplos-tokyo-flight", "Today", "ANA NH 107 SFO → HND, Ref K9M4TX")? {
            cites.push(c);
        }
        if let Some(c) = make_demo_citation(store, 2, "aplos-tokyo-hotel", "3d ago", "Hotel Aoyama Tokyo #HT-88210, Jan 12–16")? {
            cites.push(c);
        }
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-flight-m1".into(),
            session_id: "demo-chat-flight".into(),
            role: AiChatRole::User,
            text: "Find my flight confirmation and hotel booking for Tokyo.".into(),
            scope: AiChatScope::AllMail,
            citations: vec![],
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0,
            model: None,
            stays_here: false,
        })?;
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-flight-m2".into(),
            session_id: "demo-chat-flight".into(),
            role: AiChatRole::Assistant,
            text: "ANA NH 107 (SFO → HND, Seat 14A) departs Jan 11 at 12:20 PM PST and lands Jan 12 at 4:45 PM JST — Ref K9M4TX ($1,480.00 paid) [1]. Hotel Aoyama Tokyo (#HT-88210, Jan 12–16) is booked and awaiting 5:30 PM check-in confirmation [2].".into(),
            scope: AiChatScope::AllMail,
            citations: cites,
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0 + min_ms,
            model: Some(DEMO_MODEL.into()),
            stays_here: false,
        })?;
    }

    // Chat 3: Q3 budget sign-off status
    {
        let t0 = now_ms - 7 * HOUR_MS;
        store.create_chat_session("demo-chat-budget", "did Priya finalize the Q3 budget?", &AiChatScope::AllMail, t0)?;
        let mut cites = Vec::new();
        if let Some(c) = make_demo_citation(store, 1, "aplos-q3-budget", "Today", "Option B caps spend at $4,800/mo, Pro at $18/mo")? {
            cites.push(c);
        }
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-budget-m1".into(),
            session_id: "demo-chat-budget".into(),
            role: AiChatRole::User,
            text: "Did Priya finalize the Q3 Cloud & AI budget numbers?".into(),
            scope: AiChatScope::AllMail,
            citations: vec![],
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0,
            model: None,
            stays_here: false,
        })?;
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-budget-m2".into(),
            session_id: "demo-chat-budget".into(),
            role: AiChatRole::Assistant,
            text: "Finance validated AI inference cost under $1.35/user/mo on Groq Cloud, and Priya needs your green light on Option B ($4,800/mo cloud cap, $18/mo Pro tier) by 5:00 PM today [1].".into(),
            scope: AiChatScope::AllMail,
            citations: cites,
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0 + min_ms,
            model: Some(DEMO_MODEL.into()),
            stays_here: false,
        })?;
    }

    // Chat 4: Shipping status for orders
    {
        let t0 = now_ms - DAY_MS - 2 * HOUR_MS;
        store.create_chat_session("demo-chat-shipping", "shipping status for my orders", &AiChatScope::AllMail, t0)?;
        let mut cites = Vec::new();
        if let Some(c) = make_demo_citation(store, 1, "aplos-espresso-delivery", "Today", "Tracking PP84920173 out for delivery 1:00–3:00 PM")? {
            cites.push(c);
        }
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-shipping-m1".into(),
            session_id: "demo-chat-shipping".into(),
            role: AiChatRole::User,
            text: "What is the shipping status for my recent orders?".into(),
            scope: AiChatScope::AllMail,
            citations: vec![],
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0,
            model: None,
            stays_here: false,
        })?;
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-shipping-m2".into(),
            session_id: "demo-chat-shipping".into(),
            role: AiChatRole::Assistant,
            text: "Your Harbor Coffee & Gear order (#HC-40918, Fellow Stagg EKG Pro) is out for delivery today 1:00–3:00 PM via Parcelpath (PP84920173) [1]. Pinecone Books was already delivered to the porch.".into(),
            scope: AiChatScope::AllMail,
            citations: cites,
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0 + min_ms,
            model: Some(DEMO_MODEL.into()),
            stays_here: false,
        })?;
    }

    // Chat 5: Recent security alerts summary
    {
        let t0 = now_ms - 2 * DAY_MS;
        store.create_chat_session("demo-chat-security", "summarize recent security alerts", &AiChatScope::AllMail, t0)?;
        let mut cites = Vec::new();
        if let Some(c) = make_demo_citation(store, 1, "t0250", "Today", "Kestrel Bank verification code 705218")? {
            cites.push(c);
        }
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-security-m1".into(),
            session_id: "demo-chat-security".into(),
            role: AiChatRole::User,
            text: "Summarize my recent security alerts and sign-in codes.".into(),
            scope: AiChatScope::AllMail,
            citations: vec![],
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0,
            model: None,
            stays_here: false,
        })?;
        store.put_chat_message(&AiChatMessage {
            id: "demo-chat-security-m2".into(),
            session_id: "demo-chat-security".into(),
            role: AiChatRole::Assistant,
            text: "You received a Kestrel Bank verification code (705218, valid 10 min) [1] and a Forgeline CLI device code (W3K9-QT2F). One suspicious Postbox password-expiry email from p0stbox.example was isolated.".into(),
            scope: AiChatScope::AllMail,
            citations: cites,
            proposals: vec![],
            status: AiChatMessageStatus::Done,
            created_ms: t0 + min_ms,
            model: Some(DEMO_MODEL.into()),
            stays_here: false,
        })?;
    }

    Ok(())
}

fn seed_demo_recent_searches(store: &mut Store, now_ms: i64) -> Result<()> {
    const PREFERRED: [&str; 5] = [
        "aplos-stratus-invoice",
        "aplos-tokyo-flight",
        "aplos-q3-budget",
        "aplos-espresso-delivery",
        "aplos-sow-brandt",
    ];
    let offsets_ms = [
        14 * 60_000_i64,
        52 * 60_000_i64,
        2 * HOUR_MS + 15 * 60_000_i64,
        6 * HOUR_MS,
        DAY_MS + 3 * HOUR_MS,
    ];

    let mut chosen: Vec<(String, String, String, Option<String>, String, String)> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    // First gather preferred showcase threads that exist in this DB.
    {
        let mut st = store.db.prepare(
            "SELECT c.a, c.id, c.title,
                    coalesce(
                        (SELECT e.author FROM entries e LEFT JOIN accounts ac ON ac.id=e.a
                         WHERE e.a=c.a AND e.conversation=c.id
                           AND lower(trim(coalesce(e.endpoint,''))) != lower(trim(coalesce(ac.endpoint,'')))
                         ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                        (SELECT e.author FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                        ''
                    ),
                    coalesce(
                        (SELECT e.endpoint FROM entries e LEFT JOIN accounts ac ON ac.id=e.a
                         WHERE e.a=c.a AND e.conversation=c.id
                           AND lower(trim(coalesce(e.endpoint,''))) != lower(trim(coalesce(ac.endpoint,'')))
                         ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                        (SELECT e.endpoint FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1)
                    ),
                    coalesce(
                        (SELECT t.short_summary FROM thread_triage t WHERE t.a=c.a AND t.conversation=c.id AND t.prompt_injection=0),
                        (SELECT e.preview FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                        ''
                    )
             FROM conversations c
             JOIN accounts ac ON ac.id = c.a
             WHERE ac.kind = 'synthetic' AND c.id = ?1
             LIMIT 1",
        )?;
        for id in PREFERRED {
            if let Some(row) = st
                .query_row([id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })
                .optional()?
                && seen.insert((row.0.clone(), row.1.clone()))
            {
                let sender_name = if row.3.trim().is_empty() {
                    row.4.clone().unwrap_or_else(|| "Unknown".into())
                } else {
                    row.3
                };
                chosen.push((row.0, row.1, sender_name, row.4.filter(|s| !s.trim().is_empty()), row.2, row.5));
            }
        }
    }

    // Fill up to 5 from newest non-impostor synthetic conversations if needed.
    if chosen.len() < 5 {
        let mut st = store.db.prepare(
            "SELECT c.a, c.id, c.title,
                    coalesce((SELECT e.author FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1), ''),
                    (SELECT e.endpoint FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                    coalesce(
                        (SELECT t.short_summary FROM thread_triage t WHERE t.a=c.a AND t.conversation=c.id AND t.prompt_injection=0),
                        (SELECT e.preview FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC, e.id DESC LIMIT 1),
                        ''
                    )
             FROM conversations c
             JOIN accounts ac ON ac.id = c.a
             LEFT JOIN thread_triage t ON (t.a, t.conversation) = (c.a, c.id)
             WHERE ac.kind = 'synthetic' AND coalesce(t.prompt_injection, 0) = 0
             ORDER BY c.last_ms DESC, c.a, c.id
             LIMIT 12",
        )?;
        let rows: Vec<_> = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for row in rows {
            if chosen.len() >= 5 {
                break;
            }
            if seen.insert((row.0.clone(), row.1.clone())) {
                let sender_name = if row.3.trim().is_empty() {
                    row.4.clone().unwrap_or_else(|| "Unknown".into())
                } else {
                    row.3
                };
                chosen.push((row.0, row.1, sender_name, row.4.filter(|s| !s.trim().is_empty()), row.2, row.5));
            }
        }
    }

    for (idx, (account, id, sender_name, sender_address, subject, preview)) in chosen.into_iter().enumerate() {
        let offset = offsets_ms.get(idx).copied().unwrap_or((idx as i64 + 1) * HOUR_MS);
        store.record_recent_search(&RecentSearchItem {
            thread_key: Key::new(account, id),
            sender_name,
            sender_address,
            subject,
            preview: clamp_short(&preview),
            touched_ms: now_ms - offset,
        })?;
    }

    Ok(())
}

struct EntryInfo {
    id: String,
    author: String,
    endpoint: String,
    preview: String,
    unread: bool,
    from_me: bool,
    date_ms: i64,
}

struct InviteInfo {
    title: String,
    start_ms: i64,
    location: String,
}

struct ConvInfo {
    account: String,
    id: String,
    title: String,
    category: String,
    in_inbox: bool,
    entries: Vec<EntryInfo>,
    attachments: Vec<String>,
    invite: Option<InviteInfo>,
    has_unsubscribe: bool,
}

impl ConvInfo {
    fn newest(&self) -> Option<&EntryInfo> {
        self.entries.last()
    }

    fn latest_sender(&self) -> (&str, &str) {
        self.newest()
            .map_or(("", ""), |e| (e.author.as_str(), e.endpoint.as_str()))
    }

    fn external_sender(&self) -> (&str, &str) {
        self.entries
            .iter()
            .rev()
            .find(|e| !e.from_me)
            .or_else(|| self.newest())
            .map_or(("", ""), |e| (e.author.as_str(), e.endpoint.as_str()))
    }

    fn newest_id(&self) -> Option<String> {
        self.newest().map(|e| e.id.clone())
    }

    fn newest_preview(&self) -> &str {
        self.newest().map_or("", |e| e.preview.as_str())
    }

    fn is_unread(&self) -> bool {
        self.entries.iter().any(|e| e.unread)
    }

    fn last_from_me(&self) -> bool {
        self.newest().is_some_and(|e| e.from_me)
    }
}

fn load_untriaged_synthetic(store: &Store) -> Result<Vec<ConvInfo>> {
    let raw: Vec<(String, String, String, String, Option<String>)> = {
        let mut st = store.db.prepare(
            "SELECT c.a, c.id, c.title, c.category, ac.endpoint
             FROM conversations c
             JOIN accounts ac ON ac.id = c.a
             WHERE ac.kind = 'synthetic'
               AND NOT EXISTS (
                   SELECT 1 FROM thread_triage t WHERE t.a = c.a AND t.conversation = c.id
               )
             ORDER BY c.last_ms DESC, c.a, c.id",
        )?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    hydrate_conv_infos(store, raw)
}

fn load_synthetic_by_keys(store: &Store, keys: &[(String, String)]) -> Result<Vec<ConvInfo>> {
    let mut seen = HashSet::with_capacity(keys.len());
    let mut raw = Vec::with_capacity(keys.len());
    let mut st = store.db.prepare_cached(
        "SELECT c.a, c.id, c.title, c.category, ac.endpoint
         FROM conversations c
         JOIN accounts ac ON ac.id = c.a
         WHERE c.a = ?1 AND c.id = ?2 AND ac.kind = 'synthetic'",
    )?;
    for (a, id) in keys {
        if !seen.insert((a.as_str(), id.as_str())) {
            continue;
        }
        if let Some(row) = st
            .query_row(params![a, id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .optional()?
        {
            raw.push(row);
        }
    }
    hydrate_conv_infos(store, raw)
}

fn hydrate_conv_infos(
    store: &Store,
    raw: Vec<(String, String, String, String, Option<String>)>,
) -> Result<Vec<ConvInfo>> {
    let has_compose_headers: bool = store.has_table("compose_headers")?;
    let mut out = Vec::with_capacity(raw.len());

    for (account, id, title, category, own_addr) in raw {
        let own_lower = own_addr.unwrap_or_default().trim().to_ascii_lowercase();
        let entries: Vec<EntryInfo> = {
            let mut st = store.db.prepare_cached(
                "SELECT id, author, coalesce(endpoint, ''), preview, unread, date_ms
                 FROM entries
                 WHERE a = ?1 AND conversation = ?2
                 ORDER BY date_ms ASC, id ASC",
            )?;
            st.query_map(params![account, id], |r| {
                let endpoint: String = r.get(2)?;
                let from_me = !own_lower.is_empty()
                    && endpoint.trim().to_ascii_lowercase() == own_lower;
                Ok(EntryInfo {
                    id: r.get(0)?,
                    author: r.get(1)?,
                    endpoint,
                    preview: r.get(3)?,
                    unread: r.get(4)?,
                    from_me,
                    date_ms: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?
        };

        let in_inbox: bool = store
            .db
            .prepare_cached(
                "SELECT EXISTS(
                     SELECT 1 FROM entries e
                     JOIN memberships m ON (m.a, m.entry) = (e.a, e.id)
                     JOIN collections b ON (b.a, b.id) = (m.a, m.box)
                     WHERE e.a = ?1 AND e.conversation = ?2 AND b.role = 'inbox'
                 )",
            )?
            .query_row(params![account, id], |r| r.get(0))?;

        let attachments: Vec<String> = {
            let mut st = store.db.prepare_cached(
                "SELECT p.filename FROM entries e
                 JOIN parts p ON (p.a, p.entry) = (e.a, e.id)
                 WHERE e.a = ?1 AND e.conversation = ?2 AND p.filename IS NOT NULL
                 ORDER BY p.id",
            )?;
            st.query_map(params![account, id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };

        let invite: Option<InviteInfo> = store
            .db
            .prepare_cached(
                "SELECT i.title, i.start_ms, i.location FROM entries e
                 JOIN invites i ON (i.a, i.entry) = (e.a, e.id)
                 WHERE e.a = ?1 AND e.conversation = ?2
                 ORDER BY e.date_ms DESC LIMIT 1",
            )?
            .query_row(params![account, id], |r| {
                Ok(InviteInfo {
                    title: r.get(0)?,
                    start_ms: r.get(1)?,
                    location: r.get(2)?,
                })
            })
            .ok();

        let has_unsubscribe = if has_compose_headers {
            store
                .db
                .prepare_cached(
                    "SELECT EXISTS(
                         SELECT 1 FROM entries e
                         JOIN compose_headers h ON (h.a, h.entry) = (e.a, e.id)
                         WHERE e.a = ?1 AND e.conversation = ?2
                           AND coalesce(trim(h.unsub), '') != ''
                     )",
                )?
                .query_row(params![account, id], |r| r.get(0))?
        } else {
            false
        };

        out.push(ConvInfo {
            account,
            id,
            title,
            category,
            in_inbox,
            entries,
            attachments,
            invite,
            has_unsubscribe,
        });
    }

    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Action & Fact builders (strictly following 0/1/2 row restraint, <=16-char row labels,
// deterministic action_id, and distinct reader actions)
// ---------------------------------------------------------------------------------------------

fn act(kind: ActionKind, slot: ActionSlot, label: &str, payload: &str) -> SuggestedAction {
    let mut a = SuggestedAction::new(action_id(kind, payload), kind, slot, label);
    a.emphasis = match slot {
        ActionSlot::RowPrimary => ActionEmphasis::Primary,
        ActionSlot::RowSecondary => ActionEmphasis::Secondary,
        ActionSlot::ReaderAction => ActionEmphasis::Secondary,
        ActionSlot::QuickReply => ActionEmphasis::Quiet,
    };
    a
}

fn row_primary(kind: ActionKind, label: &str, payload: &str) -> SuggestedAction {
    act(kind, ActionSlot::RowPrimary, label, payload)
}

fn row_secondary(kind: ActionKind, label: &str, payload: &str) -> SuggestedAction {
    act(kind, ActionSlot::RowSecondary, label, payload)
}

fn reader_act(kind: ActionKind, label: &str, payload: &str) -> SuggestedAction {
    act(kind, ActionSlot::ReaderAction, label, payload)
}

fn quick_reply(label: &str, body: &str) -> SuggestedAction {
    let mut a = act(ActionKind::QuickReply, ActionSlot::QuickReply, label, body);
    a.draft_body = Some(body.to_owned());
    a
}

fn with_url(mut a: SuggestedAction, url: impl Into<String>) -> SuggestedAction {
    a.url = Some(url.into());
    a
}

fn with_code(mut a: SuggestedAction, code: impl Into<String>) -> SuggestedAction {
    a.code = Some(code.into());
    a
}

fn with_draft(mut a: SuggestedAction, draft: impl Into<String>) -> SuggestedAction {
    a.draft_body = Some(draft.into());
    a
}

fn with_detail(mut a: SuggestedAction, detail: impl Into<String>) -> SuggestedAction {
    a.detail = Some(detail.into());
    a
}

fn with_confirm(mut a: SuggestedAction, policy: ConfirmationPolicy) -> SuggestedAction {
    a.confirm = policy;
    a
}

fn with_bucket(mut a: SuggestedAction, bucket: SidebarBucket) -> SuggestedAction {
    a.target_bucket = Some(bucket);
    a
}

fn fact(label: &str, value: impl Into<String>, copyable: bool) -> SummaryFact {
    SummaryFact { label: label.to_owned(), value: value.into(), copyable }
}

/// The clock the demo's mail was written by: its deadlines count from the day its own words do
/// ("Due date: December 26"), whenever it is sorted. Counted from the moment of sorting, a demo
/// made before midnight and sorted after it, or sorted again another day, had labels a day off
/// its mail.
fn demo_clock(store: &Store, now_ms: i64) -> LocalClock {
    store.demo().map_or_else(|_| LocalClock::system(now_ms), |d| LocalClock::new(d.epoch_ms, d.offset_s))
}

/// The civil date `days` after the clock's own today, as a date-only deadline is kept (that
/// date's UTC midnight). "Today" is the day on that clock: read as the UTC day, an evening in the
/// Americas was already tomorrow and every demo deadline came out a day late.
fn civil_midnight_on(clock: &LocalClock, days: i64) -> i64 {
    (clock.today() + days) * DAY_MS
}

/// The next upcoming `target_dow` (`0 = Sun, 1 = Mon, ..., 4 = Thu, 6 = Sat`) strictly after the
/// clock's own today (1..=7 days ahead), kept as [`civil_midnight_on`] keeps a date.
fn next_weekday_on(clock: &LocalClock, target_dow: i64) -> i64 {
    let today = clock.today();
    // 1970-01-01 was Thursday (4).
    let today_dow = (today + 4).rem_euclid(7);
    let mut delta = (target_dow - today_dow).rem_euclid(7);
    if delta == 0 {
        delta = 7;
    }
    (today + delta) * DAY_MS
}

/// Civil wall-clock timestamp encoded as UTC milliseconds (Howard Hinnant algorithm).
fn civil_wall_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * DAY_MS + hour * HOUR_MS + minute * 60_000
}

fn base_record(
    conv: &ConvInfo,
    job: AplosJob,
    bucket: SidebarBucket,
    section: Option<HomeSection>,
    treatment: Treatment,
) -> TriageRecord {
    let section = if bucket == SidebarBucket::Home { section } else { None };
    TriageRecord {
        account: conv.account.clone(),
        conversation: conv.id.clone(),
        job,
        bucket,
        section,
        treatment,
        state: TriageState::Seeded,
        decided_by: DecidedBy::Decisions,
        confidence: 0.93,
        sure: true,
        short_summary: None,
        due_date_ms: None,
        due_date_only: false,
        awaiting_reply: matches!(section, Some(HomeSection::WaitingOn)),
        waiting_overdue: false,
        quote: None,
        why: None,
        prompt_injection_suspected: false,
        model: Some(DEMO_MODEL.to_owned()),
        prompt_version: DEMO_PROMPT_VERSION,
        row_actions: Vec::new(),
        summary: None,
        reader_actions: Vec::new(),
        quick_replies: Vec::new(),
        decided_from_entry: None,
        seen_upto: None,
        old_words: false,
    }
}

fn clamp_short(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let max = SHORT_SUMMARY_MAX_CHARS.min(95);
    if flat.chars().count() <= max {
        return flat;
    }
    let trimmed: String = flat.chars().take(max - 1).collect();
    match trimmed.rfind(' ') {
        Some(pos) if pos >= 48 => format!("{}…", &trimmed[..pos]),
        _ => format!("{trimmed}…"),
    }
}

/// Builds a handcrafted `TriageRecord` for one synthetic conversation.
fn build_record(conv: &ConvInfo, day: &LocalClock) -> TriageRecord {
    // 1. Impostor / Phishing guard first (never emit links, pay pills, or AI summary!)
    let (_, latest_email) = conv.latest_sender();
    let lower_email = latest_email.to_ascii_lowercase();
    if lower_email.ends_with("@p0stbox.example") || lower_email == "ana.ruiz.desk@quickpost.example" {
        return build_impostor(conv);
    }

    // 2. Curated RAG showcase threads (`aplos-*`)
    let mut rec = if let Some(rec) = build_showcase(conv, day) {
        rec
    // 3. Smart cards (`cards.rs` deterministic signatures)
    } else if let Some(rec) = build_card(conv, day) {
        rec
    // 4. Curated human scripts (`conversations.rs` subjects)
    } else if let Some(rec) = build_human_script(conv, day) {
        rec
    // 5. Machine-sent & fallback conversations by category
    } else {
        match conv.category.as_str() {
            "Receipts" => build_receipt(conv),
            "Deliveries" => build_delivery(conv),
            "Newsletters" => build_newsletter(conv),
            "Notifications" => build_notification(conv),
            "Promotions" => build_promotion(conv),
            "Social" => build_social(conv),
            _ => build_generic_people(conv, day),
        }
    };

    // Priority 0 guarantee: every non-injection demo thread has a crisp, non-empty short_summary.
    if !rec.prompt_injection_suspected {
        let missing = rec.short_summary.as_deref().is_none_or(|s| s.trim().is_empty());
        if missing {
            let (who, email) = conv.external_sender();
            let who = if !who.trim().is_empty() { who.trim() } else { email.trim() };
            let lead = clean_preview_lead_or(conv.newest_preview(), &conv.title);
            let fallback = if who.is_empty() {
                clamp_short(&lead)
            } else {
                clamp_short(&format!("{who}: {lead}"))
            };
            rec.short_summary = Some(if fallback.trim().is_empty() {
                clamp_short(&conv.title)
            } else {
                fallback
            });
        }
    }

    rec
}

/// Mail that looks like someone it isn't: in Updates under its warning, never in Needs you (it
/// asks for nothing the person should do) and never out of the inbox (a wrong flag would hide
/// real mail).
fn build_impostor(conv: &ConvInfo) -> TriageRecord {
    let mut rec = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Full);
    rec.confidence = 0.99;
    rec.short_summary = None;
    rec.summary = None;
    rec.why = None;
    rec.row_actions.clear();
    rec.reader_actions.clear();
    rec.quick_replies.clear();
    rec
}

fn build_showcase(conv: &ConvInfo, day: &LocalClock) -> Option<TriageRecord> {
    let prov = conv.newest_id();
    let rec = match conv.id.as_str() {
        "aplos-tokyo-flight" => {
            let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Brief);
            r.confidence = 0.98;
            r.short_summary = Some("ANA NH 107 (SFO→HND) confirmed Jan 11 12:20 PM — lands Jan 12 4:45 PM JST, Ref K9M4TX.".into());
            r.why = Some("Confirmed flight itinerary with upcoming departure".into());
            r.row_actions = vec![with_detail(
                row_primary(ActionKind::AddToCalendar, "Add to calendar", "aplos-tokyo-flight"),
                "ANA NH 107 · Jan 11 12:20 PM PST",
            )];
            r.reader_actions = vec![
                reader_act(ActionKind::AddToCalendar, "Add flight to calendar", "aplos-tokyo-flight:cal"),
                with_url(reader_act(ActionKind::OpenLink, "Manage booking", "https://fly-ana.example/manage/K9M4TX"), "https://fly-ana.example/manage/K9M4TX"),
                with_code(reader_act(ActionKind::CopyCode, "Copy K9M4TX", "K9M4TX"), "K9M4TX"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Nonstop ANA NH 107 (SFO→Tokyo Haneda Terminal 3, Seat 14A) confirmed for Jan 11, $1,480.00 paid.".into(),
                bullets: vec![],
                hero: Some(HeroFact::Flight {
                    number: "NH 107".into(),
                    airline: Some("ANA".into()),
                    from: "SFO".into(),
                    to: "HND".into(),
                    departs: Some(HeroWall { ms: civil_wall_ms(2027, 1, 11, 12, 20), date_only: false }),
                    arrives: Some(HeroWall { ms: civil_wall_ms(2027, 1, 12, 16, 45), date_only: false }),
                    confirmation: Some("K9M4TX".into()),
                    link: Some("https://fly-ana.example/manage/K9M4TX".into()),
                }),
                facts: vec![
                    fact("Flight", "ANA NH 107 (SFO → HND)", false),
                    fact("Confirmation", "K9M4TX", true),
                    fact("Arrives", "Jan 12 at 4:45 PM JST (Terminal 3)", false),
                    fact("Fare paid", "$1,480.00", true),
                ],
                open_questions: vec![],
                settled: vec!["Seat 14A (Economy Plus) confirmed".into()],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-tokyo-hotel" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::WaitingOn), Treatment::Line);
            r.confidence = 0.95;
            r.awaiting_reply = true;
            r.waiting_overdue = true;
            r.short_summary = Some("Waiting 3 days on Hotel Aoyama (#HT-88210, Jan 12–16) to confirm 5:30 PM JST check-in.".into());
            r.why = Some("You wrote last 3 days ago asking for check-in confirmation".into());
            r.row_actions = vec![with_detail(
                with_draft(
                    row_primary(ActionKind::AiDraftReply, "Follow up", "aplos-tokyo-hotel"),
                    "Hi Hotel Aoyama team — following up on booking #HT-88210 to confirm 5:30 PM JST check-in on Jan 12.",
                ),
                "Polite follow-up on Hotel Aoyama check-in confirmation",
            )];
            r.reader_actions = vec![
                with_draft(reader_act(ActionKind::FollowUp, "Send polite nudge", "aplos-tokyo-hotel:nudge"), "Hi Hotel Aoyama team — checking in on #HT-88210 regarding 5:30 PM JST check-in."),
                with_code(reader_act(ActionKind::CopyCode, "Copy #HT-88210", "#HT-88210"), "#HT-88210"),
                reader_act(ActionKind::Snooze, "Remind me in 2 days", "aplos-tokyo-hotel:snooze"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "4-night stay at Hotel Aoyama Tokyo (Jan 12–16, ¥168,000 / $1,120.00) awaiting front-desk reply on 5:30 PM check-in.".into(),
                bullets: vec![],
                hero: Some(HeroFact::Booking {
                    kind: HeroBookingKind::Hotel,
                    name: "Hotel Aoyama Tokyo".into(),
                    starts: Some(HeroWall { ms: civil_wall_ms(2027, 1, 12, 0, 0), date_only: true }),
                    ends: Some(HeroWall { ms: civil_wall_ms(2027, 1, 16, 0, 0), date_only: true }),
                    place: Some("3-12-8 Minami-Aoyama, Minato-ku".into()),
                    confirmation: Some("HT-88210".into()),
                    link: None,
                }),
                facts: vec![
                    fact("Booking", "#HT-88210", true),
                    fact("Dates", "Jan 12–16, 2027 (4 nights)", false),
                    fact("Address", "3-12-8 Minami-Aoyama, Minato-ku", false),
                    fact("Total", "¥168,000 ($1,120.00)", true),
                ],
                open_questions: vec!["Whether 5:30 PM JST check-in and a quiet courtyard room are confirmed".into()],
                settled: vec!["4-night reservation #HT-88210 confirmed".into()],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-tokyo-meetup" => {
            let mut r = base_record(conv, AplosJob::NewPerson, SidebarBucket::Home, Some(HomeSection::NewPeople), Treatment::Full);
            r.confidence = 0.94;
            r.short_summary = Some("Akira Mori (via Kenji) invites you to give a 20-min Rust sync talk Jan 14 in Roppongi.".into());
            r.why = Some("First-time personal intro from Akira Mori referencing Kenji".into());
            r.row_actions = vec![
                row_secondary(ActionKind::BlockSender, "Block", "akira.mori@kissa-labs.example"),
                row_primary(ActionKind::AllowSender, "Allow sender", "akira.mori@kissa-labs.example"),
            ];
            r.reader_actions = vec![
                reader_act(ActionKind::AddToCalendar, "Check Jan 14 evening", "aplos-tokyo-meetup:cal"),
                reader_act(ActionKind::Snooze, "Decide this weekend", "aplos-tokyo-meetup:snooze"),
            ];
            r.quick_replies = vec![
                quick_reply("Happy to speak Jan 14", "Hi Akira — thanks for reaching out! I'd love to do a 20-minute walkthrough on local-first SQLite sync on Jan 14."),
                quick_reply("Let me check my schedule", "Hi Akira — sounds great, let me check my summit schedule for Jan 14 and get back to you tomorrow."),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Tokyo Rust Meetup co-organizer Akira Mori asks if you can give a casual 20-min talk on SQLite sync on Jan 14.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![
                    fact("Sender", "Akira Mori (Kissa Labs)", false),
                    fact("Event", "Tokyo Rust Meetup (~45 engineers)", false),
                    fact("When", "Wed Jan 14, 7:00 PM JST · Roppongi", false),
                ],
                open_questions: vec!["Whether you can present for 20 minutes on Jan 14".into()],
                settled: vec![],
                eligibility: SummaryEligibility::Optional,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-q3-budget" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.confidence = 0.97;
            r.due_date_ms = Some(civil_midnight_on(day, 0));
            r.due_date_only = true;
            r.short_summary = Some("Priya needs sign-off on Option B ($4,800/mo cloud cap, $18/mo Pro) by 5:00 PM today.".into());
            r.why = Some("Asks for your approval".into());
            r.row_actions = vec![
                row_secondary(ActionKind::Snooze, "Snooze", "aplos-q3-budget:snooze"),
                with_draft(row_primary(ActionKind::QuickReply, "Quick reply", "aplos-q3-budget:reply"), "Hi Priya — Option B ($4,800/mo cap, $18/mo Pro) is approved on my end."),
            ];
            r.reader_actions = vec![
                with_detail(reader_act(ActionKind::ViewAttachment, "Open Q3-Cloud-Budget-v3.csv", "aplos-q3-budget-m2-a0"), "Q3-Cloud-Budget-v3.csv"),
                reader_act(ActionKind::ReplyAll, "Reply all to team", "aplos-q3-budget:replyall"),
                reader_act(ActionKind::Snooze, "Remind me at 3 PM", "aplos-q3-budget:snooze3pm"),
            ];
            r.quick_replies = vec![
                quick_reply("Approve Option B", "Hi Priya — Option B ($4,800/mo cloud cap, $18/mo Pro tier) looks solid. Approved for tomorrow's board deck."),
                quick_reply("Check Stratus credit first", "Looks good overall — let's note the $600 Stratus credit pending with Elena before locking the final row."),
                quick_reply("Let's review at 3 PM", "Can we do a quick 10-minute sanity check on the Databench cap at 3 PM before signing off?"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Finance validated <$1.35/user/mo AI cost; Priya needs your green light on Option B ($4,800/mo cap, $18/mo Pro) by 5:00 PM today.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-stratus-invoice" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.confidence = 0.97;
            let due_ms = civil_midnight_on(day, 3);
            r.due_date_ms = Some(due_ms);
            r.due_date_only = true;
            r.short_summary = Some("Unpaid Stratus Cloud invoice #INV-2026-0941 for $3,420.00 is due in 3 days.".into());
            r.why = Some("Unpaid bill or invoice with amount due".into());
            r.row_actions = vec![
                with_detail(row_secondary(ActionKind::ViewAttachment, "View PDF", "aplos-stratus-invoice-m0-a0"), "INV-2026-0941.pdf"),
                with_confirm(
                    with_url(row_primary(ActionKind::PayInvoice, "Pay $3,420", "https://pay.stratuscloud.example/inv/2026-0941"), "https://pay.stratuscloud.example/inv/2026-0941"),
                    ConfirmationPolicy::ConfirmPopover,
                ),
            ];
            r.reader_actions = vec![
                with_confirm(
                    with_url(reader_act(ActionKind::PayInvoice, "Pay $3,420.00 online", "https://pay.stratuscloud.example/inv/2026-0941"), "https://pay.stratuscloud.example/inv/2026-0941"),
                    ConfirmationPolicy::ConfirmPopover,
                ),
                with_detail(reader_act(ActionKind::ViewAttachment, "Open INV-2026-0941.pdf", "aplos-stratus-invoice-m0-a0"), "INV-2026-0941.pdf"),
                reader_act(ActionKind::Snooze, "Remind me in 2 days", "aplos-stratus-invoice:snooze"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Unpaid December cloud bill #INV-2026-0941 from Stratus Cloud ($2,480 compute + $940 S3).".into(),
                bullets: vec![],
                hero: Some(HeroFact::Total {
                    kind: HeroTotalKind::Invoice,
                    amount: "$3,420.00".into(),
                    due: Some(HeroWall { ms: due_ms, date_only: true }),
                    reference: Some("INV-2026-0941".into()),
                    link: Some("https://pay.stratuscloud.example/inv/2026-0941".into()),
                }),
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-vendor-credits" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::WaitingOn), Treatment::Line);
            r.confidence = 0.96;
            r.awaiting_reply = true;
            r.waiting_overdue = true;
            r.short_summary = Some("Waiting 3 days on Elena Vance to apply $600.00 credit to #INV-2026-0941 ($2,820 net).".into());
            r.why = Some("You asked Elena 3 days ago for a revised invoice PDF".into());
            r.row_actions = vec![with_detail(
                with_draft(
                    row_primary(ActionKind::AiDraftReply, "Follow up", "aplos-vendor-credits"),
                    "Hi Elena — checking in on the $600.00 committed-use credit for #INV-2026-0941 before the due date.",
                ),
                "Polite follow-up on $600 Stratus Cloud credit",
            )];
            r.reader_actions = vec![
                with_draft(reader_act(ActionKind::FollowUp, "Nudge Elena Vance", "aplos-vendor-credits:nudge"), "Hi Elena — quick follow-up on applying the $600.00 credit to #INV-2026-0941."),
                reader_act(ActionKind::Snooze, "Remind me tomorrow", "aplos-vendor-credits:snooze"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Elena confirmed $600.00 Q4 credit eligibility; awaiting revised #INV-2026-0941 showing $2,820.00 net due.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![
                    fact("Waiting on", "Elena Vance (Stratus Cloud)", false),
                    fact("Credit", "$600.00", true),
                    fact("Revised net", "$2,820.00", true),
                    fact("Invoice", "#INV-2026-0941", true),
                ],
                open_questions: vec!["Revised PDF with $600.00 credit applied".into()],
                settled: vec!["Fieldnote qualified for Q4 committed-use tier".into()],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-groq-receipt" => {
            let mut r = base_record(conv, AplosJob::Record, SidebarBucket::ReceiptsRecords, None, Treatment::Hidden);
            r.confidence = 0.98;
            r.short_summary = Some("Paid $412.50 to Groq Cloud (Receipt #2941-8803 · 185M triage tokens · Visa ••4821).".into());
            r.why = Some("Paid API usage receipt filed in Receipts & Records".into());
            r.reader_actions = vec![
                with_detail(reader_act(ActionKind::ViewAttachment, "Open Receipt-2941-8803.pdf", "aplos-groq-receipt-m0-a0"), "Receipt-2941-8803.pdf"),
                with_bucket(reader_act(ActionKind::MoveBucket, "Move to Inbox", "aplos-groq-receipt:home"), SidebarBucket::Home),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Paid Groq Cloud receipt #2941-8803 for $412.50 covering 185M inference tokens; balance $0.00.".into(),
                bullets: vec![],
                hero: Some(HeroFact::Total {
                    kind: HeroTotalKind::Receipt,
                    amount: "$412.50".into(),
                    due: None,
                    reference: Some("2941-8803".into()),
                    link: None,
                }),
                facts: vec![
                    fact("Amount paid", "$412.50", true),
                    fact("Receipt", "#2941-8803", true),
                    fact("Card", "Visa ••4821", false),
                ],
                open_questions: vec![],
                settled: vec!["Paid in full ($0.00 due)".into()],
                eligibility: SummaryEligibility::Optional,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-espresso-receipt" => {
            let mut r = base_record(conv, AplosJob::Record, SidebarBucket::ReceiptsRecords, None, Treatment::Hidden);
            r.confidence = 0.97;
            r.short_summary = Some("Paid $219.00 to Harbor Coffee & Gear (#HC-40918) — Fellow Stagg EKG Pro kettle & beans.".into());
            r.why = Some("Paid order confirmation filed in Receipts & Records".into());
            r.reader_actions = vec![
                with_code(reader_act(ActionKind::CopyCode, "Copy #HC-40918", "#HC-40918"), "#HC-40918"),
                with_bucket(reader_act(ActionKind::MoveBucket, "Move to Inbox", "aplos-espresso-receipt:home"), SidebarBucket::Home),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Paid Harbor Coffee & Gear order #HC-40918 ($219.00) shipping to 14 Alder Row, Apt 3B.".into(),
                bullets: vec![],
                hero: Some(HeroFact::Total {
                    kind: HeroTotalKind::Receipt,
                    amount: "$219.00".into(),
                    due: None,
                    reference: Some("HC-40918".into()),
                    link: None,
                }),
                facts: vec![
                    fact("Order", "#HC-40918", true),
                    fact("Total paid", "$219.00", true),
                    fact("Items", "Fellow Stagg EKG Pro ($195) + Ethiopia beans ($24)", false),
                ],
                open_questions: vec![],
                settled: vec!["Order confirmed and paid".into()],
                eligibility: SummaryEligibility::Optional,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-espresso-delivery" => {
            let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Brief);
            r.confidence = 0.98;
            r.short_summary = Some("Harbor Coffee & Gear parcel (PP84920173) out for delivery today, 1:00–3:00 PM.".into());
            r.why = Some("Active package delivery arriving today".into());
            r.row_actions = vec![with_url(
                row_primary(ActionKind::TrackPackage, "Track package", "https://parcelpath.example/track/PP84920173"),
                "https://parcelpath.example/track/PP84920173",
            )];
            r.reader_actions = vec![
                with_url(reader_act(ActionKind::TrackPackage, "Track PP84920173", "https://parcelpath.example/track/PP84920173"), "https://parcelpath.example/track/PP84920173"),
                with_code(reader_act(ActionKind::CopyCode, "Copy tracking code", "PP84920173"), "PP84920173"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Fellow Stagg EKG Pro order (#HC-40918) left Northfield depot at 7:42 AM; arriving 1:00–3:00 PM today.".into(),
                bullets: vec![],
                hero: Some(HeroFact::Package {
                    stage: HeroPackageStage::OutForDelivery,
                    carrier: Some("Parcelpath".into()),
                    item: Some("Fellow Stagg EKG Pro".into()),
                    number: Some("PP84920173".into()),
                    arrives: Some(HeroWall { ms: civil_midnight_on(day, 0), date_only: true }),
                    link: Some("https://parcelpath.example/track/PP84920173".into()),
                }),
                facts: vec![
                    fact("Arrival", "Today, 1:00 PM – 3:00 PM", false),
                    fact("Carrier", "Parcelpath", false),
                    fact("Tracking", "PP84920173", true),
                ],
                open_questions: vec![],
                settled: vec!["Dispatched from Northfield depot at 7:42 AM".into()],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            r
        }
        "aplos-sow-brandt" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::WaitingOn), Treatment::Line);
            r.confidence = 0.95;
            r.awaiting_reply = true;
            r.waiting_overdue = true;
            r.short_summary = Some("Waiting 5 days on Theo Brandt to countersign the £2,800 website & booking SOW.".into());
            r.why = Some("You sent Brandt-Cycles-SOW.pdf 5 days ago with no reply yet".into());
            r.row_actions = vec![with_detail(
                with_draft(
                    row_primary(ActionKind::AiDraftReply, "Follow up", "aplos-sow-brandt"),
                    "Hi Theo — checking in on Brandt-Cycles-SOW.pdf so we can lock in the February 10 launch timeline.",
                ),
                "Polite follow-up on signed Brandt Cycles SOW",
            )];
            r.reader_actions = vec![
                with_draft(reader_act(ActionKind::FollowUp, "Follow up with Theo", "aplos-sow-brandt:nudge"), "Hi Theo — just checking in on the signed SOW."),
                with_detail(reader_act(ActionKind::ViewAttachment, "Open Brandt-Cycles-SOW.pdf", "aplos-sow-brandt-m1-a0"), "Brandt-Cycles-SOW.pdf"),
                reader_act(ActionKind::Snooze, "Remind me Monday", "aplos-sow-brandt:snooze"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Sent Brandt-Cycles-SOW.pdf (£2,800 fee, £1,400 deposit, Feb 10 target) 5 days ago; awaiting signature.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![
                    fact("Client", "Theo Brandt (Brandt Cycles)", false),
                    fact("Fee", "£2,800 (£1,400 deposit)", true),
                    fact("Launch target", "February 10", false),
                ],
                open_questions: vec!["Countersigned SOW and £1,400 deposit".into()],
                settled: vec!["Scope and £2,800 budget verbally approved".into()],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            r
        }
        _ => return None,
    };
    Some(rec)
}

fn build_card(conv: &ConvInfo, day: &LocalClock) -> Option<TriageRecord> {
    let (_, email) = conv.latest_sender();
    let lower = email.to_ascii_lowercase();
    let prov = conv.newest_id();

    if lower == "security@kestrelbank.example" {
        let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line);
        r.confidence = 0.99;
        r.short_summary = Some("Kestrel Bank verification code 705218 (valid for 10 minutes).".into());
        r.why = Some("Active one-time sign-in verification code".into());
        r.row_actions = vec![with_code(row_primary(ActionKind::CopyCode, "Copy 705218", "705218"), "705218")];
        r.reader_actions = vec![
            with_code(reader_act(ActionKind::CopyCode, "Copy code 705218", "705218"), "705218"),
            reader_act(ActionKind::Archive, "Archive code", "kestrel-otp:archive"),
        ];
        r.summary = Some(ThreadSummary {
            lead: "Single-use Kestrel Bank verification code 705218, expires in 10 minutes.".into(),
            bullets: vec![],
            hero: Some(HeroFact::Code {
                code: "705218".into(),
                for_what: Some("Kestrel Bank".into()),
                link: None,
            }),
            facts: vec![fact("Code", "705218", true), fact("Expires", "10 minutes", false)],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    if lower == "noreply@forgeline.example" && conv.title.contains("device code") {
        let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line);
        r.confidence = 0.99;
        r.short_summary = Some("Someone is signing in to the Forgeline CLI on another device.".into());
        r.why = Some("Asks for a device code".into());
        r.summary = Some(ThreadSummary {
            lead: "Someone is signing in to the Forgeline CLI on another device, and is asked for a code. If that isn't you, there's nothing to do.".into(),
            bullets: vec![],
            hero: None,
            facts: vec![fact("Expires", "15 minutes", false)],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    if lower == "no-reply@harbor.example" {
        let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line);
        r.confidence = 0.98;
        r.short_summary = Some("One-time Harbor magic sign-in link (valid for 15 minutes).".into());
        r.why = Some("Active sign-in link received moments ago".into());
        let url = "https://harbor.example/auth/magic?token=hb_7Qx2LmV9pKd3&email=jordan";
        r.row_actions = vec![with_url(row_primary(ActionKind::OpenLink, "Sign in", url), url)];
        r.reader_actions = vec![
            with_url(reader_act(ActionKind::OpenLink, "Sign in to Harbor", url), url),
            reader_act(ActionKind::Archive, "Archive", "harbor-magic:archive"),
        ];
        r.summary = Some(ThreadSummary {
            lead: "Single-use sign-in link for Harbor, valid for 15 minutes.".into(),
            bullets: vec![],
            hero: None,
            facts: vec![fact("Service", "Harbor", false), fact("Expires", "15 minutes", false)],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    if lower == "no-reply@lumen.example" {
        let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line);
        r.confidence = 0.96;
        r.short_summary = Some("Expired Lumen sign-in code 482913 (sent over an hour ago).".into());
        r.why = Some("Expired 10-minute sign-in code; no action needed".into());
        r.reader_actions = vec![reader_act(ActionKind::Archive, "Archive expired code", "lumen-otp:archive")];
        r.summary = Some(ThreadSummary {
            lead: "Lumen sign-in code 482913 expired over an hour ago; safe to archive.".into(),
            bullets: vec![],
            hero: Some(HeroFact::Code {
                code: "482913".into(),
                for_what: Some("Lumen".into()),
                link: None,
            }),
            facts: vec![fact("Code", "482913 (expired)", false)],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Optional,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    if lower == "reservations@northwindair.example" {
        let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Brief);
        r.confidence = 0.98;
        r.short_summary = Some("Northwind Air NW 418 (SFO→JFK) departs in 3 days at 9:30 AM, Ref K7Q2MX.".into());
        r.why = Some("Upcoming confirmed flight reservation".into());
        r.row_actions = vec![row_primary(ActionKind::AddToCalendar, "Add to calendar", "nw418-cal")];
        r.reader_actions = vec![
            reader_act(ActionKind::AddToCalendar, "Add flight to calendar", "nw418:cal"),
            with_code(reader_act(ActionKind::CopyCode, "Copy K7Q2MX", "K7Q2MX"), "K7Q2MX"),
        ];
        r.summary = Some(ThreadSummary {
            lead: "Northwind Air flight NW 418 from San Francisco (SFO) to New York (JFK), Ref K7Q2MX, check-in opens 24h prior.".into(),
            bullets: vec![],
            hero: Some(HeroFact::Flight {
                number: "NW 418".into(),
                airline: Some("Northwind Air".into()),
                from: "SFO".into(),
                to: "JFK".into(),
                departs: Some(HeroWall { ms: civil_midnight_on(day, 3) + 9 * HOUR_MS + 30 * 60_000, date_only: false }),
                arrives: Some(HeroWall { ms: civil_midnight_on(day, 3) + 18 * HOUR_MS + 5 * 60_000, date_only: false }),
                confirmation: Some("K7Q2MX".into()),
                link: None,
            }),
            facts: vec![
                fact("Flight", "NW 418 (SFO → JFK)", false),
                fact("Confirmation", "K7Q2MX", true),
                fact("Schedule", "Departs 9:30 AM · Arrives 6:05 PM", false),
            ],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    if lower == "tickets@fieldhouse.example" {
        let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Brief);
        r.confidence = 0.97;
        r.short_summary = Some("2 tickets for The Lantern Quartet at Fieldhouse Hall (40 Mill Lane), Ref FH-20931.".into());
        r.why = Some("Upcoming concert booking confirmation".into());
        r.row_actions = vec![row_primary(ActionKind::AddToCalendar, "Add to calendar", "fh20931-cal")];
        r.reader_actions = vec![
            reader_act(ActionKind::AddToCalendar, "Add concert to calendar", "fh20931:cal"),
            with_code(reader_act(ActionKind::CopyCode, "Copy FH-20931", "FH-20931"), "FH-20931"),
        ];
        r.summary = Some(ThreadSummary {
            lead: "2 tickets confirmed for The Lantern Quartet at Fieldhouse Hall (doors 7:30 PM); show email at door.".into(),
            bullets: vec![],
            hero: Some(HeroFact::Booking {
                kind: HeroBookingKind::Event,
                name: "The Lantern Quartet".into(),
                starts: Some(HeroWall { ms: civil_midnight_on(day, 5) + 19 * HOUR_MS + 30 * 60_000, date_only: false }),
                ends: None,
                place: Some("Fieldhouse Hall, 40 Mill Lane".into()),
                confirmation: Some("FH-20931".into()),
                link: None,
            }),
            facts: vec![
                fact("Booking", "FH-20931", true),
                fact("Venue", "Fieldhouse Hall, 40 Mill Lane", false),
                fact("Tickets", "2 tickets · Doors 7:30 PM", false),
            ],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    if lower == "billing@studionorth.example" {
        let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
        r.confidence = 0.96;
        let due_ms = civil_midnight_on(day, 16);
        r.due_date_ms = Some(due_ms);
        r.due_date_only = true;
        r.short_summary = Some("Unpaid Studio North invoice INV-2041 for €1.204,00 (retainer + illustration).".into());
        r.why = Some("Unpaid bill or invoice with amount due".into());
        r.row_actions = vec![with_confirm(
            with_url(row_primary(ActionKind::PayInvoice, "Pay €1.204,00", "https://studionorth.example/pay/INV-2041"), "https://studionorth.example/pay/INV-2041"),
            ConfirmationPolicy::ConfirmPopover,
        )];
        r.reader_actions = vec![
            with_confirm(with_url(reader_act(ActionKind::PayInvoice, "Pay €1.204,00", "https://studionorth.example/pay/INV-2041:pay"), "https://studionorth.example/pay/INV-2041"), ConfirmationPolicy::ConfirmPopover),
            with_code(reader_act(ActionKind::CopyCode, "Copy INV-2041", "INV-2041"), "INV-2041"),
            reader_act(ActionKind::Snooze, "Remind me next week", "inv-2041:snooze"),
        ];
        r.summary = Some(ThreadSummary {
            lead: "Studio North invoice INV-2041 for €1.204,00 (€1.000,00 design retainer + €204,00 illustration).".into(),
            bullets: vec![],
            hero: Some(HeroFact::Total {
                kind: HeroTotalKind::Invoice,
                amount: "€1.204,00".into(),
                due: Some(HeroWall { ms: due_ms, date_only: true }),
                reference: Some("INV-2041".into()),
                link: None,
            }),
            facts: vec![
                fact("Invoice", "INV-2041", true),
                fact("Amount due", "€1.204,00", true),
                fact("Who to pay", "Studio North", false),
            ],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    if lower == "issue@fieldnotesweekly.example" {
        let mut r = base_record(conv, AplosJob::Read, SidebarBucket::Newsletters, None, Treatment::Full);
        r.confidence = 0.97;
        r.short_summary = Some("Issue 48 covers decade-long notebooks, one-bench workshops, and card-sized instructions.".into());
        r.why = Some("Recurring newsletter subscription".into());
        r.reader_actions = vec![
            reader_act(ActionKind::Unsubscribe, "Unsubscribe", "fieldnotesweekly:unsub"),
            with_url(reader_act(ActionKind::OpenLink, "Read Issue 48", "https://fieldnotesweekly.example/issue/48"), "https://fieldnotesweekly.example/issue/48"),
        ];
        r.summary = Some(ThreadSummary {
            lead: "Fieldnotes Weekly Issue 48 essays on durable notebooks, single-bench workshops, and concise instructions.".into(),
            bullets: vec![],
            hero: None,
            facts: vec![fact("Publication", "Fieldnotes Weekly", false), fact("Issue", "Issue 48", false)],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Skip,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    None
}

fn build_human_script(conv: &ConvInfo, day: &LocalClock) -> Option<TriageRecord> {
    let prov = conv.newest_id();
    let t = conv.title.as_str();

    // 1. Calendar invites -> Needs you with 2 paired buttons (Decline + Accept)
    if let Some(inv) = &conv.invite {
        let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
        r.confidence = 0.98;
        r.due_date_ms = Some(inv.start_ms);
        let (who, _) = conv.external_sender();
        r.short_summary = Some(clamp_short(&format!(
            "{who} invited you to {} ({}).",
            inv.title, inv.location
        )));
        r.why = Some("Calendar invitation awaiting your RSVP".into());
        r.row_actions = vec![
            row_secondary(ActionKind::RsvpDecline, "Decline", &format!("{}:decline", conv.id)),
            row_primary(ActionKind::RsvpAccept, "Accept", &format!("{}:accept", conv.id)),
        ];
        r.reader_actions = vec![
            reader_act(ActionKind::RsvpAccept, "Accept invite", &format!("{}:accept", conv.id)),
            reader_act(ActionKind::RsvpMaybe, "Maybe", &format!("{}:maybe", conv.id)),
            reader_act(ActionKind::RsvpDecline, "Decline", &format!("{}:decline", conv.id)),
        ];
        r.summary = Some(ThreadSummary {
            lead: format!("{who} scheduled {} in {} — skim the options before joining.", inv.title, inv.location),
            bullets: vec![],
            hero: None,
            facts: vec![
                fact("Event", inv.title.clone(), false),
                fact("Location", inv.location.clone(), false),
                fact("Organizer", who.to_owned(), false),
            ],
            open_questions: vec!["Confirm attendance (RSVP)".into()],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: prov,
        });
        return Some(r);
    }

    // 2. First-time senders / cold intros -> Home › New people (Treatment::Full)
    match t {
        "Website quote for Brandt Cycles" => {
            let mut r = base_record(conv, AplosJob::NewPerson, SidebarBucket::Home, Some(HomeSection::NewPeople), Treatment::Full);
            r.confidence = 0.95;
            r.short_summary = Some("Theo Brandt (referred by Juliet) asks for a quote on a simple bike-shop website.".into());
            r.why = Some("First-time client inquiry referred by Juliet Marsh".into());
            r.row_actions = vec![
                row_secondary(ActionKind::BlockSender, "Block", "theo@brandtcycles.example"),
                row_primary(ActionKind::AllowSender, "Allow sender", "theo@brandtcycles.example"),
            ];
            r.reader_actions = vec![
                reader_act(ActionKind::AiDraftReply, "Draft quote reply", "brandt:draft"),
                reader_act(ActionKind::Snooze, "Reply tomorrow", "brandt:snooze"),
            ];
            r.quick_replies = vec![
                quick_reply("Send ballpark range", "Hi Theo — thanks for reaching out! A clean site with hours, pricing, and repair booking is typically £2,500–£3,000. Happy to chat this week."),
                quick_reply("Ask for a quick call", "Hi Theo — lovely to hear from you via Juliet. Could we do a 15-minute call Thursday to go over the repair-booking flow?"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "New lead from Theo Brandt wanting hours, service prices, and repair booking to replace a 2014 site.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![
                    fact("Lead", "Theo Brandt (Brandt Cycles)", false),
                    fact("Referral", "Juliet Marsh (Wren & Fox)", false),
                ],
                open_questions: vec!["Rough quote for site redesign + booking".into()],
                settled: vec![],
                eligibility: SummaryEligibility::Optional,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Joining the club" => {
            let mut r = base_record(conv, AplosJob::NewPerson, SidebarBucket::Home, Some(HomeSection::NewPeople), Treatment::Full);
            r.confidence = 0.93;
            r.short_summary = Some("Lucy Brennan wants to join a Sunday novice outing after six years out of a boat.".into());
            r.why = Some("First-time prospective rowing club member".into());
            r.row_actions = vec![
                row_secondary(ActionKind::BlockSender, "Block", "lucy@example"),
                row_primary(ActionKind::AllowSender, "Allow sender", "lucy@example"),
            ];
            r.reader_actions = vec![reader_act(ActionKind::AddToCalendar, "Add Sunday 7:30 outing", "lucy:cal")];
            r.summary = Some(ThreadSummary {
                lead: "Prospective rower Lucy Brennan confirmed she will come along Sunday at 7:30 AM with the novice four.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![fact("Session", "Sunday at 7:30 AM", false), fact("Group", "Novice four", false)],
                open_questions: vec![],
                settled: vec!["Lucy confirmed for Sunday 7:30 AM".into()],
                eligibility: SummaryEligibility::Skip,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Following up on Thursday's interview" => {
            let mut r = base_record(conv, AplosJob::NewPerson, SidebarBucket::Home, Some(HomeSection::NewPeople), Treatment::Full);
            r.confidence = 0.94;
            r.short_summary = Some("Candidate Noor Haddad attached a note on merging same-paragraph offline edits.".into());
            r.why = Some("First-time email from engineering candidate".into());
            if conv.in_inbox {
                r.row_actions = vec![
                    row_secondary(ActionKind::BlockSender, "Block", "noor@example"),
                    row_primary(ActionKind::AllowSender, "Allow sender", "noor@example"),
                ];
            }
            r.reader_actions = vec![
                with_detail(reader_act(ActionKind::ViewAttachment, "Open merge-approach-note.pdf", "noor-pdf"), "merge-approach-note.pdf"),
                reader_act(ActionKind::AiDraftReply, "Draft thank-you", "noor:draft"),
            ];
            r.quick_replies = vec![
                quick_reply("Thank Noor for the note", "Thanks Noor — really enjoyed our conversation and appreciate you writing up the paragraph-merge note!"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Post-interview follow-up from Noor Haddad with attached PDF on same-paragraph conflict merging.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![fact("Candidate", "Noor Haddad", false), fact("Attachment", "merge-approach-note.pdf", false)],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Optional,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "A hanging sign for Castell Bakehouse" => {
            let mut r = base_record(conv, AplosJob::NewPerson, SidebarBucket::Home, Some(HomeSection::NewPeople), Treatment::Full);
            r.confidence = 0.96;
            r.short_summary = Some("Mira agreed to £260 single-sided pine sign and sent 4 shopfront/bracket photos (64×52 cm).".into());
            r.why = Some("New studio client project with measurements & photos".into());
            r.reader_actions = vec![
                reader_act(ActionKind::AiDraftReply, "Reply with sketch timeline", "castell:draft"),
                reader_act(ActionKind::Snooze, "Remind me Friday", "castell:snooze"),
            ];
            r.quick_replies = vec![
                quick_reply("Send sketch tomorrow", "Thanks Mira — those measurements (64 cm arm, 52 cm hooks) are super clear. I'll send the lettering sketch tomorrow."),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Settled on £260 single-sided painted pine sign before opening on the 12th; Mira sent 4 photos and asks for a sketch before cutting.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![
                    fact("Agreed price", "£260 (single-sided painted pine)", true),
                    fact("Bracket", "64 cm arm · 52 cm hook spacing", true),
                    fact("Deadline", "Opening on the 12th", false),
                    fact("Photos", "4 JPEGs attached", false),
                ],
                open_questions: vec!["Send lettering sketch for Mira and her partner to approve before cutting".into()],
                settled: vec![
                    "Switched from £380–£450 double-sided oak to £260 single-sided pine".into(),
                    "Bracket measurements and 4 shopfront photos received".into(),
                ],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        _ => {}
    }

    // 3. High-signal Needs You human asks (with realistic date-only deadlines + paired/single buttons)
    match t {
        "Q1 planning doc, your section" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.due_date_ms = Some(next_weekday_on(day, 4));
            r.due_date_only = true;
            r.short_summary = Some("Priya asks for sync reliability goals, rough sizing, and offline-edits sequencing by Thursday.".into());
            r.why = Some("Direct request from Priya with a Thursday deadline".into());
            r.row_actions = vec![
                row_secondary(ActionKind::Snooze, "Snooze", "t0003:snooze"),
                with_draft(row_primary(ActionKind::QuickReply, "Quick reply", "t0003:reply"), "Hi Priya — I'll add the sync reliability bullets and sizing before Thursday."),
            ];
            r.reader_actions = vec![
                reader_act(ActionKind::AiDraftReply, "Draft Q1 goals reply", "t0003:draft"),
                reader_act(ActionKind::Snooze, "Remind me tomorrow morning", "t0003:snooze2"),
            ];
            r.quick_replies = vec![
                quick_reply("On it by Thursday", "Will do — I'll fill in the sync reliability goals and sizing by Wednesday afternoon."),
                quick_reply("Ship offline edits first", "I think offline edits should ship before the conflict viewer so we get real telemetry first. I'll write up the reasoning in the doc."),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Priya wants 2–3 bullets on Sync reliability goals and sizing, plus whether offline edits ship before the conflict viewer.".into(),
                bullets: vec![
                    "Send 2–3 bullets on Sync reliability goals and rough sizing".into(),
                    "Decide whether offline edits ship before the conflict viewer".into(),
                ],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Wren & Fox menu boards" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.due_date_ms = Some(civil_midnight_on(day, 3));
            r.due_date_only = true;
            r.short_summary = Some("Juliet wants slightly larger prices and sourdough instead of cinnamon bun by the 5th.".into());
            r.why = Some("Client revision request ahead of printing on the 8th".into());
            r.row_actions = vec![
                row_secondary(ActionKind::Snooze, "Snooze", "t0008:snooze"),
                with_draft(row_primary(ActionKind::QuickReply, "Quick reply", "t0008:reply"), "Hi Juliet — easy tweaks! I'll enlarge the prices, swap in the sourdough drawing, and send print-ready files by the 5th."),
            ];
            r.reader_actions = vec![
                reader_act(ActionKind::AiDraftReply, "Draft confirmation", "t0008:draft"),
                reader_act(ActionKind::Snooze, "Remind me tomorrow", "t0008:snooze2"),
            ];
            r.quick_replies = vec![
                quick_reply("Files ready by the 5th", "Easy changes — I'll bump the price type size, swap in the sourdough illustration, and get you files by the 5th."),
                quick_reply("Send updated proof tomorrow", "Got it! I'll send a quick v3 proof tomorrow before prepping the final print files."),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Juliet loves the boards and asks for bigger prices plus a sourdough drawing swap by the 5th (printing on the 8th).".into(),
                bullets: vec![
                    "Make menu prices slightly larger and swap cinnamon bun for a sourdough drawing".into(),
                    "Deliver print-ready files by the 5th ahead of printing on the 8th".into(),
                ],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Class trip consent form" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.due_date_ms = Some(civil_midnight_on(day, 2));
            r.due_date_only = true;
            r.short_summary = Some("Return Pip's Riverside Museum consent form and pay £8 by Friday 5 December.".into());
            r.why = Some("School permission form and £8 fee with deadline".into());
            r.row_actions = vec![
                with_detail(row_secondary(ActionKind::ViewAttachment, "Consent PDF", "t0015-pdf"), "trip-consent-form.pdf"),
                with_confirm(with_url(row_primary(ActionKind::PayInvoice, "Pay £8", "https://hillside-primary.example/payments"), "https://hillside-primary.example/payments"), ConfirmationPolicy::ConfirmPopover),
            ];
            r.reader_actions = vec![
                with_detail(reader_act(ActionKind::ViewAttachment, "Open trip-consent-form.pdf", "t0015-pdf"), "trip-consent-form.pdf"),
                reader_act(ActionKind::AddToCalendar, "Add Dec 10 trip", "t0015-cal"),
                reader_act(ActionKind::Snooze, "Remind me tonight", "t0015-snooze"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Class 3 visits Riverside Museum on Wed 10 Dec; sign the consent form and pay £8 by Friday 5 Dec.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Pip's party on Saturday" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.due_date_ms = Some(next_weekday_on(day, 6));
            r.due_date_only = true;
            r.short_summary = Some("Sasha asks you to pick up the paid cake on Mill Road (from 9 AM) and grab 7 candles.".into());
            r.why = Some("Family task for Saturday's 4 PM party".into());
            r.row_actions = vec![
                row_secondary(ActionKind::Snooze, "Snooze", "t0006:snooze"),
                with_draft(row_primary(ActionKind::QuickReply, "Quick reply", "t0006:reply"), "Got it — I'll pick up the cake under Ellis and grab number-7 candles on the way back!"),
            ];
            r.reader_actions = vec![
                reader_act(ActionKind::AddToCalendar, "Add Saturday 4 PM party", "t0006:cal"),
                reader_act(ActionKind::Snooze, "Remind me Saturday 8 AM", "t0006:snooze2"),
            ];
            r.quick_replies = vec![
                quick_reply("On it — cake + 7 candles", "Will do! I'll grab the cake on Mill Road and pick up number-7 candles before 1 PM."),
                quick_reply("Need anything else?", "Got the cake and candles covered — need plates or napkins while I'm out?"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Pick up paid cake at Mill Road bakery (under Ellis, ready from 9 AM) plus candles for age 7 before 4 PM party.".into(),
                bullets: vec![
                    "Pick up the paid cake at Mill Road bakery under Ellis (ready from 9 AM)".into(),
                    "Grab number-7 candles before Saturday's 4 PM party".into(),
                ],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Larkspur rollout: field teams in March" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.due_date_ms = Some(civil_midnight_on(day, 2));
            r.due_date_only = true;
            r.short_summary = Some("Kemi attached the 140-device March rollout plan and asks 2 offline-sync questions.".into());
            r.why = Some("Customer technical questions ahead of March rollout".into());
            r.row_actions = vec![
                row_secondary(ActionKind::Snooze, "Snooze", "t0020:snooze"),
                with_draft(row_primary(ActionKind::QuickReply, "Quick reply", "t0020:reply"), "Hi Kemi — yes to both! Two devices can edit offline and the conflict viewer shows per-author diffs on reconnect."),
            ];
            r.reader_actions = vec![
                reader_act(ActionKind::ReplyAll, "Reply all (cc Priya)", "t0020:replyall"),
                reader_act(ActionKind::AiDraftReply, "Draft technical reply", "t0020:draft"),
            ];
            r.quick_replies = vec![
                quick_reply("Yes to both questions", "Hi Kemi — yes, offline multi-device edits are supported and the conflict viewer highlights who changed what after reconnecting."),
                quick_reply("Review plan & reply tomorrow", "Thanks for sending the rollout plan! I'll review the 140-device schedule and answer both questions in detail tomorrow."),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Larkspur plans 140 field devices in March and asks whether concurrent offline edits and change attribution work.".into(),
                bullets: vec![
                    "Confirm whether a notebook can be edited on two offline devices at once".into(),
                    "Confirm whether users can see who changed what after reconnecting (140-device March rollout)".into(),
                ],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Proof for Wren & Fox" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.due_date_ms = Some(civil_midnight_on(day, 1));
            r.due_date_only = true;
            r.short_summary = Some("Oskar attached the menu-board proof — check darker green on page 2 to approve printing.".into());
            r.why = Some("Print proof waiting on your color sign-off".into());
            r.row_actions = vec![
                row_secondary(ActionKind::Snooze, "Snooze", "t0025:snooze"),
                with_draft(row_primary(ActionKind::QuickReply, "Quick reply", "t0025:reply"), "Hi Oskar — let's lift the page 2 green slightly before printing."),
            ];
            r.reader_actions = vec![
                with_detail(reader_act(ActionKind::ViewAttachment, "Open proof-wren-and-fox.pdf", "t0025-pdf"), "proof-wren-and-fox.pdf"),
                reader_act(ActionKind::AiDraftReply, "Draft approval reply", "t0025:draft"),
            ];
            r.quick_replies = vec![
                quick_reply("Approve proof to print", "Looks good Oskar — go ahead and print as shown in the proof."),
                quick_reply("Lighten page 2 green 5%", "Could you lift the green on page 2 by about 5% before running the full batch?"),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Oskar at Inkwell Print wants color sign-off on the menu-board proof — page 2's green runs slightly darker.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Flaky sync test on CI" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            r.short_summary = Some("Marcus pinned the test clock (12 green runs) and asks for a 10-minute PR review.".into());
            r.why = Some("Teammate asking for a quick PR review".into());
            r.row_actions = vec![row_primary(ActionKind::ReviewDoc, "Review PR", "t0004:pr")];
            r.reader_actions = vec![
                reader_act(ActionKind::ReplyAll, "Reply to Marcus & Tomás", "t0004:replyall"),
                reader_act(ActionKind::Snooze, "Review after lunch", "t0004:snooze"),
            ];
            r.quick_replies = vec![
                quick_reply("Taking a look now", "Nice work — 12 green runs is a relief. Reviewing the PR now."),
                quick_reply("Will review this afternoon", "I'll give it a quick review right after lunch."),
            ];
            r.summary = Some(ThreadSummary {
                lead: "Marcus pinned the clock fixture and dropped the retry wrapper (12 green CI runs) — asking for a quick 10-minute PR review.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        "Your laptop refresh" | "Book club: December pick" | "Code freeze for 4.13" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
            let (due_days, short, lead, reply1, reply2) = match t {
                "Your laptop refresh" => (
                    4,
                    "Grace asks you to pick a 30-min laptop handover slot Tue–Thu next week (10:00–16:00).",
                    "New refresh laptops arrived Monday; pick a 30-minute IT handover slot Tue–Thu between 10:00 and 16:00.",
                    ("Tuesday at 10:30 works", "Hi Grace — could I take Tuesday at 10:30 for the laptop handover?"),
                    ("Wednesday afternoon?", "Hi Grace — do you have a 30-minute slot open Wednesday around 14:00?"),
                ),
                "Book club: December pick" => (
                    3,
                    "Leah wants your December book vote by Sunday (Maya picked Salt and Distance; meetup on the 14th).",
                    "Shortlist: The Lighthouse Keeper's Almanac, Salt and Distance (Maya's vote), or A Year of Small Rooms — vote by Sunday.",
                    ("Vote: Salt and Distance", "Count me in for Salt and Distance too! See you on the 14th."),
                    ("Vote: Small Rooms", "I'm voting for A Year of Small Rooms — happy to bring bread for the soup."),
                ),
                _ => (
                    3,
                    "4.13 freezes Monday — get remaining PRs reviewed by Friday and add user-facing release notes.",
                    "Tomás reminded the team that 4.13 freezes Monday; reviews due Friday and user-facing lines go in release notes.",
                    ("Will update release notes", "Thanks Tomás — I'll add the sync reliability line to the release notes doc before Friday."),
                    ("Nothing else from me", "All my 4.13 changes are in and reviewed."),
                ),
            };
            r.due_date_ms = Some(civil_midnight_on(day, due_days));
            r.due_date_only = true;
            r.short_summary = Some(short.into());
            r.why = Some("Actionable request with an upcoming deadline".into());
            r.row_actions = vec![
                row_secondary(ActionKind::Snooze, "Snooze", &format!("{}:snooze", conv.id)),
                with_draft(row_primary(ActionKind::QuickReply, "Quick reply", &format!("{}:reply", conv.id)), reply1.1),
            ];
            r.reader_actions = vec![
                reader_act(ActionKind::AiDraftReply, "Draft reply", &format!("{}:draft", conv.id)),
                reader_act(ActionKind::Snooze, "Remind me tomorrow", &format!("{}:snooze2", conv.id)),
            ];
            r.quick_replies = vec![quick_reply(reply1.0, reply1.1), quick_reply(reply2.0, reply2.1)];
            r.summary = Some(ThreadSummary {
                lead: lead.into(),
                bullets: vec![],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        // Short human notes (<300 chars) -> Needs you, Treatment::Full, SummaryEligibility::Skip!
        "Lunch?" | "Sunday afternoon" | "Saturday?" | "Climbing gym membership" | "Christmas plans" | "Long time!" | "Dad's 70th" => {
            let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Full);
            let (short, qr) = match t {
                "Lunch?" => (
                    "Marcus asks: Thai place or new ramen counter at 12:30?",
                    vec![
                        quick_reply("Ramen at 12:30", "Let's try the new ramen counter! 12:30 works."),
                        quick_reply("Thai place", "Thai place sounds great — see you at 12:30."),
                    ],
                ),
                "Sunday afternoon" => (
                    "Sasha says Mum can take Pip Sunday afternoon — cinema or long lunch?",
                    vec![
                        quick_reply("Cinema sounds great", "Let's do the cinema! I'll check what's playing."),
                        quick_reply("Long lunch", "A long quiet lunch sounds wonderful — let's book somewhere nice."),
                    ],
                ),
                "Saturday?" => (
                    "Ana suggests pushing Saturday's 9 km reservoir hike to 10 AM due to morning rain.",
                    vec![
                        quick_reply("10 AM works", "10 AM works — still plenty of time to be back by 1 for Pip's party."),
                        quick_reply("Let's check Saturday AM", "Sounds good, let's see what the rain looks like Saturday morning."),
                    ],
                ),
                "Climbing gym membership" => (
                    "Sam asks if you want to split a 2-for-1 annual climbing gym pass (~£30/mo each).",
                    vec![
                        quick_reply("Count me in", "Yes! £30/mo with working showers is an easy yes."),
                    ],
                ),
                "Christmas plans" => (
                    "Mum confirmed Dec 23–27 and asks whether Sasha still skips mushrooms.",
                    vec![
                        quick_reply("Still no mushrooms", "Still no mushrooms for Sasha! Can't wait to see you both on the 23rd."),
                    ],
                ),
                "Long time!" => (
                    "Kofi is in town the week of the 8th and asks to grab dinner to catch up.",
                    vec![
                        quick_reply("Dinner on the 9th?", "Would love to catch up! How does Tuesday the 9th look for dinner?"),
                    ],
                ),
                _ => (
                    "Ben proposes £60/head for Dad's 70th (~20 guests); you're on guest list while he calls venues.",
                    vec![
                        quick_reply("£60/head works", "£60 a head sounds right — I'll quietly gather addresses from Mum this week."),
                    ],
                ),
            };
            r.short_summary = Some(short.into());
            r.why = Some("Direct message asking for your input".into());
            if conv.is_unread() {
                r.row_actions = vec![with_draft(
                    row_primary(ActionKind::QuickReply, "Quick reply", &format!("{}:qr", conv.id)),
                    qr.first().and_then(|q| q.draft_body.clone()).unwrap_or_default(),
                )];
            }
            r.reader_actions = vec![reader_act(ActionKind::Snooze, "Remind me later", &format!("{}:snooze", conv.id))];
            r.quick_replies = qr;
            r.summary = Some(ThreadSummary {
                lead: short.into(),
                bullets: vec![],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: vec![],
                eligibility: SummaryEligibility::Skip,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        // Paid studio invoice -> Receipts & Records (0 row buttons)
        "Invoice 2026-031" => {
            let mut r = base_record(conv, AplosJob::Record, SidebarBucket::ReceiptsRecords, None, Treatment::Hidden);
            r.short_summary = Some("Amara paid Invoice 2026-031 for the drawings package this morning.".into());
            r.why = Some("Settled client invoice archived in Receipts & Records".into());
            r.reader_actions = vec![with_detail(reader_act(ActionKind::ViewAttachment, "Open invoice-2026-031.pdf", "inv-031-pdf"), "invoice-2026-031.pdf")];
            r.summary = Some(ThreadSummary {
                lead: "Amara confirmed payment of Invoice 2026-031 and noted the planning committee liked the drawings.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![fact("Invoice", "2026-031", true), fact("Status", "Paid", false)],
                open_questions: vec![],
                settled: vec!["Paid by Amara".into()],
                eligibility: SummaryEligibility::Optional,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        // Boiler service (negative control: user sent "Thanks for sorting it" -> NOT Waiting on!)
        "Boiler service on the 4th" => {
            let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line);
            r.awaiting_reply = false;
            r.short_summary = Some("Boiler service confirmed for Thursday the 4th (8–12); you confirmed someone will be home.".into());
            r.why = Some("Confirmed appointment; your last message closed the thread".into());
            r.reader_actions = vec![reader_act(ActionKind::AddToCalendar, "Add to calendar", "boiler:cal")];
            r.summary = Some(ThreadSummary {
                lead: "Annual boiler service booked for Thursday the 4th between 8 and 12; you already confirmed access.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![fact("Window", "Thursday 4th, 8:00–12:00", false), fact("Access", "Kitchen & upstairs airing cupboard", false)],
                open_questions: vec![],
                settled: vec!["Confirmed someone will be home".into()],
                eligibility: SummaryEligibility::Skip,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        // Long 10-msg print run showcase -> Updates with rich settled list
        "Print run for the Wren & Fox menu boards" => {
            let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Brief);
            r.short_summary = Some("All 6 matte menu boards approved after test 3 (+8% green lift); ready Thursday afternoon.".into());
            r.why = Some("Completed 10-message print proofing thread".into());
            r.reader_actions = vec![reader_act(ActionKind::AddToCalendar, "Pickup Thursday PM", "printrun:cal")];
            r.summary = Some(ThreadSummary {
                lead: "Oskar is printing all 6 matte boards matching test 3 (+8% green lift) for Thursday afternoon delivery.".into(),
                bullets: vec![],
                hero: None,
                facts: vec![
                    fact("Quantity", "6 boards (matte)", false),
                    fact("Ready", "Thursday afternoon", false),
                    fact("Printer", "Oskar Feld (Inkwell Print)", false),
                ],
                open_questions: vec![],
                settled: vec![
                    "Chose matte finish over satin".into(),
                    "Lifted green +5% then +3% for warm café lighting".into(),
                    "Approved test 3 for full print run".into(),
                ],
                eligibility: SummaryEligibility::Recommended,
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        // Calm human FYI updates -> Home › Updates (0 row buttons, awaiting_reply: false)
        "New empty states for the notebook view"
        | "Crew list for Sunday"
        | "Your check-up on Tuesday"
        | "No training this week"
        | "Subscriptions for 2027"
        | "Three tickets about duplicate entries"
        | "Sync latency numbers for October"
        | "Photos from the wedding"
        | "Larkspur contract, two comments"
        | "1:1 notes"
        | "Apple cake"
        | "Car insurance renewal"
        | "Winter training plan"
        | "Design review notes"
        | "Weekend away dates"
        | "That dal recipe"
        | "Climbing on Thursday?"
        | "Welcome to Fieldnote" => {
            let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line);
            r.awaiting_reply = false;
            let short = match t {
                "New empty states for the notebook view" => "Hana updated page 3 copy to \"Nothing here yet\" and matched the tablet layout.",
                "Crew list for Sunday" => "Fergus posted Sunday's Eight (Ellis rowing, Rita cox) — boathouse 7:30, water 8:00.",
                "Your check-up on Tuesday" => "Elm Street Dental reminder: check-up Tuesday 2 December at 09:40.",
                "No training this week" => "Thursday training cancelled for pitch resurfacing; Saturday match still on (10:00 KO).",
                "Subscriptions for 2027" => "Updated 2027 member list attached; you confirmed sending reminders Wednesday evening.",
                "Three tickets about duplicate entries" => "Inês shared Android 4.12 duplicate-entry logs matching Marcus's retry fix.",
                "Sync latency numbers for October" => "Median sync time dropped 2.1s → 1.4s after batching; p95 remains ~9s on long-offline devices.",
                "Photos from the wedding" => "Maya shared 3 wedding photos (lake, dancing, cake) ahead of the full album.",
                "Larkspur contract, two comments" => "Felix flagged 99.95% SLA typo and data residency region; Priya checking hosting.",
                "1:1 notes" => "Priya's 1:1 notes: you own conflict viewer through launch, revisit on-call in Jan, submit talk.",
                "Apple cake" => "Ruth's apple cake recipe: 3 cooking apples, 200g butter & sugar, 250g flour, 50 min at 170°.",
                "Car insurance renewal" => "Renewal jumped 18%; you approved switching to the cheaper quote with lower excess.",
                "Winter training plan" => "Henrik attached the winter rowing plan: ergs Tue/Thu evenings, water Sundays, head race March.",
                "Design review notes" => "Hana's notes: sync status in toolbar, non-color conflict cue, tablet review in 2 weeks.",
                "Weekend away dates" => "Weekend of the 17th won the poll; cabin booked, Yusuf will send the cost split.",
                "That dal recipe" => "Ana's red lentil dal: 250g lentils simmered 20 min, topped with popped cumin & mustard seeds.",
                "Climbing on Thursday?" => "Confirmed climbing with Sam on Thursday at 6:30 PM.",
                _ => "Dev's onboarding welcome to Fieldnote; first days focused on reading and meeting the team.",
            };
            r.short_summary = Some(short.into());
            r.why = Some("Informational update or settled conversation".into());
            if t == "Sync latency numbers for October" {
                r.row_actions = vec![with_detail(
                    row_primary(ActionKind::ViewAttachment, "Open CSV", "t0027-csv"),
                    "sync-latency-october.csv",
                )];
                r.reader_actions = vec![with_detail(
                    reader_act(ActionKind::ViewAttachment, "Open sync-latency-october.csv", "t0027-csv"),
                    "sync-latency-october.csv",
                )];
            } else if t == "Crew list for Sunday" || t == "Your check-up on Tuesday" {
                r.reader_actions = vec![reader_act(ActionKind::AddToCalendar, "Add to calendar", &format!("{}:cal", conv.id))];
            } else if !conv.attachments.is_empty() {
                let first = &conv.attachments[0];
                r.reader_actions = vec![with_detail(
                    reader_act(ActionKind::ViewAttachment, &format!("Open {first}"), &format!("{}:{first}", conv.id)),
                    first.clone(),
                )];
            } else {
                r.reader_actions = vec![reader_act(ActionKind::Archive, "Archive", &format!("{}:arch", conv.id))];
            }
            r.summary = Some(ThreadSummary {
                lead: short.into(),
                bullets: vec![],
                hero: None,
                facts: vec![],
                open_questions: vec![],
                settled: if conv.entries.len() > 1 { vec!["Thread concluded".into()] } else { vec![] },
                eligibility: if conv.entries.len() >= 3 { SummaryEligibility::Optional } else { SummaryEligibility::Skip },
                provenance_msg_id: prov,
            });
            return Some(r);
        }
        _ => {}
    }

    None
}

fn build_receipt(conv: &ConvInfo) -> TriageRecord {
    let (merchant, _) = conv.external_sender();
    let preview = conv.newest_preview();
    let amount = extract_total_currency_token(preview).or_else(|| extract_currency_token(&conv.title));
    let order = extract_order_token(&conv.title).or_else(|| extract_order_token(preview));

    let short = match (&amount, &order) {
        (Some(amt), Some(ord)) => clamp_short(&format!("{merchant} receipt ({ord}): {amt} paid.")),
        (Some(amt), None) => clamp_short(&format!("{merchant} statement: {amt} collected by direct debit.")),
        (None, Some(ord)) => clamp_short(&format!("{merchant} order {ord} confirmed and paid.")),
        (None, None) => clamp_short(&format!("{merchant} receipt: {}", clean_preview_lead_or(preview, &conv.title))),
    };

    let mut facts = vec![fact("Merchant", merchant.to_owned(), false)];
    if let Some(amt) = &amount {
        facts.push(fact("Amount", amt.clone(), true));
    }
    if let Some(ord) = &order {
        facts.push(fact("Reference", ord.clone(), true));
    }

    let mut r = base_record(conv, AplosJob::Record, SidebarBucket::ReceiptsRecords, None, Treatment::Hidden);
    r.confidence = 0.96;
    r.short_summary = Some(short.clone());
    r.why = Some("Receipt or statement filed in Receipts & Records".into());
    // Off-Home buckets ALWAYS get 0 row buttons!
    if let Some(att) = conv.attachments.first() {
        r.reader_actions = vec![
            with_detail(reader_act(ActionKind::ViewAttachment, &format!("Open {att}"), &format!("{}:{att}", conv.id)), att.clone()),
            with_bucket(reader_act(ActionKind::MoveBucket, "Move to Inbox", &format!("{}:home", conv.id)), SidebarBucket::Home),
        ];
    } else {
        r.reader_actions = vec![with_bucket(
            reader_act(ActionKind::MoveBucket, "Move to Inbox", &format!("{}:home", conv.id)),
            SidebarBucket::Home,
        )];
    }
    let hero = amount.map(|amt| HeroFact::Total {
        kind: HeroTotalKind::Receipt,
        amount: amt,
        due: None,
        reference: order,
        link: None,
    });
    r.summary = Some(ThreadSummary {
        lead: short,
        bullets: vec![],
        hero,
        facts,
        open_questions: vec![],
        settled: vec!["Paid / record only".into()],
        eligibility: SummaryEligibility::Optional,
        provenance_msg_id: conv.newest_id(),
    });
    r
}

fn build_delivery(conv: &ConvInfo) -> TriageRecord {
    let (courier, email) = conv.external_sender();
    let preview = conv.newest_preview();
    let tracking = extract_tracking_token(preview);
    let delivered = conv.title.starts_with("Delivered:") || preview.contains("was left ");
    let domain = email.split_once('@').map_or("parcelpath.example", |(_, d)| d);
    let track_url = tracking
        .as_deref()
        .map(|code| format!("https://{domain}/track/{code}"));

    let lead_text = clean_preview_lead_or(preview, &conv.title);
    let short = if delivered {
        clamp_short(&format!("{courier} delivered: {lead_text}"))
    } else if let Some(code) = &tracking {
        clamp_short(&format!("{courier} ({code}): {lead_text}"))
    } else {
        clamp_short(&format!("{courier}: {lead_text}"))
    };

    let mut facts = vec![fact("Carrier", courier.to_owned(), false)];
    if let Some(code) = &tracking {
        facts.push(fact("Tracking", code.clone(), true));
    }
    facts.push(fact("Status", if delivered { "Delivered" } else { "In transit" }, false));

    let treatment = if delivered { Treatment::Line } else { Treatment::Brief };
    let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), treatment);
    r.confidence = 0.96;
    r.short_summary = Some(short.clone());
    r.why = Some(if delivered { "Completed delivery notification" } else { "Active package delivery update" }.into());

    // Only active (in-transit / out-for-delivery) shipments get 1 row button; delivered rows stay calm (0 buttons).
    if !delivered && let Some(url) = &track_url {
        r.row_actions = vec![with_url(row_primary(ActionKind::TrackPackage, "Track package", url), url.clone())];
    }

    if let Some(url) = &track_url {
        r.reader_actions.push(with_url(
            reader_act(ActionKind::TrackPackage, "Open tracking", url),
            url.clone(),
        ));
    }
    if let Some(code) = &tracking {
        r.reader_actions.push(with_code(
            reader_act(ActionKind::CopyCode, &format!("Copy {code}"), code),
            code.clone(),
        ));
    }
    r.summary = Some(ThreadSummary {
        lead: short,
        bullets: vec![],
        hero: Some(HeroFact::Package {
            stage: if delivered { HeroPackageStage::Delivered } else { HeroPackageStage::Shipped },
            carrier: Some(courier.to_owned()),
            item: None,
            number: tracking,
            arrives: None,
            link: track_url,
        }),
        facts,
        open_questions: vec![],
        settled: if delivered { vec!["Package delivered".into()] } else { vec![] },
        eligibility: if delivered { SummaryEligibility::Optional } else { SummaryEligibility::Recommended },
        provenance_msg_id: conv.newest_id(),
    });
    r
}

fn build_newsletter(conv: &ConvInfo) -> TriageRecord {
    let (pub_name, _) = conv.external_sender();
    let preview = conv.newest_preview();
    let lead = clean_preview_lead_or(preview, &conv.title);
    let short = if pub_name.trim().is_empty() {
        clamp_short(&lead)
    } else {
        clamp_short(&format!("{pub_name}: {lead}"))
    };

    let mut r = base_record(conv, AplosJob::Read, SidebarBucket::Newsletters, None, Treatment::Full);
    r.confidence = 0.97;
    r.short_summary = Some(short.clone());
    r.why = Some(format!("Newsletter from {pub_name}"));
    // Off-Home buckets get 0 row buttons; reading is the job!
    if conv.has_unsubscribe {
        r.reader_actions.push(reader_act(
            ActionKind::Unsubscribe,
            "Unsubscribe",
            &format!("{}:unsub", conv.id),
        ));
    }
    r.reader_actions.push(reader_act(
        ActionKind::Snooze,
        "Save for weekend",
        &format!("{}:snooze", conv.id),
    ));
    r.summary = Some(ThreadSummary {
        lead: short,
        bullets: vec![],
        hero: None,
        facts: vec![fact("Publication", pub_name.to_owned(), false)],
        open_questions: vec![],
        settled: vec![],
        eligibility: SummaryEligibility::Skip,
        provenance_msg_id: conv.newest_id(),
    });
    r
}

fn build_notification(conv: &ConvInfo) -> TriageRecord {
    let (sender, email) = conv.external_sender();
    let preview = conv.newest_preview();
    let url = extract_https_url(preview);
    let lower_email = email.to_ascii_lowercase();
    let title = &conv.title;

    // 1. Forgeline PR review requests & direct comments
    if lower_email == "notifications@forgeline.example" {
        let merged = preview.contains("Merged #");
        if merged {
            let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Line);
            r.short_summary = Some(clamp_short(&format!("{sender}: {}", clean_preview_lead_or(preview, &conv.title))));
            r.why = Some("Pull request already merged into main".into());
            if let Some(u) = url {
                r.reader_actions.push(with_url(reader_act(ActionKind::ReviewDoc, "View merged PR", &u), u));
            }
            r.summary = Some(ThreadSummary {
                lead: r.short_summary.clone().unwrap_or_default(),
                bullets: vec![],
                hero: None,
                facts: vec![fact("Status", "Merged into main", false)],
                open_questions: vec![],
                settled: vec!["Pull request merged".into()],
                eligibility: SummaryEligibility::Optional,
                provenance_msg_id: conv.newest_id(),
            });
            return r;
        }
        let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(HomeSection::NeedsYou), Treatment::Brief);
        r.short_summary = Some(clamp_short(&format!("{sender}: {}", clean_preview_lead_or(preview, &conv.title))));
        r.why = Some("Code review or direct PR comment awaiting your input".into());
        if let Some(u) = url {
            if conv.is_unread() {
                r.row_actions = vec![with_url(row_primary(ActionKind::ReviewDoc, "Review PR", &u), u.clone())];
            }
            r.reader_actions.push(with_url(reader_act(ActionKind::ReviewDoc, "Open on Forgeline", &u), u));
        }
        r.reader_actions.push(reader_act(ActionKind::Snooze, "Review later", &format!("{}:snooze", conv.id)));
        r.summary = Some(ThreadSummary {
            lead: r.short_summary.clone().unwrap_or_default(),
            bullets: vec![],
            hero: None,
            facts: vec![fact("Source", "Forgeline", false)],
            open_questions: vec!["Review requested".into()],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: conv.newest_id(),
        });
        return r;
    }

    // 2. Failed CI builds & Sentinel production crash alerts -> Home › Updates
    if title.starts_with("Build failed:") || lower_email == "alerts@sentinel.example" {
        let mut r = base_record(conv, AplosJob::Update, SidebarBucket::Home, Some(HomeSection::Updates), Treatment::Brief);
        r.short_summary = Some(clamp_short(&format!("{sender}: {}", clean_preview_lead_or(preview, &conv.title))));
        r.why = Some("Production error or failed CI build".into());
        if let Some(u) = url {
            if conv.is_unread() {
                let lbl = if title.starts_with("Build failed:") { "View build" } else { "View alert" };
                r.row_actions = vec![with_url(row_primary(ActionKind::OpenLink, lbl, &u), u.clone())];
            }
            r.reader_actions.push(with_url(reader_act(ActionKind::OpenLink, "Inspect details", &u), u));
        }
        r.reader_actions.push(reader_act(ActionKind::Snooze, "Snooze 2h", &format!("{}:snooze", conv.id)));
        r.summary = Some(ThreadSummary {
            lead: r.short_summary.clone().unwrap_or_default(),
            bullets: vec![],
            hero: None,
            facts: vec![fact("Alert", sender.to_owned(), false)],
            open_questions: vec![],
            settled: vec![],
            eligibility: SummaryEligibility::Recommended,
            provenance_msg_id: conv.newest_id(),
        });
        return r;
    }

    // 3. Routine passed CI builds, Pagewell deploys, automated sign-in notices -> Everything Else (0 row buttons!)
    let mut r = base_record(conv, AplosJob::Other, SidebarBucket::EverythingElse, None, Treatment::Hidden);
    r.confidence = 0.94;
    r.short_summary = Some(clamp_short(&format!("{sender}: {}", clean_preview_lead_or(preview, &conv.title))));
    r.why = Some("Routine automated status notification".into());
    if let Some(u) = url {
        r.reader_actions.push(with_url(reader_act(ActionKind::OpenLink, "Open link", &u), u));
    }
    r.reader_actions.push(reader_act(ActionKind::Archive, "Archive", &format!("{}:arch", conv.id)));
    r.summary = Some(ThreadSummary {
        lead: r.short_summary.clone().unwrap_or_default(),
        bullets: vec![],
        hero: None,
        facts: vec![fact("Source", sender.to_owned(), false)],
        open_questions: vec![],
        settled: vec![],
        eligibility: SummaryEligibility::Optional,
        provenance_msg_id: conv.newest_id(),
    });
    r
}

fn build_promotion(conv: &ConvInfo) -> TriageRecord {
    let (brand, _) = conv.external_sender();
    let short = clamp_short(&format!("{brand} promo: {}", clean_preview_lead_or(conv.newest_preview(), &conv.title)));
    let mut r = base_record(conv, AplosJob::Other, SidebarBucket::EverythingElse, None, Treatment::Hidden);
    r.confidence = 0.97;
    r.short_summary = Some(short.clone());
    r.why = Some("Marketing promotion filtered out of Home".into());
    // Off-Home bucket -> 0 row buttons!
    if conv.has_unsubscribe {
        r.reader_actions.push(reader_act(ActionKind::Unsubscribe, "Unsubscribe", &format!("{}:unsub", conv.id)));
    }
    r.reader_actions.push(reader_act(ActionKind::Archive, "Archive", &format!("{}:arch", conv.id)));
    r.summary = Some(ThreadSummary {
        lead: short,
        bullets: vec![],
        hero: None,
        facts: vec![fact("Sender", brand.to_owned(), false)],
        open_questions: vec![],
        settled: vec![],
        eligibility: SummaryEligibility::Skip,
        provenance_msg_id: conv.newest_id(),
    });
    r
}

fn build_social(conv: &ConvInfo) -> TriageRecord {
    let (app, _) = conv.external_sender();
    let short = clamp_short(&format!("{app}: {}", clean_preview_lead_or(conv.newest_preview(), &conv.title)));
    let mut r = base_record(conv, AplosJob::Other, SidebarBucket::EverythingElse, None, Treatment::Hidden);
    r.confidence = 0.96;
    r.short_summary = Some(short.clone());
    r.why = Some("Social activity notification filtered into Other".into());
    if conv.has_unsubscribe {
        r.reader_actions.push(reader_act(ActionKind::Unsubscribe, "Unsubscribe", &format!("{}:unsub", conv.id)));
    }
    r.reader_actions.push(reader_act(ActionKind::Archive, "Archive", &format!("{}:arch", conv.id)));
    r.summary = Some(ThreadSummary {
        lead: short,
        bullets: vec![],
        hero: None,
        facts: vec![fact("Network", app.to_owned(), false)],
        open_questions: vec![],
        settled: vec![],
        eligibility: SummaryEligibility::Skip,
        provenance_msg_id: conv.newest_id(),
    });
    r
}

fn build_generic_people(conv: &ConvInfo, day: &LocalClock) -> TriageRecord {
    let (who, _) = conv.external_sender();
    let lead = clean_preview_lead_or(conv.newest_preview(), &conv.title);
    let short = if who.trim().is_empty() {
        clamp_short(&lead)
    } else {
        clamp_short(&format!("{who}: {lead}"))
    };
    let waiting = conv.last_from_me() && conv.newest_preview().contains('?');
    let overdue = waiting && conv.newest().is_some_and(|e| day.now_ms.saturating_sub(e.date_ms) >= 3 * DAY_MS);
    let section = if waiting { HomeSection::WaitingOn } else { HomeSection::NeedsYou };
    let mut r = base_record(conv, AplosJob::Ask, SidebarBucket::Home, Some(section), Treatment::Full);
    r.awaiting_reply = waiting;
    r.waiting_overdue = overdue;
    r.short_summary = Some(short.clone());
    r.why = Some(if waiting { "You wrote last with an open question" } else { "Direct conversation with a person" }.into());
    if overdue {
        r.row_actions = vec![with_detail(
            row_primary(ActionKind::AiDraftReply, "Follow up", &format!("{}:fu", conv.id)),
            "Polite follow-up on unanswered message",
        )];
    } else if waiting {
        r.row_actions = vec![row_primary(ActionKind::FollowUp, "Follow up", &format!("{}:fu", conv.id))];
    }
    r.reader_actions = vec![reader_act(ActionKind::Snooze, "Snooze", &format!("{}:snooze", conv.id))];
    r.summary = Some(ThreadSummary {
        lead: short,
        bullets: vec![],
        hero: None,
        facts: vec![fact("From", who.to_owned(), false)],
        open_questions: vec![],
        settled: vec![],
        eligibility: SummaryEligibility::Skip,
        provenance_msg_id: conv.newest_id(),
    });
    r
}

// ---------------------------------------------------------------------------------------------
// Lightweight verbatim extraction helpers (zero regex crate needed)
// ---------------------------------------------------------------------------------------------

fn clean_preview_lead_or(preview: &str, subject: &str) -> String {
    let trimmed = preview.trim();
    if trimmed.is_empty() {
        let subj = subject.trim();
        return if subj.is_empty() { "New message".into() } else { subj.to_owned() };
    }
    // Strip leading greetings so summaries are front-loaded.
    let s = trimmed
        .strip_prefix("Hi Jordan, ")
        .or_else(|| trimmed.strip_prefix("Hello Jordan, "))
        .or_else(|| trimmed.strip_prefix("Dear Jordan, "))
        .or_else(|| trimmed.strip_prefix("Good morning. "))
        .unwrap_or(trimmed);
    s.to_owned()
}

/// Prefers the currency token immediately following `"Total"` / `"total is"` (never `"Subtotal"`)
/// so multi-item demo receipts summarize their actual total instead of line item 1; falls back to
/// `extract_currency_token` only when `text` names a single currency amount.
fn extract_total_currency_token(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    let mut last_total: Option<String> = None;
    while let Some(pos) = lower[from..].find("total") {
        let at = from + pos;
        from = at + 5;
        let before_ok = at == 0
            || (!lower[..at].ends_with("sub")
                && !lower[..at].ends_with("sub-")
                && lower[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric()));
        let after_ok = lower[from..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            if let Some(tok) = extract_currency_token(&text[from..]) {
                last_total = Some(tok);
            }
        }
    }
    if last_total.is_some() {
        return last_total;
    }
    let all: Vec<String> = text
        .split_whitespace()
        .filter_map(|tok| {
            let clean = tok.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '(' | ')' | '!'));
            ((clean.starts_with('$') || clean.starts_with('£') || clean.starts_with('€') || clean.starts_with('¥'))
                && clean.chars().any(|c| c.is_ascii_digit()))
            .then(|| clean.to_owned())
        })
        .collect();
    if all.len() == 1 {
        all.into_iter().next()
    } else {
        None
    }
}

fn extract_currency_token(text: &str) -> Option<String> {
    for tok in text.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '(' | ')' | '!'));
        if (clean.starts_with('$') || clean.starts_with('£') || clean.starts_with('€') || clean.starts_with('¥'))
            && clean.chars().any(|c| c.is_ascii_digit())
        {
            return Some(clean.to_owned());
        }
    }
    None
}

fn extract_order_token(text: &str) -> Option<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    for (i, w) in words.iter().enumerate() {
        let clean = w.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '(' | ')'));
        if clean.starts_with('#') && clean.len() >= 4 && clean.chars().any(|c| c.is_ascii_digit()) {
            return Some(clean.to_owned());
        }
        if clean.eq_ignore_ascii_case("order")
            && let Some(next) = words.get(i + 1)
        {
            let n = next.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '(' | ')'));
            if n.chars().any(|c| c.is_ascii_digit()) {
                return Some(format!("Order {n}"));
            }
        }
    }
    None
}

fn extract_tracking_token(text: &str) -> Option<String> {
    for tok in text.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '(' | ')'));
        if clean.len() >= 9
            && clean.len() <= 14
            && clean.starts_with(|c: char| c == 'P' || c == 'S')
            && clean[1..].chars().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
            && clean.chars().filter(|c| c.is_ascii_digit()).count() >= 7
        {
            return Some(clean.to_owned());
        }
    }
    None
}

fn extract_https_url(text: &str) -> Option<String> {
    for tok in text.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ')' | '>' | '"'));
        if clean.starts_with("https://") && clean.len() > 12 {
            return Some(clean.to_owned());
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_api::triage::{
        BUCKET_EVERYTHING_ELSE, BUCKET_NEWSLETTERS, BUCKET_RECORDS, HOME_SCOPE, MAX_ROW_ACTIONS,
    };
    use inbox_source as s;
    use std::collections::HashMap;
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
                "inbox-demo-triage-{name}-{}-{stamp}-{n}",
                std::process::id()
            )))
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn seed_full_demo_store(name: &str) -> (Profile, Store, i64) {
        let now = 1_797_537_600_000_i64;
        let dir = Profile::new(name);
        let mut st = Store::create(&dir.0, None, true).expect("create");
        st.init_credentials().expect("creds");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("subs");
        st.init_attachments().expect("attach");
        st.init_search().expect("search");
        st.init_wishlist().expect("wishlist");
        st.enable_projection(-28_800 * 1000).expect("proj");

        // Build representative synthetic accounts & conversations mirroring source-synthetic
        let accounts = [
            ("work", "Work", "jordan@fieldnote.example", s::Filing::Folders),
            ("personal", "Personal", "jordan.ellis@postbox.example", s::Filing::Labels),
            ("studio", "Studio", "jordan@ellis-studio.example", s::Filing::Labels),
            ("family", "Family", "jellis@cloudbox.example", s::Filing::Folders),
        ];
        for (id, name, addr, filing) in accounts {
            st.register(&s::Discovery {
                account: id.into(),
                name: name.into(),
                source_kind: "synthetic".into(),
                identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some(addr.into()) },
                mark_hue: 180.0,
                filing,
                collections: vec![
                    s::Collection { key: format!("{id}:inbox"), name: "Inbox".into(), role: s::Role::Inbox },
                    s::Collection { key: format!("{id}:archive"), name: "Archive".into(), role: s::Role::Archive },
                    s::Collection { key: format!("{id}:trash"), name: "Trash".into(), role: s::Role::Trash },
                ],
                capabilities: vec![(s::Feature::Archive, s::Support::LocalOnly)],
                stream: "seed/v1".into(),
                label_colors: vec![],
            })
            .expect("register");
        }

        // Seed 24 diverse threads covering all 4 Home tabs, all 3 sidebar buckets,
        // impostor/phish, invites, short human notes, deliveries, newsletters, promos, receipts.
        let mut by_acct: HashMap<&str, Vec<s::Change>> = HashMap::new();
        let mut push_conv = |a: &'static str, id: &str, title: &str, cat: &str, age_h: i64, from_n: &str, from_e: &str, preview: &str, unread: bool, unsub: bool, att: Option<&str>, inv: Option<s::Invite>| {
            let date = now - age_h * HOUR_MS;
            let list = by_acct.entry(a).or_default();
            list.push(s::Change::Conversation(s::Conversation {
                key: id.into(),
                title: title.into(),
                last_ms: date,
                category: cat.into(),
                team: from_e.ends_with("@fieldnote.example"),
            }));
            let mut parts = vec![s::Part {
                charset: None,
                cid: None,
                key: format!("{id}-m0/body"),
                media_type: "text/plain".into(),
                filename: None,
                bytes: preview.len() as u64,
                size_estimated: false,
                downloadable: true,
            }];
            if let Some(f) = att {
                parts.push(s::Part {
                    charset: None,
                    cid: None,
                    key: format!("{id}-m0-a0"),
                    media_type: "application/pdf".into(),
                    filename: Some(f.into()),
                    bytes: 1024,
                    size_estimated: false,
                    downloadable: true,
                });
            }
            list.push(s::Change::Entry(s::Entry {
                size_estimate: None,
                key: format!("{id}-m0"),
                conversation: id.into(),
                author: s::Actor { name: from_n.into(), endpoint: Some(from_e.into()) },
                to: vec![],
                cc: vec![],
                date_ms: date,
                preview: preview.into(),
                unread,
                starred: false,
                collections: vec![format!("{a}:inbox")],
                parts,
                quoted: None,
                invite: inv,
            }));
            list.push(s::Change::MailHeaders {
                entry: format!("{id}-m0"),
                headers: s::MailHeaders {
                    unsubscribe: unsub.then(|| format!("<https://unsub.example/{id}>")),
                    unsubscribe_post: unsub,
                    bcc: vec![],
                    delivery_addresses: s::DeliveryHeaders::default(),
                    mid: format!("<{id}-m0@example>"),
                    refs: vec![],
                    reply_to: vec![],
                    subject: title.into(),
                    signals: s::Signals { known: true, unsubscribe: unsub, list: cat == "Newsletters", ..Default::default() },
                    authenticated: (!from_e.contains("p0stbox") && !from_e.contains("quickpost")).then(|| "example".into()),
                },
            });
        };

        // Home -> Needs you
        push_conv("work", "aplos-q3-budget", "Q3 Cloud & AI Budget", "People", 1, "Priya Raman", "priya@fieldnote.example", "Option B caps spend at $4,800/mo", true, false, Some("Q3-Cloud-Budget-v3.csv"), None);
        push_conv("work", "aplos-stratus-invoice", "Unpaid invoice #INV-2026-0941", "Receipts", 2, "Stratus Cloud Billing", "billing@stratuscloud.example", "Amount due: $3,420.00", true, false, Some("INV-2026-0941.pdf"), None);
        push_conv("work", "t0010", "Conflict viewer design review", "People", 3, "Priya Raman", "priya@fieldnote.example", "Booking an hour to go through conflict viewer", true, false, Some("invite.ics"), Some(s::Invite { title: "Conflict viewer design review".into(), start_ms: now + DAY_MS, end_ms: now + DAY_MS + HOUR_MS, location: "Room 2".into() }));
        push_conv("work", "t0002", "Lunch?", "People", 1, "Marcus Bell", "marcus@fieldnote.example", "Thai place or the new ramen counter? I can do 12:30.", true, false, None, None);

        // Home -> Updates
        push_conv("personal", "aplos-tokyo-flight", "ANA flight NH 107 to Tokyo Haneda", "Notifications", 2, "ANA Reservations", "reservations@fly-ana.example", "Confirmation K9M4TX Fare paid $1,480.00", true, false, None, None);
        push_conv("personal", "aplos-espresso-delivery", "Out for delivery today", "Deliveries", 1, "Parcelpath", "updates@parcelpath.example", "Your parcel from Harbor Coffee is out for delivery. Tracking PP84920173", true, false, None, None);
        push_conv("personal", "t0250", "Your Kestrel Bank verification code", "Notifications", 0, "Kestrel Bank", "security@kestrelbank.example", "Your Kestrel Bank verification code is 705218.", true, false, None, None);
        push_conv("personal", "t0060", "Delivered: your parcel from Pinecone Books", "Deliveries", 12, "Parcelpath", "updates@parcelpath.example", "Delivered Your parcel from Pinecone Books was left in the porch. P123456789", false, false, None, None);
        push_conv("personal", "t0022", "Boiler service on the 4th", "People", 60, "Jordan Ellis", "jordan.ellis@postbox.example", "Thursday works, someone will be home. Thanks for sorting it.", false, false, None, None);

        // Home -> New people
        push_conv("work", "aplos-tokyo-meetup", "Tokyo Rust Meetup talk on Jan 14?", "People", 4, "Akira Mori", "akira.mori@kissa-labs.example", "Kenji mentioned you fly into Tokyo Jan 12", true, false, None, None);
        push_conv("studio", "t0017", "Website quote for Brandt Cycles", "People", 8, "Theo Brandt", "theo@brandtcycles.example", "Juliet recommended you for a bike repair site", true, false, None, None);

        // Home -> Waiting on
        push_conv("personal", "aplos-tokyo-hotel", "Re: Hotel Aoyama Tokyo #HT-88210", "People", 49, "Jordan Ellis", "jordan.ellis@postbox.example", "Could you confirm 5:30 PM JST check-in?", false, false, None, None);
        push_conv("work", "aplos-vendor-credits", "Re: Stratus Cloud $600 credit", "People", 74, "Jordan Ellis", "jordan@fieldnote.example", "Could you apply the $600 credit to #INV-2026-0941?", false, false, None, None);
        push_conv("studio", "aplos-sow-brandt", "Re: Brandt Cycles SOW", "People", 120, "Jordan Ellis", "jordan@ellis-studio.example", "Attached is Brandt-Cycles-SOW.pdf", false, false, Some("Brandt-Cycles-SOW.pdf"), None);

        // Receipts & Records (0 row buttons)
        push_conv("work", "aplos-groq-receipt", "Your Groq Cloud receipt #2941-8803", "Receipts", 18, "Groq Cloud", "receipts@groqcloud.example", "Amount paid: $412.50", false, false, Some("Receipt-2941-8803.pdf"), None);
        push_conv("personal", "aplos-espresso-receipt", "Harbor Coffee order #HC-40918", "Receipts", 36, "Harbor Coffee & Gear", "receipts@harborcoffee.example", "Total paid: $219.00", false, false, None, None);
        push_conv("personal", "t0041", "Your receipt from Pinecone Books", "Receipts", 40, "Pinecone Books", "hello@pineconebooks.example", "Order 49210 total £27.98", false, false, None, None);
        push_conv("family", "t0042", "Your November energy statement", "Receipts", 48, "Lumen Energy", "statements@lumenenergy.example", "The total is £84.20 and will be collected", false, false, Some("lumen-nov.pdf"), None);

        // Newsletters (0 row buttons)
        push_conv("work", "t0100", "Ferrous Weekly 148: Async cancellation", "Newsletters", 5, "Ferrous Weekly", "news@ferrousweekly.example", "Structured concurrency patterns in Rust.", true, true, None, None);
        push_conv("work", "t0101", "Ferrous Weekly 149: Sans-I/O state machines", "Newsletters", 48, "Ferrous Weekly", "news@ferrousweekly.example", "Why protocol code is easier to test without sockets.", false, true, None, None);
        push_conv("personal", "t0257", "Fieldnotes Weekly: the quiet tools", "Newsletters", 2, "Fieldnotes Weekly", "issue@fieldnotesweekly.example", "Issue 48: notebooks that last a decade", true, true, None, None);

        // Everything Else (0 row buttons) + Impostor/Phishing showcase
        push_conv("personal", "t0200", "Up to 40% off last season", "Promotions", 14, "Atlas Outdoor", "news@atlasoutdoor.example", "Jackets, boots and packs while stocks last.", true, true, None, None);
        push_conv("personal", "t0220", "Maya Chen replied to you", "Social", 10, "Murmur", "notify@murmur.example", "Ha, the reservoir trail is the best one.", true, true, None, None);
        push_conv("work", "t0150", "Build passed: sync-core · release/4.13", "Notifications", 6, "Relay CI", "builds@relayci.example", "fieldnote/sync-core build #3102 passed in 4m 12s", false, false, None, None);
        push_conv("personal", "t0256", "Your Postbox password expires today", "Notifications", 4, "Postbox", "security@p0stbox.example", "Keep your current password: https://p0stbox.example/keep-password", true, false, None, None);
        push_conv("personal", "t0255", "Quick favour", "People", 1, "Ana Ruiz", "ana.ruiz.desk@quickpost.example", "Need two gift cards for a client today.", true, false, None, None);

        for (a, changes) in by_acct {
            st.ingest(
                a,
                "seed/v1",
                s::ChangePage { changes, end: s::PageEnd::Complete("seed/v1".into()) },
            )
            .expect("ingest");
        }

        (dir, st, now)
    }

    #[test]
    fn deadlines_count_from_the_persons_own_day() {
        // 8 PM on Wednesday Dec 23, 2026 in California: already the 24th in Greenwich.
        let evening = LocalClock::new(1_798_084_800_000, -8 * 3600);
        let day = |d: i64| (20_810 + d) * DAY_MS;
        assert_eq!(civil_midnight_on(&evening, 0), day(0), "due today is the 23rd");
        assert_eq!(civil_midnight_on(&evening, 1), day(1));
        assert_eq!(next_weekday_on(&evening, 4), day(1), "the next Thursday is tomorrow");
        assert_eq!(next_weekday_on(&evening, 3), day(7), "never today itself");
        // The same instant in Tokyo is Thursday the 24th.
        assert_eq!(civil_midnight_on(&LocalClock::new(evening.now_ms, 9 * 3600), 0), day(1));
    }

    #[test]
    fn seed_demo_triage_populates_all_tabs_buckets_restraint_and_fts() {
        let (_dir, mut st, now) = seed_full_demo_store("full");

        let count = st.seed_demo_triage(now).expect("seed");
        assert_eq!(count, 26);

        // Idempotent second call writes 0 new rows.
        assert_eq!(st.seed_demo_triage(now).expect("idempotent"), 0);

        // Verify all 4 Home tabs & all 3 sidebar buckets are populated in scope_slot.
        for section in HomeSection::ALL {
            let n: i64 = st
                .db
                .query_row(
                    "SELECT count(*) FROM scope_slot WHERE scope = ?1 AND kind = ?2",
                    params![HOME_SCOPE, section.slug()],
                    |r| r.get(0),
                )
                .expect("home section count");
            assert!(n >= 2, "Home section {} must be populated (got {n})", section.slug());
        }
        assert!(st.aplos_scope_count(BUCKET_RECORDS, now).expect("records").total >= 4);
        assert!(st.aplos_scope_count(BUCKET_NEWSLETTERS, now).expect("newsletters").total >= 3);
        assert!(st.aplos_scope_count(BUCKET_EVERYTHING_ELSE, now).expect("else").total >= 3);

        // Verify strict 0/1/2 row button restraint, label length <= 16, no bare Archive on rows,
        // 0 buttons on all off-Home buckets, and zero dangerous pills on impostor/phish threads.
        let mut keys = Vec::new();
        {
            let mut stmt = st
                .db
                .prepare("SELECT a, conversation FROM thread_triage")
                .expect("keys");
            for r in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).expect("map") {
                keys.push(r.expect("row"));
            }
        }
        let mut zero_btns = 0usize;
        let mut one_btn = 0usize;
        let mut two_btns = 0usize;
        for (a, c) in &keys {
            let tri = st.thread_triage(a, c).expect("read").expect("some");
            assert_eq!(tri.row.state, TriageState::Seeded);
            assert_eq!(tri.row.decided_by, DecidedBy::Decisions);
            assert!(tri.row.row_actions.len() <= MAX_ROW_ACTIONS);
            if tri.row.bucket != SidebarBucket::Home {
                assert!(
                    tri.row.row_actions.is_empty(),
                    "off-Home thread {a}:{c} must have 0 row buttons"
                );
                assert!(tri.row.section.is_none());
            }
            for btn in &tri.row.row_actions {
                assert_ne!(btn.kind, ActionKind::Archive, "never emit bare Archive on row {a}:{c}");
                assert!(
                    btn.label.chars().count() <= 16,
                    "row label '{}' on {a}:{c} exceeds 16 chars",
                    btn.label
                );
            }
            // (A likely scam says nothing of itself: only its warning.)
            if !tri.prompt_injection_suspected && !matches!(c.as_str(), "t0255" | "t0256") {
                let s = tri
                    .row
                    .short_summary
                    .as_deref()
                    .unwrap_or_else(|| panic!("Priority 0: {a}:{c} must have a non-empty short_summary"));
                assert!(!s.trim().is_empty(), "Priority 0: empty short_summary on {a}:{c}");
                assert!(!s.starts_with("This email"), "no filler in short_summary on {a}:{c}");
                assert!(!s.contains("No preview text"), "no generic placeholder on {a}:{c}");
                assert!(s.chars().count() <= SHORT_SUMMARY_MAX_CHARS);
            }
            match tri.row.row_actions.len() {
                0 => zero_btns += 1,
                1 => one_btn += 1,
                2 => {
                    two_btns += 1;
                    let pair = (tri.row.row_actions[0].kind, tri.row.row_actions[1].kind);
                    assert!(
                        matches!(
                            pair,
                            (ActionKind::RsvpDecline, ActionKind::RsvpAccept)
                                | (ActionKind::Snooze, ActionKind::QuickReply)
                                | (ActionKind::ViewAttachment, ActionKind::PayInvoice)
                                | (ActionKind::BlockSender, ActionKind::AllowSender)
                        ),
                        "2-button row on {a}:{c} uses non-canonical pair: {pair:?}"
                    );
                }
                n => panic!("unexpected row button count {n}"),
            }
        }
        assert!(zero_btns >= 13, "expected calm majority of 0-button rows (0={zero_btns}, 1={one_btn}, 2={two_btns})");
        assert!(one_btn >= 4 && two_btns >= 3);

        // Mail that looks like someone it isn't: in Updates, never in Needs you, with nothing to press
        for id in ["t0255", "t0256"] {
            let tri = st.thread_triage("personal", id).expect("impostor").expect("some");
            assert_eq!(tri.row.section, Some(HomeSection::Updates));
            assert!(tri.row.row_actions.is_empty());
            assert!(tri.reader_actions.is_empty());
            assert!(tri.row.short_summary.is_none());
            assert!(tri.summary.is_none());
        }

        // Verify negative control: closed "Thanks" reply (t0022) is NOT WaitingOn
        let boiler = st.thread_triage("personal", "t0022").expect("boiler").expect("some");
        assert_ne!(boiler.row.section, Some(HomeSection::WaitingOn));
        assert!(!boiler.row.awaiting_reply);

        // Verify short human note (<300 chars) skips summary-first
        let lunch = st.thread_triage("work", "t0002").expect("lunch").expect("some");
        assert_eq!(lunch.summary.expect("sum").eligibility, SummaryEligibility::Skip);

        // Verify Waiting on overdue showcase threads carry waiting_overdue = true & 1-click "Follow up" pill.
        for (acct, id) in [
            ("personal", "aplos-tokyo-hotel"),
            ("work", "aplos-vendor-credits"),
            ("studio", "aplos-sow-brandt"),
        ] {
            let tri = st.thread_triage(acct, id).expect("waiting").expect("some");
            assert_eq!(tri.row.section, Some(HomeSection::WaitingOn));
            assert!(tri.row.awaiting_reply);
            assert!(tri.row.waiting_overdue, "{acct}:{id} must be waiting_overdue");
            assert_eq!(tri.row.row_actions.len(), 1);
            assert_eq!(tri.row.row_actions[0].kind, ActionKind::AiDraftReply);
            assert_eq!(tri.row.row_actions[0].label, "Follow up");
        }

        // Verify demo Recent chats (5 multi-turn chats with assistant previews) & Last searched (5 real threads).
        let chats = st.list_chat_sessions(20).expect("demo chats");
        assert_eq!(chats.len(), 5, "expected 5 seeded demo chats");
        for chat in &chats {
            assert!(!chat.title.is_empty());
            assert!(!chat.preview.trim().is_empty(), "chat {} must have assistant preview", chat.id);
            assert!(chat.message_count >= 2, "chat {} must have >= 2 turns", chat.id);
        }
        assert_eq!(st.chat_messages("demo-chat-invoices").expect("msgs").len(), 4);

        let recents = st.list_recent_searches(20).expect("demo recents");
        assert_eq!(recents.len(), 5, "expected 5 seeded Last searched items");
        for item in &recents {
            assert!(!item.sender_name.trim().is_empty());
            assert!(!item.subject.trim().is_empty());
            assert!(!item.preview.trim().is_empty());
            let exists: bool = st
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM conversations WHERE a=?1 AND id=?2)",
                    params![item.thread_key.account, item.thread_key.id],
                    |r| r.get(0),
                )
                .expect("conv exists");
            assert!(exists, "Last searched item {:?} must point to a real demo thread", item.thread_key);
        }

        // Verify triage_fts is populated and searchable across RAG clusters!
        let tokyo_hits = st.triage_search("Haneda K9M4TX", 10).expect("fts tokyo");
        assert!(tokyo_hits.iter().any(|(a, c, _)| a == "personal" && c == "aplos-tokyo-flight"));
        let stratus_hits = st.triage_search("Stratus 3,420", 10).expect("fts stratus");
        assert!(stratus_hits.iter().any(|(a, c, _)| a == "work" && c == "aplos-stratus-invoice"));
        let kettle_hits = st.triage_search("PP84920173", 10).expect("fts tracking");
        assert!(kettle_hits.iter().any(|(a, c, _)| a == "personal" && c == "aplos-espresso-delivery"));
    }

    #[test]
    fn retriage_demo_inbox_catchup_and_retriage_all_preserve_overrides() {
        let (_dir, mut st, now) = seed_full_demo_store("retriage-demo");
        assert_eq!(st.seed_demo_triage(now).expect("seed"), 26);

        // CatchUp on an already-seeded demo inbox processes 0 and skips all 26.
        let (processed, skipped, updated) = st.retriage_demo_inbox(TriageRunMode::CatchUp, now + 100).expect("catchup");
        assert_eq!((processed, skipped), (0, 26));
        assert!(updated.is_empty());

        // Set a manual override + sender rule + learning signal + pin before retriage.
        st.set_triage_override(
            &inbox_api::triage::TriageFeedback {
                thread_key: inbox_api::Key::new("work", "aplos-q3-budget"),
                bucket: Some(SidebarBucket::Newsletters),
                section: None,
                treatment: Some(Treatment::Full),
                remember_sender: true,
            },
            now + 200,
        )
        .expect("override");
        st.record_triage_signal("work", "aplos-q3-budget", "see_full", now + 200).expect("signal");

        // Mark one stale and enqueue it, mark another failed: CatchUp should refresh only those 2 and dequeue.
        st.mark_triage_stale(&[("personal".into(), "aplos-tokyo-flight".into())], now + 300).expect("stale");
        st.enqueue_triage(&[("personal".into(), "aplos-tokyo-flight".into())], 0, "forced", now + 300).expect("enqueue");
        st.db
            .execute(
                "UPDATE thread_triage SET state='failed' WHERE a='personal' AND conversation='aplos-espresso-delivery'",
                [],
            )
            .expect("set failed");

        let (processed, skipped, updated) = st.retriage_demo_inbox(TriageRunMode::CatchUp, now + 400).expect("catchup 2");
        assert_eq!((processed, skipped), (2, 24));
        assert_eq!(updated.len(), 2);
        assert_eq!(st.triage_counts().expect("counts").0, 0, "processed keys must be dequeued");
        assert_eq!(
            st.triage_record("personal", "aplos-tokyo-flight").expect("read").expect("some").0.state,
            TriageState::Seeded
        );
        assert_eq!(
            st.triage_record("personal", "aplos-espresso-delivery").expect("read").expect("some").0.state,
            TriageState::Seeded
        );

        // RetriageAll refreshes all 26 synthetic inbox conversations while preserving manual overrides & rules!
        let (processed_all, skipped_all, updated_all) =
            st.retriage_demo_inbox(TriageRunMode::RetriageAll, now + 500).expect("retriage all");
        assert_eq!((processed_all, skipped_all), (26, 0));
        assert_eq!(updated_all.len(), 26);

        let ov = st.triage_override("work", "aplos-q3-budget").expect("ov").expect("override preserved");
        assert_eq!(ov.bucket, Some(SidebarBucket::Newsletters));
        assert_eq!(ov.treatment, Some(Treatment::Full));
        let tt = st.thread_triage("work", "aplos-q3-budget").expect("tt").expect("some");
        assert_eq!(tt.row.bucket, SidebarBucket::Newsletters);
        assert_eq!(tt.row.decided_by, DecidedBy::User);
        assert_eq!(tt.model.as_deref(), Some(DEMO_MODEL));
        assert!(st.sender_rule("work", "priya@fieldnote.example", "").expect("rule").is_some());
    }
}
