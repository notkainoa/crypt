//! Aplos: AI triage, settings, keychain credentials, smart reply drafting, and off-actor
//! asynchronous triage pipeline.
//!
//! Wave 4A S0 Off-Actor Rule: NEVER `.await` LLM HTTP requests inline on the single writer actor.
//! Every network call runs on a detached Tokio task (or `self.jobs`) and settles back on the actor
//! via `Push::TriageSettle` / `Done::AiTested` / `Done::AiDrafted` with CAS fencing
//! (`Store::put_thread_triage(..., expect_rev, now_ms)`).

use super::*;
use crate::ai::{
    heuristic::{self, ThreadSnapshot},
    provider::{self, DraftInput, DraftMessage, TokenUsage},
    secrets,
    triage_prompt::{self, BATCH_SIZE, TriageBatchItem, TriageBatchResult},
};
use inbox_store::triage::{SenderRule, TriageCommit, TriageRecord};

/// Minimum interval between non-terminal `Event::TriageProgress` pushes (<= 2/sec).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
/// Anti-jump hold duration when triage updates a conversation currently visible on screen.
const VISIBLE_HOLD_MS: i64 = 4_000;
/// Poison-thread threshold: after this many consecutive failures, settle with heuristic for 1h.
const MAX_THREAD_FAILURES: u32 = 3;
const POISON_COOLDOWN_MS: i64 = 3_600_000;

/// Per-worker runtime state for the off-actor triage pipeline.
#[derive(Default)]
pub(super) struct TriageRunner {
    pub(super) in_flight: usize,
    pub(super) processing: BTreeSet<(String, String)>,
    pub(super) auth_paused: Option<AiProviderId>,
    pub(super) backoff_until: Option<Instant>,
    pub(super) next_tick: Option<Instant>,
    pub(super) next_hold_release: Option<Instant>,
    pub(super) last_progress: Option<Instant>,
    pub(super) failures: BTreeMap<(String, String), (u32, i64)>,
}

impl Worker {
    /// The AI settings as any client may read them: Keychain > Env > None (never returns key bytes).
    pub(super) fn aplos_config_view(&self) -> Result<AiConfigView> {
        let c = self.store.ai_config()?;
        let mut v = c.view(self.store.ai_tokens_today(submission::now())?);
        v.key_source = secrets::effective_key_source(&c, c.provider);
        Ok(v)
    }

