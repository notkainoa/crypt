//! Aplos: what the app holds of the engine's AI pushes, between the engine and the views: triage's
//! progress, the newest triage revision (a row cache's key part: `parts/list.rs` memo keys and
//! `virtual_rows_version`), and a running chat turn's events in order. Wave A keeps the contract;
//! the views read it (Wave B3 rows, B4 reader, B5 chat sidebar).
use inbox_api::{
    AiChatEvent, AiChatMessage, AiChatRequest, AiChatSession, AiChatStarted, AiConfigPatch, AiConfigView, AiDraft, AiModelsList, AiModelsSource, AiProviderId, AiProviderTestResult, Answer, Command, DraftTone, Fault, Key, RecentSearchItem, SearchPage, TriageCatchupScope, TriageFeedback, TriageProgress, TriageRunMode, TriageSenderRuleView, TriageStatus,
};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// Stands for the invitation's answer among the actions on their way: one answer settles them all.
pub const INVITE_ANSWER: &str = "invite-answer";

/// Safety timeout after which a requested triage run without active progress unlocks the UI.
pub const RETRIAGE_TIMEOUT: Duration = Duration::from_secs(120);

/// One Aplos request of the engine, as the app asks it (`Req::Ai`): each is one `Command`, and
/// its answer lands in `AiState` (`answered`). Views ask with `AiState::ask` and read the state.
#[derive(Clone)]
pub enum AiReq {
    Subscribe,
    ConfigGet,
    ConfigSet(AiConfigPatch),
    KeySet { provider: AiProviderId, key: zeroize::Zeroizing<String> },
    KeyClear { provider: AiProviderId },
    TestProvider { provider: AiProviderId },
    FetchModels { provider: AiProviderId, force_refresh: bool },
    Status,
    /// The same of a service from before `TriageTotals`: another Mac may still run one.
    StatusBefore,
    RunInbox { mode: TriageRunMode, scope: Option<TriageCatchupScope> },
    ListRules,
    DeleteRule { account: String, sender: String, shape: String },
    Retriage { keys: Vec<Key>, force: bool },
    Feedback(TriageFeedback),
    /// Mail the person files, by the filing's number in the app (`UndoRef::Filed`), and what undoes it.
    File(u64, inbox_api::triage::TriageFile),
    TakeBack(u64, inbox_api::triage::TriageTakeBack),
    Signal { key: Key, signal: String },
    DismissAction { key: Key, action_id: String },
    MarkExecuted { key: Key, action_id: String },
    ChatSend(AiChatRequest),
    ChatCancel { run_id: String },
    ChatSessions,
    ChatLoad { session_id: String },
    ChatDelete { session_id: String },
    DraftReply { key: Key, instruction: Option<String>, tone: Option<String> },
    ComposeFromNotes {
        thread_key: Option<Key>,
        account: Option<String>,
        notes: String,
        tone: DraftTone,
        subject: Option<String>,
        recipient: Option<String>,
    },
    UnifiedSearch { query: String, limit: usize },
    RecentSearches,
    RecordRecentSearch(RecentSearchItem),
}

impl AiReq {
    /// The engine command it is.
    pub fn command(self) -> Command {
        match self {
            AiReq::Subscribe => Command::AiSubscribe,
            AiReq::ConfigGet => Command::AiConfigGet,
            AiReq::ConfigSet(p) => Command::AiConfigSet(p),
            AiReq::KeySet { provider, key } => Command::AiKeySet { provider, key },
            AiReq::KeyClear { provider } => Command::AiKeyClear { provider },
            AiReq::TestProvider { provider } => Command::AiTestProvider { provider },
            AiReq::FetchModels { provider, force_refresh } => Command::AiFetchModels { provider, force_refresh },
            // (Without the counts of the four scopes: they take longest, and nothing here shows them.)
            AiReq::Status => Command::TriageTotals,
            AiReq::StatusBefore => Command::TriageStatus,
            AiReq::RunInbox { mode, scope } => Command::TriageRunInbox { mode, scope },
            AiReq::ListRules => Command::TriageListRules,
            AiReq::DeleteRule { account, sender, shape } => Command::TriageDeleteRule { account, sender, shape },
            AiReq::Retriage { keys, force } => Command::TriageRetriage { thread_keys: keys, force },
            AiReq::Feedback(f) => Command::TriageFeedback(f),
            AiReq::File(_, f) => Command::TriageFile(f),
            AiReq::TakeBack(_, b) => Command::TriageTakeBack(b),
            AiReq::Signal { key, signal } => Command::TriageRecordSignal { thread_key: key, signal },
            AiReq::DismissAction { key, action_id } => Command::TriageDismissAction { thread_key: key, action_id },
            AiReq::MarkExecuted { key, action_id } => Command::TriageMarkActionExecuted { thread_key: key, action_id },
            AiReq::ChatSend(r) => Command::AiChatSend(r),
            AiReq::ChatCancel { run_id } => Command::AiChatCancel { run_id },
            AiReq::ChatSessions => Command::AiChatSessions,
            AiReq::ChatLoad { session_id } => Command::AiChatLoad { session_id },
            AiReq::ChatDelete { session_id } => Command::AiChatDelete { session_id },
            AiReq::DraftReply { key, instruction, tone } => Command::AiDraftReply { thread_key: key, instruction, tone },
            AiReq::ComposeFromNotes { thread_key, account, notes, tone, subject, recipient } => {
                Command::AiComposeFromNotes { thread_key, account, notes, tone, subject, recipient }
            }
            // In the engine's words, as the search place asks it (from:me, with:).
            AiReq::UnifiedSearch { query, limit } => {
                let text = super::find::engine_text(&query);
                Command::AiUnifiedSearch { query: if text.trim().is_empty() { query } else { text }, limit }
            }
            AiReq::RecentSearches => Command::AiRecentSearches,
            AiReq::RecordRecentSearch(item) => Command::AiRecordRecentSearch(item),
        }
    }

