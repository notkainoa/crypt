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
/// an eye on it, and the new rules can be wrong about the one that matters. What couldn't be read has no place
/// to keep: it was put there because nobody knew what it says.
fn keeps_its_place(old: &TriageRecord, new: &TriageRecord) -> bool {
    if old.why.as_deref() == Some(heuristic::UNREAD) {
        return false;
    }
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

/// How long what a phone was told of Ollama counts for what it changes next.
const LOOK_LASTS: Duration = Duration::from_secs(60);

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
    /// Whether Ollama answered at this port when a phone last asked for the settings.
    ollama: Option<(Instant, u16, bool)>,
    pub(super) backoff_until: Option<Instant>,
    /// Batches in a row that got no answer in time.
    pub(super) timeouts: u32,
    /// Too many of them: until then mail is sorted without the AI.
    pub(super) rest_until: Option<Instant>,
    pub(super) next_tick: Option<Instant>,
    pub(super) next_hold_release: Option<Instant>,
    pub(super) last_progress: Option<Instant>,
    /// What was counted last, and what for.
    counted: Option<Counted>,
    /// A count was told that something has changed since: counted once more when it's quiet.
    count_due: bool,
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
    /// The last batch that was sent before the person chose no AI: what it answers isn't used.
    thrown_away: u64,
}

/// Which conversations with new mail are sorted now: every one whose summary is of an older mail
/// (`outdated`), or it would stand there as if it were of the new one. Of the others so many: a first sync
/// brings thousands, and those are caught up on.
fn due_again<'a>(keys: impl Iterator<Item = &'a Key>, outdated: impl Fn(&Key) -> bool) -> Vec<&'a Key> {
    const OTHERS: usize = 50;
    let mut others = 0;
    keys.filter(|k| {
        let must = outdated(k);
        others += usize::from(!must);
        must || others <= OTHERS
    })
    .collect()
}

/// Whether a conversation was sorted from a mail that is still there, and has a newer one now. (One moved by
/// another program comes in under a new number, often once the old one is gone: that alone is no new mail.)
fn outdated(store: &Store, k: &Key) -> bool {
    let Ok(Some((sorted, _))) = store.triage_record(&k.account, &k.id) else { return false };
    let Some(from) = sorted.decided_from_entry else { return true };
    let date = |id: &str| store.entry_date(&k.account, id).ok().flatten();
    let newest = store.triage_input_entry(&k.account, &k.id).ok().flatten();
    date(&from).is_some_and(|was| newest.and_then(|n| date(&n)).is_some_and(|is| is > was))
}

/// The messages a page brings that weren't here before: not those it only marks, moves or tells of once more.
pub(super) fn not_here_yet(store: &Store, a: &str, changes: &[inbox_source::Change]) -> inbox_store::Result<Vec<String>> {
    let mut new = vec![];
    for change in changes {
        if let inbox_source::Change::Entry(e) = change
            && store.conversation_for(a, &e.key)?.is_none()
        {
            new.push(e.key.clone());
        }
    }
    Ok(new)
}

/// How much mail is sorted, as counted at `at`. With a large mailbox and "Everything" that takes a fifth
/// of a second in which nothing else is done, so it isn't counted for every notice.
struct Counted {
    at: Instant,
    scope: inbox_api::TriageCatchupScope,
    accounts_off: BTreeSet<String>,
    coverage: inbox_store::triage::TriageCoverage,
}
/// How fresh the count in a notice has to be.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Count {
    /// Counted now: a run has ended, or it is another question.
    Now,
    /// At most `COUNT_INTERVAL` old.
    Recent,
    /// Whatever was counted last: a count follows in any case.
    Last,
}
const COUNT_INTERVAL: Duration = Duration::from_secs(5);

