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
    provider::{self, CancelToken, DraftInput, DraftMessage, TokenUsage},
    secrets,
    triage_prompt::{self, BATCH_SIZE, TriageBatchItem, TriageBatchResult},
};
use inbox_store::triage::{SenderRule, StoredAiConfig, TriageCommit, TriageRecord};
use std::sync::atomic::{AtomicBool, Ordering};

/// Minimum interval between non-terminal `Event::TriageProgress` pushes (<= 2/sec).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
/// How long a conversation on screen keeps its place after it is sorted elsewhere: until it is
/// off screen (`RowsInView`), and at most this long, for an app that closed without saying so.
const VISIBLE_HOLD_MS: i64 = 30 * 60_000;
/// Poison-thread threshold: after this many consecutive failures, settle with heuristic for 1h.
const MAX_THREAD_FAILURES: u32 = 3;
/// How long Apple Intelligence isn't asked after it said it can't be (switched off, downloading), and
/// after macOS held a request back. Asking costs next to nothing; Apple gives no number for the second.
const APPLE_NOT_READY_WAIT: Duration = Duration::from_secs(300);
const APPLE_BUSY_WAIT: Duration = Duration::from_secs(60);
const POISON_COOLDOWN_MS: i64 = 3_600_000;
/// TTL for in-memory cached live provider model catalogs (10 minutes).
const MODEL_CACHE_TTL: Duration = Duration::from_secs(600);
/// Hard wall-clock timeout for a single off-actor triage LLM batch.
const TRIAGE_BATCH_TIMEOUT: Duration = Duration::from_secs(90);
/// After this many batches in a row that got no answer, mail is sorted without the AI for a while.
const MAX_TIMEOUTS: u32 = 3;

/// How long to wait after the `n`th batch in a row that got no answer: 30 s, 2 min, and then a rest
/// of an hour, twice as long each time after, a day at most.
fn wait_after(n: u32) -> Duration {
    match n {
        0 | 1 => Duration::from_secs(30),
        n if n < MAX_TIMEOUTS => Duration::from_secs(120),
        n => Duration::from_secs((3_600 << (n - MAX_TIMEOUTS).min(5)).min(86_400)),
    }
}

/// How much faster than real these waits go in a test: its batches' time limit, of the real one.
fn quicker(fixture: bool) -> f64 {
    let given = if fixture { inbox_source::lab_var!("INBOX_TEST_TRIAGE_TIMEOUT_MS").ok() } else { None };
    given.and_then(|v| v.parse::<f64>().ok()).map_or(1.0, |ms| ms / 90_000.0)
}
/// Debounce window to coalesce back-to-back manual re-triage requests.
const RETRIAGE_COOLDOWN: Duration = Duration::from_millis(800);

/// Newer rules only bring older mail closer. What stood in Needs you stays there, what stood on Home
/// stays on Home, and a stranger's letter isn't put among the updates: the person may have been keeping
/// an eye on it, and the new rules can be wrong about the one that matters.
fn keeps_its_place(old: &TriageRecord, new: &TriageRecord) -> bool {
    let at = |r: &TriageRecord, s| r.bucket == inbox_api::SidebarBucket::Home && r.section == Some(s);
    let needs = inbox_api::HomeSection::NeedsYou;
    (at(old, needs) && !at(new, needs))
        || (at(old, inbox_api::HomeSection::NewPeople) && at(new, inbox_api::HomeSection::Updates))
        || (old.bucket == inbox_api::SidebarBucket::Home && new.bucket != inbox_api::SidebarBucket::Home)
}

/// Whether sorting asks another provider, model or address with the settings as they were saved, or
/// asks in another way. (Another thinking level is another setting, which the provider may take.)
fn asks_another(before: &StoredAiConfig, saved: &StoredAiConfig) -> bool {
    saved.provider != before.provider
        || saved.triage_model != before.triage_model
        || saved.triage_reasoning != before.triage_reasoning
        || saved.custom_base_url != before.custom_base_url
}

/// Per-worker runtime state for the off-actor triage pipeline.
#[derive(Default)]
pub(super) struct TriageRunner {
    pub(super) in_flight: usize,
    pub(super) active_flag: Arc<AtomicBool>,
    pub(super) batch_epoch: u64,
    pub(super) in_flight_mode: Option<TriageRunMode>,
    pub(super) last_run_mode: Option<TriageRunMode>,
    pub(super) in_flight_done: u64,
    pub(super) in_flight_total: u64,
    pub(super) last_run_summary: Option<String>,
    /// What moved because the rules changed, for the line that says so.
    pub(super) sorted_again: Option<inbox_api::SortedAgain>,
    pub(super) retriage_cooldown_until: Option<Instant>,
    pub(super) cancel: Option<CancelToken>,
    pub(super) model_cache: BTreeMap<AiProviderId, (Instant, AiModelsList)>,
    pub(super) processing: BTreeSet<(String, String)>,
    pub(super) auth_paused: Option<AiProviderId>,
    pub(super) backoff_until: Option<Instant>,
    /// Batches in a row that got no answer in time.
    pub(super) timeouts: u32,
    /// Too many of them: until then mail is sorted without the AI.
    pub(super) rest_until: Option<Instant>,
    pub(super) next_tick: Option<Instant>,
    pub(super) next_hold_release: Option<Instant>,
    pub(super) last_progress: Option<Instant>,
    /// Failed tries for each conversation, and until when it's given up on. They say something about
    /// the provider, model, address and key that were asked: another of these starts from none.
    pub(super) failures: BTreeMap<(String, String), (u32, i64)>,
    /// Mail that got no answer because the provider doesn't have the model, refuses a setting or took
    /// too long: due again once another model or address is chosen.
    unanswered: BTreeSet<(String, String)>,
    /// Apple Intelligence couldn't be asked: until when it isn't tried again, and why
    /// (`TriageProgress::reason`). The mail waits in the queue meanwhile.
    apple_away: Option<(Instant, &'static str)>,
    /// Whether it could be asked, when macOS last said (`AiConfigView::ready`).
    apple_ready: Option<bool>,
    /// How much mail of this run it left to the rules (too long, or refused).
    apple_passed: u64,
    /// The last batch that was sent before the provider, model, address or key changed.
    asked_before: u64,
}

impl TriageRunner {
    /// Count one more failed try for a conversation, and answer how many it has had. At
    /// `MAX_THREAD_FAILURES` it keeps the rules' answer for `POISON_COOLDOWN_MS`.
    fn count_failure(&mut self, pair: &(String, String), now: i64) -> u32 {
        let entry = self.failures.entry(pair.clone()).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        if entry.0 >= MAX_THREAD_FAILURES {
            entry.1 = now + POISON_COOLDOWN_MS;
        }
        entry.0
    }

    /// Count a batch that ended without an answer as a failed try for each conversation in it.
    /// A cancelled one says nothing about the provider. Answers those that have had their last try.
    fn count_aborted(&mut self, pairs: &[(String, String)], reason: &str, now: i64) -> BTreeSet<(String, String)> {
        let mut given_up = BTreeSet::new();
        if reason != "cancelled" {
            for pair in pairs {
                self.unanswered.insert(pair.clone());
                if self.count_failure(pair, now) >= MAX_THREAD_FAILURES {
                    given_up.insert(pair.clone());
                }
            }
        }
        given_up
    }
}

/// RAII guard moved into every spawned off-actor triage batch task.
/// If the task panics or is dropped before settling, clears `active_flag` immediately and notifies
/// the writer actor via `Push::TriageAborted` so `in_flight`, `processing`, and reserved tokens
/// are ALWAYS recovered cleanly.
pub(super) struct TriageBatchGuard {
    settled: bool,
    active_flag: Arc<AtomicBool>,
    push: mpsc::Sender<Push>,
    epoch: u64,
    provider: AiProviderId,
    lane: &'static str,
    reserved_tokens: u64,
    pairs: Vec<(String, String)>,
}

impl TriageBatchGuard {
    fn new(
        active_flag: Arc<AtomicBool>,
        push: mpsc::Sender<Push>,
        epoch: u64,
        provider: AiProviderId,
        lane: &'static str,
        reserved_tokens: u64,
        pairs: Vec<(String, String)>,
    ) -> Self {
        Self {
            settled: false,
            active_flag,
            push,
            epoch,
            provider,
            lane,
            reserved_tokens,
            pairs,
        }
    }

    fn mark_settled(&mut self) {
        self.settled = true;
        self.active_flag.store(false, Ordering::Release);
    }
}

impl Drop for TriageBatchGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.active_flag.store(false, Ordering::Release);
            let _sent = self.push.try_send(Push::TriageAborted {
                epoch: self.epoch,
                provider: self.provider,
                lane: self.lane,
                reserved_tokens: self.reserved_tokens,
                pairs: std::mem::take(&mut self.pairs),
                reason: "aborted",
            });
        }
    }
}

impl Worker {
    /// The AI settings as any client may read them: Keychain > Env > None (never returns key bytes).
    pub(super) fn aplos_config_view(&self) -> Result<AiConfigView> {
        let c = self.store.ai_config()?;
        let mut v = c.view(self.store.ai_tokens_today(submission::now())?);
        v.key_source = secrets::effective_key_source(&c, c.provider);
        v.ready = match c.provider {
            AiProviderId::AppleIntelligence => self.triage.apple_ready,
            p if p.needs_key() => Some(v.key_source != KeySource::None),
            _ => None,
        };
        Ok(v)
    }

    /// `AiConfigGet`. Apple Intelligence can be switched on or off at any moment, so macOS is asked
    /// first, off the actor; that loads no model.
    pub(super) fn aplos_config_get(&mut self, id: u64) -> Result<()> {
        if self.store.ai_config()?.provider == AiProviderId::AppleIntelligence {
            self.jobs.spawn(async move { super::Done::AppleState { id, state: crate::ai::apple::state().await } });
        } else {
            let view = self.aplos_config_view()?;
            self.reply(id, Ok(Answer::AiConfig(view)));
        }
        Ok(())
    }

    pub(super) fn finish_apple_state(&mut self, id: u64, state: inbox_api::AppleAiState) {
        self.apple_seen(state == inbox_api::AppleAiState::Ready);
        let view = self.aplos_config_view();
        self.reply(id, view.map(Answer::AiConfig));
    }

    /// What macOS just said of Apple Intelligence.
    fn apple_seen(&mut self, ready: bool) {
        self.triage.apple_ready = Some(ready);
        if ready && self.triage.apple_away.is_some_and(|(_, why)| why == triage_prompt::NOT_READY) {
            self.apple_is_back();
        }
    }