    fn surfaces_fault_toast(&self) -> bool {
        matches!(
            self,
            AiReq::ConfigSet(_)
                | AiReq::KeySet { .. }
                | AiReq::KeyClear { .. }
                | AiReq::TestProvider { .. }
                | AiReq::RunInbox { .. }
                | AiReq::DeleteRule { .. }
                | AiReq::Retriage { .. }
                | AiReq::DraftReply { .. }
                | AiReq::ComposeFromNotes { .. }
                | AiReq::ChatSend(_)
                | AiReq::ChatDelete { .. }
                | AiReq::Feedback(_)
                | AiReq::MarkExecuted { .. }
                | AiReq::DismissAction { .. }
        )
    }
}

/// The most chat events kept unread before the oldest go (a view drains them every frame).
const CHAT_BACKLOG: usize = 4096;

#[derive(Default)]
pub struct AiState {
    /// Triage's last progress (None before any).
    pub progress: Option<TriageProgress>,
    /// The settings that was said for (`TriageProgress::settings`).
    settings_seen: Option<u64>,
    /// The newest triage revision heard (Notice::Triage or progress): bump row caches on change.
    pub triage_rev: u64,
    /// Conversations whose triage changed since a view last took them.
    pub updated: Vec<Key>,
    /// Chat events not yet taken by the sidebar: (run id, event), in order.
    chat: VecDeque<(String, AiChatEvent)>,
    /// Filings the engine has answered and the app hasn't taken yet (`App::filings_answered`).
    pub filed: VecDeque<(u64, Result<inbox_api::triage::TriageFiled, Fault>)>,
    /// Filings taken back, answered and not yet said (`App::filings_answered`): each one's number, and
    /// the conversations that stay because they moved again since.
    pub taken_back: VecDeque<(u64, Result<Vec<Key>, Fault>)>,
    /// Requests views asked, not yet handed to the engine (`take_asks`).
    asks: Vec<AiReq>,
    /// All that was handed to the engine, for tests of what a press asks.
    #[cfg(test)]
    pub sent: Vec<AiReq>,
    /// The latest answers, as the engine gave them (None before any).
    pub config: Option<AiConfigView>,
    pub status: Option<TriageStatus>,
    pub test: Option<AiProviderTestResult>,
    /// Live/cached/default models per provider.
    pub models: BTreeMap<AiProviderId, AiModelsList>,
    /// Providers currently fetching models from the engine.
    pub models_loading: BTreeSet<AiProviderId>,
    /// Sorting by itself went off with choosing another AI or connecting OpenCode, not by its switch: said
    /// until it is on again.
    pub sorting_went_off: bool,
    /// In-flight button guards.
    pub testing: Option<AiProviderId>,
    pub saving_key: bool,
    pub clearing_key: bool,
    pub saving_config: bool,
    saving_config_count: usize,
    pub retriage_in_flight: Option<TriageRunMode>,
    pub retriage_requested_at: Option<Instant>,
    pub draft_in_flight: Option<Key>,
    /// Last human-readable triage run summary shown in Settings and as a toast.
    pub last_retriage_notice: Option<String>,
    /// One-shot toast text for completed/empty/demo triage runs (drained by `App::sync_ai_state`).
    pub pending_retriage_toast: Option<String>,
    /// One-shot toast text for failed user-initiated AI requests (drained by `App::sync_ai_state`).
    pub pending_fault_toast: Option<String>,
    /// Optimistic in-flight guard for row/reader suggested action pills until `Notice::Triage` lands.
    pub in_flight_ai_actions: HashSet<(Key, String)>,
    /// Bumped whenever `in_flight_ai_actions` changes so virtualized row caches refresh immediately.
    pub actions_rev: u64,
    /// The button a question is open at, by its element's key: it stays drawn meanwhile. A menu
    /// ends the hover as it opens, and one whose button went with the hover never shows.
    pub asking: Option<String>,
    pub sessions: Option<Vec<AiChatSession>>,
    /// A loaded chat: its id and turns.
    pub messages: Option<(String, Vec<AiChatMessage>)>,
    /// The running chat turn, once started.
    pub started: Option<AiChatStarted>,
    /// The last AI-written reply, and the conversation it is for.
    pub draft: Option<(Key, AiDraft)>,
    /// Learned and user-saved sender routing rules (Settings › AI).
    pub rules: Vec<TriageSenderRuleView>,
    /// True while `TriageListRules` is in flight.
    pub rules_loading: bool,
    /// Persisted `Last searched` threads (read by the unified search sidebar).
    pub recent_searches: Vec<RecentSearchItem>,
    /// True while `AiComposeFromNotes` (`⌘J`) is in flight.
    pub compose_notes_in_flight: bool,
    /// Latest `AiComposeFromNotes` draft awaiting insertion into the active composer.
    pub compose_notes_result: Option<AiDraft>,
    /// The last unified search: its words and page.
    pub search: Option<(String, SearchPage)>,
    /// The last request that failed, and why (a view says so and clears it).
    pub fault: Option<Fault>,
    /// Bumped whenever `Answer::AiConfig` lands (drives `ai_base_url_input` sync).
    pub config_rev: u64,
    /// Bumped whenever `AiReq::KeySet` succeeds (clears & collapses key editor cleanly).
    pub key_saved_rev: u64,
    /// Bumped whenever an answer or guard state changes (a view's memo key part).
    pub rev: u64,
}

impl std::fmt::Debug for AiReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        f.write_str(match self {
            AiReq::KeySet { .. } => "AiReq::KeySet",
            AiReq::KeyClear { .. } => "AiReq::KeyClear",
            AiReq::TestProvider { .. } => "AiReq::TestProvider",
            AiReq::FetchModels { .. } => "AiReq::FetchModels",
            AiReq::RunInbox { .. } => "AiReq::RunInbox",
            AiReq::ListRules => "AiReq::ListRules",
            AiReq::DeleteRule { .. } => "AiReq::DeleteRule",
            AiReq::Retriage { .. } => "AiReq::Retriage",
            AiReq::DraftReply { .. } => "AiReq::DraftReply",
            AiReq::ComposeFromNotes { .. } => "AiReq::ComposeFromNotes",
            AiReq::RecentSearches => "AiReq::RecentSearches",
            AiReq::RecordRecentSearch(_) => "AiReq::RecordRecentSearch",
            _ => "AiReq",
        })
    }
}