    pub(super) fn aplos_config_set(&mut self, patch: AiConfigPatch) -> Result<Answer> {
        if patch.daily_token_cap.is_some_and(|c| c > 100_000_000) {
            return Err(Fault::Invalid);
        }
        let current = self.store.ai_config()?;
        let next_provider = patch.provider.unwrap_or(current.provider);
        if !patch.clear_custom_base_url
            && let Some(u) = patch.custom_base_url.as_deref()
            && !u.trim().is_empty()
            && provider::resolve_base_url(next_provider, Some(u)).is_err()
        {
            return Err(Fault::Invalid);
        }
        self.store.patch_ai_config(&patch, submission::now())?;
        self.triage.auth_paused = None;
        self.triage.backoff_until = None;
        self.triage_kick();
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// Store `key` in OS Keychain under `AI_SERVICE` with a deterministic 36-char lowercase UUIDv4
    /// handle and record `KeySource::Keychain` in `ai_provider_config`.
    pub(super) fn aplos_key_set(
        &mut self,
        provider: AiProviderId,
        key: zeroize::Zeroizing<String>,
    ) -> Result<Answer> {
        let cfg = self.store.ai_config()?;
        let existing = cfg
            .keys
            .get(provider.slug())
            .and_then(|k| k.handle.as_deref());
        let handle = secrets::store_key(&self.dir, self.fixture, provider, existing, &key)?;
        drop(key);
        self.store.set_ai_key_source(
            provider,
            Some(handle),
            KeySource::Keychain,
            submission::now(),
        )?;
        if self.triage.auth_paused == Some(provider) {
            self.triage.auth_paused = None;
        }
        self.triage.backoff_until = None;
        self.triage_kick();
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// Delete a provider's key from OS Keychain and forget its handle in the store.
    pub(super) fn aplos_key_clear(&mut self, provider: AiProviderId) -> Result<Answer> {
        let cfg = self.store.ai_config()?;
        let existing = cfg
            .keys
            .get(provider.slug())
            .and_then(|k| k.handle.as_deref());
        secrets::clear_key(&self.dir, self.fixture, provider, existing)?;
        self.store
            .set_ai_key_source(provider, None, KeySource::None, submission::now())?;
        if self.triage.auth_paused == Some(provider) {
            self.triage.auth_paused = None;
        }
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// Lightweight connectivity test against `provider` (runs off-actor in `self.jobs`).
    pub(super) fn aplos_test_provider(&mut self, id: u64, provider: AiProviderId) -> Result<()> {
        let cfg = self.store.ai_config()?;
        let target = match provider::resolve_target(
            &self.dir,
            self.fixture,
            &cfg,
            Some(provider),
            false,
            true,
        ) {
            Ok(t) => t,
            Err(e) => {
                self.reply(
                    id,
                    Ok(Answer::AiTestResult(AiProviderTestResult {
                        provider,
                        ok: false,
                        model: None,
                        latency_ms: None,
                        message: e.to_string(),
                    })),
                );
                return Ok(());
            }
        };
        self.jobs.spawn(async move {
            let result = provider::test_provider(provider, target.as_ref()).await;
            Done::AiTested { id, result }
        });
        Ok(())
    }

    /// Draft a concise, tone-aware reply off-actor (live chat model when configured, or grounded
    /// Demo fallback draft when no key is set).
    pub(super) fn aplos_draft_reply(
        &mut self,
        id: u64,
        key: Key,
        instruction: Option<String>,
        tone: Option<String>,
    ) -> Result<()> {
        let ctx = self
            .store
            .writing_context(&key.account, Some(&key.id), None)?;
        let mut reply_ctx =
            crate::ai::reply_drafts::ReplyThreadContext::from_writing_context(&ctx, None);
        reply_ctx.thread_id = Some(key.id.clone());
        reply_ctx.account_id = Some(key.account.clone());
        if let Ok(Some(triage)) = self.store.thread_triage(&key.account, &key.id) {
            reply_ctx = reply_ctx.with_triage(&triage);
        }
        let demo_req = crate::ai::reply_drafts::ReplyDraftRequest::from_command(
            reply_ctx,
            instruction.clone(),
            tone.clone(),
        );
        let input = DraftInput {
            subject: ctx.subject,
            me_name: ctx.me_name,
            me_address: ctx.me_address,
            messages: ctx
                .messages
                .into_iter()
                .map(|m| DraftMessage {
                    from_name: m.from_name,
                    from_address: m.from_address,
                    own: m.own,
                    text: m.text,
                })
                .collect(),
            instruction,
            tone,
            demo_fallback: true,
        };
        let cfg = self.store.ai_config()?;
        let target = if self.path == NetworkPath::Offline {
            None
        } else {
            provider::resolve_target(&self.dir, self.fixture, &cfg, None, true, true)
                .ok()
                .flatten()
        };
        let now = submission::now();
        let (target, reserved_tokens) = match target {
            Some(t) => {
                let est: u64 = input
                    .messages
                    .iter()
                    .map(|m| provider::estimate_tokens(&m.text))
                    .sum::<u64>()
                    .saturating_add(600);
                let cap = cfg.daily_token_cap.saturating_add(cfg.daily_token_cap / 4);
                if self.store.reserve_ai_tokens(now, "interactive", est, cap)? {
                    (Some(t), est)
                } else {
                    (None, 0)
                }
            }
            None => (None, 0),
        };
        let provider_id = target.as_ref().map(|t| t.provider);
        self.jobs.spawn(async move {
            let (draft, usage) = match target.as_ref() {
                Some(t) => provider::draft_reply(Some(t), &input).await,
                None => (
                    crate::ai::reply_drafts::generate_demo_draft(&demo_req),
                    TokenUsage::default(),
                ),
            };
            Done::AiDrafted {
                id,
                provider: provider_id,
                reserved_tokens,
                usage,
                draft,
            }
        });
        Ok(())
    }

    pub(super) fn finish_ai_draft(
        &mut self,
        id: u64,
        provider: Option<AiProviderId>,
        reserved_tokens: u64,
        usage: TokenUsage,
        draft: AiDraft,
    ) {
        if let Some(p) = provider
            && (reserved_tokens > 0 || usage.total() > 0)
        {
            let model = draft.model.as_deref().unwrap_or("");
            let cost = provider::estimate_cost_microusd(p, model, usage.tokens_in, usage.tokens_out);
            crate::log::ok_or_note(
                "settle draft tokens",
                self.store.settle_ai_tokens(
                    submission::now(),
                    "interactive",
                    p.slug(),
                    model,
                    reserved_tokens,
                    usage.tokens_in,
                    usage.tokens_out,
                    cost,
                ),
            );
        }
        self.reply(id, Ok(Answer::AiDraft(draft)));
    }

    pub(super) fn aplos_status(&self) -> Result<Answer> {
        let (pending, done) = self.store.triage_counts()?;
        let c = self.store.ai_config()?;
        let used = self.store.ai_tokens_today(submission::now())?;
        let paused = !c.auto_triage
            || used >= c.daily_token_cap
            || self.triage.auth_paused == Some(c.provider);
        Ok(Answer::TriageStatus(TriageStatus {
            active: self.triage.in_flight > 0,
            pending_count: pending,
            completed_count: done,
            paused,
            daily_tokens_used: used,
            daily_token_cap: c.daily_token_cap,
        }))
    }

    /// Queue conversations for triage now (priority 0); `force` marks their decisions stale.
    pub(super) fn aplos_retriage(&mut self, keys: Vec<Key>, force: bool) -> Result<Answer> {
        if keys.is_empty() || keys.len() > MAX_RETRIAGE_KEYS {
            return Err(Fault::Invalid);
        }
        let pairs: Vec<(String, String)> = keys
            .iter()
            .map(|k| (k.account.clone(), k.id.clone()))
            .collect();
        let now = submission::now();
        if force {
            self.store.mark_triage_stale(&pairs, now)?;
            for p in &pairs {
                self.triage.failures.remove(p);
            }
        }
        self.store
            .enqueue_triage(&pairs, 0, if force { "forced" } else { "asked" }, now)?;
        self.triage_kick();
        Ok(Answer::Configured)
    }

    /// The person moved a conversation: kept above any triage, the list told at once.
    pub(super) fn aplos_feedback(&mut self, fb: TriageFeedback) -> Result<Answer> {
        let key = fb.thread_key.clone();
        self.store.set_triage_override(&fb, submission::now())?;
        self.aplos_changed(vec![key])?;
        Ok(Answer::Configured)
    }

    pub(super) fn aplos_signal(&mut self, key: Key, signal: String) -> Result<Answer> {
        if signal.is_empty() || signal.len() > 64 {
            return Err(Fault::Invalid);
        }
        self.store
            .record_triage_signal(&key.account, &key.id, &signal, submission::now())?;
        Ok(Answer::Configured)
    }

    /// A suggested action dismissed or done. Stale when the conversation no longer offers it.
    pub(super) fn aplos_action(
        &mut self,
        key: Key,
        action_id: String,
        executed: bool,
    ) -> Result<Answer> {
        if !self
            .store
            .mark_triage_action(&key.account, &key.id, &action_id, executed, submission::now())?
        {
            return Err(Fault::Stale);
        }
        self.aplos_changed(vec![key])?;
        Ok(Answer::Configured)
    }

    /// Rows whose triage changed: the list and reader read them again, and connections that
    /// asked (`AiSubscribe`) hear `Notice::Triage`.
    pub(super) fn aplos_changed(&mut self, keys: Vec<Key>) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        let accounts: Vec<String> = keys
            .iter()
            .map(|k| k.account.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.changed(accounts, keys.clone(), false, true, true, false)?;
        let rev = self.store.triage_rev()?;
        self.notice(Notice::Triage { rev, updated: keys });
        Ok(())
    }

    // ---------------------------------------------------------------------------------------------
    // Off-Actor Triage Scheduler & Hooks
    // ---------------------------------------------------------------------------------------------

    /// Schedule the next triage tick soon.
    pub(super) fn triage_kick(&mut self) {
        if self.triage.in_flight > 0 {
            return;
        }
        let target = self
            .triage
            .backoff_until
            .map(|b| b.max(Instant::now()))
            .unwrap_or_else(Instant::now);
        self.triage.next_tick = Some(match self.triage.next_tick {
            Some(prev) => prev.min(target),
            None => target,
        });
    }

    pub(super) fn triage_due(&self) -> Option<Instant> {
        if self.triage.in_flight > 0 {
            return None;
        }
        self.triage.next_tick
    }

    pub(super) fn triage_hold_due(&self) -> Option<Instant> {
        self.triage.next_hold_release
    }

    /// Enqueue newly synced arrivals (priority 1) for accounts fetched by this node.
    pub(super) fn aplos_enqueue_arrivals(&mut self, account: &str, keys: &BTreeSet<Key>) {
        if !self.fetches(account) || keys.is_empty() {
            return;
        }
        let pairs: Vec<(String, String)> = keys
            .iter()
            .filter(|k| k.account == account)
            .take(50)
            .map(|k| (k.account.clone(), k.id.clone()))
            .collect();
        if pairs.is_empty() {
            return;
        }
        let now = submission::now();
        crate::log::ok_or_note(
            "mark arrival triage stale",
            self.store.mark_triage_stale(&pairs, now),
        );
        if crate::log::ok_or_note(
            "enqueue arrival triage",
            self.store.enqueue_triage(&pairs, 1, "arrival", now),
        )
        .is_some()
        {
            self.triage_kick();
        }
    }

    /// Enqueue visible untriaged rows (priority 0) when `RowsInView` updates.
    pub(super) fn aplos_note_in_view(&mut self, account: &str, conversations: &[String]) {
        if !self.fetches(account) || conversations.is_empty() {
            return;
        }
        let mut missing = Vec::new();
        for c in conversations.iter().take(25) {
            let needs = match self.store.triage_record(account, c) {
                Ok(None) => true,
                Ok(Some((rec, _))) => matches!(rec.state, TriageState::Pending | TriageState::Stale),
                Err(_) => false,
            };
            if needs {
                missing.push((account.to_owned(), c.clone()));
            }
        }
        if !missing.is_empty() {
            let now = submission::now();
            if crate::log::ok_or_note(
                "enqueue visible triage",
                self.store.enqueue_triage(&missing, 0, "visible", now),
            )
            .is_some()
            {
                self.triage_kick();
            }
        }
    }

    /// Release any expired `ai_thread_held` anti-jump holds and notify UI.
    pub(super) fn aplos_release_holds(&mut self) -> Result<()> {
        self.triage.next_hold_release = None;
        let released = self.store.release_triage_holds(submission::now())?;
        if !released.is_empty() {
            let keys: Vec<Key> = released
                .into_iter()
                .map(|(a, c)| Key::new(a, c))
                .collect();
            self.aplos_changed(keys)?;
        }
        Ok(())
    }

    /// Drain one small batch from `triage_queue`:
    /// - Kind-memory / high-confidence fast paths / offline / no-key commit immediately via
    ///   sub-millisecond heuristics.
    /// - Live LLM items reserve daily tokens up front and dispatch strictly off-actor via
    ///   `tokio::spawn`, settling back through `Push::TriageSettle`.
    pub(super) fn triage_tick(&mut self) {
        self.triage.next_tick = None;
        if self.triage.in_flight > 0 {
            return;
        }
        if let Some(until) = self.triage.backoff_until {
            if Instant::now() < until {
                self.triage.next_tick = Some(until);
                return;
            }
            self.triage.backoff_until = None;
        }

        let now = submission::now();
        let queued = match self.store.next_triage_batch(BATCH_SIZE * 2, now) {
            Ok(v) => v,
            Err(e) => {
                crate::log::note("triage queue read failed", e);
                return;
            }
        };
        if queued.is_empty() {
            return;
        }

        let cfg = match self.store.ai_config() {
            Ok(c) => c,
            Err(e) => {
                crate::log::note("ai_config read failed", e);
                return;
            }
        };

        let live_target = if self.path == NetworkPath::Offline
            || self.triage.auth_paused == Some(cfg.provider)
        {
            None
        } else {
            provider::resolve_target(&self.dir, self.fixture, &cfg, None, false, false)
                .ok()
                .flatten()
        };

        let mut llm_batch: Vec<TriageBatchItem> = Vec::new();
        let mut to_dequeue: Vec<(String, String)> = Vec::new();
        let mut updated_keys: Vec<Key> = Vec::new();

        for q in queued {
            let pair = (q.account.clone(), q.conversation.clone());
            if self.triage.processing.contains(&pair) {
                continue;
            }
            // Mesh leader dedup: a follower node never spends tokens on accounts it doesn't fetch.
            if !self.fetches(&q.account) {
                continue;
            }
            let snap = match heuristic::snapshot_thread(&self.store, &q.account, &q.conversation) {
                Ok(Some(s)) => s,
                Ok(None) => {
                    to_dequeue.push(pair);
                    continue;
                }
                Err(e) => {
                    crate::log::note("triage snapshot failed", e);
                    continue;
                }
            };

            let outcome = heuristic::classify(&snap, now);
            let poisoned = self
                .triage
                .failures
                .get(&pair)
                .is_some_and(|(n, until)| *n >= MAX_THREAD_FAILURES && now < *until);
            let demo_background_skip = secrets::is_demo_env()
                && !secrets::demo_live_ai_allowed()
                && q.priority > 0;
            let forced_explicit = q.priority == 0 && q.reason == "forced";
            let can_call_llm = live_target.is_some()
                && (cfg.auto_triage || q.priority == 0)
                && (outcome.needs_llm || forced_explicit)
                && outcome.record.prompt_injection_suspected == false
                && !poisoned
                && !demo_background_skip;

            if can_call_llm && llm_batch.len() < BATCH_SIZE {
                llm_batch.push(TriageBatchItem {
                    snapshot: snap,
                    heuristic: outcome,
                });
            } else {
                // Offline, no key, kind-memory hit, fast path, or injection -> settle immediately!
                self.commit_single_record(&snap, &outcome.record, now, &mut updated_keys);
                to_dequeue.push(pair);
            }
        }

        if !to_dequeue.is_empty() {
            crate::log::ok_or_note("dequeue triage", self.store.dequeue_triage(&to_dequeue));
        }

        if !llm_batch.is_empty()
            && let Some(target) = live_target
        {
            // Conservative upfront token reservation (Wave 4A C4).
            let est_in: u64 = llm_batch
                .iter()
                .map(|i| provider::estimate_tokens(&i.snapshot.pre.visible_text).min(1500))
                .sum::<u64>()
                .saturating_add(1200);
            let est_out = (llm_batch.len() as u64) * 350;
            let reserve = est_in.saturating_add(est_out);

            match self
                .store
                .reserve_ai_tokens(now, "background", reserve, cfg.daily_token_cap)
            {
                Ok(true) => {
                    for item in &llm_batch {
                        self.triage
                            .processing
                            .insert((item.snapshot.account.clone(), item.snapshot.conversation.clone()));
                    }
                    self.triage.in_flight += 1;
                    self.emit_triage_progress(true, None);
                    let push = self.push.clone();
                    let provider_id = target.provider;
                    tokio::spawn(async move {
                        let result = triage_prompt::run_triage_batch(&target, llm_batch, now).await;
                        let _sent = push
                            .send(Push::TriageSettle {
                                provider: provider_id,
                                reserved_tokens: reserve,
                                result,
                            })
                            .await;
                    });
                }
                Ok(false) => {
                    // Daily token budget reached -> settle with heuristic immediately (Wave 4A O1).
                    let mut budget_done = Vec::new();
                    for item in &llm_batch {
                        let mut rec = item.heuristic.record.clone();
                        if rec.state == TriageState::Pending {
                            rec.state = TriageState::Seeded;
                        }
                        self.commit_single_record(&item.snapshot, &rec, now, &mut updated_keys);
                        budget_done.push((
                            item.snapshot.account.clone(),
                            item.snapshot.conversation.clone(),
                        ));
                    }
                    crate::log::ok_or_note("dequeue budget-settled", self.store.dequeue_triage(&budget_done));
                    self.emit_triage_progress(true, Some("budget"));
                }
                Err(e) => {
                    crate::log::note("reserve_ai_tokens failed", e);
                }
            }
        }

        if !updated_keys.is_empty() {
            crate::log::ok_or_note("aplos_changed", self.aplos_changed(updated_keys));
            self.emit_triage_progress(false, None);
        }

        // If more work remains and no LLM batch is in flight, yield briefly then continue.
        if self.triage.in_flight == 0
            && self.store.triage_counts().ok().is_some_and(|(q, _)| q > 0)
        {
            self.triage.next_tick = Some(Instant::now() + Duration::from_millis(50));
        }
    }

    /// Settle a finished off-actor LLM triage batch back on the single writer actor.
    pub(super) fn aplos_triage_settle(
        &mut self,
        provider: AiProviderId,
        reserved_tokens: u64,
        result: TriageBatchResult,
    ) {
        self.triage.in_flight = self.triage.in_flight.saturating_sub(1);
        let now = submission::now();

        // Wave 4A R8: persist token usage in its own transaction BEFORE result commits.
        let cost = provider::estimate_cost_microusd(
            provider,
            &result.model,
            result.usage.tokens_in,
            result.usage.tokens_out,
        );
        crate::log::ok_or_note(
            "settle_ai_tokens",
            self.store.settle_ai_tokens(
                now,
                "background",
                provider.slug(),
                &result.model,
                reserved_tokens,
                result.usage.tokens_in,
                result.usage.tokens_out,
                cost,
            ),
        );

        let mut pause_reason: Option<&'static str> = None;
        if let Some(err) = &result.auth_error {
            crate::log::note("AI triage auth paused", err);
            self.triage.auth_paused = Some(provider);
            pause_reason = Some("auth");
        }
        if let Some(wait_ms) = result.rate_limited_ms {
            let clamped = wait_ms.clamp(2_000, 300_000) as u64;
            self.triage.backoff_until = Some(Instant::now() + Duration::from_millis(clamped));
        }

        let mut updated_keys = Vec::new();
        let mut to_dequeue = Vec::new();
        let mut stale_requeue = Vec::new();

        for item in result.items {
            let pair = (item.account.clone(), item.conversation.clone());
            self.triage.processing.remove(&pair);

            if item.defer_transient {
                let entry = self.triage.failures.entry(pair.clone()).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(1);
                if entry.0 >= MAX_THREAD_FAILURES {
                    entry.1 = now + POISON_COOLDOWN_MS;
                    // Poisoned: commit heuristic fallback so row never spins.
                    if let Ok(TriageCommit::Written { .. }) =
                        self.store.put_thread_triage(&item.record, Some(item.expect_rev), now)
                    {
                        updated_keys.push(Key::new(&item.account, &item.conversation));
                    }
                    to_dequeue.push(pair);
                } else {
                    let defer_ms = result.rate_limited_ms.unwrap_or(15_000 * i64::from(entry.0));
                    crate::log::ok_or_note(
                        "defer_triage",
                        self.store
                            .defer_triage(&item.account, &item.conversation, now + defer_ms),
                    );
                }
                continue;
            }

            // Arrival / visible-row anti-jump hold: if row is currently on screen and placement
            // would change, keep its current placement in `ai_thread_held` briefly.
            self.maybe_hold_visible(&item.account, &item.conversation, &item.record, now);

            match self
                .store
                .put_thread_triage(&item.record, Some(item.expect_rev), now)
            {
                Ok(TriageCommit::Written { .. }) => {
                    self.triage.failures.remove(&pair);
                    updated_keys.push(Key::new(&item.account, &item.conversation));
                    to_dequeue.push(pair);
                    // Reinforce kind-memory for sure recurring machine mail.
                    if item.is_machine
                        && item.record.sure
                        && !item.record.prompt_injection_suspected
                        && item.record.decided_by == DecidedBy::Decisions
                        && !item.sender.is_empty()
                        && !item.subject_shape.is_empty()
                    {
                        self.reinforce_kind_memory(&item, now);
                    }
                }
                Ok(TriageCommit::Unchanged { .. }) => {
                    self.triage.failures.remove(&pair);
                    to_dequeue.push(pair);
                }
                Ok(TriageCommit::Stale) => {
                    // Newer mail arrived while LLM was running: re-enqueue cleanly (no failure count).
                    stale_requeue.push(pair);
                }
                Err(e) => {
                    crate::log::note("put_thread_triage failed", e);
                    to_dequeue.push(pair);
                }
            }
        }

        if !to_dequeue.is_empty() {
            crate::log::ok_or_note("dequeue settled triage", self.store.dequeue_triage(&to_dequeue));
        }
        if !stale_requeue.is_empty() {
            crate::log::ok_or_note(
                "re-enqueue stale triage",
                self.store.enqueue_triage(&stale_requeue, 1, "stale", now),
            );
        }
        if !updated_keys.is_empty() {
            crate::log::ok_or_note("aplos_changed", self.aplos_changed(updated_keys));
        }

        self.emit_triage_progress(true, pause_reason);

        if self.triage.auth_paused.is_none()
            && self.store.triage_counts().ok().is_some_and(|(q, _)| q > 0)
        {
            self.triage_kick();
        }
    }

    fn commit_single_record(
        &mut self,
        snap: &ThreadSnapshot,
        rec: &TriageRecord,
        now: i64,
        updated_keys: &mut Vec<Key>,
    ) {
        self.maybe_hold_visible(&snap.account, &snap.conversation, rec, now);
        match self
            .store
            .put_thread_triage(rec, Some(snap.expect_rev), now)
        {
            Ok(TriageCommit::Written { .. }) => {
                updated_keys.push(Key::new(&snap.account, &snap.conversation));
            }
            Ok(TriageCommit::Unchanged { .. }) | Ok(TriageCommit::Stale) => {}
            Err(e) => crate::log::note("commit heuristic triage failed", e),
        }
    }

    fn maybe_hold_visible(&mut self, account: &str, conversation: &str, rec: &TriageRecord, now: i64) {
        let on_screen = self
            .in_view
            .get(account)
            .is_some_and(|rows| rows.iter().any(|id| id == conversation));
        if !on_screen {
            return;
        }
        // Hold placement only if an existing decision had a different bucket/section.
        let prev = self.store.triage_record(account, conversation).ok().flatten();
        let moves = prev.is_some_and(|(old, _)| {
            old.bucket != rec.bucket || old.section != rec.section
        });
        if moves
            && self
                .store
                .hold_triage_placement(account, conversation, now + VISIBLE_HOLD_MS)
                .unwrap_or(false)
        {
            let release_at = Instant::now() + Duration::from_millis(VISIBLE_HOLD_MS as u64);
            self.triage.next_hold_release = Some(match self.triage.next_hold_release {
                Some(prev_at) => prev_at.min(release_at),
                None => release_at,
            });
        }
    }

    fn reinforce_kind_memory(&mut self, item: &crate::ai::triage_prompt::TriageItemOutcome, now: i64) {
        let existing = self
            .store
            .sender_rule(&item.account, &item.sender, &item.subject_shape)
            .ok()
            .flatten();
        if let Some(r) = &existing
            && r.source != "kind_memory"
        {
            // Never overwrite an explicit user rule with kind memory.
            return;
        }
        let hits = match &existing {
            Some(r) if r.shape == item.subject_shape && r.job == Some(item.record.job) => {
                r.hits.saturating_add(1)
            }
            _ => 1,
        };
        let rule = SenderRule {
            account: item.account.clone(),
            sender: item.sender.clone(),
            shape: item.subject_shape.clone(),
            job: Some(item.record.job),
            bucket: Some(item.record.bucket),
            section: item.record.section,
            treatment: Some(item.record.treatment),
            source: "kind_memory".into(),
            hits,
            at_ms: now,
        };
        crate::log::ok_or_note("put_sender_rule kind_memory", self.store.put_sender_rule(&rule));
    }

    fn emit_triage_progress(&mut self, force: bool, reason: Option<&'static str>) {
        if !force
            && self
                .triage
                .last_progress
                .is_some_and(|last| last.elapsed() < PROGRESS_INTERVAL)
        {
            return;
        }
        self.triage.last_progress = Some(Instant::now());
        let (pending, done) = self.store.triage_counts().unwrap_or((0, 0));
        let rev = self.store.triage_rev().unwrap_or(0);
        let cfg = self.store.ai_config().unwrap_or_default();
        let used = self.store.ai_tokens_today(submission::now()).unwrap_or(0);
        let pause_reason = reason.or_else(|| {
            if !cfg.auto_triage {
                Some("off")
            } else if self.triage.auth_paused == Some(cfg.provider) {
                Some("auth")
            } else if used >= cfg.daily_token_cap {
                Some("budget")
            } else if self.path == NetworkPath::Offline {
                Some("offline")
            } else {
                None
            }
        });
        self.event(Event::TriageProgress(TriageProgress {
            active: self.triage.in_flight > 0,
            pending,
            done,
            paused: pause_reason.is_some(),
            reason: pause_reason.map(str::to_owned),
            triage_rev: rev,
        }));
    }
}