    pub(super) fn aplos_config_set(&mut self, mut patch: AiConfigPatch) -> Result<Answer> {
        if patch.daily_token_cap.is_some_and(|c| c > 100_000_000) {
            return Err(Fault::Invalid);
        }
        let current = self.store.ai_config()?;
        // Choosing OpenCode sends it nothing by itself (see `open_sends_nothing_yet`).
        if patch.provider == Some(AiProviderId::OpenCode) && current.provider != AiProviderId::OpenCode && patch.auto_triage.is_none() {
            patch.auto_triage = Some(false);
        }
        let mut preview = current.clone();
        preview.apply(&patch);
        // Validate the effective (next_provider, effective_custom_base_url) after applying patch
        // so carried-over URLs are validated too.
        if let Some(u) = preview.custom_base_url.as_deref()
            && provider::resolve_base_url(preview.provider, Some(u)).is_err()
        {
            return Err(Fault::Invalid);
        }
        let base_url_changed = patch.clear_custom_base_url
            || patch.custom_base_url.is_some()
            || preview.custom_base_url != current.custom_base_url;

        // From here on by what was saved, which can differ from the preview: saving may put another
        // model in place of one that is gone.
        let saved = self.store.patch_ai_config(&patch, submission::now())?;
        // Turned on, or on with another provider: mail sorted on this device until now is due.
        let auto_triage_starts =
            saved.auto_triage && (!current.auto_triage || saved.provider != current.provider);
        if base_url_changed {
            self.triage.model_cache.remove(&current.provider);
            self.triage.model_cache.remove(&saved.provider);
        }
        self.triage.auth_paused = None;
        if patch.from_now && saved.auto_triage {
            self.open_from_now();
        }
        self.open_configured(&saved);
        self.triage_from_anew();
        if asks_another(&current, &saved) {
            self.aplos_asks_another(saved.auto_triage && !auto_triage_starts);
        }
        if auto_triage_starts {
            self.aplos_revisit_local();
            self.aplos_auto_catchup();
        }
        self.triage_kick();
        self.emit_triage_progress(true, None);
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// Sorting asks another provider, model or address from now on, or with another key. Failed tries
    /// don't count for it, nor does what the one before still answers. With Auto-triage on, the mail
    /// that one gave no answer for is due again, and the ordinary catch-up takes it from there. Only
    /// what a catch-up covers is marked: not mail that is in Trash or Spam by now, or out of its range.
    /// `catch_up`: false with Auto-triage off, and where everything the rules sorted is due anyway.
    fn aplos_asks_another(&mut self, catch_up: bool) {
        self.triage.failures.clear();
        self.triage.asked_before = self.triage.batch_epoch;
        let unanswered = std::mem::take(&mut self.triage.unanswered);
        if !catch_up || unanswered.is_empty() {
            return;
        }
        let now = submission::now();
        let covered = self.store.ai_config().and_then(|cfg| self.store.inbox_triage_targets_scoped(TriageRunMode::RetriageAll, cfg.catchup_scope, &cfg.disabled_accounts, now, None));
        let by_the_rules = |r: &TriageRecord| r.state == TriageState::Seeded && r.model.is_none() && !r.prompt_injection_suspected;
        let mut due = crate::log::ok_or_note("find unanswered triage", covered).unwrap_or_default();
        due.retain(|pair| unanswered.contains(pair) && self.store.triage_record(&pair.0, &pair.1).ok().flatten().is_some_and(|(r, _)| by_the_rules(&r)));
        if !due.is_empty() && crate::log::ok_or_note("mark unanswered triage stale", self.store.mark_triage_stale(&due, now)).is_some() {
            self.aplos_auto_catchup();
        }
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
        self.triage.model_cache.remove(&provider);
        if self.triage.auth_paused == Some(provider) {
            self.triage.auth_paused = None;
        }
        self.triage_from_anew();
        if cfg.provider == provider {
            // (What follows makes all of it due.)
            self.aplos_asks_another(false);
        }
        if cfg.auto_triage && cfg.provider == provider {
            self.aplos_revisit_local();
            self.aplos_auto_catchup();
        }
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
        self.triage.model_cache.remove(&provider);
        if self.triage.auth_paused == Some(provider) {
            self.triage.auth_paused = None;
        }
        // (A key from the environment may take its place.)
        if cfg.provider == provider {
            self.triage_from_anew();
            self.aplos_asks_another(cfg.auto_triage);
        }
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// Fetch available models for `provider` (cached, live off-actor via `self.jobs`, or defaults).
    pub(super) fn aplos_fetch_models(
        &mut self,
        id: u64,
        provider: AiProviderId,
        force_refresh: bool,
    ) -> Result<()> {
        // (Apple Intelligence is asked every time: it can be switched off at any moment.)
        if !force_refresh
            && provider != AiProviderId::AppleIntelligence
            && let Some((fetched_at, cached)) = self.triage.model_cache.get(&provider)
            && fetched_at.elapsed() < MODEL_CACHE_TTL
        {
            let mut list = cached.clone();
            list.source = AiModelsSource::Cached;
            self.reply(id, Ok(Answer::AiModels(list)));
            return Ok(());
        }

        let cfg = self.store.ai_config()?;
        if provider == AiProviderId::OpenCode && !(self.open.link.on && self.ensure_client()) {
            self.reply(
                id,
                Ok(Answer::AiModels(AiModelsList {
                    provider,
                    models: Vec::new(),
                    source: AiModelsSource::Defaults,
                    fetched_ms: None,
                    error: None,
                })),
            );
            return Ok(());
        }
        let custom_base = (provider == cfg.provider)
            .then_some(cfg.custom_base_url.as_deref())
            .flatten();
        let base_url = match provider::resolve_base_url(provider, custom_base) {
            Ok(u) => u,
            Err(e) => {
                self.reply(
                    id,
                    Ok(Answer::AiModels(AiModelsList {
                        provider,
                        models: provider.default_models(),
                        source: AiModelsSource::Defaults,
                        fetched_ms: None,
                        error: Some(e.to_string()),
                    })),
                );
                return Ok(());
            }
        };

        // OpenCode's address and password are its connection's.
        let connected = self.open.client.clone().filter(|_| provider == AiProviderId::OpenCode);
        let base_url = connected.as_ref().map_or(base_url, |c| c.base.clone());
        let connected_key = connected.as_ref().map(|c| c.password.clone());

        let local_loopback = provider == AiProviderId::AppleIntelligence
            || provider.answers_here() && provider::is_loopback_url(&base_url);
        if self.path == NetworkPath::Offline && !local_loopback {
            self.reply(
                id,
                Ok(Answer::AiModels(AiModelsList {
                    provider,
                    models: provider.default_models(),
                    source: AiModelsSource::Defaults,
                    fetched_ms: None,
                    error: Some(format!(
                        "Offline — showing default {} models.",
                        provider.label()
                    )),
                })),
            );
            return Ok(());
        }

        let resolved_key = secrets::resolve_key(&self.dir, self.fixture, &cfg, provider, true);
        if provider.needs_key() && provider != AiProviderId::OpenRouter && resolved_key.is_none() {
            self.reply(
                id,
                Ok(Answer::AiModels(AiModelsList {
                    provider,
                    models: provider.default_models(),
                    source: AiModelsSource::Defaults,
                    fetched_ms: None,
                    error: Some(format!(
                        "No API key configured for {} — showing defaults.",
                        provider.label()
                    )),
                })),
            );
            return Ok(());
        }

        let opencode_cached = self.open.models();
        let key_opt = connected_key.or(resolved_key.map(|k| k.secret));
        self.jobs.spawn(async move {
            let key_ref = key_opt.as_deref().map(String::as_str);
            if let Some(c) = connected && !caught_or("models", c.answers(), || false).await {
                let error = Some(provider::ProviderError::OpenCodeAway.to_string());
                return Done::AiModelsFetched { id, provider, list: AiModelsList { provider, models: Vec::new(), source: AiModelsSource::Defaults, fetched_ms: None, error } };
            }
            let models = caught_or("models", provider::fetch_models(provider, &base_url, key_ref, &opencode_cached), || Ok(Vec::new())).await;
            let list = match models {
                Ok(models) if !models.is_empty() => AiModelsList {
                    provider,
                    models,
                    source: AiModelsSource::Live,
                    fetched_ms: Some(submission::now()),
                    error: None,
                },
                Ok(_) => match provider {
                    AiProviderId::Ollama => AiModelsList {
                        provider,
                        models: Vec::new(),
                        source: AiModelsSource::Live,
                        fetched_ms: Some(submission::now()),
                        error: Some(
                            "No local Ollama models found — run `ollama pull llama3.2`.".into(),
                        ),
                    },
                    AiProviderId::OpenCode => AiModelsList {
                        provider,
                        models: Vec::new(),
                        source: AiModelsSource::Live,
                        fetched_ms: Some(submission::now()),
                        error: Some(
                            "OpenCode offers no models. Connect a provider in OpenCode, then refresh.".into(),
                        ),
                    },
                    _ => AiModelsList {
                        provider,
                        models: provider.default_models(),
                        source: AiModelsSource::Defaults,
                        fetched_ms: Some(submission::now()),
                        error: Some(format!(
                            "No compatible text models returned by {} — showing defaults.",
                            provider.label()
                        )),
                    },
                },
                Err(e) => AiModelsList {
                    provider,
                    models: provider.default_models(),
                    source: AiModelsSource::Defaults,
                    fetched_ms: None,
                    error: Some(provider::redact_secrets(&e.to_string(), key_ref)),
                },
            };
            Done::AiModelsFetched { id, provider, list }
        });
        Ok(())
    }

    pub(super) fn finish_ai_models(&mut self, id: u64, provider: AiProviderId, list: AiModelsList) {
        if list.source == AiModelsSource::Live && !list.models.is_empty() {
            self.triage
                .model_cache
                .insert(provider, (Instant::now(), list.clone()));
            if provider == AiProviderId::OpenCode {
                self.open_first_models(&list.models);
            }
        }
        let live = list.source == AiModelsSource::Live;
        self.reply(id, Ok(Answer::AiModels(list)));
        if provider == AiProviderId::AppleIntelligence {
            self.apple_seen(live);
        }
    }

    /// Apple Intelligence can be asked again.
    fn apple_is_back(&mut self) {
        self.stop_waiting_for_apple();
        self.triage_kick();
        self.emit_triage_progress(true, None);
    }

    /// Mail that waited for Apple Intelligence when the app was closed is due at once: updating macOS or
    /// switching it on may be why.
    pub(super) fn ask_apple_after_start(&mut self) {
        if self.store.ai_config().is_ok_and(|c| c.provider == AiProviderId::AppleIntelligence) {
            crate::log::ok_or_note("make waiting triage due", self.store.make_triage_due(submission::now()));
        }
    }

    /// The mail that waited for Apple Intelligence is due, whoever is asked about it now.
    fn stop_waiting_for_apple(&mut self) {
        if self.triage.apple_away.take().is_some() {
            crate::log::ok_or_note("make waiting triage due", self.store.make_triage_due(submission::now()));
        }
    }

    /// Mail Apple Intelligence can't be asked about now. The rules sort it, unless an AI already did
    /// and nothing has come since. It stays in the queue, which outlives a restart, until `due_ms`.
    fn keep_for_apple(&mut self, account: &str, conversation: &str, rules: &TriageRecord, expect_rev: u64, due_ms: i64) -> bool {
        let mut written = false;
        if self.ai_answer_still_good(rules).is_none() {
            let mut rules = rules.clone();
            if rules.state == TriageState::Pending {
                rules.state = TriageState::Seeded;
            }
            self.maybe_hold_visible(account, conversation, &rules, submission::now());
            let kept = self.store.put_thread_triage(&rules, Some(expect_rev), submission::now());
            written = matches!(crate::log::ok_or_note("keep the rules' answer", kept), Some(TriageCommit::Written { .. }));
        }
        crate::log::ok_or_note("defer_triage", self.store.defer_triage(account, conversation, due_ms));
        written
    }

    /// What an AI decided about a conversation before, when it read the same newest message as
    /// `rules` did.
    fn ai_answer_still_good(&self, rules: &TriageRecord) -> Option<TriageRecord> {
        let (was, _) = self.store.triage_record(&rules.account, &rules.conversation).ok().flatten()?;
        (was.model.is_some() && was.decided_from_entry.is_some() && was.decided_from_entry == rules.decided_from_entry)
            .then_some(TriageRecord { state: TriageState::Ready, ..was })
    }

    /// Lightweight connectivity test against `provider` (runs off-actor in `self.jobs`).
    pub(super) fn aplos_test_provider(&mut self, id: u64, provider: AiProviderId) -> Result<()> {
        let cfg = self.store.ai_config()?;
        // (OpenCode's sorting model may be one that only answers set questions: the other is tried.)
        let target = match self.ai_target(&cfg, Some(provider), provider == AiProviderId::OpenCode, true) {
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
            let failed = || AiProviderTestResult { provider, ok: false, model: None, latency_ms: None, message: broke().to_string() };
            let result = caught_or("model test", provider::test_provider(provider, target.as_ref()), failed).await;
            Done::AiTested { id, result }
        });
        Ok(())
    }

    /// The demo profile, the only place stock words may stand in for a model: on a real account
    /// they would answer ("That works for me") in the person's name.
    fn stock_words_allowed(&self) -> bool {
        self.demo
            || (self.store.has_only_synthetic_accounts().unwrap_or(false)
                && !secrets::demo_live_ai_allowed())
    }

    /// The person switched the AI off for this account: none of its mail goes to one, whatever is
    /// asked. (Also where that can't be read.)
    pub(super) fn ai_off_for(&self, account: &str) -> bool {
        !self.store.ai_config().is_ok_and(|c| !c.disabled_accounts.contains(account))
    }

    /// The model that writes for the person with `est` tokens reserved, else the `AiDraft.problem`
    /// that says why there is none.
    fn reserve_writer(
        &mut self,
        cfg: &inbox_store::triage::StoredAiConfig,
        est: u64,
    ) -> Result<std::result::Result<provider::ProviderTarget, &'static str>> {
        if self.path == NetworkPath::Offline && cfg.provider != AiProviderId::AppleIntelligence {
            return Ok(Err("offline"));
        }
        let target = match self.ai_target(cfg, None, true, true) {
            Ok(Some(t)) => t,
            Ok(None) if cfg.provider == AiProviderId::OpenCode && self.open.link.on && !cfg.chat_model.is_empty() => return Ok(Err("openCodeAway")),
            Ok(None) => return Ok(Err("notConfigured")),
            Err(e) => return Ok(Err(e.code())),
        };
        let cap = cfg.cap_today().saturating_add(cfg.cap_today() / 4);
        Ok(if self.store.reserve_ai_tokens(submission::now(), "interactive", est, cap)? {
            Ok(target)
        } else {
            Err("budget")
        })
    }