impl TriageRunner {
    /// The last count, where it still will do. Never one of another scope or other accounts.
    fn count_kept(&self, how: Count, cfg: &StoredAiConfig, now: Instant) -> Option<inbox_store::triage::TriageCoverage> {
        self.counted
            .as_ref()
            .filter(|c| c.scope == cfg.catchup_scope && c.accounts_off == cfg.disabled_accounts)
            .filter(|c| match how {
                Count::Now => false,
                Count::Recent => now.saturating_duration_since(c.at) < COUNT_INTERVAL,
                Count::Last => true,
            })
            .map(|c| c.coverage)
    }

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
        v.auto_triage &= crate::ai::apple::may_sort(c.provider);
        Ok(v)
    }

    /// A phone asks for them. Whether Ollama is there is looked at first, beside everything else, and so
    /// is Apple Intelligence, which can be switched on or off at any moment. (That loads no model.)
    pub(super) fn aplos_phone_asks(&mut self, id: u64) -> Result<()> {
        let c = self.store.ai_config()?;
        if !c.off && c.provider == AiProviderId::Ollama
            && let Some(port) = provider::port_here(c.custom_base_url.as_deref())
        {
            self.jobs.spawn(async move { Done::OllamaLooked { id, port, here: caught_or("Ollama", provider::answers_here(port), || false).await } });
            return Ok(());
        }
        if !c.off && c.provider == AiProviderId::AppleIntelligence {
            self.jobs.spawn(async move { Done::AppleState { id, state: caught_or("Apple Intelligence", crate::ai::apple::state(), || inbox_api::AppleAiState::HelperFailed).await } });
            return Ok(());
        }
        self.reply(id, Ok(Answer::AiConfig(self.aplos_config_for_a_phone()?)));
        Ok(())
    }

    pub(super) fn aplos_ollama_looked(&mut self, id: u64, port: u16, here: bool) {
        self.triage.ollama = Some((Instant::now(), port, here));
        self.reply(id, self.aplos_config_for_a_phone().map(Answer::AiConfig));
    }

    /// The same with what a paired phone needs beside it, and without what it doesn't show.
    pub(super) fn aplos_config_for_a_phone(&self) -> Result<AiConfigView> {
        let (c, mut v) = (self.store.ai_config()?, self.aplos_config_view()?);
        let ready = self.aplos_ready(&c, v.key_source);
        v.ready = Some(ready);
        v.writes = Some(match c.provider {
            AiProviderId::OpenCode => !c.off && self.open_writes(),
            AiProviderId::AppleIntelligence => !c.off && self.triage.apple_ready == Some(true),
            _ => ready,
        });
        v.answers = (!c.off && !crate::ai::apple::may_answer(c.provider)).then_some(false);
        v.phone_may_change = true;
        if !c.off {
            v.reader = Some(v.reads());
        }
        // (Nothing is sent for sorting by one that may not sort, and `ready` says that it can't.)
        if !c.off && crate::ai::apple::may_sort(c.provider) {
            v.what_is_sent = Some(v.sorting_sends(self.open_reads_arrivals_only(&c), if cfg!(target_os = "macos") { "your Mac" } else { "your computer" }));
        }
        Ok(v.for_another_device())
    }

    /// Whether the chosen provider can sort now, by what is here: nothing is sent to find out, nor
    /// started. Ollama is as a phone last saw it, a moment ago; not looked at, or on another computer, it
    /// is taken to be there.
    fn aplos_ready(&self, c: &inbox_store::triage::StoredAiConfig, key: KeySource) -> bool {
        match c.provider {
            _ if c.off => false,
            AiProviderId::OpenCode => self.open_sorts(),
            AiProviderId::Ollama => {
                let port = provider::port_here(c.custom_base_url.as_deref());
                self.triage.ollama.is_none_or(|(at, looked_at, here)| here || Some(looked_at) != port || at.elapsed() >= LOOK_LASTS)
            }
            AiProviderId::AppleIntelligence => crate::ai::apple::may_sort(c.provider) && self.triage.apple_ready == Some(true),
            p => key != KeySource::None && self.triage.auth_paused != Some(p),
        }
    }

    /// Whether a paired phone may make this change now (`AiConfigPatch::a_phone_may_send` has seen to
    /// what it may change at all): an account that is here, and turned on only while the AI can sort and
    /// is the one the phone named. By how it stands now, not by what the phone read.
    pub(super) fn aplos_phone_may(&self, patch: &AiConfigPatch) -> Result<()> {
        if let Some((account, _)) = &patch.set_account_enabled
            && !self.store.has_account(account)?
        {
            return Err(Fault::Invalid);
        }
        if !patch.turns_on() {
            return Ok(());
        }
        let refused = |reason| Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::InvalidRequest, reason)));
        let now = self.aplos_config_for_a_phone()?;
        // An account is let in for what the AI does: one that may not sort still writes.
        let only_an_account = patch.auto_triage != Some(true) && !crate::ai::apple::may_sort(now.provider);
        if now.ready != Some(true) && !(only_an_account && now.writes == Some(true)) {
            return refused("aiNotReady");
        }
        if patch.shown_company.as_deref() != Some(now.reads().shown()) {
            return refused("companyChanged");
        }
        Ok(())
    }

    pub(super) fn finish_apple_state(&mut self, id: u64, state: inbox_api::AppleAiState) {
        self.apple_seen(state == inbox_api::AppleAiState::Ready);
        let view = self.aplos_config_for_a_phone();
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
        if patch.provider.is_some_and(|p| !crate::ai::apple::may_choose(p)) {
            return Err(Fault::Invalid);
        }
        let current = self.store.ai_config()?;
        // Choosing another provider sends it nothing by itself: sorting new mail is its own switch,
        // which counts for the one it was turned on for (see `open_sends_nothing_yet` too).
        if patch.provider.is_some_and(|p| p != current.provider) && patch.auto_triage.is_none() {
            patch.auto_triage = Some(false);
        }
        let mut preview = current.clone();
        preview.apply(&patch);
        // Nor does one that may not sort: its mail stays with the rules.
        if preview.auto_triage && !crate::ai::apple::may_sort(preview.provider) {
            patch.auto_triage = Some(false);
            preview.auto_triage = false;
        }
        // Validate the effective (next_provider, effective_custom_base_url) after applying patch
        // so carried-over URLs are validated too.
        if let Some(u) = preview.custom_base_url.as_deref()
            && provider::resolve_base_url(preview.provider, Some(u)).is_err()
        {
            return Err(Fault::Invalid);
        }
        // No AI is none at all: OpenCode, which can be connected beside another one or is being
        // connected right now, goes too, and what was asked a moment ago isn't waited for.
        if preview.off && (patch.off == Some(true) || !current.off) {
            self.open_ends_with_no_ai()?;
            self.throw_away_what_was_asked();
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
        if saved.auto_triage && saved.provider == AiProviderId::OpenCode {
            // Whoever asks: what an OpenCode model that only sorts gets is new mail, and new is what
            // comes from the moment it begins, or gets more to read (turned on, one more account, or in
            // place of a model that writes, which had what was here from the catch-up).
            let one_more = patch.set_account_enabled.as_ref().is_some_and(|(_, on)| *on);
            if patch.from_now || auto_triage_starts || one_more || self.open_only_sorts_now(&current.triage_model, &saved.triage_model) {
                self.open_from_now();
            }
        }
        if saved.provider != current.provider || saved.off != current.off {
            // Sorting again with another AI, or none, is no second press of the same.
            self.triage.retriage_cooldown_until = None;
        }
        // Another provider or address from now on: no question goes on at the one before.
        self.stop_chats_at(|provider, base| {
            provider != saved.provider || provider != AiProviderId::OpenCode && provider::resolve_base_url(provider, saved.custom_base_url.as_deref()).ok().as_deref() != Some(base)
        });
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
        self.tell_triage(Count::Now, None);
        // And to those who don't hear of the sorting itself: another device that shows these settings.
        self.notice(Notice::Changed { revision: self.revision, accounts: vec![], threads: vec![], directory: true, list: false, reader: false, whole_account: false });
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// The person chose no AI while one was being asked. Its answers aren't used when they come, and
    /// nothing more is asked for them: the mail is sorted by the rules here, a chat ends where it is,
    /// and a draft doesn't come (`finish_ai_draft`).
    fn throw_away_what_was_asked(&mut self) {
        self.triage.thrown_away = self.triage.batch_epoch;
        self.triage.asked_before = self.triage.batch_epoch;
        self.triage.failures.clear();
        if let Some(cancel) = &self.triage.cancel {
            cancel.cancel();
        }
        self.stop_chats();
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
        // Its first key: a switch left on without one mustn't start it by itself.
        let first = cfg.provider == provider && cfg.auto_triage && secrets::effective_key_source(&cfg, provider) == KeySource::None;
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
        self.stop_chats_at(|asked, _| asked == provider);
        if self.triage.auth_paused == Some(provider) {
            self.triage.auth_paused = None;
        }
        self.triage_from_anew();
        if cfg.provider == provider {
            // (What follows makes all of it due.)
            self.aplos_asks_another(false);
        }
        if first {
            self.store.patch_ai_config(&AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() }, submission::now())?;
        } else if cfg.auto_triage && cfg.provider == provider {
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
        self.stop_chats_at(|asked, _| asked == provider);
        if self.triage.auth_paused == Some(provider) {
            self.triage.auth_paused = None;
        }
        if cfg.provider == provider {
            self.triage_from_anew();
            // Sorting is off with it, also where one from the environment takes its place: the person sees
            // that one now, and turns it on again if it is meant.
            if cfg.auto_triage {
                self.store.patch_ai_config(&AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() }, submission::now())?;
            }
            self.aplos_asks_another(false);
            self.emit_triage_progress(true, None);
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
        // Nobody is asked anything under "No AI", nor told a key.
        if self.no_ai() {
            let models = if provider == AiProviderId::OpenCode { Vec::new() } else { provider.default_models() };
            self.reply(id, Ok(Answer::AiModels(AiModelsList { provider, models, source: AiModelsSource::Defaults, fetched_ms: None, error: None })));
            return Ok(());
        }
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

    /// Why the provider can't sort mail again that is here already. The mail stays as it is sorted.
    fn cannot_sort_again(&mut self, cfg: &inbox_store::triage::StoredAiConfig) -> Option<&'static str> {
        if cfg.off || crate::ai::apple::may_sort(cfg.provider) { self.open_cannot_sort_again(cfg) } else { Some("appleDoesNotSort") }
    }

    /// Apple Intelligence can be asked again.
    fn apple_is_back(&mut self) {
        self.stop_waiting_for_apple();
        self.triage_kick();
        self.emit_triage_progress(true, None);
    }

    /// Mail that waited for Apple Intelligence when the app was closed is due at once: updating macOS or
    /// switching it on may be why. And an older build, which knows it as Ollama, may have turned sorting
    /// on for it: that goes off, or it would start by itself on the day it may sort.
    pub(super) fn ask_apple_after_start(&mut self) {
        let Some(c) = self.store.ai_config().ok().filter(|c| c.provider == AiProviderId::AppleIntelligence) else { return };
        crate::log::ok_or_note("make waiting triage due", self.store.make_triage_due(submission::now()));
        if !crate::ai::apple::may_choose(c.provider) {
            // Chosen in a version that offered it: no AI, until the person chooses one.
            let none = AiConfigPatch { provider: Some(AiProviderId::default()), off: Some(true), auto_triage: Some(false), ..AiConfigPatch::default() };
            crate::log::ok_or_note("no AI in place of Apple Intelligence", self.store.patch_ai_config(&none, submission::now()));
        } else if c.auto_triage && !crate::ai::apple::may_sort(c.provider) {
            let off = AiConfigPatch { auto_triage: Some(false), ..AiConfigPatch::default() };
            crate::log::ok_or_note("sorting off for Apple Intelligence", self.store.patch_ai_config(&off, submission::now()));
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
    pub(super) fn stock_words_allowed(&self) -> bool {
        self.demo
            || (self.store.has_only_synthetic_accounts().unwrap_or(false)
                && !secrets::demo_live_ai_allowed())
    }

    /// The person chose no AI at all: nothing is asked of one. (Also where that can't be read.)
    pub(super) fn no_ai(&self) -> bool {
        !self.store.ai_config().is_ok_and(|c| !c.off)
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
        if self.path == NetworkPath::Offline && !cfg.provider.answers_here() {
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
        if let Ok(Some(triage)) = self.store.thread_triage_to_send(&key.account, &key.id) {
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
        // The person chose no AI while it was being written.
        let unwanted = provider.is_some() && self.store.ai_config().is_ok_and(|c| c.off);
        self.reply(id, Ok(Answer::AiDraft(if unwanted { AiDraft::none("notConfigured") } else { draft })));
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

    /// `scopes`: with the counts of all four scopes, which take longest and the window never asks for.
    pub(super) fn aplos_status(&mut self, scopes: bool) -> Result<Answer> {
        let now = submission::now();
        let (_pending, done) = self.store.triage_counts()?;
        let c = self.store.ai_config()?;
        let (cov, scope_counts) = if scopes {
            let counts = self.store.triage_scope_counts(&c.disabled_accounts, now)?;
            let cov = self.store.triage_coverage_from(&counts, &c.disabled_accounts, c.catchup_scope, now)?;
            self.keep_count(&c, cov);
            (cov, counts)
        } else {
            (self.coverage(&c, if self.triage.count_due { Count::Now } else { Count::Recent }), Default::default())
        };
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

    /// How much mail is sorted, counted anew where `how` asks for it.
    fn coverage(&mut self, cfg: &StoredAiConfig, how: Count) -> inbox_store::triage::TriageCoverage {
        if let Some(mut kept) = self.triage.count_kept(how, cfg, Instant::now()) {
            kept.pending = self.store.triage_counts().map_or(kept.pending, |(queued, _)| queued);
            return kept;
        }
        let counted = self.store.triage_coverage_for(&cfg.disabled_accounts, cfg.catchup_scope, submission::now()).unwrap_or_default();
        self.keep_count(cfg, counted);
        counted
    }

    fn keep_count(&mut self, cfg: &StoredAiConfig, coverage: inbox_store::triage::TriageCoverage) {
        self.triage.counted = Some(Counted { at: Instant::now(), scope: cfg.catchup_scope, accounts_off: cfg.disabled_accounts.clone(), coverage });
        self.triage.count_due = false;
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
        self.triage.apple_passed = 0;
        self.stop_waiting_for_apple();
    }

    /// Set while Apple Intelligence is in use and isn't to be asked yet.
    fn apple_away(&self, cfg: &inbox_store::triage::StoredAiConfig) -> Option<(Instant, &'static str)> {
        self.triage.apple_away.filter(|(until, _)| cfg.provider == AiProviderId::AppleIntelligence && !cfg.off && Instant::now() < *until)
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
            self.tell_triage(Count::Now, None);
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
        if let Some(why) = self.cannot_sort_again(&cfg) {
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
            let summary = if cfg.off {
                "AI is off".to_owned()
            } else {
                format!("All {} threads triaged", cov.triaged)
            };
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
        self.tell_triage(Count::Now, None);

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
            if force && let Some(why) = self.cannot_sort_again(&cfg) {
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
        self.unread_mail_is_due_again();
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
            match heuristic::sorted(&self.store, &account, &conversation, now) {
                Ok(Some((snap, outcome))) => {
                    let mut record = outcome.record;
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

    /// Mail that couldn't be read is tried once by each new version, which may read it. The program's own file
    /// tells one from another: each update replaces it.
    fn unread_mail_is_due_again(&self) {
        let file = std::env::current_exe().and_then(std::fs::metadata);
        let Ok(program) = file.and_then(|m| Ok(format!("{} {:?}", m.len(), m.modified()?))) else { return };
        let kept = self.dir.join("unread-tried-by");
        if std::fs::read_to_string(&kept).is_ok_and(|by| by == program) {
            return;
        }
        if crate::log::ok_or_note("find mail that couldn't be read", self.store.sort_again_what(heuristic::UNREAD)).is_some() {
            crate::log::ok_or_note("note which version tried it", std::fs::write(&kept, program));
        }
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

    /// The next tick: as the earliest that was put off is due, or as an event ends whose invitation
    /// waits, whichever is first. (That one belongs to no run, and holds up the end of none.)
    fn triage_again(&mut self, due_ms: Option<i64>, now: i64) {
        let end = self.store.next_invite_end(now).ok().flatten();
        if let Some(at) = due_ms.into_iter().chain(end).min() {
            self.triage.next_tick = Some(Instant::now() + Duration::from_millis((at - now).clamp(50, 3_600_000) as u64));
        }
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
        for k in due_again(keys.iter().filter(|k| k.account == account), |k| outdated(&self.store, k)) {
            // Feature 3: Auto-clear `Waiting on` immediately when the other party replies (!from_me).
            if heuristic::newest_message_is_external(&self.store, &k.account, &k.id, &own) {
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
        if self.fetches(&key.account) {
            self.read_invitation(key, message);
        }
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
        match heuristic::sorted(&self.store, account, conversation, now) {
            Ok(Some((snap, outcome))) => {
                let mut record = outcome.record;
                // The mail it answers is the same: the words its row reads by don't change under the eyes.
                if keep_words && (snap.replied || before.decided_from_entry == record.decided_from_entry) && before.short_summary.is_some() {
                    record.short_summary = before.short_summary;
                    record.old_words = before.old_words;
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
            if needs && self.store.mail_is_here(account, c).unwrap_or(false) {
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
        self.invitations_ended();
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
            let due = self.store.next_triage_due_ms().ok().flatten();
            if due.is_none() && self.triage.in_flight_mode.is_some() {
                self.finish_triage_run(None, None);
            }
            self.triage_again(due, now);
            // Quiet again: the last notice may have told an older count.
            if self.triage.count_due {
                self.tell_triage(Count::Recent, None);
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
            // What the person asked for by name. Priority says nothing here: rows merely on screen
            // are queued at 0 too, and they are background work.
            let is_manual = q.reason == "forced" || q.reason == "catchup";
            let asked = is_manual || q.reason == "asked";
            // Deleted mail is read only when it is asked for, also where a draft keeps the conversation.
            if !asked && !self.store.mail_is_here(&q.account, &q.conversation).unwrap_or(false) {
                to_dequeue.push(pair);
                continue;
            }
            let (snap, outcome) = match heuristic::sorted(&self.store, &q.account, &q.conversation, now) {
                Ok(Some(sorted)) => sorted,
                Ok(None) => {
                    to_dequeue.push(pair);
                    continue;
                }
                Err(e) => {
                    crate::log::note("triage snapshot failed", e);
                    continue;
                }
            };

            let poisoned = self
                .triage
                .failures
                .get(&pair)
                .is_some_and(|(n, until)| *n >= MAX_THREAD_FAILURES && now < *until);
            let demo_background_skip = secrets::is_demo_env()
                && !secrets::demo_live_ai_allowed()
                && q.priority > 0;
            let forced_explicit = q.priority == 0 && q.reason == "forced";
            let needs_one = (cfg.auto_triage || asked)
                && crate::ai::apple::may_sort(cfg.provider)
                && (outcome.needs_llm || forced_explicit)
                && !outcome.record.prompt_injection_suspected
                && !snap.pre.unread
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
                    // (A count follows when its answer is here.)
                    self.tell_triage(Count::Last, None);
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
                    self.tell_triage(Count::Now, Some("budget"));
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
            } else {
                let due = self.store.next_triage_due_ms().ok().flatten();
                if due.is_none() && (dequeued_count > 0 || self.triage.in_flight_mode.is_some()) {
                    // V6: always emit terminal TriageProgress when queue drains — even if all results
                    // were Unchanged!
                    self.finish_triage_run(None, None);
                }
                self.triage_again(due, now2);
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
        let thrown_away = epoch <= self.triage.thrown_away;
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

        let never = result.away == Some(triage_prompt::NEVER);
        let away = result.away.filter(|_| !old && !never).map(|why| {
            let wait = if why == triage_prompt::NOT_READY { APPLE_NOT_READY_WAIT } else { APPLE_BUSY_WAIT }.mul_f64(quicker(self.fixture));
            self.triage.apple_away = Some((Instant::now() + wait, why));
            if why == triage_prompt::NOT_READY {
                self.triage.apple_ready = Some(false);
            }
            now + wait.as_millis() as i64 + 50
        });
        if away.is_none() && !old && provider == AiProviderId::AppleIntelligence {
            // It was asked and it answered, if only to say no. Or this Mac can't have it, and nothing waits.
            self.stop_waiting_for_apple();
            self.triage.apple_ready = Some(!never);
        }

        let mut updated_keys = Vec::new();
        let mut to_dequeue = Vec::new();
        let mut stale_requeue = Vec::new();

        for item in result.items {
            let pair = (item.account.clone(), item.conversation.clone());
            self.triage.processing.remove(&pair);

            if thrown_away || old && item.record.model.is_none() && !item.record.prompt_injection_suspected {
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
            self.tell_triage(Count::Now, None);
        } else {
            self.emit_triage_progress(true, None);
            // (Cut off as the app quits, nothing follows. Cut off by "No AI", the rules here sort it now.)
            if (reason != "cancelled" || epoch <= self.triage.thrown_away) && self.triage.auth_paused.is_none() {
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
        let cov = self.coverage(&cfg, Count::Now);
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
        } else if cfg.off {
            "AI is off".to_owned()
        } else {
            format!("All {} threads triaged", cov.triaged)
        };
        self.triage.last_run_summary = Some(summary);
        self.triage.in_flight_mode = None;
        self.triage.in_flight_done = 0;
        self.triage.in_flight_total = 0;
        self.tell_counted(&cfg, cov, pause_reason);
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
            let Ok(Some((snap, outcome))) = heuristic::sorted(&self.store, account, conversation, now) else { continue };
            let mut record = outcome.record;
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

    /// `force`: at once, also right after another notice.
    pub(super) fn emit_triage_progress(&mut self, force: bool, reason: Option<&'static str>) {
        if force || self.triage.last_progress.is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL) {
            self.tell_triage(Count::Recent, reason);
        }
    }

    fn tell_triage(&mut self, how: Count, reason: Option<&'static str>) {
        let cfg = self.store.ai_config().unwrap_or_default();
        let kept = self.triage.count_kept(how, &cfg, Instant::now()).is_some();
        let cov = self.coverage(&cfg, how);
        self.triage.count_due = kept;
        // Told once more with a count of its own, when nothing more comes.
        if kept && self.triage.in_flight == 0 {
            let due = Instant::now() + COUNT_INTERVAL;
            self.triage.next_tick = Some(self.triage.next_tick.map_or(due, |t| t.min(due)));
        }
        self.tell_counted(&cfg, cov, reason);
    }

    fn tell_counted(&mut self, cfg: &StoredAiConfig, cov: inbox_store::triage::TriageCoverage, reason: Option<&'static str>) {
        self.triage.last_progress = Some(Instant::now());
        let now = submission::now();
        let (_pending, done) = self.store.triage_counts().unwrap_or((0, 0));
        let rev = self.store.triage_rev().unwrap_or(0);
        let used = self.store.ai_tokens_today(now).unwrap_or(0);
        let pause_reason = reason.or_else(|| self.current_triage_pause_reason(cfg, used));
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
            settings: settings_number(cfg),
        }));
    }
}

/// A number for these settings, another one for others (`TriageProgress::settings`). Other devices hear it
/// too, so nothing of what the person wrote about themselves is in it, nor of a key.
fn settings_number(cfg: &StoredAiConfig) -> u64 {
    use std::hash::{Hash, Hasher};
    let told = StoredAiConfig { personal_context: String::new(), keys: BTreeMap::new(), ..cfg.clone() };
    let mut number = std::hash::DefaultHasher::new();
    serde_json::to_string(&told).unwrap_or_default().hash(&mut number);
    number.finish().max(1)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Gmail brings up to 256 emails in one round.
    #[test]
    fn every_conversation_with_an_old_summary_is_sorted_again_when_mail_comes() {
        let keys: Vec<Key> = (0..200).map(|n| Key::new("a", format!("c{n}"))).collect();
        let due = due_again(keys.iter(), |k| k.id.ends_with(['0', '1', '2', '3', '4']));
        let known = due.iter().filter(|k| k.id.ends_with(['0', '1', '2', '3', '4'])).count();
        assert_eq!((known, due.len() - known), (100, 50));
    }

    /// Only an email that wasn't here before is new mail: not one that is marked read, told of once more, or moved
    /// by another program, which gives it a new number.
    #[test]
    fn a_mark_or_a_move_sorts_nothing_again() {
        use inbox_source as s;
        let dir = std::env::temp_dir().join(format!("inbox-new-mail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut st = Store::create(&dir, None, true).unwrap();
            st.init_credentials().unwrap();
            st.init_google().unwrap();
            st.init_outbox().unwrap();
            st.init_submissions().unwrap();
            st.init_attachments().unwrap();
            st.init_search().unwrap();
            st.enable_projection(0).unwrap();
            let place = |name: &str, role| s::Collection { key: name.into(), name: name.into(), role };
            st.register(&s::Discovery {
                account: "a".into(),
                name: "a".into(),
                source_kind: "imap".into(),
                identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@a.example".into()) },
                mark_hue: 0.5,
                filing: s::Filing::Folders,
                capabilities: vec![],
                stream: "main".into(),
                collections: vec![place("inbox", s::Role::Inbox), place("archive", s::Role::Archive)],
                label_colors: vec![],
            })
            .unwrap();
            let now = submission::now();
            let mail = |c: &str, id: &str, ago: i64, folder: &str| {
                [
                    s::Change::Conversation(s::Conversation { key: c.into(), title: c.into(), last_ms: now - ago, category: "People".into(), team: false }),
                    s::Change::Entry(s::Entry { size_estimate: None, key: id.into(), conversation: c.into(), author: s::Actor { name: "Robin Hale".into(), endpoint: Some("robin@harbor.example".into()) }, to: vec![], cc: vec![], date_ms: now - ago, preview: "Hello".into(), unread: true, starred: false, collections: vec![folder.into()], parts: vec![], quoted: None, invite: None }),
                ]
            };
            let page = |changes| s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) };
            let before = ["read", "again", "moved", "gone", "answered"].into_iter().flat_map(|c| mail(c, &format!("{c}-1"), 9_000, "inbox")).collect();
            st.ingest("a", "main", page(before)).unwrap();
            for c in ["read", "again", "moved", "gone", "answered"] {
                let sorted = TriageRecord { account: "a".into(), conversation: c.into(), state: TriageState::Ready, decided_from_entry: Some(format!("{c}-1")), ..TriageRecord::default() };
                st.put_thread_triage(&sorted, None, now).unwrap();
            }
            let mut changes = vec![s::Change::Flags { entry: "read-1".into(), unread: false, starred: false }, s::Change::RemoveEntry("gone-1".into())];
            changes.extend([mail("again", "again-1", 9_000, "inbox"), mail("moved", "moved-2", 9_000, "archive"), mail("gone", "gone-2", 9_000, "archive"), mail("answered", "answered-2", 5, "inbox"), mail("first", "first-1", 5, "inbox")].into_iter().flatten());
            assert_eq!(not_here_yet(&st, "a", &changes).unwrap(), ["moved-2", "gone-2", "answered-2", "first-1"]);
            st.ingest("a", "main", page(changes)).unwrap();
            let due: Vec<_> = ["read", "again", "moved", "gone", "answered", "first"].into_iter().filter(|c| outdated(&st, &Key::new("a", *c))).collect();
            assert_eq!(due, ["answered"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Counting takes long in a large mailbox: not for every notice, and never one of another question.
    #[test]
    fn a_count_is_kept_for_a_few_seconds_and_for_its_own_question() {
        let mut t = TriageRunner::default();
        let mut cfg = StoredAiConfig::default();
        let at = Instant::now();
        assert!([Count::Now, Count::Recent, Count::Last].iter().all(|h| t.count_kept(*h, &cfg, at).is_none()));
        let coverage = inbox_store::triage::TriageCoverage { total: 40, ..Default::default() };
        t.counted = Some(Counted { at, scope: cfg.catchup_scope, accounts_off: cfg.disabled_accounts.clone(), coverage });
        let kept = |t: &TriageRunner, cfg: &StoredAiConfig, how, after| t.count_kept(how, cfg, at + Duration::from_millis(after)).map(|c| c.total);
        assert_eq!((kept(&t, &cfg, Count::Now, 0), kept(&t, &cfg, Count::Recent, 4_900), kept(&t, &cfg, Count::Recent, 5_000), kept(&t, &cfg, Count::Last, 60_000)), (None, Some(40), None, Some(40)));
        cfg.disabled_accounts.insert("other".into());
        assert_eq!(kept(&t, &cfg, Count::Last, 0), None);
        cfg.disabled_accounts.clear();
        cfg.catchup_scope = inbox_api::TriageCatchupScope::Everything;
        assert_eq!(kept(&t, &cfg, Count::Last, 0), None);
    }

    /// Once it can be read, that decides, whatever it was put among.
    #[test]
    fn a_place_nobody_could_read_is_not_kept() {
        let at = |section, why: &str| TriageRecord { bucket: inbox_api::SidebarBucket::Home, section: Some(section), why: Some(why.to_owned()), ..TriageRecord::default() };
        let receipt = TriageRecord { bucket: inbox_api::SidebarBucket::ReceiptsRecords, section: None, ..TriageRecord::default() };
        for section in [inbox_api::HomeSection::NeedsYou, inbox_api::HomeSection::Updates, inbox_api::HomeSection::NewPeople] {
            assert!(keeps_its_place(&at(section, "Asks for something"), &receipt));
            assert!(!keeps_its_place(&at(section, heuristic::UNREAD), &receipt));
        }
    }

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