impl AiState {
    /// True if a triage run has been requested or is actively running on the engine.
    pub fn is_triage_running(&self) -> bool {
        self.retriage_in_flight.is_some() || self.progress.as_ref().is_some_and(|p| p.active)
    }

    /// Whether there's an AI to ask: one that needs no key, or whose key is here. Unknown till its
    /// settings are read, and then nothing it would do is taken away.
    pub fn can_be_asked(&self) -> bool {
        self.config.as_ref().is_none_or(inbox_api::AiConfigView::can_ask)
    }

    /// Whether AI sorts new mail by itself. Off (the default), mail it hasn't sorted is only mail:
    /// nothing on it is waiting, and nothing should say it is.
    pub fn sorts_new_mail(&self) -> bool {
        self.config.as_ref().is_some_and(|c| c.auto_triage)
    }

    /// Safety valve: clears a stale `retriage_in_flight` if more than 120s have passed without
    /// active progress so the UI can never stay permanently locked.
    pub fn expire_stale_retriage(&mut self, now: Instant) -> bool {
        let active = self.progress.as_ref().is_some_and(|p| p.active);
        if !active
            && self.retriage_in_flight.is_some()
            && self
                .retriage_requested_at
                .is_some_and(|t| now.saturating_duration_since(t) >= RETRIAGE_TIMEOUT)
        {
            self.retriage_in_flight = None;
            self.retriage_requested_at = None;
            self.rev += 1;
            return true;
        }
        false
    }

    /// The settings and how the sorting stands, asked again: what was said of them may have been missed, or
    /// was another Mac's.
    pub fn read_again(&mut self) {
        self.settings_seen = None;
        self.ask(AiReq::ConfigGet);
        self.ask(AiReq::Status);
    }

    /// Triage's progress, as the engine said it (alias for `on_progress`).
    pub fn progress(&mut self, p: TriageProgress) {
        self.on_progress(p);
    }

    /// Updates `self.progress`, syncs live coverage fields into `self.status`, and unlocks
    /// `retriage_in_flight` when a run transitions to completed or paused.
    pub fn on_progress(&mut self, p: TriageProgress) {
        // The settings are other ones, perhaps by the person's phone: what this window says of who gets the
        // mail must never be older than what is done.
        if p.settings != 0 && self.settings_seen.replace(p.settings) != Some(p.settings) {
            self.ask(AiReq::ConfigGet);
        }
        self.triage_rev = self.triage_rev.max(p.triage_rev);
        let was_running = self.retriage_in_flight.is_some()
            || self.progress.as_ref().is_some_and(|prev| prev.active);

        if let Some(st) = &mut self.status {
            st.active = p.active;
            st.pending_count = p.pending;
            st.completed_count = p.done;
            st.paused = p.paused;
            st.reason = p.reason.clone();
            if p.total_count > 0 || p.triaged_count > 0 || p.untriaged_count > 0 || p.failed_count > 0 {
                st.total_count = p.total_count;
                st.triaged_count = p.triaged_count;
                st.untriaged_count = p.untriaged_count;
                st.failed_count = p.failed_count;
            }
            st.in_flight_mode = p.in_flight_mode;
            st.in_flight_done = p.in_flight_done;
            st.in_flight_total = p.in_flight_total;
            if p.last_run_summary.is_some() {
                st.last_run_summary = p.last_run_summary.clone();
            }
        }

        if p.active {
            if let Some(mode) = p.in_flight_mode {
                self.retriage_in_flight = Some(mode);
            }
            self.retriage_requested_at.get_or_insert_with(Instant::now);
        } else if p.paused {
            self.retriage_in_flight = None;
            self.retriage_requested_at = None;
        } else if p.pending == 0 && was_running {
            self.retriage_in_flight = None;
            self.retriage_requested_at = None;
            if let Some(summary) = p.last_run_summary.clone().filter(|s| !s.trim().is_empty()) {
                self.last_retriage_notice = Some(summary.clone());
                self.pending_retriage_toast = Some(summary);
            }
            self.ask(AiReq::Status);
        }

        self.progress = Some(p);
        self.expire_stale_retriage(Instant::now());
        self.rev += 1;
    }

    /// Triage changed these rows at `rev` (Notice::Triage).
    pub fn triage(&mut self, rev: u64, updated: Vec<Key>) {
        self.triage_rev = self.triage_rev.max(rev);
        let before = self.in_flight_ai_actions.len();
        if updated.is_empty() {
            self.in_flight_ai_actions.clear();
        } else {
            self.in_flight_ai_actions.retain(|(k, _)| !updated.contains(k));
        }
        if self.in_flight_ai_actions.len() != before {
            self.actions_rev += 1;
        }
        for k in updated {
            if !self.updated.contains(&k) {
                self.updated.push(k);
            }
        }
        if self.updated.len() > 512 {
            self.updated.drain(..self.updated.len() - 512);
        }
    }

    /// Marks a suggested action pill as optimistically in-flight/executed to prevent double-clicks
    /// before `Notice::Triage` round-trips. Returns `false` if already in flight.
    pub fn mark_action_in_flight(&mut self, key: Key, action_id: String) -> bool {
        let inserted = self.in_flight_ai_actions.insert((key, action_id));
        if inserted {
            self.actions_rev += 1;
            self.rev += 1;
        }
        inserted
    }

    /// It didn't happen, so it's offered again.
    pub fn action_failed(&mut self, key: &Key, action_id: &str) {
        if self.in_flight_ai_actions.remove(&(key.clone(), action_id.to_owned())) {
            self.actions_rev += 1;
            self.rev += 1;
        }
    }

    /// True if `(key, action_id)` was already clicked and is awaiting `Notice::Triage`.
    pub fn is_action_in_flight(&self, key: &Key, action_id: &str) -> bool {
        self.in_flight_ai_actions.iter().any(|(k, id)| k == key && id == action_id)
    }