    /// Draft a concise, tone-aware reply off-actor with the live chat model. Without one, or when
    /// it fails, the answer is a `problem` and no words; the demo has stock ones.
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
            demo_fallback: self.stock_words_allowed(),
        };
        let cfg = self.store.ai_config()?;
        let est: u64 = input
            .messages
            .iter()
            .map(|m| provider::estimate_tokens(&m.text))
            .sum::<u64>()
            .saturating_add(600);
        let est = cfg.to_reserve(est);
        let target = if self.ai_off_for(&key.account) { Err(crate::ai::chat_engine::ACCOUNT_OFF) } else { self.reserve_writer(&cfg, est)? };
        let reserved_tokens = if target.is_ok() { est } else { 0 };
        let provider_id = target.as_ref().ok().map(|t| t.provider);
        self.jobs.spawn(async move {
            let (draft, usage) = match target {
                Ok(t) => caught_or("written draft", provider::draft_reply(Some(&t), &input), || (AiDraft::none("provider"), TokenUsage::default())).await,
                Err(_) if input.demo_fallback => (
                    crate::ai::reply_drafts::generate_demo_draft(&demo_req),
                    TokenUsage::default(),
                ),
                Err(problem) => (AiDraft::none(problem), TokenUsage::default()),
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

    /// List all live learned and user-saved sender routing rules.
    pub(super) fn aplos_list_rules(&self) -> Result<Answer> {
        Ok(Answer::TriageRules(self.store.list_triage_sender_rules()?))
    }

    /// Soft-delete a learned or user-saved sender routing rule.
    pub(super) fn aplos_delete_rule(
        &mut self,
        account: &str,
        sender: &str,
        shape: &str,
    ) -> Result<Answer> {
        self.store
            .delete_triage_sender_rule(account, sender, shape, submission::now())?;
        Ok(Answer::Configured)
    }

    /// Persisted `Last searched` threads for the Search/Ask sidebar.
    pub(super) fn aplos_recent_searches(&self) -> Result<Answer> {
        Ok(Answer::AiRecentSearches(
            self.store.list_recent_searches(12)?,
        ))
    }

    /// Record a searched/opened thread in persisted `Last searched` history.
    pub(super) fn aplos_record_recent_search(&mut self, item: RecentSearchItem) -> Result<Answer> {
        self.store.record_recent_search(&item)?;
        Ok(Answer::Configured)
    }

    /// Turn rough shorthand or bullet notes into a ready-to-send email draft off-actor via
    /// `self.jobs` with the live chat model. Without one, or when it fails, the answer is a
    /// `problem` and no words; the demo expands the notes by itself.
    pub(super) fn aplos_compose_from_notes(
        &mut self,
        id: u64,
        thread_key: Option<Key>,
        account: Option<String>,
        notes: String,
        tone: inbox_api::DraftTone,
        subject: Option<String>,
        recipient: Option<String>,
    ) -> Result<()> {
        let cfg = self.store.ai_config()?;
        let mut input = crate::ai::reply_drafts::ComposeFromNotesInput {
            notes,
            tone: tone.into(),
            subject,
            recipient,
            me_name: None,
            personal_context: (!cfg.personal_context.trim().is_empty())
                .then(|| cfg.personal_context.clone()),
            thread_subject: None,
            thread_sender: None,
            thread_excerpt: None,
        };

        if let Some(ref key) = thread_key
            && let Ok(ctx) = self
                .store
                .writing_context(&key.account, Some(&key.id), None)
        {
            if !ctx.me_name.trim().is_empty() {
                input.me_name = Some(ctx.me_name.clone());
            }
            if !ctx.subject.trim().is_empty() {
                input.thread_subject = Some(ctx.subject.clone());
            }
            if let Some(latest) = ctx.messages.last() {
                let sender = if !latest.from_name.trim().is_empty() {
                    latest.from_name.clone()
                } else {
                    latest.from_address.clone()
                };
                if !sender.trim().is_empty() {
                    input.thread_sender = Some(sender);
                }
                let excerpt: String = latest.text.chars().take(1_200).collect();
                if !excerpt.trim().is_empty() {
                    input.thread_excerpt = Some(excerpt);
                }
            }
        }

        let est = provider::estimate_tokens(&input.notes)
            .saturating_add(
                input
                    .thread_excerpt
                    .as_deref()
                    .map_or(0, provider::estimate_tokens),
            )
            .saturating_add(600);
        let est = cfg.to_reserve(est);
        // None: the demo, which asks no model here.
        // Off for the account it's written from, or for the one of the mail it's about. Where neither is
        // said, any account being off is enough to keep the notes here.
        let mut of = thread_key.iter().map(|k| k.account.as_str()).chain(account.as_deref()).peekable();
        let off = if of.peek().is_some() { of.any(|a| self.ai_off_for(a)) } else { !cfg.disabled_accounts.is_empty() };
        let target = if self.stock_words_allowed() {
            None
        } else if off {
            Some(Err(crate::ai::chat_engine::ACCOUNT_OFF))
        } else {
            Some(self.reserve_writer(&cfg, est)?)
        };
        let writer = target.as_ref().and_then(|t| t.as_ref().ok());
        let reserved_tokens = if writer.is_some() { est } else { 0 };
        let provider_id = writer.map(|t| t.provider);
        self.jobs.spawn(async move {
            let (draft, usage) = match target {
                Some(Ok(t)) => caught_or("written draft", crate::ai::reply_drafts::compose_from_notes(&t, &input), || (AiDraft::none("provider"), TokenUsage::default())).await,
                Some(Err(problem)) => (AiDraft::none(problem), TokenUsage::default()),
                None => (
                    crate::ai::reply_drafts::compose_from_notes_fallback(&input),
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

    pub(super) fn aplos_status(&self) -> Result<Answer> {
        let now = submission::now();
        let (_pending, done) = self.store.triage_counts()?;
        let c = self.store.ai_config()?;
        let cov = self
            .store
            .triage_coverage_for(&c.disabled_accounts, c.catchup_scope, now)?;
        let scope_counts = self
            .store
            .triage_scope_counts(&c.disabled_accounts, now)?;
        let used = self.store.ai_tokens_today(now)?;
        let pause_reason = self.current_triage_pause_reason(&c, used);
        Ok(Answer::TriageStatus(TriageStatus {
            active: self.triage.in_flight > 0 || self.triage.active_flag.load(Ordering::Acquire),
            pending_count: cov.pending,
            completed_count: done,
            paused: pause_reason.is_some(),
            daily_tokens_used: used,
            daily_token_cap: c.daily_token_cap,
            total_count: cov.total,
            triaged_count: cov.triaged,
            untriaged_count: cov.untriaged,
            failed_count: cov.failed,
            auto_catchup_enabled: c.auto_triage,
            in_flight_mode: self.triage.in_flight_mode,
            in_flight_done: self.triage.in_flight_done,
            in_flight_total: self.triage.in_flight_total,
            last_run_summary: self.triage.last_run_summary.clone(),
            reason: pause_reason.map(str::to_owned),
            scope_counts,
            sorted_again: self.triage.sorted_again.clone(),
        }))
    }

    fn current_triage_pause_reason(
        &self,
        cfg: &inbox_store::triage::StoredAiConfig,
        used: u64,
    ) -> Option<&'static str> {
        // (First, as it's said also of a run the person asked for, with sorting by itself off.)
        if self.triage_rests() {
            Some("timeout")
        } else if let Some((_, why)) = self.apple_away(cfg) {
            Some(why)
        } else if !cfg.auto_triage {
            Some("off")
        } else if self.triage.auth_paused == Some(cfg.provider) {
            Some("auth")
        } else if used >= cfg.cap_today() {
            Some("budget")
        } else if self.path == NetworkPath::Offline
            && !cfg.provider.answers_here()
        {
            Some("offline")
        } else {
            None
        }
    }

    /// The person changed the AI's settings, or asked for mail to be sorted: what went before is no
    /// reason to wait.
    fn triage_from_anew(&mut self) {
        self.triage.backoff_until = None;
        self.triage.rest_until = None;
        self.triage.timeouts = 0;
        self.stop_waiting_for_apple();
    }

    /// Set while Apple Intelligence is in use and isn't to be asked yet.
    fn apple_away(&self, cfg: &inbox_store::triage::StoredAiConfig) -> Option<(Instant, &'static str)> {
        self.triage.apple_away.filter(|(until, _)| cfg.provider == AiProviderId::AppleIntelligence && Instant::now() < *until)
    }

    fn triage_rests(&self) -> bool {
        self.triage.rest_until.is_some_and(|t| Instant::now() < t)
    }

    /// Run inbox-wide triage (`CatchUp` for untriaged threads, or `RetriageAll` for the scoped
    /// window). Honors `scope` (defaulting to `cfg.catchup_scope`) and skips `cfg.disabled_accounts`.
    /// Handles synthetic/demo profiles synchronously with zero live LLM calls and coalesces
    /// duplicate concurrent live triggers cleanly.
    pub(super) fn aplos_run_inbox(
        &mut self,
        mode: TriageRunMode,
        scope: Option<TriageCatchupScope>,
    ) -> Result<Answer> {
        let now = submission::now();
        let cfg = self.store.ai_config()?;
        let effective_scope = scope.unwrap_or(cfg.catchup_scope);
        let is_demo = self.demo
            || (self.store.has_only_synthetic_accounts()? && !secrets::demo_live_ai_allowed());

        if is_demo {
            if self.triage.in_flight > 0 || self.triage.active_flag.load(Ordering::Acquire) {
                self.emit_triage_progress(true, None);
                return Ok(Answer::TriageRun(TriageRunOutcome {
                    mode,
                    enqueued: 0,
                    skipped: 0,
                    already_running: true,
                    demo: true,
                    summary: Some("Triage pass already running".into()),
                }));
            }
            let cov_before =
                self.store
                    .triage_coverage_for(&cfg.disabled_accounts, effective_scope, now)?;
            let targets = self.store.inbox_triage_targets_scoped(
                mode,
                effective_scope,
                &cfg.disabled_accounts,
                now,
                None,
            )?;
            let updated = self.store.retriage_demo_keys(&targets, now)?;
            let processed = updated.len() as u64;
            let skipped = match mode {
                TriageRunMode::CatchUp => cov_before.triaged,
                TriageRunMode::RetriageAll => (targets.len() as u64).saturating_sub(processed),
            };
            let cov =
                self.store
                    .triage_coverage_for(&cfg.disabled_accounts, effective_scope, now)?;
            let summary = match mode {
                TriageRunMode::CatchUp if processed == 0 => {
                    format!("All {} threads already triaged (demo mode)", cov.total)
                }
                TriageRunMode::CatchUp => {
                    format!(
                        "Caught up {} thread{} (demo mode)",
                        processed,
                        if processed == 1 { "" } else { "s" }
                    )
                }
                TriageRunMode::RetriageAll => {
                    format!(
                        "Re-triaged {} thread{} (demo mode)",
                        processed,
                        if processed == 1 { "" } else { "s" }
                    )
                }
            };
            self.triage.last_run_summary = Some(summary.clone());
            if !updated.is_empty() {
                let keys: Vec<Key> = updated.into_iter().map(|(a, c)| Key::new(a, c)).collect();
                self.aplos_changed(keys)?;
            }
            self.emit_triage_progress(true, None);
            return Ok(Answer::TriageRun(TriageRunOutcome {
                mode,
                enqueued: processed,
                skipped,
                already_running: false,
                demo: true,
                summary: Some(summary),
            }));
        }

        // Live mode single-flight check: coalesce duplicate active or cooldown-window runs without
        // touching SQLite.
        let running = self.triage.in_flight > 0 || self.triage.active_flag.load(Ordering::Acquire);
        if let Some(why) = self.open_cannot_sort_again(&cfg) {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, why)));
        }
        let in_cooldown = self
            .triage
            .retriage_cooldown_until
            .is_some_and(|until| Instant::now() < until);
        let same_mode_active =
            (running || self.triage.in_flight_total > 0) && self.triage.in_flight_mode == Some(mode);
        let same_mode_cooldown = in_cooldown && self.triage.last_run_mode == Some(mode);
        if same_mode_active || (running && in_cooldown) || same_mode_cooldown {
            self.emit_triage_progress(true, None);
            return Ok(Answer::TriageRun(TriageRunOutcome {
                mode,
                enqueued: 0,
                skipped: 0,
                already_running: true,
                demo: false,
                summary: Some("Triage pass already running".into()),
            }));
        }

        let raw_targets = self.store.inbox_triage_targets_scoped(
            mode,
            effective_scope,
            &cfg.disabled_accounts,
            now,
            None,
        )?;
        let raw_count = raw_targets.len() as u64;
        let cov =
            self.store
                .triage_coverage_for(&cfg.disabled_accounts, effective_scope, now)?;
        let targets: Vec<(String, String)> = raw_targets
            .into_iter()
            .filter(|pair| {
                !cfg.disabled_accounts.contains(&pair.0)
                    && self.fetches(&pair.0)
                    && !self.triage.processing.contains(pair)
            })
            .collect();

        if targets.is_empty() {
            let summary = format!("All {} threads triaged", cov.triaged);
            self.triage.last_run_summary = Some(summary.clone());
            if self.triage.in_flight == 0 {
                self.triage.in_flight_mode = None;
                self.triage.in_flight_done = 0;
                self.triage.in_flight_total = 0;
            }
            self.emit_triage_progress(true, None);
            return Ok(Answer::TriageRun(TriageRunOutcome {
                mode,
                enqueued: 0,
                skipped: cov.triaged,
                already_running: false,
                demo: false,
                summary: Some(summary),
            }));
        }

        let enqueued = targets.len() as u64;
        let skipped = match mode {
            TriageRunMode::CatchUp => cov.triaged,
            TriageRunMode::RetriageAll => raw_count.saturating_sub(enqueued),
        };
        match mode {
            TriageRunMode::RetriageAll => {
                self.store.mark_triage_stale(&targets, now)?;
                for pair in &targets {
                    self.triage.failures.remove(pair);
                }
                self.store.enqueue_triage(&targets, 0, "forced", now)?;
            }
            TriageRunMode::CatchUp => {
                for pair in &targets {
                    self.triage.failures.remove(pair);
                }
                self.store.enqueue_triage(&targets, 0, "catchup", now)?;
            }
        }

        self.triage.in_flight_mode = Some(mode);
        self.triage.last_run_mode = Some(mode);
        self.triage.in_flight_done = 0;
        self.triage.in_flight_total = enqueued;
        self.triage.retriage_cooldown_until = Some(Instant::now() + RETRIAGE_COOLDOWN);
        self.triage_from_anew();
        self.triage_kick();
        self.emit_triage_progress(true, None);

        Ok(Answer::TriageRun(TriageRunOutcome {
            mode,
            enqueued,
            skipped,
            already_running: false,
            demo: false,
            summary: None,
        }))
    }

    /// Queue conversations for triage now (priority 0); `force` marks their decisions stale.
    /// Deduplicates keys, skips in-flight pairs, and routes synthetic demo accounts to the
    /// handcrafted demo generator with zero live LLM calls.
    pub(super) fn aplos_retriage(&mut self, keys: Vec<Key>, force: bool) -> Result<Answer> {
        if keys.is_empty() || keys.len() > MAX_RETRIAGE_KEYS {
            return Err(Fault::Invalid);
        }
        let now = submission::now();
        let cfg = self.store.ai_config()?;
        let allow_live_demo = secrets::demo_live_ai_allowed();
        let mut seen = BTreeSet::new();
        let mut demo_pairs = Vec::new();
        let mut live_pairs = Vec::new();

        for k in keys {
            let pair = (k.account, k.id);
            if cfg.disabled_accounts.contains(&pair.0) {
                continue;
            }
            if !seen.insert(pair.clone()) {
                continue;
            }
            if self.triage.processing.contains(&pair) {
                continue;
            }
            let is_synth =
                !secrets::demo_unsorted() && (self.demo || (self.store.is_synthetic_account(&pair.0)? && !allow_live_demo));
            if is_synth {
                demo_pairs.push(pair);
            } else if self.fetches(&pair.0) {
                live_pairs.push(pair);
            }
        }

        if !demo_pairs.is_empty() {
            let updated = self.store.retriage_demo_keys(&demo_pairs, now)?;
            if !updated.is_empty() {
                let changed_keys: Vec<Key> =
                    updated.into_iter().map(|(a, c)| Key::new(a, c)).collect();
                self.aplos_changed(changed_keys)?;
            }
        }

        if !live_pairs.is_empty() {
            if force && let Some(why) = self.open_cannot_sort_again(&cfg) {
                return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, why)));
            }
            if force {
                self.store.mark_triage_stale(&live_pairs, now)?;
                for p in &live_pairs {
                    self.triage.failures.remove(p);
                }
            }
            self.store
                .enqueue_triage(&live_pairs, 0, if force { "forced" } else { "asked" }, now)?;
            self.triage.backoff_until = None;
            if force {
                self.triage_from_anew();
            }
            self.triage_kick();
        }

        self.emit_triage_progress(true, None);
        Ok(Answer::Configured)
    }

    /// Make mail sorted on this device due for the model, now that AI is on and has a provider it
    /// can reach. Demo profiles keep their seeded decisions.
    fn aplos_revisit_local(&mut self) {
        let Ok(cfg) = self.store.ai_config() else {
            return;
        };
        let is_demo = self.demo
            || (self.store.has_only_synthetic_accounts().unwrap_or(true)
                && !secrets::demo_live_ai_allowed());
        let reachable = self
            .ai_target(&cfg, None, false, false)
            .ok()
            .flatten()
            .is_some();
        if is_demo || !cfg.auto_triage || !reachable {
            return;
        }
        crate::log::ok_or_note(
            "revisit on-device triage",
            self.store.mark_local_triage_stale(submission::now()),
        );
    }

    /// Sort again what older rules sorted here, once the rules have changed. Called before the app
    /// is told this device is ready, so the list first appears with the new decisions and no row
    /// moves while it is looked at. The rules alone decide: nothing goes to a provider, whatever
    /// automatic sorting is set to. The newest mail first, and not for long: what is left keeps
    /// its place until the next start.
    pub(super) fn aplos_sort_with_new_rules(&mut self) {
        const AT_MOST: Duration = Duration::from_millis(1500);
        const MANY: usize = 200;
        let Ok(cfg) = self.store.ai_config() else {
            return;
        };
        if self.demo || self.store.has_only_synthetic_accounts().unwrap_or(false) {
            return;
        }
        let now = submission::now();
        let Some(outdated) = crate::log::ok_or_note(
            "find mail sorted by older rules",
            self.store.outdated_triage_targets(heuristic::TRIAGE_VERSION, cfg.catchup_scope, &cfg.disabled_accounts, now, MANY),
        ) else {
            return;
        };
        if outdated.is_empty() {
            return;
        }
        let before = self.store.home_members(inbox_api::HomeSection::NeedsYou).unwrap_or_default();
        let started = Instant::now();
        let mut updated = Vec::new();
        let mut whole = outdated.len() < MANY;
        for (account, conversation) in outdated {
            if started.elapsed() > AT_MOST {
                whole = false;
                break;
            }
            if !self.fetches(&account) {
                continue;
            }
            match heuristic::snapshot_thread(&self.store, &account, &conversation) {
                Ok(Some(snap)) => {
                    let mut record = heuristic::classify(&snap, now).record;
                    // Kept as it was, but for the rules it has now been held against.
                    if let Ok(Some((old, _))) = self.store.triage_record(&account, &conversation)
                        && keeps_its_place(&old, &record)
                    {
                        record = TriageRecord { prompt_version: record.prompt_version, decided_from_entry: record.decided_from_entry, ..old };
                    }
                    self.commit_single_record(&snap, &record, now, &mut updated);
                }
                Ok(None) => {}
                Err(e) => crate::log::note("sorting again with new rules failed", e),
            }
        }
        self.aplos_count_moved(&before, now, whole);
    }

    /// Counts what moved into and out of Needs you since it held `before`, on top of what earlier
    /// rounds of the same change moved. `done`: this was the last round.
    fn aplos_count_moved(&mut self, before: &BTreeSet<(String, String)>, now: i64, done: bool) {
        let (Ok(after), Ok(updates)) = (self.store.home_members(inbox_api::HomeSection::NeedsYou), self.store.home_members(inbox_api::HomeSection::Updates)) else { return };
        let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let (came, left) = (count(after.difference(before).count()), count(before.difference(&after).count()));
        if came + left == 0 && self.triage.sorted_again.is_none() {
            return;
        }
        let all = self.triage.sorted_again.get_or_insert_with(|| inbox_api::SortedAgain { at_ms: now, ..Default::default() });
        all.came += came;
        all.came_keys.extend(after.difference(before).map(|(a, c)| Key::new(a, c)));
        all.left += left;
        all.to_updates += count(before.difference(&after).filter(|k| updates.contains(*k)).count());
        all.done = done;
    }

    /// Automatically enqueue untriaged inbox threads (on startup, sync completion, or when the
    /// user enables `auto_triage`). With `auto_triage` off they are sorted on this device only:
    /// `triage_tick` never gives background work to a provider then.
    pub(super) fn aplos_auto_catchup(&mut self) {
        let Ok(cfg) = self.store.ai_config() else {
            return;
        };
        let is_demo = self.demo
            || (self.store.has_only_synthetic_accounts().unwrap_or(false)
                && !secrets::demo_live_ai_allowed());
        if is_demo && !secrets::demo_unsorted() {
            return;
        }
        let now = submission::now();
        let used = self.store.ai_tokens_today(now).unwrap_or(0);
        if matches!(
            self.current_triage_pause_reason(&cfg, used),
            Some("budget") | Some("auth")
        ) {
            return;
        }
        let Ok(raw_targets) = self.store.inbox_triage_targets_scoped(
            TriageRunMode::CatchUp,
            cfg.catchup_scope,
            &cfg.disabled_accounts,
            now,
            Some(200),
        ) else {
            return;
        };
        let targets: Vec<(String, String)> = raw_targets
            .into_iter()
            .filter(|(a, c)| {
                !cfg.disabled_accounts.contains(a)
                    && self.fetches(a)
                    && !self.triage.processing.contains(&(a.clone(), c.clone()))
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        if crate::log::ok_or_note(
            "enqueue startup catchup triage",
            self.store
                .enqueue_triage(&targets, 2, "startup_catchup", now),
        )
        .is_some()
        {
            // On-device sorting isn't an AI run, so it shows no progress.
            if cfg.auto_triage
                && self.triage.in_flight == 0
                && self.triage.in_flight_mode.is_none()
            {
                self.triage.in_flight_mode = Some(TriageRunMode::CatchUp);
                self.triage.in_flight_done = 0;
                self.triage.in_flight_total = targets.len() as u64;
            }
            self.triage_kick();
        }
    }

    /// Cancel any in-flight triage batch cleanly during worker shutdown.
    pub(super) fn cancel_triage(&mut self) {
        if let Some(cancel) = self.triage.cancel.take() {
            cancel.cancel();
        }
        self.triage.active_flag.store(false, Ordering::Release);
    }

    /// The person moved a conversation: kept above any triage, the list told at once.
    pub(super) fn aplos_feedback(&mut self, fb: TriageFeedback) -> Result<Answer> {
        let key = fb.thread_key.clone();
        self.store.set_triage_override(&fb, submission::now())?;
        self.aplos_changed(vec![key])?;
        Ok(Answer::Configured)
    }

    /// The person filed mail by hand, its sender's too when they said so: kept above any triage, in one
    /// step, the list told at once.
    pub(super) fn aplos_file(&mut self, file: inbox_api::triage::TriageFile) -> Result<Answer> {
        let to = file.to.kept();
        if file.keys.is_empty() || file.keys.len() > inbox_api::triage::MAX_FILED || to.bucket.is_none() {
            return Err(Fault::Invalid);
        }
        let filed = self.store.file_triage(&file, submission::now())?;
        self.aplos_changed(file.keys)?;
        Ok(Answer::TriageFiled(filed))
    }

    /// Undo of what the person filed at once: the list told, and which conversations stay because
    /// they have moved again since.
    pub(super) fn aplos_take_back(&mut self, back: inbox_api::triage::TriageTakeBack) -> Result<Answer> {
        let left = self.store.take_back_triage(&back, submission::now())?;
        let moved = back.moves.into_iter().map(|m| m.key).filter(|k| !left.contains(k)).collect();
        self.aplos_changed(moved)?;
        Ok(Answer::TriageTakenBack { left })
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
        if self.triage.in_flight > 0 && self.triage.active_flag.load(Ordering::Acquire) {
            return None;
        }
        self.triage.next_tick
    }

    pub(super) fn triage_hold_due(&self) -> Option<Instant> {
        self.triage.next_hold_release
    }

    /// Enqueue newly synced arrivals (priority 1) for accounts fetched by this node.
    ///
    /// Also checks whether an incoming non-me reply arrived on a `Waiting on` thread and
    /// immediately transitions it to `Needs you` via `clear_waiting_on_on_reply`, emitting
    /// `aplos_changed` before enqueueing fresh triage (honoring `cfg.disabled_accounts`).
    pub(super) fn aplos_enqueue_arrivals(&mut self, account: &str, keys: &BTreeSet<Key>) {
        if !self.fetches(account) || keys.is_empty() {
            return;
        }
        let now = submission::now();
        let own: Vec<String> = self
            .store
            .own_addresses(account)
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let mut cleared_waiting: Vec<Key> = Vec::new();
        let mut pairs: Vec<(String, String)> = Vec::new();
        for k in keys.iter().filter(|k| k.account == account).take(50) {
            // Feature 3: Auto-clear `Waiting on` immediately when the other party replies (!from_me).
            if self.newest_message_is_external(&k.account, &k.id, &own) {
                // They have written again: the person's reply isn't the last word any more, and what
                // is asked now is asked at once.
                let replied = self.store.triage_record(&k.account, &k.id).ok().flatten().is_some_and(|(r, _)| r.why.as_deref() == Some(inbox_api::REPLIED));
                if crate::log::ok_or_note(
                    "clear waiting_on on reply",
                    self.store.clear_waiting_on_on_reply(&k.account, &k.id, now),
                ) == Some(true)
                {
                    cleared_waiting.push(k.clone());
                }
                if replied && !self.ai_off_for(&k.account) {
                    self.aplos_answered(&k.account, &k.id);
                }
            }
            pairs.push((k.account.clone(), k.id.clone()));
        }

        if !cleared_waiting.is_empty() {
            crate::log::ok_or_note(
                "aplos_changed on waiting_on reply",
                self.aplos_changed(cleared_waiting),
            );
        }

        if pairs.is_empty() {
            return;
        }
        if self
            .store
            .ai_config()
            .ok()
            .is_some_and(|c| c.disabled_accounts.contains(account))
        {
            // The AI doesn't see it, so what the AI said of the mail before it can't stay: this
            // computer's rules decide, and nothing goes to a provider.
            for (a, c) in &pairs {
                self.aplos_answered(a, c);
            }
            return;
        }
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

    /// A message's text is here. What this device decided before that had only the preview to go
    /// by, with no links and few of its amounts and dates, so it decides again: whichever download
    /// brought the text, and for the mail that was here before the app was, too.
    pub(super) fn aplos_body_stored(&mut self, key: &Key, message: &str) {
        let (a, c) = (&key.account, &key.id);
        if !self.fetches(a) || self.store.triage_input_entry(a, c).ok().flatten().as_deref() != Some(message) {
            return;
        }
        let here = |r: &TriageRecord| matches!(r.state, TriageState::Ready | TriageState::Seeded) && matches!(r.decided_by, DecidedBy::Facts | DecidedBy::Heuristic | DecidedBy::KindMemory);
        if !self.store.triage_record(a, c).ok().flatten().is_some_and(|(r, _)| here(&r)) {
            return;
        }
        if self.ai_off_for(a) {
            self.sort_by_rules(a, c, false);
            return;
        }
        let pair = [(a.clone(), c.clone())];
        if crate::log::ok_or_note("enqueue triage with the text", self.store.enqueue_triage(&pair, 1, "body", submission::now())).is_some() {
            self.triage_kick();
        }
    }

    /// An invitation was answered, or its answer taken back: what the list says of it, and the tab
    /// it belongs in, follow at once. The rules alone decide, so nothing goes to a provider.
    pub(super) fn aplos_invite_answered(&mut self, account: &str, message: &str) {
        if let Ok(Some(conversation)) = self.store.entry_conversation(account, message) {
            self.aplos_answered(account, &conversation);
        }
    }

    /// The same for a conversation the person's reply has just gone out in (the copy the provider files
    /// can be long in coming back), or that has been answered since, or whose invitation they answered.
    pub(super) fn aplos_answered(&mut self, account: &str, conversation: &str) {
        self.sort_by_rules(account, conversation, true);
    }

    /// A conversation that was sorted before, sorted again by this computer's rules alone. `keep_words`:
    /// what its row says stays while the mail it is about is the same.
    fn sort_by_rules(&mut self, account: &str, conversation: &str, keep_words: bool) {
        let now = submission::now();
        let mut updated = Vec::new();
        if let Some((snap, record)) = self.decided_by_rules(account, conversation, keep_words, now) {
            self.commit_single_record(&snap, &record, now, &mut updated);
        }
        crate::log::ok_or_note("tell of an answered conversation", self.aplos_changed(updated));
    }
    fn decided_by_rules(&self, account: &str, conversation: &str, keep_words: bool, now: i64) -> Option<(ThreadSnapshot, TriageRecord)> {
        let Ok(Some((before, _))) = self.store.triage_record(account, conversation) else { return None };
        match heuristic::snapshot_thread(&self.store, account, conversation) {
            Ok(Some(snap)) => {
                let mut record = heuristic::classify(&snap, now).record;
                // The mail it answers is the same: the words its row reads by don't change under the eyes.
                if keep_words && (snap.replied || before.decided_from_entry == record.decided_from_entry) && before.short_summary.is_some() {
                    record.short_summary = before.short_summary;
                }
                Some((snap, record))
            }
            Ok(None) => None,
            Err(e) => {
                crate::log::note("sorting an answered conversation failed", e);
                None
            }
        }
    }
    /// `aplos_answered` for a portion of an account's conversations, `about` them all: one write, and
    /// told once.
    pub(super) fn aplos_answered_all(&mut self, account: &str, answered: &[String], about: Vec<Key>) -> Result<()> {
        let now = submission::now();
        let mut records = Vec::new();
        for c in answered {
            if let Some((snap, record)) = self.decided_by_rules(account, c, true, now) {
                self.maybe_hold_visible(&snap.account, &snap.conversation, &record, now);
                records.push((record, snap.expect_rev));
            }
        }
        let commits = self.store.put_thread_triages(&records, now)?;
        let updated: Vec<Key> = records.iter().zip(&commits).filter(|(_, c)| matches!(c, TriageCommit::Written { .. })).map(|((r, _), _)| Key::new(&r.account, &r.conversation)).collect();
        self.changed(vec![account.to_owned()], about, false, true, true, false)?;
        if !updated.is_empty() {
            let rev = self.store.triage_rev()?;
            self.notice(Notice::Triage { rev, updated });
        }
        Ok(())
    }

    fn newest_message_is_external(&self, account: &str, conversation: &str, own: &[String]) -> bool {
        let Ok((_, _, headers, _)) = self.store.message_page_tail(account, conversation, None, 1)
        else {
            return false;
        };
        let Some(newest) = headers.last() else {
            return false;
        };
        let is_own = !inbox_store::text::relayed(&newest.from.name)
            && newest
                .from
                .address
                .as_deref()
                .is_some_and(|a| own.contains(&a.trim().to_ascii_lowercase()));
        !is_own
    }

    /// Enqueue visible untriaged rows (priority 0) when `RowsInView` updates.
    pub(super) fn aplos_note_in_view(&mut self, account: &str, conversations: &[String]) {
        if !self.fetches(account) || conversations.is_empty() {
            return;
        }
        if self
            .store
            .ai_config()
            .ok()
            .is_some_and(|c| c.disabled_accounts.contains(account))
        {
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

    /// Conversations that left the screen go where they were sorted meanwhile.
    pub(super) fn aplos_release_unseen(&mut self, account: &str, seen: &[String]) -> Result<()> {
        let released = self.store.release_unseen_holds(account, seen)?;
        self.aplos_changed(released.into_iter().map(|(a, c)| Key::new(a, c)).collect())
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
    ///   `tokio::spawn` with a 90s timeout, cancellation token, and RAII drop guard, settling back
    ///   through `Push::TriageSettle` or `Push::TriageAborted`.
    pub(super) fn triage_tick(&mut self) {
        self.triage.next_tick = None;
        if self.triage.in_flight > 0 {
            if self.triage.active_flag.load(Ordering::Acquire) {
                return;
            }
            // Safeguard: batch guard dropped and push channel was full, recover cleanly.
            self.triage.in_flight = 0;
            self.triage.processing.clear();
            self.triage.cancel = None;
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
            // V5: schedule next_tick from earliest deferred item if any remain.
            if let Ok(Some(due_ms)) = self.store.next_triage_due_ms() {
                let delay_ms = (due_ms - now).clamp(50, 3_600_000) as u64;
                self.triage.next_tick = Some(Instant::now() + Duration::from_millis(delay_ms));
            } else if self.triage.in_flight_mode.is_some() {
                self.finish_triage_run(None, None);
            }
            return;
        }

        let cfg = match self.store.ai_config() {
            Ok(c) => c,
            Err(e) => {
                crate::log::note("ai_config read failed", e);
                return;
            }
        };

        let offline_blocks_provider = self.path == NetworkPath::Offline
            && !cfg.provider.answers_here();
        let apple_away = self.apple_away(&cfg);
        let blocked = offline_blocks_provider || self.triage.auth_paused == Some(cfg.provider) || self.triage_rests() || apple_away.is_some();
        // Looked for once a mail needs it: with sorting off, mail that comes in or is scrolled past
        // is no reason to.
        let mut live_target: Option<Option<provider::ProviderTarget>> = blocked.then_some(None);

        let mut llm_batch: Vec<TriageBatchItem> = Vec::new();
        let mut llm_batch_manual = false;
        let mut to_dequeue: Vec<(String, String)> = Vec::new();
        let mut updated_keys: Vec<Key> = Vec::new();
        let mut kept_waiting = false;

        for q in queued {
            let pair = (q.account.clone(), q.conversation.clone());
            if self.triage.processing.contains(&pair) {
                continue;
            }
            if cfg.disabled_accounts.contains(&q.account) {
                to_dequeue.push(pair);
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
            let is_manual = q.reason == "forced" || q.reason == "catchup";
            // What the person asked for by name. Priority says nothing here: rows merely on screen
            // are queued at 0 too, and they are background work.
            let asked = is_manual || q.reason == "asked";
            let forced_explicit = q.priority == 0 && q.reason == "forced";
            let needs_one = (cfg.auto_triage || asked)
                && (outcome.needs_llm || forced_explicit)
                && !outcome.record.prompt_injection_suspected
                && !poisoned
                && !demo_background_skip;
            if let Some((until, _)) = apple_away.filter(|_| needs_one) {
                kept_waiting = true;
                let due = now + until.saturating_duration_since(Instant::now()).as_millis() as i64 + 50;
                if self.keep_for_apple(&q.account, &q.conversation, &outcome.record, snap.expect_rev, due) {
                    updated_keys.push(Key::new(&q.account, &q.conversation));
                }
                continue;
            }
            if needs_one && live_target.is_none() {
                live_target = Some(self.ai_target(&cfg, None, false, false).ok().flatten());
            }
            let can_call_llm = needs_one && matches!(live_target, Some(Some(_)));

            let room = llm_batch.len() < triage_prompt::batch_size(cfg.provider);
            if can_call_llm && !room && cfg.provider == AiProviderId::AppleIntelligence {
                // It reads one at a time: the rest stay in the queue for the next turn.
                continue;
            }
            if can_call_llm && room {
                if is_manual {
                    llm_batch_manual = true;
                }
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

        let dequeued_count = to_dequeue.len() as u64;
        if !to_dequeue.is_empty() {
            crate::log::ok_or_note("dequeue triage", self.store.dequeue_triage(&to_dequeue));
            self.triage.in_flight_done = self.triage.in_flight_done.saturating_add(dequeued_count);
            if self.triage.in_flight_total > 0 {
                self.triage.in_flight_done = self.triage.in_flight_done.min(self.triage.in_flight_total);
            }
        }

        let mut llm_dispatched = false;
        let mut budget_paused = false;

        if !llm_batch.is_empty()
            && let Some(target) = live_target.flatten()
        {
            // Conservative upfront token reservation (Wave 4A C4).
            // Manual forced/catchup runs use the interactive lane with +25% reserve headroom.
            let (lane, reserve_cap) = if llm_batch_manual {
                (
                    "interactive",
                    cfg.cap_today().saturating_add(cfg.cap_today() / 4),
                )
            } else {
                ("background", cfg.cap_today())
            };
            let est_in: u64 = llm_batch
                .iter()
                .map(|i| provider::estimate_tokens(&i.snapshot.pre.visible_text).min(1500))
                .sum::<u64>()
                .saturating_add(1200);
            let est_out = (llm_batch.len() as u64) * 350;
            let reserve = cfg.to_reserve(est_in.saturating_add(est_out));

            match self.store.reserve_ai_tokens(now, lane, reserve, reserve_cap) {
                Ok(true) => {
                    let batch_pairs: Vec<(String, String)> = llm_batch
                        .iter()
                        .map(|item| {
                            (
                                item.snapshot.account.clone(),
                                item.snapshot.conversation.clone(),
                            )
                        })
                        .collect();
                    for pair in &batch_pairs {
                        self.triage.processing.insert(pair.clone());
                    }
                    self.triage.batch_epoch = self.triage.batch_epoch.saturating_add(1);
                    let epoch = self.triage.batch_epoch;
                    self.triage.in_flight += 1;
                    self.triage.active_flag.store(true, Ordering::Release);
                    let mut cancel = CancelToken::new();
                    self.triage.cancel = Some(cancel.clone());
                    self.emit_triage_progress(true, None);
                    llm_dispatched = true;

                    let push = self.push.clone();
                    let limit = TRIAGE_BATCH_TIMEOUT.mul_f64(quicker(self.fixture));
                    let active_flag = self.triage.active_flag.clone();
                    let provider_id = target.provider;
                    let personal_context = (!cfg.personal_context.trim().is_empty())
                        .then(|| cfg.personal_context.clone());
                    tokio::spawn(async move {
                        let mut guard = TriageBatchGuard::new(
                            active_flag,
                            push.clone(),
                            epoch,
                            provider_id,
                            lane,
                            reserve,
                            batch_pairs.clone(),
                        );
                        let outcome = tokio::select! {
                            _ = cancel.cancelled() => Err("cancelled"),
                            res = tokio::time::timeout(
                                limit,
                                triage_prompt::run_triage_batch_with_context(
                                    &target,
                                    llm_batch,
                                    now,
                                    personal_context.as_deref(),
                                ),
                            ) => match res {
                                Ok(result) => Ok(result),
                                Err(_) => Err("timeout"),
                            },
                        };
                        match outcome {
                            Ok(result) => {
                                guard.mark_settled();
                                let _sent = push
                                    .send(Push::TriageSettle {
                                        epoch,
                                        provider: provider_id,
                                        lane,
                                        reserved_tokens: reserve,
                                        pairs: batch_pairs,
                                        result,
                                    })
                                    .await;
                            }
                            Err(reason) => {
                                guard.mark_settled();
                                let _sent = push
                                    .send(Push::TriageAborted {
                                        epoch,
                                        provider: provider_id,
                                        lane,
                                        reserved_tokens: reserve,
                                        pairs: batch_pairs,
                                        reason,
                                    })
                                    .await;
                            }
                        }
                    });
                }
                Ok(false) => {
                    // Daily token budget reached: do NOT overwrite existing Ready/Seeded LLM
                    // records with bare heuristic downgrade! Dequeue & pause cleanly.
                    let budget_done: Vec<(String, String)> = llm_batch
                        .iter()
                        .map(|item| {
                            (
                                item.snapshot.account.clone(),
                                item.snapshot.conversation.clone(),
                            )
                        })
                        .collect();
                    crate::log::ok_or_note(
                        "dequeue budget-paused triage",
                        self.store.dequeue_triage(&budget_done),
                    );
                    self.triage.in_flight_mode = None;
                    self.triage.in_flight_done = 0;
                    self.triage.in_flight_total = 0;
                    self.triage.backoff_until = Some(Instant::now() + Duration::from_secs(60));
                    budget_paused = true;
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

        if self.triage.in_flight == 0 && !budget_paused {
            let now2 = submission::now();
            let ready_now = self.store.triage_ready_count(now2).unwrap_or(0);
            if ready_now > 0 {
                // V5: if rows were returned but zero progress was made (all skipped), back off 5s.
                let made_progress = dequeued_count > 0 || llm_dispatched || kept_waiting;
                let wait = if made_progress {
                    Duration::from_millis(50)
                } else {
                    Duration::from_secs(5)
                };
                self.triage.next_tick = Some(Instant::now() + wait);
            } else if let Ok(Some(due_ms)) = self.store.next_triage_due_ms() {
                let delay_ms = (due_ms - now2).clamp(50, 3_600_000) as u64;
                self.triage.next_tick = Some(Instant::now() + Duration::from_millis(delay_ms));
            } else if dequeued_count > 0 || self.triage.in_flight_mode.is_some() {
                // V6: always emit terminal TriageProgress when queue drains — even if all results
                // were Unchanged!
                self.finish_triage_run(None, None);
            }
        }
    }

    /// Settle a finished off-actor LLM triage batch back on the single writer actor.
    pub(super) fn aplos_triage_settle(
        &mut self,
        epoch: u64,
        provider: AiProviderId,
        lane: &'static str,
        reserved_tokens: u64,
        pairs: Vec<(String, String)>,
        result: TriageBatchResult,
    ) {
        self.triage.in_flight = self.triage.in_flight.saturating_sub(1);
        if self.triage.in_flight == 0 {
            self.triage.active_flag.store(false, Ordering::Release);
            self.triage.cancel = None;
        }
        for p in &pairs {
            self.triage.processing.remove(p);
        }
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
                lane,
                provider.slug(),
                &result.model,
                reserved_tokens,
                result.usage.tokens_in,
                result.usage.tokens_out,
                cost,
            ),
        );

        // Another provider, model, address or key was chosen meanwhile. A model's answer still counts
        // (it's paid for), but a failure or a refusal says nothing about the one asked now.
        let old = epoch <= self.triage.asked_before;
        if !old && result.items.iter().any(|i| !i.defer_transient) {
            self.triage.timeouts = 0;
        }
        let mut pause_reason: Option<&'static str> = None;
        if let Some(err) = result.auth_error.as_ref().filter(|_| !old) {
            crate::log::note("AI triage auth paused", err);
            self.triage.auth_paused = Some(provider);
            pause_reason = Some("auth");
        }
        if let Some(wait_ms) = result.rate_limited_ms.filter(|_| !old) {
            let clamped = wait_ms.clamp(2_000, 300_000) as u64;
            self.triage.backoff_until = Some(Instant::now() + Duration::from_millis(clamped));
        }

        let away = result.away.filter(|_| !old).map(|why| {
            let wait = if why == triage_prompt::NOT_READY { APPLE_NOT_READY_WAIT } else { APPLE_BUSY_WAIT }.mul_f64(quicker(self.fixture));
            self.triage.apple_away = Some((Instant::now() + wait, why));
            if why == triage_prompt::NOT_READY {
                self.triage.apple_ready = Some(false);
            }
            now + wait.as_millis() as i64 + 50
        });
        if away.is_none() && !old && provider == AiProviderId::AppleIntelligence {
            // It was asked and it answered, if only to say no.
            self.triage.apple_away = None;
            self.triage.apple_ready = Some(true);
        }

        let mut updated_keys = Vec::new();
        let mut to_dequeue = Vec::new();
        let mut stale_requeue = Vec::new();

        for item in result.items {
            let pair = (item.account.clone(), item.conversation.clone());
            self.triage.processing.remove(&pair);

            if old && item.record.model.is_none() && !item.record.prompt_injection_suspected {
                // It's in the queue still, and due.
                continue;
            }
            if let Some(due) = away {
                if self.keep_for_apple(&item.account, &item.conversation, &item.record, item.expect_rev, due) {
                    updated_keys.push(Key::new(&item.account, &item.conversation));
                }
                continue;
            }
            let mut item = item;
            if item.refused && provider == AiProviderId::AppleIntelligence {
                self.triage.apple_passed += 1;
                if let Some(was) = self.ai_answer_still_good(&item.record) {
                    item.record = was;
                }
            }
            if item.refused {
                self.triage.unanswered.insert(pair.clone());
            } else if !item.defer_transient {
                self.triage.unanswered.remove(&pair);
            }

            if item.defer_transient {
                let failed = self.triage.count_failure(&pair, now);
                if failed >= MAX_THREAD_FAILURES {
                    // Poisoned: commit heuristic fallback so row never spins.
                    if let Ok(TriageCommit::Written { .. }) =
                        self.store.put_thread_triage(&item.record, Some(item.expect_rev), now)
                    {
                        updated_keys.push(Key::new(&item.account, &item.conversation));
                    }
                    to_dequeue.push(pair);
                } else {
                    let defer_ms = result.rate_limited_ms.unwrap_or(15_000 * i64::from(failed));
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

        let settled_count = to_dequeue.len() as u64;
        if !to_dequeue.is_empty() {
            crate::log::ok_or_note("dequeue settled triage", self.store.dequeue_triage(&to_dequeue));
            self.triage.in_flight_done = self.triage.in_flight_done.saturating_add(settled_count);
            if self.triage.in_flight_total > 0 {
                self.triage.in_flight_done = self.triage.in_flight_done.min(self.triage.in_flight_total);
            }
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

        let pending = self.store.triage_counts().map(|(q, _)| q).unwrap_or(0);
        if pending == 0 && self.triage.in_flight == 0 {
            // V6: terminal progress when queue drains, even if all results were Unchanged.
            self.finish_triage_run(Some(provider), pause_reason);
        } else {
            self.emit_triage_progress(true, pause_reason);
            if self.triage.auth_paused.is_none() {
                self.triage_kick();
            }
        }
    }

    /// Recover cleanly when an off-actor triage batch panicked, timed out, or was cancelled.
    pub(super) fn aplos_triage_aborted(
        &mut self,
        epoch: u64,
        provider: AiProviderId,
        lane: &'static str,
        reserved_tokens: u64,
        pairs: Vec<(String, String)>,
        reason: &'static str,
    ) {
        self.triage.in_flight = self.triage.in_flight.saturating_sub(1);
        if self.triage.in_flight == 0 {
            self.triage.active_flag.store(false, Ordering::Release);
            self.triage.cancel = None;
        }
        let now = submission::now();
        for p in &pairs {
            self.triage.processing.remove(p);
        }
        if reserved_tokens > 0 {
            crate::log::ok_or_note(
                "release aborted triage tokens",
                self.store.settle_ai_tokens(
                    now,
                    lane,
                    provider.slug(),
                    "",
                    reserved_tokens,
                    0,
                    0,
                    0,
                ),
            );
        }
        crate::log::note("AI triage batch aborted", reason);
        // Asked before another provider, model, address or key was chosen: that says nothing about the
        // one asked now, which gets the mail at once.
        let old = epoch <= self.triage.asked_before;
        let given_up = if old { BTreeSet::new() } else { self.triage.count_aborted(&pairs, reason, now) };

        if !old && (reason == "timeout" || reason == "aborted") {
            // Every try is paid for, answered or not: each waits longer than the one before, and after
            // a few the AI is left alone for a while and the mail is sorted without it (`triage_tick`).
            // A conversation that fails while others are answered is given up by itself.
            self.triage.timeouts = self.triage.timeouts.saturating_add(1);
            let wait = wait_after(self.triage.timeouts).mul_f64(quicker(self.fixture));
            let rests = self.triage.timeouts >= MAX_TIMEOUTS;
            for pair in &pairs {
                let due = if rests || given_up.contains(pair) { now } else { now + wait.as_millis() as i64 };
                crate::log::ok_or_note("defer aborted triage item", self.store.defer_triage(&pair.0, &pair.1, due));
            }
            if rests {
                self.triage.rest_until = Some(Instant::now() + wait);
                self.triage.backoff_until = None;
            } else {
                self.triage.backoff_until = Some(Instant::now() + wait);
            }
        }

        let pending = self.store.triage_counts().map(|(q, _)| q).unwrap_or(0);
        if pending == 0 && self.triage.in_flight == 0 {
            self.triage.in_flight_mode = None;
            self.triage.in_flight_done = 0;
            self.triage.in_flight_total = 0;
            self.emit_triage_progress(true, None);
        } else {
            self.emit_triage_progress(true, None);
            if reason != "cancelled" && self.triage.auth_paused.is_none() {
                self.triage_kick();
            }
        }
    }

    fn finish_triage_run(
        &mut self,
        provider: Option<AiProviderId>,
        pause_reason: Option<&'static str>,
    ) {
        let cfg = self.store.ai_config().unwrap_or_default();
        let cov = self
            .store
            .triage_coverage_for(&cfg.disabled_accounts, cfg.catchup_scope, submission::now())
            .unwrap_or_default();
        let done = self.triage.in_flight_done;
        let mode = self.triage.in_flight_mode;
        let passed = std::mem::take(&mut self.triage.apple_passed).min(done);
        let summary = if done > 0 {
            let via = provider
                .map(|p| format!(" via {}", p.label()))
                .unwrap_or_default();
            // (What it was too long for, or refused, it didn't read.)
            let via = if passed > 0 { format!("{via}, {passed} of them without it") } else { via };
            match mode {
                Some(TriageRunMode::RetriageAll) => format!(
                    "Re-triaged {} thread{}{via}",
                    done,
                    if done == 1 { "" } else { "s" }
                ),
                _ => format!(
                    "Caught up {} thread{}{via}",
                    done,
                    if done == 1 { "" } else { "s" }
                ),
            }
        } else {
            format!("All {} threads triaged", cov.triaged)
        };
        self.triage.last_run_summary = Some(summary);
        self.triage.in_flight_mode = None;
        self.triage.in_flight_done = 0;
        self.triage.in_flight_total = 0;
        self.emit_triage_progress(true, pause_reason);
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

    /// Development only (INBOX_DEMO_RULES): the demo's inbox sorted by the app's own rules in place
    /// of its handwritten decisions, as anyone's mail is while AI is off. "many" also puts the
    /// first sixty in Needs you, for a look at a long list.
    pub(super) fn demo_by_rules(&mut self) {
        let Some(how) = inbox_source::lab_var_os!("INBOX_DEMO_RULES") else { return };
        let now = inbox_api::LocalClock::now().now_ms;
        let Ok((_, _, keys)) = self.store.retriage_demo_inbox(inbox_api::TriageRunMode::RetriageAll, now) else { return };
        let mut updated = Vec::new();
        for (n, (account, conversation)) in keys.iter().enumerate() {
            let Ok(Some(snap)) = heuristic::snapshot_thread(&self.store, account, conversation) else { continue };
            let mut record = heuristic::classify(&snap, now).record;
            if how == "many" && n < 60 {
                (record.job, record.bucket, record.section) = (inbox_api::AplosJob::Ask, inbox_api::SidebarBucket::Home, Some(inbox_api::HomeSection::NeedsYou));
            }
            self.commit_single_record(&snap, &record, now, &mut updated);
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
        // Hold placement only if an existing decision had a different bucket/section, or there was
        // none (the row stands where undecided mail does).
        let prev = self.store.triage_record(account, conversation).ok().flatten();
        let moves = prev.is_none_or(|(old, _)| {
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
        // V7: never reinforce kind memory from a conversation the user explicitly overrode.
        if self
            .store
            .triage_override(&item.account, &item.conversation)
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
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

    pub(super) fn emit_triage_progress(&mut self, force: bool, reason: Option<&'static str>) {
        if !force
            && self
                .triage
                .last_progress
                .is_some_and(|last| last.elapsed() < PROGRESS_INTERVAL)
        {
            return;
        }
        self.triage.last_progress = Some(Instant::now());
        let now = submission::now();
        let (_pending, done) = self.store.triage_counts().unwrap_or((0, 0));
        let cfg = self.store.ai_config().unwrap_or_default();
        let cov = self
            .store
            .triage_coverage_for(&cfg.disabled_accounts, cfg.catchup_scope, now)
            .unwrap_or_default();
        let rev = self.store.triage_rev().unwrap_or(0);
        let used = self.store.ai_tokens_today(now).unwrap_or(0);
        let pause_reason = reason.or_else(|| self.current_triage_pause_reason(&cfg, used));
        self.event(Event::TriageProgress(TriageProgress {
            active: self.triage.in_flight > 0 || self.triage.active_flag.load(Ordering::Acquire),
            pending: cov.pending,
            done,
            paused: pause_reason.is_some(),
            reason: pause_reason.map(str::to_owned),
            triage_rev: rev,
            total_count: cov.total,
            triaged_count: cov.triaged,
            untriaged_count: cov.untriaged,
            failed_count: cov.failed,
            in_flight_mode: self.triage.in_flight_mode,
            in_flight_done: self.triage.in_flight_done,
            in_flight_total: self.triage.in_flight_total,
            last_run_summary: self.triage.last_run_summary.clone(),
        }));
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_that_times_out_or_panics_counts_toward_the_limit_and_a_cancelled_one_does_not() {
        let pairs = [
            ("acct1".to_owned(), "conv1".to_owned()),
            ("acct1".to_owned(), "conv2".to_owned()),
        ];
        let now = 1_797_552_000_000;
        let given_up = |t: &TriageRunner| {
            pairs.iter().all(|p| {
                t.failures
                    .get(p)
                    .is_some_and(|(n, until)| *n >= MAX_THREAD_FAILURES && now < *until)
            })
        };
        for reason in ["timeout", "aborted"] {
            let mut t = TriageRunner::default();
            t.count_aborted(&pairs, reason, now);
            t.count_aborted(&pairs, reason, now);
            assert!(!given_up(&t), "{reason}: two tries are not the limit");
            t.count_aborted(&pairs, "cancelled", now);
            assert!(!given_up(&t), "{reason}: a cancel is not a try");
            t.count_aborted(&pairs, reason, now);
            assert!(given_up(&t), "{reason}: the third try is the last");
            assert!(pairs.iter().all(|p| t.unanswered.contains(p)), "{reason}: another model may answer");
        }

        let mut t = TriageRunner::default();
        for _ in 0..10 {
            t.count_aborted(&pairs, "cancelled", now);
        }
        assert!(t.failures.is_empty() && t.unanswered.is_empty());
    }

    /// The person picks another Ask model alone. Saving may replace a sorting model that is gone.
    #[test]
    fn another_sorting_model_is_one_that_was_saved() {
        let before = StoredAiConfig { triage_model: "gone".into(), chat_model: "ask-one".into(), ..StoredAiConfig::default() };
        let mut saved = before.clone();
        saved.apply(&AiConfigPatch { chat_model: Some("ask-two".into()), ..AiConfigPatch::default() });
        assert_ne!(saved.chat_model, before.chat_model);
        assert!(!asks_another(&before, &saved), "sorting asks the same one");
        saved.triage_model = "new".into();
        assert!(asks_another(&before, &saved), "saving put another in its place");

        // The other way round: the gone one is picked again, and saving puts the new one back.
        let before = saved;
        let mut saved = before.clone();
        saved.apply(&AiConfigPatch { triage_model: Some("gone".into()), ..AiConfigPatch::default() });
        assert!(asks_another(&before, &saved));
        saved.triage_model = before.triage_model.clone();
        assert!(!asks_another(&before, &saved));
    }

    #[tokio::test]
    async fn triage_batch_guard_recovers_active_flag_and_sends_aborted_on_panic() {
        let (push_tx, mut push_rx) = mpsc::channel(4);
        let active_flag = Arc::new(AtomicBool::new(true));
        let flag_clone = active_flag.clone();
        let pairs = vec![("acct1".to_owned(), "conv1".to_owned())];
        let pairs_clone = pairs.clone();

        let handle = tokio::spawn(async move {
            let _guard = TriageBatchGuard::new(
                flag_clone,
                push_tx,
                7,
                AiProviderId::Gemini,
                "interactive",
                1234,
                pairs_clone,
            );
            panic!("simulated LLM batch panic");
        });
        assert!(handle.await.is_err(), "task should panic");
        assert!(
            !active_flag.load(Ordering::Acquire),
            "RAII guard must clear active_flag on panic"
        );
        match push_rx.recv().await.expect("TriageAborted sent") {
            Push::TriageAborted {
                epoch,
                provider,
                lane,
                reserved_tokens,
                pairs: got_pairs,
                reason,
            } => {
                assert_eq!(epoch, 7);
                assert_eq!(provider, AiProviderId::Gemini);
                assert_eq!(lane, "interactive");
                assert_eq!(reserved_tokens, 1234);
                assert_eq!(got_pairs, pairs);
                assert_eq!(reason, "aborted");
            }
            _ => panic!("expected Push::TriageAborted"),
        }
    }

    #[tokio::test]
    async fn triage_batch_guard_does_not_send_aborted_when_settled() {
        let (push_tx, mut push_rx) = mpsc::channel(4);
        let active_flag = Arc::new(AtomicBool::new(true));
        {
            let mut guard = TriageBatchGuard::new(
                active_flag.clone(),
                push_tx,
                1,
                AiProviderId::OpenAi,
                "background",
                500,
                vec![("acct1".to_owned(), "conv1".to_owned())],
            );
            guard.mark_settled();
        }
        assert!(!active_flag.load(Ordering::Acquire));
        assert!(push_rx.try_recv().is_err());
    }
}