    /// Rows whose triage changed since last asked.
    pub fn take_updated(&mut self) -> Vec<Key> {
        std::mem::take(&mut self.updated)
    }

    /// One event of a chat turn.
    pub fn chat_event(&mut self, run_id: String, event: AiChatEvent) {
        if self.chat.len() >= CHAT_BACKLOG {
            self.chat.pop_front();
        }
        self.chat.push_back((run_id, event));
    }

    /// Every chat event heard since last asked, in order.
    pub fn take_chat_events(&mut self) -> Vec<(String, AiChatEvent)> {
        self.chat.drain(..).collect()
    }

    /// Ask the engine (sent with the app's next requests), coalescing duplicate in-flight mutations.
    pub fn ask(&mut self, r: AiReq) {
        self.expire_stale_retriage(Instant::now());
        match &r {
            AiReq::FetchModels { provider, force_refresh } => {
                if self.models_loading.contains(provider) {
                    if *force_refresh {
                        for queued in &mut self.asks {
                            if let AiReq::FetchModels { provider: p, force_refresh: fr } = queued
                                && p == provider
                            {
                                *fr = true;
                            }
                        }
                    }
                    return;
                }
                self.models_loading.insert(*provider);
                self.rev += 1;
            }
            AiReq::TestProvider { provider } => {
                if self.testing.is_some() {
                    return;
                }
                self.testing = Some(*provider);
                self.test = None;
                self.fault = None;
                self.rev += 1;
            }
            AiReq::KeySet { .. } => {
                if self.saving_key {
                    return;
                }
                self.saving_key = true;
                self.test = None;
                self.fault = None;
                self.rev += 1;
            }
            AiReq::KeyClear { .. } => {
                if self.clearing_key {
                    return;
                }
                self.clearing_key = true;
                self.test = None;
                self.fault = None;
                self.rev += 1;
            }
            AiReq::ConfigSet(_) => {
                self.saving_config_count += 1;
                self.saving_config = true;
                self.test = None;
                self.fault = None;
                self.rev += 1;
            }
            AiReq::RunInbox { mode, .. } => {
                if self.is_triage_running() {
                    return;
                }
                self.retriage_in_flight = Some(*mode);
                self.retriage_requested_at = Some(Instant::now());
                self.fault = None;
                self.rev += 1;
            }
            AiReq::ListRules => {
                if self.rules_loading || self.asks.iter().any(|q| matches!(q, AiReq::ListRules)) {
                    return;
                }
                self.rules_loading = true;
                self.rev += 1;
            }
            AiReq::Retriage { force, .. } => {
                if self.is_triage_running() {
                    return;
                }
                self.retriage_in_flight = Some(if *force {
                    TriageRunMode::RetriageAll
                } else {
                    TriageRunMode::CatchUp
                });
                self.retriage_requested_at = Some(Instant::now());
                self.fault = None;
                self.rev += 1;
            }
            AiReq::DraftReply { key, .. } => {
                if self.draft_in_flight.as_ref() == Some(key) {
                    return;
                }
                self.draft_in_flight = Some(key.clone());
                self.fault = None;
                self.rev += 1;
            }
            AiReq::ComposeFromNotes { .. } => {
                if self.compose_notes_in_flight {
                    return;
                }
                self.compose_notes_in_flight = true;
                self.fault = None;
                self.rev += 1;
            }
            AiReq::Status => {
                if self.asks.iter().any(|q| matches!(q, AiReq::Status)) {
                    return;
                }
            }
            AiReq::ConfigGet => {
                if self.asks.iter().any(|q| matches!(q, AiReq::ConfigGet)) {
                    return;
                }
            }
            AiReq::ChatSessions => {
                if self.asks.iter().any(|q| matches!(q, AiReq::ChatSessions)) {
                    return;
                }
            }
            AiReq::RecentSearches => {
                if self.asks.iter().any(|q| matches!(q, AiReq::RecentSearches)) {
                    return;
                }
            }
            _ => {}
        }
        self.asks.push(r);
    }

    /// The requests to send now.
    pub fn take_asks(&mut self) -> Vec<AiReq> {
        #[cfg(test)]
        self.sent.extend(self.asks.iter().cloned());
        std::mem::take(&mut self.asks)
    }

    /// Optimistically prepends/dedupes a recently searched thread into `self.recent_searches` so
    /// the Search/Ask sidebar's `Last searched` section updates immediately.
    pub fn record_recent_search_local(&mut self, item: RecentSearchItem) {
        self.recent_searches.retain(|existing| existing.thread_key != item.thread_key);
        self.recent_searches.insert(0, item);
        self.recent_searches.truncate(12);
        self.rev += 1;
    }

    /// A request that couldn't be sent: asked again with the next ones (keys, chat sends,
    /// compose-from-notes, rule deletes, and triage runs are never auto-retried on reconnect).
    pub fn unsent(&mut self, r: AiReq) {
        match r {
            AiReq::KeySet { .. } => {
                self.saving_key = false;
                self.rev += 1;
            }
            AiReq::ChatSend(_) | AiReq::DeleteRule { .. } => {}
            AiReq::ComposeFromNotes { .. } => {
                self.compose_notes_in_flight = false;
                self.rev += 1;
            }
            AiReq::RunInbox { .. } | AiReq::Retriage { .. } => {
                self.retriage_in_flight = None;
                self.retriage_requested_at = None;
                self.rev += 1;
            }
            other => {
                self.asks.push(other);
            }
        }
    }

    /// The engine's answer to one request.
    pub fn answered(&mut self, req: AiReq, result: Result<Answer, Fault>) {
        self.rev += 1;
        // Clear per-request in-flight guards on BOTH Ok and Err.
        match &req {
            AiReq::TestProvider { provider } => {
                if self.testing == Some(*provider) {
                    self.testing = None;
                }
            }
            AiReq::KeySet { .. } => {
                self.saving_key = false;
            }
            AiReq::KeyClear { .. } => {
                self.clearing_key = false;
            }
            AiReq::ConfigSet(_) => {
                self.saving_config_count = self.saving_config_count.saturating_sub(1);
                self.saving_config = self.saving_config_count > 0;
            }
            AiReq::DraftReply { key, .. } => {
                if self.draft_in_flight.as_ref() == Some(key) {
                    self.draft_in_flight = None;
                }
            }
            AiReq::ComposeFromNotes { .. } => {
                self.compose_notes_in_flight = false;
            }
            AiReq::ListRules => {
                self.rules_loading = false;
            }
            AiReq::FetchModels { provider, .. } => {
                self.models_loading.remove(provider);
            }
            _ => {}
        }

        let answer = match result {
            Ok(a) => a,
            Err(Fault::Invalid) if matches!(req, AiReq::Status) => {
                self.ask(AiReq::StatusBefore);
                return;
            }
            Err(f) => {
                let err_sentence = crate::mail::dir::sentence(f).to_owned();
                match &req {
                    AiReq::RunInbox { .. } | AiReq::Retriage { .. } => {
                        self.retriage_in_flight = None;
                        self.retriage_requested_at = None;
                    }
                    AiReq::File(id, _) => self.filed.push_back((*id, Err(f.clone()))),
                    AiReq::TakeBack(id, _) => self.taken_back.push_back((*id, Err(f.clone()))),
                    AiReq::MarkExecuted { key, action_id } => {
                        if self.in_flight_ai_actions.remove(&(key.clone(), action_id.clone())) {
                            self.actions_rev += 1;
                        }
                    }
                    AiReq::FetchModels { provider, .. } => {
                        let entry = self.models.entry(*provider).or_insert_with(|| AiModelsList {
                            provider: *provider,
                            models: provider.default_models(),
                            source: AiModelsSource::Defaults,
                            fetched_ms: None,
                            error: None,
                        });
                        entry.error = Some(err_sentence.clone());
                    }
                    _ => {}
                }
                if matches!(req, AiReq::ConfigSet(_)) {
                    // Refused, it may be for what is no longer so here.
                    self.ask(AiReq::ConfigGet);
                }
                if req.surfaces_fault_toast() {
                    self.pending_fault_toast = Some(err_sentence);
                }
                self.fault = Some(f);
                return;
            }
        };

        if let Answer::AiConfig(c) = &answer {
            // Choosing another AI turns it off along the way; the switch, and choosing none, are meant.
            let by_switch = matches!(&req, AiReq::ConfigSet(p) if p.provider.is_none() && p.auto_triage.is_some() || p.off == Some(true));
            let by_choice = matches!(&req, AiReq::ConfigSet(p) if p.provider.is_some()) && self.config.as_ref().is_some_and(|c| c.auto_triage);
            self.sorting_went_off = !c.auto_triage && !by_switch && (by_choice || self.sorting_went_off);
        }
        match (req, answer) {
            (AiReq::KeySet { provider, .. }, Answer::AiConfig(c)) => {
                self.config = Some(c);
                self.config_rev += 1;
                self.key_saved_rev += 1;
                self.ask(AiReq::FetchModels { provider, force_refresh: true });
                self.ask(AiReq::Status);
            }
            (AiReq::KeyClear { provider }, Answer::AiConfig(c)) => {
                self.config = Some(c);
                self.config_rev += 1;
                self.ask(AiReq::FetchModels { provider, force_refresh: true });
                self.ask(AiReq::Status);
            }
            (AiReq::ConfigSet(patch), Answer::AiConfig(c)) => {
                let refresh_models = patch.custom_base_url.is_some() || patch.clear_custom_base_url;
                let refresh_status = patch.auto_triage.is_some()
                    || patch.daily_token_cap.is_some()
                    || patch.provider.is_some()
                    || patch.catchup_scope.is_some()
                    || patch.set_account_enabled.is_some();
                let provider = c.provider;
                self.config = Some(c);
                self.config_rev += 1;
                if refresh_models {
                    self.ask(AiReq::FetchModels { provider, force_refresh: true });
                }
                if refresh_status {
                    self.ask(AiReq::Status);
                }
            }
            (_, Answer::AiConfig(c)) => {
                self.config = Some(c);
                self.config_rev += 1;
            }
            (_, Answer::AiModels(list)) => {
                self.models_loading.remove(&list.provider);
                // OpenCode's first models are chosen from its list, once there is one.
                let first = list.provider == AiProviderId::OpenCode && !list.models.is_empty() && self.config.as_ref().is_some_and(|c| c.provider == list.provider && (c.triage_model.is_empty() || c.chat_model.is_empty()));
                self.models.insert(list.provider, list);
                if first {
                    self.ask(AiReq::ConfigGet);
                }
            }
            (_, Answer::TriageStatus(s)) => self.status = Some(s),
            (AiReq::File(id, _), Answer::TriageFiled(filed)) => self.filed.push_back((id, Ok(filed))),
            (AiReq::TakeBack(id, _), Answer::TriageTakenBack { left }) => self.taken_back.push_back((id, Ok(left))),
            (_, Answer::TriageRules(rules)) => {
                self.rules = rules;
            }
            (AiReq::DeleteRule { account, sender, shape }, _) => {
                self.rules.retain(|r| !(r.account == account && r.sender == sender && r.shape == shape));
                self.ask(AiReq::ListRules);
            }
            (_, Answer::AiRecentSearches(items)) => {
                self.recent_searches = items;
            }
            (_, Answer::TriageRun(outcome)) => {
                if outcome.demo || outcome.enqueued == 0 || outcome.already_running {
                    if !outcome.already_running {
                        self.retriage_in_flight = None;
                        self.retriage_requested_at = None;
                    }
                    if let Some(summary) = outcome.summary.filter(|s| !s.trim().is_empty()) {
                        self.last_retriage_notice = Some(summary.clone());
                        self.pending_retriage_toast = Some(summary);
                    }
                } else {
                    self.retriage_in_flight = Some(outcome.mode);
                    self.retriage_requested_at = Some(Instant::now());
                }
            }
            (_, Answer::AiTestResult(t)) => self.test = Some(t),
            (_, Answer::AiChatSessions(s)) => self.sessions = Some(s),
            (AiReq::ChatLoad { session_id }, Answer::AiChatMessages(m)) => {
                self.messages = Some((session_id, m));
            }
            (AiReq::ChatDelete { session_id }, _) => {
                if let Some(sessions) = &mut self.sessions {
                    sessions.retain(|s| s.id != session_id);
                }
            }
            (_, Answer::AiChatStarted(s)) => self.started = Some(s),
            (AiReq::DraftReply { key, .. }, Answer::AiDraft(d)) => self.draft = Some((key, d)),
            (AiReq::ComposeFromNotes { .. }, Answer::AiDraft(d)) => self.compose_notes_result = Some(d),
            (AiReq::UnifiedSearch { query, .. }, Answer::SearchPage(p)) => self.search = Some((query, p)),
            _ => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn revisions_only_rise_and_events_keep_order() {
        let mut s = AiState::default();
        s.triage(5, vec![Key::new("a", "1"), Key::new("a", "1")]);
        s.progress(TriageProgress { triage_rev: 3, ..TriageProgress::default() });
        assert_eq!(s.triage_rev, 5);
        assert_eq!(s.take_updated().len(), 1);
        s.chat_event("r".into(), AiChatEvent::Token { seq: 0, text: "a".into() });
        s.chat_event("r".into(), AiChatEvent::Done { seq: 1, message_id: "m".into() });
        assert_eq!(s.take_chat_events().iter().map(|(_, e)| e.seq()).collect::<Vec<_>>(), [0, 1]);
        assert!(s.take_chat_events().is_empty());
        s.ask(AiReq::Status);
        let asks = s.take_asks();
        assert!(matches!(asks.as_slice(), [AiReq::Status]));
        let rev_before = s.rev;
        s.answered(AiReq::ConfigGet, Ok(Answer::AiConfig(AiConfigView::default())));
        assert!(s.config.is_some() && s.rev == rev_before + 1);
        assert!(matches!(AiReq::Status.command(), Command::TriageTotals));
        // A service that doesn't know that question is asked the one it does, and nothing is said of it.
        s.answered(AiReq::Status, Err(Fault::Invalid));
        assert!(s.fault.is_none() && matches!(s.take_asks().as_slice(), [AiReq::StatusBefore]));
        assert!(matches!(AiReq::StatusBefore.command(), Command::TriageStatus));
        s.answered(AiReq::StatusBefore, Ok(Answer::TriageStatus(TriageStatus { total_count: 9, ..Default::default() })));
        assert_eq!(s.status.as_ref().map(|s| s.total_count), Some(9));
    }

    /// Sorting turned on from the person's phone: this window reads the settings again, and says so.
    #[test]
    fn what_a_phone_turned_on_is_shown_here() {
        let mut s = AiState::default();
        let config = |auto_triage| Ok(Answer::AiConfig(AiConfigView { auto_triage, ..AiConfigView::default() }));
        let progress = |settings| TriageProgress { settings, ..TriageProgress::default() };
        s.on_progress(progress(7));
        assert!(matches!(s.take_asks().as_slice(), [AiReq::ConfigGet]));
        s.answered(AiReq::ConfigGet, config(false));
        s.on_progress(progress(7));
        assert!(s.take_asks().is_empty(), "nothing changed");
        s.on_progress(progress(8));
        assert!(matches!(s.take_asks().as_slice(), [AiReq::ConfigGet]));
        s.answered(AiReq::ConfigGet, config(true));
        assert!(s.sorts_new_mail());
        // After news that may have been missed, or from another Mac, the same number says nothing.
        s.read_again();
        s.take_asks();
        s.on_progress(progress(8));
        assert!(matches!(s.take_asks().as_slice(), [AiReq::ConfigGet]));
        // A service that doesn't say isn't asked each time.
        s.on_progress(progress(0));
        assert!(s.take_asks().is_empty());
    }

    /// Choosing or connecting OpenCode turns sorting by itself off in the engine: said until it is
    /// on again, also back with the provider before. Not said when the switch was used.
    #[test]
    fn sorting_that_went_off_by_choosing_opencode_is_said() {
        let mut s = AiState::default();
        let now = |provider, auto_triage| Ok(Answer::AiConfig(AiConfigView { provider, auto_triage, ..AiConfigView::default() }));
        let set = |patch| AiReq::ConfigSet(patch);
        let choose = |p| set(AiConfigPatch { provider: Some(p), ..AiConfigPatch::default() });
        let switch = |on| set(AiConfigPatch { auto_triage: Some(on), ..AiConfigPatch::default() });
        let (gemini, open) = (AiProviderId::Gemini, AiProviderId::OpenCode);
        s.answered(AiReq::ConfigGet, now(gemini, true));
        assert!(!s.sorting_went_off);
        s.answered(choose(open), now(open, false));
        assert!(s.sorting_went_off);
        s.answered(choose(gemini), now(gemini, false));
        assert!(s.sorting_went_off, "back with the provider before, it is still off");
        s.answered(switch(true), now(gemini, true));
        assert!(!s.sorting_went_off);
        s.answered(switch(false), now(gemini, false));
        assert!(!s.sorting_went_off, "the person's own doing needs no word");
        // Off by anything else, such as another window: not OpenCode's doing.
        s.answered(switch(true), now(open, true));
        s.answered(AiReq::ConfigGet, now(open, false));
        assert!(!s.sorting_went_off);
        // By connecting, as its answer says (`Mail::set_opencode`): kept as the settings are read.
        s.sorting_went_off = true;
        s.answered(AiReq::ConfigGet, now(open, false));
        assert!(s.sorting_went_off);
    }

    #[test]
    fn coalesces_duplicate_in_flight_requests_and_clears_on_ok_and_err() {
        let mut s = AiState::default();

        // TestProvider coalescing + clearing on Ok and Err
        s.ask(AiReq::TestProvider { provider: AiProviderId::Gemini });
        s.ask(AiReq::TestProvider { provider: AiProviderId::Gemini });
        assert_eq!(s.testing, Some(AiProviderId::Gemini));
        assert_eq!(s.take_asks().len(), 1);
        s.answered(
            AiReq::TestProvider { provider: AiProviderId::Gemini },
            Ok(Answer::AiTestResult(AiProviderTestResult {
                provider: AiProviderId::Gemini,
                ok: true,
                model: None,
                latency_ms: Some(120),
                message: "Connected".into(),
            })),
        );
        assert_eq!(s.testing, None);
        assert!(s.test.is_some());

        // Starting a new KeySet clears stale test & fault and coalesces duplicates
        s.fault = Some(Fault::Closed);
        s.ask(AiReq::KeySet { provider: AiProviderId::Gemini, key: zeroize::Zeroizing::new("secret".into()) });
        s.ask(AiReq::KeySet { provider: AiProviderId::Gemini, key: zeroize::Zeroizing::new("secret2".into()) });
        assert!(s.saving_key);
        assert!(s.test.is_none());
        assert!(s.fault.is_none());
        assert_eq!(s.take_asks().len(), 1);

        // On Err, saving_key clears and fault is surfaced
        s.answered(
            AiReq::KeySet { provider: AiProviderId::Gemini, key: zeroize::Zeroizing::new("secret".into()) },
            Err(Fault::Invalid),
        );
        assert!(!s.saving_key);
        assert!(s.fault.is_some());
        assert_eq!(s.key_saved_rev, 0);

        // KeyClear coalescing + clearing on Ok
        s.ask(AiReq::KeyClear { provider: AiProviderId::Gemini });
        s.ask(AiReq::KeyClear { provider: AiProviderId::Gemini });
        assert!(s.clearing_key);
        assert_eq!(s.take_asks().len(), 1);
        s.answered(
            AiReq::KeyClear { provider: AiProviderId::Gemini },
            Ok(Answer::AiConfig(AiConfigView::default())),
        );
        assert!(!s.clearing_key);
        // KeyClear triggers FetchModels(force_refresh: true) + Status
        let followups = s.take_asks();
        assert!(followups.iter().any(|r| matches!(r, AiReq::FetchModels { provider: AiProviderId::Gemini, force_refresh: true })));

        // DraftReply coalescing for same thread key + clearing on Err
        let k = Key::new("acct", "t1");
        s.ask(AiReq::DraftReply { key: k.clone(), instruction: None, tone: Some("concise".into()) });
        s.ask(AiReq::DraftReply { key: k.clone(), instruction: None, tone: Some("warm".into()) });
        assert_eq!(s.draft_in_flight.as_ref(), Some(&k));
        assert_eq!(s.take_asks().len(), 1);
        s.answered(
            AiReq::DraftReply { key: k.clone(), instruction: None, tone: None },
            Err(Fault::Closed),
        );
        assert_eq!(s.draft_in_flight, None);
    }

    #[test]
    fn models_loading_lifecycle_and_error_fallback() {
        let mut s = AiState::default();

        s.ask(AiReq::FetchModels { provider: AiProviderId::Anthropic, force_refresh: false });
        // Duplicate while loading is coalesced (and force_refresh upgrades queued item)
        s.ask(AiReq::FetchModels { provider: AiProviderId::Anthropic, force_refresh: true });
        assert!(s.models_loading.contains(&AiProviderId::Anthropic));
        let asks = s.take_asks();
        assert_eq!(asks.len(), 1);
        assert!(matches!(asks[0], AiReq::FetchModels { provider: AiProviderId::Anthropic, force_refresh: true }));

        // Err removes from models_loading and records fallback defaults + error
        s.answered(
            AiReq::FetchModels { provider: AiProviderId::Anthropic, force_refresh: true },
            Err(Fault::Offline),
        );
        assert!(!s.models_loading.contains(&AiProviderId::Anthropic));
        let fallback = s.models.get(&AiProviderId::Anthropic).expect("fallback models recorded");
        assert_eq!(fallback.source, AiModelsSource::Defaults);
        assert!(fallback.error.is_some());

        // Subsequent Ok stores live models and removes from models_loading
        s.ask(AiReq::FetchModels { provider: AiProviderId::Anthropic, force_refresh: true });
        assert!(s.models_loading.contains(&AiProviderId::Anthropic));
        let _ = s.take_asks();
        let list = AiModelsList {
            provider: AiProviderId::Anthropic,
            models: AiProviderId::Anthropic.default_models(),
            source: AiModelsSource::Live,
            fetched_ms: Some(12345),
            error: None,
        };
        s.answered(
            AiReq::FetchModels { provider: AiProviderId::Anthropic, force_refresh: true },
            Ok(Answer::AiModels(list.clone())),
        );
        assert!(!s.models_loading.contains(&AiProviderId::Anthropic));
        assert_eq!(s.models.get(&AiProviderId::Anthropic), Some(&list));
    }

    #[test]
    fn triage_run_lifecycle_unsent_exclusion_and_timeout() {
        let mut s = AiState::default();
        s.status = Some(TriageStatus::default());

        // RunInbox coalesces duplicates
        s.ask(AiReq::RunInbox { mode: TriageRunMode::CatchUp, scope: Some(TriageCatchupScope::ActiveAnd14Days) });
        s.ask(AiReq::RunInbox { mode: TriageRunMode::RetriageAll, scope: None });
        assert_eq!(s.retriage_in_flight, Some(TriageRunMode::CatchUp));
        assert_eq!(s.take_asks().len(), 1);

        // TriageRun with enqueued > 0 keeps retriage_in_flight active until terminal progress
        s.answered(
            AiReq::RunInbox { mode: TriageRunMode::CatchUp, scope: Some(TriageCatchupScope::ActiveAnd14Days) },
            Ok(Answer::TriageRun(inbox_api::TriageRunOutcome {
                mode: TriageRunMode::CatchUp,
                enqueued: 5,
                skipped: 10,
                already_running: false,
                demo: false,
                summary: None,
            })),
        );
        assert_eq!(s.retriage_in_flight, Some(TriageRunMode::CatchUp));

        // Progress running then completing syncs status, clears retriage_in_flight, and queues Status refresh
        s.on_progress(TriageProgress {
            active: true,
            pending: 2,
            done: 3,
            total_count: 15,
            triaged_count: 13,
            untriaged_count: 2,
            in_flight_mode: Some(TriageRunMode::CatchUp),
            in_flight_done: 3,
            in_flight_total: 5,
            ..Default::default()
        });
        assert_eq!(s.status.as_ref().unwrap().triaged_count, 13);
        assert_eq!(s.retriage_in_flight, Some(TriageRunMode::CatchUp));

        s.on_progress(TriageProgress {
            active: false,
            pending: 0,
            done: 5,
            total_count: 15,
            triaged_count: 15,
            untriaged_count: 0,
            last_run_summary: Some("Caught up 5 threads".into()),
            ..Default::default()
        });
        assert_eq!(s.retriage_in_flight, None);
        assert_eq!(s.last_retriage_notice.as_deref(), Some("Caught up 5 threads"));
        assert!(s.take_asks().iter().any(|r| matches!(r, AiReq::Status)));

        // Unsent RunInbox / Retriage are NOT re-queued and clear retriage_in_flight
        s.ask(AiReq::RunInbox { mode: TriageRunMode::RetriageAll, scope: Some(TriageCatchupScope::Everything) });
        let reqs = s.take_asks();
        assert_eq!(reqs.len(), 1);
        s.unsent(reqs.into_iter().next().unwrap());
        assert_eq!(s.retriage_in_flight, None);
        assert!(s.take_asks().is_empty());

        // Safety timeout unlocks stale retriage_in_flight
        s.ask(AiReq::RunInbox { mode: TriageRunMode::CatchUp, scope: None });
        let _ = s.take_asks();
        let future = s.retriage_requested_at.unwrap() + RETRIAGE_TIMEOUT + Duration::from_secs(1);
        assert!(s.expire_stale_retriage(future));
        assert_eq!(s.retriage_in_flight, None);
    }

    #[test]
    fn rules_recent_searches_and_compose_from_notes_lifecycle() {
        let mut s = AiState::default();

        // ListRules coalesces and clears rules_loading on Ok and Err.
        s.ask(AiReq::ListRules);
        s.ask(AiReq::ListRules);
        assert!(s.rules_loading);
        assert_eq!(s.take_asks().len(), 1);
        let rule = TriageSenderRuleView {
            account: "acct1".into(),
            sender: "news@substack.com".into(),
            shape: "*".into(),
            bucket: inbox_api::SidebarBucket::Newsletters,
            section: None,
            source: "user".into(),
            hits: 3,
            updated_ms: 1_700_000_000_000,
        };
        s.answered(AiReq::ListRules, Ok(Answer::TriageRules(vec![rule.clone()])));
        assert!(!s.rules_loading);
        assert_eq!(s.rules, vec![rule.clone()]);

        // DeleteRule is excluded from unsent auto-retry and removes rule on Ok + queues ListRules.
        s.unsent(AiReq::DeleteRule {
            account: rule.account.clone(),
            sender: rule.sender.clone(),
            shape: rule.shape.clone(),
        });
        assert!(s.take_asks().is_empty());
        s.answered(
            AiReq::DeleteRule {
                account: rule.account.clone(),
                sender: rule.sender.clone(),
                shape: rule.shape.clone(),
            },
            Ok(Answer::Configured),
        );
        assert!(s.rules.is_empty());
        assert!(s.take_asks().iter().any(|r| matches!(r, AiReq::ListRules)));

        // RecentSearches answer populates `recent_searches`; local prepend dedupes.
        let item1 = RecentSearchItem {
            thread_key: Key::new("acct1", "c1"),
            sender_name: "Stripe".into(),
            sender_address: Some("billing@stripe.com".into()),
            subject: "Invoice".into(),
            preview: "Invoice due Friday".into(),
            touched_ms: 100,
        };
        let item2 = RecentSearchItem {
            thread_key: Key::new("acct1", "c2"),
            sender_name: "Alex".into(),
            sender_address: Some("alex@acme.com".into()),
            subject: "Q4 plan".into(),
            preview: "Confirmed for Tuesday".into(),
            touched_ms: 200,
        };
        s.answered(AiReq::RecentSearches, Ok(Answer::AiRecentSearches(vec![item1.clone()])));
        assert_eq!(s.recent_searches, vec![item1.clone()]);
        s.record_recent_search_local(item2.clone());
        s.record_recent_search_local(item1.clone());
        assert_eq!(s.recent_searches.len(), 2);
        assert_eq!(s.recent_searches[0].thread_key, item1.thread_key);
        assert_eq!(s.recent_searches[1].thread_key, item2.thread_key);

        // ComposeFromNotes in-flight guard, Ok result routing, Err clearing, and unsent exclusion.
        let req = AiReq::ComposeFromNotes {
            thread_key: None,
            account: None,
            notes: "- push meeting to thu\n- ask about Q4 deck".into(),
            tone: DraftTone::Concise,
            subject: Some("Sync".into()),
            recipient: Some("alex@acme.com".into()),
        };
        s.ask(req.clone());
        s.ask(req.clone());
        assert!(s.compose_notes_in_flight);
        assert_eq!(s.take_asks().len(), 1);
        let draft = AiDraft {
            text: "Can we move our sync to Thursday? Also, could you share the Q4 deck?".into(),
            model: Some("gemini-2.5-flash".into()),
            problem: None,
        };
        s.answered(req.clone(), Ok(Answer::AiDraft(draft.clone())));
        assert!(!s.compose_notes_in_flight);
        assert_eq!(s.compose_notes_result, Some(draft));

        // Clears on Err too.
        s.ask(req.clone());
        let _ = s.take_asks();
        assert!(s.compose_notes_in_flight);
        s.answered(req.clone(), Err(Fault::Offline));
        assert!(!s.compose_notes_in_flight);

        // Excluded from unsent auto-retry and clears guard.
        s.ask(req.clone());
        let reqs = s.take_asks();
        assert_eq!(reqs.len(), 1);
        s.unsent(reqs.into_iter().next().unwrap());
        assert!(!s.compose_notes_in_flight);
        assert!(s.take_asks().is_empty());
    }
}
