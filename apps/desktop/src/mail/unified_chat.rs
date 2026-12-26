//! Pure state machine for the Unified Search (`Cmd+F`), Command Palette (`Cmd+K`), and
//! Multi-Turn Streaming AI Chat Sidebar.
//!
//! Design invariants (Wave 4C P0 locks):
//! - **Deterministic default highlight (`QueryIntent`):** `>` enters commands-only mode; Tier-0/1
//!   command prefix/word/initials matches highlight the top command; search operators (`from:`,
//!   `to:`, `has:`, `is:`, `bucket:`, `before:`, `after:`, etc.) highlight Search; natural-language
//!   questions (`?`, interrogative/action lead words, `>= 4` words, or 0 settled local hits)
//!   highlight Ask AI; short keyword lookups (`"stripe"`, `"arch"`) NEVER blindly fire an LLM.
//! - **Stable row-key cursor:** Selection is tracked by `active_row_key: Option<String>` +
//!   `user_moved: bool`, never by numeric index, so async FTS5 search results arriving late never
//!   shift what `Enter` executes.
//! - **Non-destructive `Esc` unwind ladder:** Inside `AiChat`, `Esc` stops an active stream first
//!   (keeping partial prose), then clears a non-empty draft, then returns focus to the mail
//!   list/reader WITHOUT wiping or closing the chat transcript.
//! - **Explicit scope stamping:** Opening another email never silently re-scopes a pinned chat;
//!   it surfaces a quiet `scope_suggestion` instead, and every user turn stamps its `AiChatScope`.

use std::collections::VecDeque;

use inbox_api::{
    AiChatEvent, AiChatMessage, AiChatMessageStatus, AiChatRequest, AiChatRole, AiChatScope, AiChatSession, AiCitation, AiProposedAction, Key,
};

/// Maximum number of cancelled/abandoned run IDs remembered to reject stale streaming events.
pub const MAX_IGNORED_RUN_IDS: usize = 32;

/// Default right-hand sidebar width in points.
pub const DEFAULT_WIDTH_PT: f32 = 380.0;
/// Minimum resizable width in points.
pub const MIN_WIDTH_PT: f32 = 320.0;
/// Maximum resizable width in points.
pub const MAX_WIDTH_PT: f32 = 520.0;
/// Maximum number of recent searches retained.
pub const MAX_RECENT_SEARCHES: usize = 8;

/// Stable row key for the live Search trigger row.
pub const KEY_SEARCH_ROW: &str = "unified-row-search";
/// Stable row key for the Ask AI trigger row.
pub const KEY_ASK_ROW: &str = "unified-row-ask";
/// Stable row key for the "Show all results in list" footer row.
pub const KEY_SHOW_ALL_ROW: &str = "unified-row-show-all";

/// Builds a Rune-safe stable row key for a command label (sanitizing `/` path separators).
pub fn command_row_key(label: &str) -> String {
    format!("unified-cmd-{}", label.replace('/', "_"))
}

/// Builds a Rune-safe stable row key for an email search hit.
pub fn email_row_key(key: &Key) -> String {
    format!("unified-mail-{}", key.row_key().replace('/', "_"))
}

/// Which top-level surface is active inside the unified right-hand sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarMode {
    #[default]
    SearchAndCommands,
    AiChat,
}

/// Deterministic local classification of a typed query (< 1 ms, zero network calls).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryIntent {
    /// Blank or whitespace-only query (starter state).
    Empty,
    /// Starts with `>` — filters strictly to commands and highlights the top command.
    CommandsOnly,
    /// Tier-0 or Tier-1 fuzzy command match (prefix / word / alias / initials) and not a question.
    CommandMatch,
    /// Contains a search operator (`from:`, `to:`, `has:`, `is:`, `bucket:`, `before:`, `after:`, …).
    SearchOperator,
    /// Natural-language question, imperative prompt, `>= 4` words, or 0 settled local hits.
    AskAi,
    /// Short keyword/name lookup (1–3 words) — highlights Search, never blindly fires LLM.
    Search,
}

/// Explicit submission modifier chords (`⌘↵` forces Ask AI, `⇧↵` forces Search).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitMode {
    /// Execute whichever row `active_row_key` points to.
    Default,
    /// `⌘↵` — always forces Ask AI regardless of highlight.
    ForceAskAi,
    /// `⇧↵` — always forces Search regardless of highlight.
    ForceSearch,
}

/// What pressing `Escape` inside the sidebar accomplished, so the host can update focus or cancel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EscOutcome {
    /// Dismissed an inline popover (history menu or proposal confirmation).
    DismissedPopover,
    /// Stopped an active streaming run (caller should dispatch `AiReq::ChatCancel { run_id }`).
    CancelStream { run_id: String },
    /// Cleared the non-empty chat composer draft while staying in `AiChat`.
    ClearDraft,
    /// Returned focus to the mail list/reader WITHOUT wiping or closing the chat transcript.
    ReturnFocusToMail,
    /// Cleared the non-empty search query while staying in `SearchAndCommands`.
    ClearQuery,
    /// Closed the sidebar (only from empty `SearchAndCommands`).
    CloseSidebar,
}

/// Search operators recognized by `QueryIntent::SearchOperator`.
const SEARCH_OPERATORS: &[&str] = &[
    "from:",
    "to:",
    "cc:",
    "has:",
    "is:",
    "in:",
    "with:",
    "label:",
    "subject:",
    "before:",
    "after:",
    "older_than:",
    "newer_than:",
    "filename:",
];

/// Lead words that clearly signal a natural-language question or AI assistant request.
const AI_LEAD_WORDS: &[&str] = &[
    "what",
    "who",
    "when",
    "where",
    "how",
    "why",
    "which",
    "find",
    "summarize",
    "summarise",
    "show",
    "total",
    "list",
    "draft",
    "reply",
    "explain",
    "compare",
];

/// Those of them that commands begin with too.
const COMMAND_WORDS: &[&str] = &["find", "show", "list", "draft", "reply"];

/// Returns true if `query` contains any supported mail search operator token.
pub fn has_search_operator(query: &str) -> bool {
    let lower = query.to_lowercase();
    lower.split_whitespace().any(|tok| {
        let tok = tok.strip_prefix('-').unwrap_or(tok);
        SEARCH_OPERATORS.iter().any(|op| tok.starts_with(op))
    })
}

/// Returns true if `query` reads like a natural-language question or assistant prompt.
pub fn looks_like_question(query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.ends_with('?') || inbox_core::know_text::is_question(trimmed) {
        return true;
    }
    let first = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let word_count = trimmed.split_whitespace().count();
    word_count >= 2 && AI_LEAD_WORDS.iter().any(|&w| w == first)
}

/// Wave 4C P0 deterministic local query intent classifier.
///
/// Priority order:
/// 1. Empty → `Empty`
/// 2. `>` prefix → `CommandsOnly`
/// 3. Tier-0/1 strong command match (and not a question, and no search operator) → `CommandMatch`
/// 4. Search operator (`from:`, `to:`, `has:`, `is:`, `bucket:`, `before:`, `after:`, …) → `SearchOperator`
/// 5. Question (`?`, lead word, `know_text::is_question`) OR `>= 4` words OR `zero_local_hits` → `AskAi`
/// 6. Otherwise → `Search`
pub fn classify_query(query: &str, has_strong_command_match: bool, zero_local_hits: bool) -> QueryIntent {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return QueryIntent::Empty;
    }
    if trimmed.starts_with('>') {
        return QueryIntent::CommandsOnly;
    }
    let is_operator = has_search_operator(trimmed);
    let is_question = looks_like_question(trimmed);

    // A command's own words are the command, though a request may begin with them too ("reply all",
    // "find in conversation"); a question stays one.
    let first = trimmed.split_whitespace().next().unwrap_or("").to_lowercase();
    let asks = trimmed.ends_with('?') || is_question && !COMMAND_WORDS.contains(&first.as_str());
    if has_strong_command_match && !asks && !is_operator {
        return QueryIntent::CommandMatch;
    }
    if is_operator {
        return QueryIntent::SearchOperator;
    }
    let word_count = trimmed.split_whitespace().count();
    if is_question || word_count >= 4 || zero_local_hits {
        return QueryIntent::AskAi;
    }
    QueryIntent::Search
}

/// Returns the deterministic default row key for a given `QueryIntent`.
pub fn default_row_key(intent: QueryIntent, top_command_key: Option<&str>) -> Option<String> {
    match intent {
        QueryIntent::Empty => None,
        // (After ">" there are commands alone: with none found there's nothing to run.)
        QueryIntent::CommandsOnly => top_command_key.map(str::to_owned),
        QueryIntent::CommandMatch => top_command_key.map(str::to_owned).or_else(|| Some(KEY_SEARCH_ROW.to_owned())),
        QueryIntent::SearchOperator | QueryIntent::Search => Some(KEY_SEARCH_ROW.to_owned()),
        QueryIntent::AskAi => Some(KEY_ASK_ROW.to_owned()),
    }
}

/// Holds back a trailing incomplete citation token (e.g. `[` or `[1` up to 12 bytes) while
/// streaming so raw unfinished markers never flash in the transcript.
pub fn sanitize_streaming_text(raw: &str) -> &str {
    if let Some(open) = raw.rfind('[') {
        let tail = &raw[open..];
        if !tail.contains(']') && tail.len() <= 12 && tail[1..].chars().all(|c| c.is_ascii_digit() || c == ',' || c == ' ') {
            return &raw[..open];
        }
    }
    raw
}

/// Pure UI state for the Unified Search, Commands, and Multi-Turn AI Chat Sidebar.
#[derive(Clone, Debug)]
pub struct UnifiedSidebarState {
    pub open: bool,
    pub mode: SidebarMode,
    pub width_pt: f32,
    pub query: String,
    pub chat_draft: String,
    /// Stable key of the currently highlighted row (NEVER a numeric index).
    pub active_row_key: Option<String>,
    /// True once the user explicitly pressed ↑/↓ for the current query; reset on query edit.
    pub user_moved: bool,
    /// What the box's commands are for: the mail the keys were on as it opened (`aim`). None until
    /// then, and once the person moved the keys on.
    pub aimed: Option<Option<String>>,
    /// Active conversation scope (defaults to `PinnedThread` when launched from the reader).
    pub scope: AiChatScope,
    /// Quiet suggestion pill shown when a different thread opens while `scope` is `PinnedThread`.
    pub scope_suggestion: Option<(Key, String)>,
    pub active_session_id: Option<String>,
    pub messages: Vec<AiChatMessage>,
    /// True between `begin_user_turn` and `mark_run_started` (or first adopted event / cancel).
    pub awaiting_run_start: bool,
    pub streaming_run_id: Option<String>,
    last_finished_run_id: Option<String>,
    /// Bounded FIFO of cancelled/abandoned run IDs whose late tokens must always be dropped.
    ignored_run_ids: VecDeque<String>,
    pub streaming_text: String,
    pub streaming_step: Option<String>,
    pub streaming_steps: Vec<String>,
    pub streaming_citations: Vec<AiCitation>,
    pub streaming_proposals: Vec<AiProposedAction>,
    pub streaming_error: Option<(String, String)>,
    pub steps_expanded: bool,
    pub history_open: bool,
    /// Proposal currently showing its inline confirmation buttons (required for tainted actions).
    pub confirming_proposal_id: Option<String>,
    pub queued_followup: Option<String>,
    pub recent_searches: Vec<String>,
    pub sessions: Vec<AiChatSession>,
    /// Current pagination limit for live `Matching mail` search results in the Ask sidebar.
    pub search_limit: usize,
    /// Monotonic revision bumped on every mutation for memo invalidation.
    pub rev: u64,
}

impl Default for UnifiedSidebarState {
    fn default() -> Self {
        Self {
            open: false,
            mode: SidebarMode::SearchAndCommands,
            width_pt: DEFAULT_WIDTH_PT,
            query: String::new(),
            chat_draft: String::new(),
            active_row_key: None,
            user_moved: false,
            aimed: None,
            scope: AiChatScope::AllMail,
            scope_suggestion: None,
            active_session_id: None,
            messages: Vec::new(),
            awaiting_run_start: false,
            streaming_run_id: None,
            last_finished_run_id: None,
            ignored_run_ids: VecDeque::new(),
            streaming_text: String::new(),
            streaming_step: None,
            streaming_steps: Vec::new(),
            streaming_citations: Vec::new(),
            streaming_proposals: Vec::new(),
            streaming_error: None,
            steps_expanded: false,
            history_open: false,
            confirming_proposal_id: None,
            queued_followup: None,
            recent_searches: Vec::new(),
            sessions: Vec::new(),
            search_limit: 24,
            rev: 0,
        }
    }
}

impl UnifiedSidebarState {
    /// Clamps and updates the sidebar width (`320.0..=520.0`).
    pub fn set_width(&mut self, width: f32) {
        self.width_pt = width.clamp(MIN_WIDTH_PT, MAX_WIDTH_PT);
        self.rev += 1;
    }

    /// True if an assistant turn is awaiting IPC start or currently streaming.
    pub fn is_streaming(&self) -> bool {
        self.awaiting_run_start || self.streaming_run_id.is_some()
    }

    /// True if there is an active or historical transcript that can be resumed.
    pub fn has_chat_history(&self) -> bool {
        !self.messages.is_empty() || self.is_streaming() || !self.streaming_text.is_empty()
    }

    fn is_ignored(&self, run_id: &str) -> bool {
        self.ignored_run_ids.iter().any(|r| r == run_id)
    }

    fn ignore_run_id(&mut self, run_id: String) {
        if run_id.is_empty() || self.is_ignored(&run_id) {
            return;
        }
        if self.ignored_run_ids.len() >= MAX_IGNORED_RUN_IDS {
            self.ignored_run_ids.pop_front();
        }
        self.ignored_run_ids.push_back(run_id);
    }

    /// Cancels any active or pending-start streaming run, remembers its `run_id` in
    /// `ignored_run_ids` so late tokens are dropped, preserves partial prose as `Cancelled`,
    /// and returns the cancelled `run_id` (if the engine had assigned one) for `AiReq::ChatCancel`.
    pub fn cancel_active_run(&mut self) -> Option<String> {
        self.awaiting_run_start = false;
        let run_id = self.streaming_run_id.take();
        if let Some(ref rid) = run_id {
            self.ignore_run_id(rid.clone());
            self.last_finished_run_id = Some(rid.clone());
            self.finalize_streaming_turn(
                format!("cancelled-{rid}"),
                AiChatMessageStatus::Cancelled,
            );
        } else {
            self.streaming_step = None;
        }
        self.rev += 1;
        run_id
    }

    /// Human-readable title for the active chat session header.
    pub fn session_title(&self) -> String {
        if let Some(id) = self.active_session_id.as_deref()
            && let Some(sess) = self.sessions.iter().find(|s| s.id == id)
            && !sess.title.trim().is_empty()
        {
            return sess.title.clone();
        }
        if let Some(first_user) = self.messages.iter().find(|m| m.role == AiChatRole::User) {
            let trimmed = first_user.text.trim();
            if !trimmed.is_empty() {
                let mut out: String = trimmed.chars().take(42).collect();
                if trimmed.chars().count() > 42 {
                    out.push('…');
                }
                return out;
            }
        }
        "New chat".to_owned()
    }

    /// Opens the sidebar in Search & Commands mode without wiping any active chat transcript.
    pub fn open_search(&mut self) {
        self.open = true;
        self.mode = SidebarMode::SearchAndCommands;
        self.history_open = false;
        self.rev += 1;
    }

    /// Opens the sidebar directly in AI Chat mode. When opened from an open thread and no chat
    /// messages exist yet, defaults to `AiChatScope::PinnedThread(thread)` (Wave 4C §8.1).
    pub fn open_chat(&mut self, open_thread: Option<Key>) {
        self.open = true;
        self.mode = SidebarMode::AiChat;
        self.history_open = false;
        if !self.has_chat_history() {
            self.scope = match open_thread {
                Some(k) => AiChatScope::PinnedThread(k),
                None => AiChatScope::AllMail,
            };
            self.scope_suggestion = None;
        }
        self.rev += 1;
    }

    /// Header-morph switch from AI Chat back to Search & Commands while keeping the transcript intact.
    pub fn switch_to_search(&mut self) {
        self.mode = SidebarMode::SearchAndCommands;
        self.history_open = false;
        self.rev += 1;
    }

    /// Returns to the existing AI Chat transcript from Search & Commands.
    pub fn resume_chat(&mut self) {
        self.open = true;
        self.mode = SidebarMode::AiChat;
        self.history_open = false;
        self.rev += 1;
    }

    /// Starts a fresh chat session while resetting streaming buffers.
    pub fn new_chat(&mut self, open_thread: Option<Key>) {
        self.open = true;
        self.mode = SidebarMode::AiChat;
        self.active_session_id = None;
        self.messages.clear();
        self.clear_stream_buffers();
        self.chat_draft.clear();
        self.history_open = false;
        self.confirming_proposal_id = None;
        self.queued_followup = None;
        self.scope = match open_thread {
            Some(k) => AiChatScope::PinnedThread(k),
            None => AiChatScope::AllMail,
        };
        self.scope_suggestion = None;
        self.rev += 1;
    }

    /// Cancels any active streaming run, clears the active chat session & draft, and returns to
    /// the default `Ask` screen (`SidebarMode::SearchAndCommands`, Mode A) so the next Ask
    /// submission cleanly starts a brand-new chat session.
    pub fn reset_to_ask(&mut self, open_thread: Option<Key>) -> Option<String> {
        let cancelled = self.cancel_active_run();
        self.open = true;
        self.mode = SidebarMode::SearchAndCommands;
        self.active_session_id = None;
        self.messages.clear();
        self.clear_stream_buffers();
        self.chat_draft.clear();
        self.query.clear();
        self.search_limit = 24;
        self.active_row_key = None;
        self.user_moved = false;
        self.history_open = false;
        self.confirming_proposal_id = None;
        self.queued_followup = None;
        self.scope = match open_thread {
            Some(k) => AiChatScope::PinnedThread(k),
            None => AiChatScope::AllMail,
        };
        self.scope_suggestion = None;
        self.rev += 1;
        cancelled
    }

    /// Toggles the floating Chat History popover in `SidebarMode::AiChat`; returns the new open state.
    pub fn toggle_history(&mut self) -> bool {
        if self.mode != SidebarMode::AiChat {
            self.history_open = false;
        } else {
            self.history_open = !self.history_open;
        }
        self.rev += 1;
        self.history_open
    }

    /// Closes the floating Chat History popover if open.
    pub fn close_history(&mut self) {
        if self.history_open {
            self.history_open = false;
            self.rev += 1;
        }
    }

    /// Loads a persisted chat session's messages into the active view.
    pub fn load_session(&mut self, session_id: String, messages: Vec<AiChatMessage>) {
        self.active_session_id = Some(session_id.clone());
        if let Some(sess) = self.sessions.iter().find(|s| s.id == session_id) {
            self.scope = sess.scope.clone();
        }
        self.messages = messages;
        self.clear_stream_buffers();
        self.history_open = false;
        self.confirming_proposal_id = None;
        self.queued_followup = None;
        self.scope_suggestion = None;
        self.mode = SidebarMode::AiChat;
        self.open = true;
        self.rev += 1;
    }

    /// Reopens a persisted chat session from the empty-state `Recent chats` list or history drawer.
    ///
    /// Cancels any active streaming run first (returning its `run_id` for `AiReq::ChatCancel`),
    /// switches into `SidebarMode::AiChat`, and clears stale turns when switching to a different
    /// session so the caller can immediately dispatch `AiReq::ChatLoad { session_id }`.
    pub fn reopen_session(&mut self, session_id: String) -> Option<String> {
        let cancelled = self.cancel_active_run();
        if self.active_session_id.as_deref() == Some(session_id.as_str()) && !self.messages.is_empty() {
            self.clear_stream_buffers();
            self.history_open = false;
            self.confirming_proposal_id = None;
            self.queued_followup = None;
            self.scope_suggestion = None;
            self.mode = SidebarMode::AiChat;
            self.open = true;
            self.rev += 1;
        } else {
            self.load_session(session_id, Vec::new());
        }
        cancelled
    }

    /// Removes a chat session from `sessions`; if it was the active session, cancels any running
    /// stream (returning its `run_id` for `AiReq::ChatCancel`) and clears active transcript state
    /// without changing `self.mode`.
    pub fn delete_session(&mut self, session_id: &str) -> Option<String> {
        self.sessions.retain(|s| s.id != session_id);
        let cancelled = if self.active_session_id.as_deref() == Some(session_id) {
            let run_id = self.cancel_active_run();
            self.active_session_id = None;
            self.messages.clear();
            self.clear_stream_buffers();
            self.chat_draft.clear();
            self.confirming_proposal_id = None;
            self.queued_followup = None;
            self.scope_suggestion = None;
            run_id
        } else {
            None
        };
        self.rev += 1;
        cancelled
    }

    /// Updates the query text, resets explicit cursor lock, and applies deterministic default highlight.
    pub fn set_query(
        &mut self,
        query: String,
        has_strong_command_match: bool,
        zero_local_hits: bool,
        top_command_key: Option<&str>,
    ) {
        if self.query.trim() != query.trim() {
            self.search_limit = 24;
        }
        self.query = query;
        self.user_moved = false;
        let intent = classify_query(&self.query, has_strong_command_match, zero_local_hits);
        self.active_row_key = default_row_key(intent, top_command_key);
        self.rev += 1;
    }

    /// The commands found from here on are for the mail the keys are on (`Mail::cursor_target`), unless
    /// it's known which one they're for.
    pub fn aim(&mut self, at: Option<String>) {
        self.aimed.get_or_insert(at);
    }

    /// Reconciles `active_row_key` against the current visible row keys whenever async search hits
    /// or command lists update.
    ///
    /// Wave 4C P0:
    /// - If `user_moved` and `active_row_key` still exists in `visible_row_keys`, preserve it
    ///   (splicing rows above or below NEVER shifts the user's cursor).
    /// - Otherwise, re-compute the deterministic default highlight (never blindly taking index N).
    pub fn reconcile_selection(
        &mut self,
        visible_row_keys: &[String],
        has_strong_command_match: bool,
        zero_local_hits: bool,
        top_command_key: Option<&str>,
    ) {
        if self.user_moved
            && let Some(key) = self.active_row_key.as_deref()
            && visible_row_keys.iter().any(|k| k == key)
        {
            return;
        }
        let intent = classify_query(&self.query, has_strong_command_match, zero_local_hits);
        let desired = default_row_key(intent, top_command_key);
        if let Some(d) = desired
            && visible_row_keys.iter().any(|k| k == &d)
        {
            self.active_row_key = Some(d);
        } else {
            self.active_row_key = visible_row_keys.first().cloned();
        }
        self.user_moved = false;
    }

    /// Moves the keyboard cursor by `delta` across `visible_row_keys` and locks `user_moved = true`.
    pub fn move_selection(&mut self, visible_row_keys: &[String], delta: i32) {
        if visible_row_keys.is_empty() {
            self.active_row_key = None;
            return;
        }
        let current = self.active_row_index(visible_row_keys).unwrap_or(0) as i32;
        let next = (current + delta).clamp(0, visible_row_keys.len() as i32 - 1) as usize;
        self.active_row_key = visible_row_keys.get(next).cloned();
        self.user_moved = true;
        self.rev += 1;
    }

    /// Looks up the current numeric index of `active_row_key` at render time.
    pub fn active_row_index(&self, visible_row_keys: &[String]) -> Option<usize> {
        let key = self.active_row_key.as_deref()?;
        visible_row_keys.iter().position(|k| k == key)
    }

    /// Wave 4C P0 Esc unwind ladder:
    /// - Inside `AiChat`:
    ///   1. Dismiss open history popover or proposal confirmation.
    ///   2. Stop active stream if streaming (partial output preserved & tagged `Cancelled`).
    ///   3. Clear draft input if non-empty.
    ///   4. Return focus to mail list/reader WITHOUT wiping or closing the chat transcript.
    /// - Inside `SearchAndCommands`:
    ///   1. Clear query if non-empty.
    ///   2. Close sidebar.
    pub fn handle_escape(&mut self) -> EscOutcome {
        self.rev += 1;
        match self.mode {
            SidebarMode::AiChat => {
                if self.history_open || self.confirming_proposal_id.is_some() {
                    self.history_open = false;
                    self.confirming_proposal_id = None;
                    return EscOutcome::DismissedPopover;
                }
                if self.is_streaming() {
                    let run_id = self.cancel_active_run().unwrap_or_default();
                    return EscOutcome::CancelStream { run_id };
                }
                if !self.chat_draft.is_empty() {
                    self.chat_draft.clear();
                    return EscOutcome::ClearDraft;
                }
                // Never wipes messages and never closes the rail!
                EscOutcome::ReturnFocusToMail
            }
            SidebarMode::SearchAndCommands => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.active_row_key = None;
                    self.user_moved = false;
                    return EscOutcome::ClearQuery;
                }
                self.open = false;
                EscOutcome::CloseSidebar
            }
        }
    }

    /// Records a search string in `recent_searches` (deduplicated, newest first).
    pub fn record_search(&mut self, query: &str) {
        let q = query.trim();
        if q.is_empty() || q.starts_with('>') {
            return;
        }
        self.recent_searches.retain(|existing| !existing.eq_ignore_ascii_case(q));
        self.recent_searches.insert(0, q.to_owned());
        self.recent_searches.truncate(MAX_RECENT_SEARCHES);
        self.rev += 1;
    }

    /// Updates scope tracking when the user opens a different thread in the reader.
    ///
    /// Wave 4C §8.2: Opening a different email NEVER silently re-scopes a `PinnedThread` chat;
    /// it exposes a quiet `scope_suggestion` pill instead.
    pub fn on_reader_changed(&mut self, open_thread: Option<(Key, String)>) {
        match &mut self.scope {
            AiChatScope::FollowOpen(current) => {
                *current = open_thread.map(|(k, _)| k);
                self.scope_suggestion = None;
                self.rev += 1;
            }
            AiChatScope::PinnedThread(pinned) => {
                if let Some((key, subject)) = open_thread
                    && &key != pinned
                {
                    self.scope_suggestion = Some((key, subject));
                    self.rev += 1;
                } else {
                    self.scope_suggestion = None;
                }
            }
            AiChatScope::AllMail | AiChatScope::Bucket(_) => {
                self.scope_suggestion = None;
            }
        }
    }

    /// Appends a user turn with the active scope stamped, transitions to `AiChat`, and builds the
    /// engine `AiChatRequest`.
    pub fn begin_user_turn(&mut self, text: String, now_ms: i64) -> AiChatRequest {
        let trimmed = text.trim().to_owned();
        let session_id = self.active_session_id.clone();
        let msg = AiChatMessage {
            id: format!("user-{now_ms}-{}", self.messages.len()),
            session_id: session_id.clone().unwrap_or_default(),
            role: AiChatRole::User,
            text: trimmed.clone(),
            scope: self.scope.clone(),
            citations: Vec::new(),
            proposals: Vec::new(),
            status: AiChatMessageStatus::Done,
            created_ms: now_ms,
            model: None,
            stays_here: false,
        };
        self.messages.push(msg);
        self.clear_stream_buffers();
        self.awaiting_run_start = true;
        self.last_finished_run_id = None;
        self.streaming_step = Some("Searching your mail…".to_owned());
        self.scope_suggestion = None;
        self.open = true;
        self.mode = SidebarMode::AiChat;
        self.history_open = false;
        self.rev += 1;
        AiChatRequest {
            session_id,
            text: trimmed,
            scope: self.scope.clone(),
        }
    }

    /// Binds the `run_id` and `session_id` returned by `Answer::AiChatStarted`.
    ///
    /// Returns `Some(run_id)` if the run was already abandoned (e.g., user pressed Stop, Esc,
    /// or New chat before `AiChatStarted` arrived), so the caller can send `AiReq::ChatCancel`
    /// to stop the engine from continuing to stream and persist an unwanted answer.
    pub fn mark_run_started(&mut self, run_id: String, session_id: String) -> Option<String> {
        if self.is_ignored(&run_id) {
            return Some(run_id);
        }
        let already_this = self.streaming_run_id.as_deref() == Some(run_id.as_str())
            || self.last_finished_run_id.as_deref() == Some(run_id.as_str());
        if !self.awaiting_run_start && !already_this {
            // User cancelled, switched sessions, or started a new chat before AiChatStarted arrived.
            self.ignore_run_id(run_id.clone());
            return Some(run_id);
        }
        self.awaiting_run_start = false;
        if self.last_finished_run_id.as_deref() != Some(run_id.as_str()) {
            self.streaming_run_id = Some(run_id);
        }
        self.active_session_id = Some(session_id.clone());
        for m in &mut self.messages {
            if m.session_id.is_empty() {
                m.session_id = session_id.clone();
            }
        }
        self.rev += 1;
        None
    }

    /// Applies one streaming `AiChatEvent` for `run_id`.
    ///
    /// Returns `true` if the event belonged to the active run and mutated state.
    pub fn apply_chat_event(&mut self, run_id: &str, event: &AiChatEvent) -> bool {
        if self.is_ignored(run_id) {
            return false;
        }
        if let Some(active) = self.streaming_run_id.as_deref() {
            if active != run_id {
                return false;
            }
        } else if self.awaiting_run_start && self.last_finished_run_id.as_deref() != Some(run_id) {
            // Event arrived slightly before AiChatStarted landed; adopt run_id ONLY while awaiting_run_start.
            self.streaming_run_id = Some(run_id.to_owned());
            self.awaiting_run_start = false;
        } else {
            return false;
        }

        match event {
            AiChatEvent::Step { label, .. } => {
                self.streaming_step = Some(label.clone());
                if self.streaming_steps.last().map(String::as_str) != Some(label.as_str()) {
                    self.streaming_steps.push(label.clone());
                }
            }
            AiChatEvent::Token { text, .. } => {
                self.streaming_text.push_str(text);
                // Once tokens begin flowing, collapse live step label into summary pill.
                self.streaming_step = None;
            }
            AiChatEvent::Citation { citation, .. } => {
                if !self.streaming_citations.iter().any(|c| c.index == citation.index && c.thread_key == citation.thread_key) {
                    self.streaming_citations.push(citation.clone());
                    self.streaming_citations.sort_by_key(|c| c.index);
                }
            }
            AiChatEvent::Proposal { proposal, .. } => {
                if !self.streaming_proposals.iter().any(|p| p.id == proposal.id) {
                    self.streaming_proposals.push(proposal.clone());
                }
            }
            AiChatEvent::Done { message_id, .. } => {
                self.streaming_run_id = None;
                self.awaiting_run_start = false;
                self.last_finished_run_id = Some(run_id.to_owned());
                self.finalize_streaming_turn(message_id.clone(), AiChatMessageStatus::Done);
            }
            AiChatEvent::Cancelled { .. } => {
                let id = format!("cancelled-{run_id}");
                self.streaming_run_id = None;
                self.awaiting_run_start = false;
                self.last_finished_run_id = Some(run_id.to_owned());
                self.finalize_streaming_turn(id, AiChatMessageStatus::Cancelled);
            }
            AiChatEvent::Error { code, message, .. } => {
                self.streaming_run_id = None;
                self.awaiting_run_start = false;
                self.last_finished_run_id = Some(run_id.to_owned());
                self.streaming_error = Some((code.clone(), message.clone()));
                // Keep partial prose if any was already streamed (Wave 4C §6.2).
                if !self.streaming_text.is_empty() || !self.streaming_citations.is_empty() {
                    let id = format!("failed-{run_id}");
                    self.finalize_streaming_turn(id, AiChatMessageStatus::Failed);
                } else {
                    self.streaming_step = None;
                }
            }
        }
        self.rev += 1;
        true
    }

    /// Marks a proposed action as executed in either the committed transcript or live streaming turn.
    pub fn mark_proposal_executed(&mut self, proposal_id: &str) {
        for msg in &mut self.messages {
            for p in &mut msg.proposals {
                if p.id == proposal_id {
                    p.executed = true;
                }
            }
        }
        for p in &mut self.streaming_proposals {
            if p.id == proposal_id {
                p.executed = true;
            }
        }
        if self.confirming_proposal_id.as_deref() == Some(proposal_id) {
            self.confirming_proposal_id = None;
        }
        self.rev += 1;
    }

    fn clear_stream_buffers(&mut self) {
        self.awaiting_run_start = false;
        if let Some(old_id) = self.streaming_run_id.take() {
            self.ignore_run_id(old_id);
        }
        self.streaming_text.clear();
        self.streaming_step = None;
        self.streaming_steps.clear();
        self.streaming_citations.clear();
        self.streaming_proposals.clear();
        self.streaming_error = None;
        self.steps_expanded = false;
    }

    fn finalize_streaming_turn(&mut self, message_id: String, status: AiChatMessageStatus) {
        let text = std::mem::take(&mut self.streaming_text);
        let citations = std::mem::take(&mut self.streaming_citations);
        let proposals = std::mem::take(&mut self.streaming_proposals);
        self.streaming_step = None;
        if text.is_empty() && citations.is_empty() && proposals.is_empty() && status == AiChatMessageStatus::Cancelled {
            return;
        }
        self.messages.push(AiChatMessage {
            id: message_id,
            session_id: self.active_session_id.clone().unwrap_or_default(),
            role: AiChatRole::Assistant,
            text,
            scope: self.scope.clone(),
            citations,
            proposals,
            status,
            created_ms: 0,
            model: None,
            stays_here: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::{ActionKind, ActionSlot, SuggestedAction};

    #[test]
    fn query_intent_deterministic_defaults() {
        // Empty
        assert_eq!(classify_query("", false, false), QueryIntent::Empty);
        assert_eq!(classify_query("   ", true, true), QueryIntent::Empty);

        // `>` forces commands-only
        assert_eq!(classify_query(">archive", false, true), QueryIntent::CommandsOnly);
        assert_eq!(
            default_row_key(QueryIntent::CommandsOnly, Some("unified-cmd-Archive")),
            Some("unified-cmd-Archive".to_owned())
        );

        // Tier-0/1 strong command match ("arch") highlights top command, NEVER LLM
        assert_eq!(classify_query("arch", true, false), QueryIntent::CommandMatch);
        assert_eq!(
            default_row_key(QueryIntent::CommandMatch, Some("unified-cmd-Archive")),
            Some("unified-cmd-Archive".to_owned())
        );

        // So does a command's whole name that a request could begin with; a question doesn't.
        assert_eq!(classify_query("reply all", true, true), QueryIntent::CommandMatch);
        assert_eq!(classify_query("find in conversation", true, false), QueryIntent::CommandMatch);
        assert_eq!(classify_query("who is this from", true, false), QueryIntent::AskAi);
        assert_eq!(classify_query("reply all?", true, false), QueryIntent::AskAi);

        // Short keyword ("stripe") with local hits highlights Search, NEVER LLM
        assert_eq!(classify_query("stripe", false, false), QueryIntent::Search);
        assert_eq!(default_row_key(QueryIntent::Search, None), Some(KEY_SEARCH_ROW.to_owned()));

        // Search operators highlight Search even with strong command or 0 hits
        assert_eq!(classify_query("from:aws billing", true, true), QueryIntent::SearchOperator);
        assert_eq!(classify_query("has:attachment", false, false), QueryIntent::SearchOperator);
        assert_eq!(classify_query("with:ana", false, false), QueryIntent::SearchOperator);
        assert_eq!(classify_query("before:2026-01-01", false, false), QueryIntent::SearchOperator);

        // Questions / >= 4 words / 0 local hits highlight Ask AI
        assert_eq!(classify_query("when is the offsite?", false, false), QueryIntent::AskAi);
        assert_eq!(classify_query("summarize maya launch", false, false), QueryIntent::AskAi);
        assert_eq!(classify_query("total stripe invoices march", false, false), QueryIntent::AskAi);
        assert_eq!(classify_query("q4 launch budget review notes", false, false), QueryIntent::AskAi);
        assert_eq!(classify_query("nonexistent_token", false, true), QueryIntent::AskAi);
        assert_eq!(default_row_key(QueryIntent::AskAi, None), Some(KEY_ASK_ROW.to_owned()));
    }

    #[test]
    fn stable_row_key_cursor_survives_async_splice() {
        let mut st = UnifiedSidebarState::default();
        let initial_keys = vec![
            KEY_SEARCH_ROW.to_owned(),
            KEY_ASK_ROW.to_owned(),
            command_row_key("Archive"),
            command_row_key("Snooze"),
        ];
        st.set_query("stripe".to_owned(), false, false, None);
        assert_eq!(st.active_row_key.as_deref(), Some(KEY_SEARCH_ROW));

        // User moves down twice onto Archive
        st.move_selection(&initial_keys, 2);
        assert!(st.user_moved);
        assert_eq!(st.active_row_key, Some(command_row_key("Archive")));

        // Async FTS5 email hits splice in above/around the list!
        let updated_keys = vec![
            KEY_SEARCH_ROW.to_owned(),
            KEY_ASK_ROW.to_owned(),
            email_row_key(&Key::new("acct", "t1")),
            email_row_key(&Key::new("acct", "t2")),
            command_row_key("Archive"),
            command_row_key("Snooze"),
        ];
        st.reconcile_selection(&updated_keys, false, false, None);
        // Cursor MUST stay on Archive (index 4), NEVER jump to index 2 (email t1)!
        assert_eq!(st.active_row_key, Some(command_row_key("Archive")));
        assert_eq!(st.active_row_index(&updated_keys), Some(4));

        // If the pinned key disappears, fall back to deterministic default, never arbitrary index N
        let shrunk_keys = vec![KEY_SEARCH_ROW.to_owned(), KEY_ASK_ROW.to_owned()];
        st.reconcile_selection(&shrunk_keys, false, false, None);
        assert_eq!(st.active_row_key.as_deref(), Some(KEY_SEARCH_ROW));
        assert!(!st.user_moved);
    }

    #[test]
    fn escape_unwind_ladder_preserves_chat_transcript() {
        let mut st = UnifiedSidebarState::default();
        st.open_chat(Some(Key::new("a", "thread-1")));
        assert_eq!(st.scope, AiChatScope::PinnedThread(Key::new("a", "thread-1")));

        let _req = st.begin_user_turn("What did Maya ask?".to_owned(), 1000);
        st.mark_run_started("run-1".to_owned(), "sess-1".to_owned());
        st.apply_chat_event("run-1", &AiChatEvent::Token { seq: 0, text: "Maya asked about ".to_owned() });
        st.chat_draft = "Follow-up draft".to_owned();

        // Step 1: Esc while streaming stops the stream & preserves partial text
        assert_eq!(st.handle_escape(), EscOutcome::CancelStream { run_id: "run-1".to_owned() });
        assert!(!st.is_streaming());
        assert_eq!(st.messages.len(), 2);
        assert_eq!(st.messages[1].status, AiChatMessageStatus::Cancelled);
        assert_eq!(st.messages[1].text, "Maya asked about ");
        assert!(st.open);

        // Step 2: Esc with non-empty draft clears draft only
        assert_eq!(st.handle_escape(), EscOutcome::ClearDraft);
        assert!(st.chat_draft.is_empty());
        assert!(st.open);
        assert_eq!(st.messages.len(), 2);

        // Step 3: Esc on empty draft returns focus to mail WITHOUT wiping or closing chat!
        assert_eq!(st.handle_escape(), EscOutcome::ReturnFocusToMail);
        assert!(st.open);
        assert_eq!(st.mode, SidebarMode::AiChat);
        assert_eq!(st.messages.len(), 2);
    }

    #[test]
    fn apply_chat_event_streams_citations_proposals_and_commits_done() {
        let mut st = UnifiedSidebarState::default();
        st.open_chat(None);
        let req = st.begin_user_turn("Find my Stripe receipt".to_owned(), 2000);
        assert_eq!(req.text, "Find my Stripe receipt");
        st.mark_run_started("run-42".to_owned(), "sess-9".to_owned());

        // Mismatched run_id is ignored
        assert!(!st.apply_chat_event("other-run", &AiChatEvent::Token { seq: 0, text: "nope".into() }));

        assert!(st.apply_chat_event("run-42", &AiChatEvent::Step { seq: 0, label: "Searching mail…".into() }));
        assert_eq!(st.streaming_step.as_deref(), Some("Searching mail…"));
        assert_eq!(st.streaming_steps, vec!["Searching mail…"]);

        let cite = AiCitation {
            index: 1,
            thread_key: Key::new("a", "stripe-1"),
            message_id: Some("m1".into()),
            sender: "Stripe".into(),
            subject: "Receipt #3F92".into(),
            date_label: "Nov 12".into(),
            quote: "$42.00 paid".into(),
            read_in_part: false,
        };
        assert!(st.apply_chat_event("run-42", &AiChatEvent::Citation { seq: 1, citation: cite.clone() }));
        assert!(st.apply_chat_event("run-42", &AiChatEvent::Token { seq: 2, text: "Paid $42.00 [1].".into() }));
        assert!(st.streaming_step.is_none());

        let prop = AiProposedAction {
            id: "prop-1".into(),
            label: "Archive receipt".into(),
            detail: "Move 1 thread to Archive".into(),
            affected_count: 1,
            tainted: true,
            executed: false,
            thread_key: Some(Key::new("a", "stripe-1")),
            action: SuggestedAction::new("act-1", ActionKind::Archive, ActionSlot::ReaderAction, "Archive"),
        };
        assert!(st.apply_chat_event("run-42", &AiChatEvent::Proposal { seq: 3, proposal: prop.clone() }));
        assert!(st.apply_chat_event("run-42", &AiChatEvent::Done { seq: 4, message_id: "msg-99".into() }));

        assert!(!st.is_streaming());
        assert_eq!(st.messages.len(), 2);
        let assistant = &st.messages[1];
        assert_eq!(assistant.id, "msg-99");
        assert_eq!(assistant.role, AiChatRole::Assistant);
        assert_eq!(assistant.status, AiChatMessageStatus::Done);
        assert_eq!(assistant.text, "Paid $42.00 [1].");
        assert_eq!(assistant.citations, vec![cite]);
        assert_eq!(assistant.proposals, vec![prop]);
    }

    #[test]
    fn pinned_scope_never_silently_rescopes() {
        let mut st = UnifiedSidebarState::default();
        st.open_chat(Some(Key::new("a", "t1")));
        st.on_reader_changed(Some((Key::new("a", "t2"), "New subject".into())));
        assert_eq!(st.scope, AiChatScope::PinnedThread(Key::new("a", "t1")));
        assert_eq!(st.scope_suggestion, Some((Key::new("a", "t2"), "New subject".into())));
    }

    #[test]
    fn sanitize_streaming_text_holds_incomplete_citation() {
        assert_eq!(sanitize_streaming_text("See receipt [1"), "See receipt ");
        assert_eq!(sanitize_streaming_text("See receipt [1]"), "See receipt [1]");
        assert_eq!(sanitize_streaming_text("Plain text"), "Plain text");
    }

    #[test]
    fn awaiting_run_start_blocks_double_submit_and_cancel_rejects_stale_tokens() {
        let mut st = UnifiedSidebarState::default();
        st.open_chat(None);

        // Immediately after begin_user_turn, is_streaming() is true even before AiChatStarted lands.
        let _req = st.begin_user_turn("Find invoices".to_owned(), 1000);
        assert!(st.awaiting_run_start);
        assert!(st.is_streaming());
        assert_eq!(st.streaming_step.as_deref(), Some("Searching your mail…"));

        // Run starts, emits one token, then user clicks Stop (cancel_active_run).
        st.mark_run_started("run-old".to_owned(), "sess-1".to_owned());
        assert!(!st.awaiting_run_start);
        assert!(st.apply_chat_event("run-old", &AiChatEvent::Token { seq: 0, text: "Partial ".into() }));
        assert_eq!(st.cancel_active_run(), Some("run-old".to_owned()));
        assert!(!st.is_streaming());
        assert_eq!(st.messages.len(), 2);
        assert_eq!(st.messages[1].status, AiChatMessageStatus::Cancelled);

        // Late tokens / Done from the cancelled run MUST be rejected (never re-adopted!).
        assert!(!st.apply_chat_event("run-old", &AiChatEvent::Token { seq: 1, text: "stale".into() }));
        assert!(!st.apply_chat_event("run-old", &AiChatEvent::Done { seq: 2, message_id: "m-old".into() }));
        assert!(!st.is_streaming());
        assert_eq!(st.messages.len(), 2);

        // Even while awaiting a NEW turn's start, stale tokens from run-old stay rejected!
        let _req2 = st.begin_user_turn("Second question".to_owned(), 2000);
        assert!(st.awaiting_run_start);
        assert!(!st.apply_chat_event("run-old", &AiChatEvent::Token { seq: 3, text: "zombie".into() }));
        assert!(st.streaming_run_id.is_none());
        assert!(st.awaiting_run_start);

        // New chat cancels/abandons the pending run; late AiChatStarted & tokens from abandoned run are ignored.
        st.mark_run_started("run-2".to_owned(), "sess-1".to_owned());
        assert_eq!(st.cancel_active_run(), Some("run-2".to_owned()));
        st.new_chat(None);
        assert!(!st.is_streaming());
        assert!(!st.apply_chat_event("run-2", &AiChatEvent::Token { seq: 0, text: "leaked".into() }));
        assert!(st.messages.is_empty());

        // Cancel BEFORE AiChatStarted arrives also rejects late AiChatStarted + events.
        let _req3 = st.begin_user_turn("Third question".to_owned(), 3000);
        assert_eq!(st.cancel_active_run(), None);
        assert!(!st.awaiting_run_start);
        st.mark_run_started("run-late".to_owned(), "sess-late".to_owned());
        assert!(st.streaming_run_id.is_none());
        assert!(st.active_session_id.is_none());
        assert!(!st.apply_chat_event("run-late", &AiChatEvent::Token { seq: 0, text: "nope".into() }));
    }

    #[test]
    fn reopen_session_cancels_active_stream_and_loads_target_session() {
        let mut st = UnifiedSidebarState::default();
        st.sessions = vec![
            AiChatSession {
                id: "sess-a".into(),
                title: "unpaid invoices".into(),
                preview: "You have two unpaid invoices.".into(),
                created_ms: 1000,
                updated_ms: 2000,
                message_count: 2,
                scope: AiChatScope::AllMail,
            },
            AiChatSession {
                id: "sess-b".into(),
                title: "flight confirmation".into(),
                preview: "ANA NH 107 departs Jan 11.".into(),
                created_ms: 3000,
                updated_ms: 4000,
                message_count: 2,
                scope: AiChatScope::PinnedThread(Key::new("acct", "flight-1")),
            },
        ];

        // Start a streaming turn on sess-a, queue a follow-up, then switch to Search empty state.
        st.open_chat(None);
        let _req = st.begin_user_turn("Check invoices".into(), 1000);
        st.mark_run_started("run-a".into(), "sess-a".into());
        st.apply_chat_event("run-a", &AiChatEvent::Token { seq: 0, text: "Checking…".into() });
        st.queued_followup = Some("And receipts?".into());
        st.confirming_proposal_id = Some("prop-1".into());
        st.switch_to_search();

        // Clicking sess-b in Recent chats cancels run-a, switches to AiChat, sets scope & clears stale state.
        let cancelled = st.reopen_session("sess-b".into());
        assert_eq!(cancelled.as_deref(), Some("run-a"));
        assert_eq!(st.mode, SidebarMode::AiChat);
        assert!(st.open);
        assert_eq!(st.active_session_id.as_deref(), Some("sess-b"));
        assert_eq!(st.scope, AiChatScope::PinnedThread(Key::new("acct", "flight-1")));
        assert!(st.messages.is_empty());
        assert!(st.queued_followup.is_none());
        assert!(st.confirming_proposal_id.is_none());
        assert!(!st.is_streaming());
        // Late tokens from cancelled run-a are rejected.
        assert!(!st.apply_chat_event("run-a", &AiChatEvent::Token { seq: 1, text: "stale".into() }));

        // Once messages load, reopening the same session from Search preserves them without flashing empty.
        st.load_session(
            "sess-b".into(),
            vec![AiChatMessage {
                id: "m1".into(),
                session_id: "sess-b".into(),
                role: AiChatRole::User,
                text: "Find flight".into(),
                scope: AiChatScope::AllMail,
                citations: vec![],
                proposals: vec![],
                status: AiChatMessageStatus::Done,
                created_ms: 3000,
                model: None,
                stays_here: false,
            }],
        );
        st.switch_to_search();
        assert_eq!(st.reopen_session("sess-b".into()), None);
        assert_eq!(st.mode, SidebarMode::AiChat);
        assert_eq!(st.messages.len(), 1);
    }

    #[test]
    fn delete_session_from_empty_state_keeps_search_mode_and_cancels_active_run() {
        let mut st = UnifiedSidebarState::default();
        st.sessions = vec![
            AiChatSession {
                id: "sess-1".into(),
                title: "first".into(),
                preview: "answer 1".into(),
                created_ms: 1000,
                updated_ms: 2000,
                message_count: 2,
                scope: AiChatScope::AllMail,
            },
            AiChatSession {
                id: "sess-2".into(),
                title: "second".into(),
                preview: "answer 2".into(),
                created_ms: 3000,
                updated_ms: 4000,
                message_count: 2,
                scope: AiChatScope::AllMail,
            },
        ];

        st.open_chat(None);
        let _req = st.begin_user_turn("Hello".into(), 1000);
        st.mark_run_started("run-1".into(), "sess-1".into());
        st.switch_to_search();
        assert_eq!(st.mode, SidebarMode::SearchAndCommands);

        // Deleting non-active session keeps active session & stream intact.
        assert_eq!(st.delete_session("sess-2"), None);
        assert_eq!(st.sessions.len(), 1);
        assert_eq!(st.active_session_id.as_deref(), Some("sess-1"));
        assert!(st.is_streaming());
        assert_eq!(st.mode, SidebarMode::SearchAndCommands);

        // Deleting active session cancels its stream and clears transcript while STAYING in SearchAndCommands.
        assert_eq!(st.delete_session("sess-1").as_deref(), Some("run-1"));
        assert!(st.sessions.is_empty());
        assert!(st.active_session_id.is_none());
        assert!(st.messages.is_empty());
        assert!(!st.is_streaming());
        assert_eq!(st.mode, SidebarMode::SearchAndCommands);
    }

    #[test]
    fn reset_to_ask_cancels_stream_returns_to_mode_a_and_starts_fresh_session() {
        let mut st = UnifiedSidebarState::default();
        st.open_chat(None);
        let _req1 = st.begin_user_turn("First question".into(), 1000);
        st.mark_run_started("run-1".into(), "sess-1".into());
        st.apply_chat_event("run-1", &AiChatEvent::Token { seq: 0, text: "Partial".into() });
        st.chat_draft = "Draft".into();
        st.queued_followup = Some("Queued".into());
        st.history_open = true;

        // Clicking `+` cancels active run, clears session, and transitions to default Ask (Mode A).
        let cancelled = st.reset_to_ask(None);
        assert_eq!(cancelled.as_deref(), Some("run-1"));
        assert!(st.open);
        assert_eq!(st.mode, SidebarMode::SearchAndCommands);
        assert!(st.active_session_id.is_none());
        assert!(st.messages.is_empty());
        assert!(st.chat_draft.is_empty());
        assert!(st.query.is_empty());
        assert!(st.queued_followup.is_none());
        assert!(!st.history_open);
        assert!(!st.is_streaming());
        assert!(!st.has_chat_history());
        // Late tokens from cancelled run are still rejected.
        assert!(!st.apply_chat_event("run-1", &AiChatEvent::Token { seq: 1, text: "stale".into() }));

        // Submitting a new query from Mode A cleanly creates a fresh chat (`session_id: None`).
        let req2 = st.begin_user_turn("Fresh question".into(), 2000);
        assert_eq!(req2.session_id, None);
        assert_eq!(req2.text, "Fresh question");
        assert_eq!(st.mode, SidebarMode::AiChat);
        assert_eq!(st.messages.len(), 1);
    }

    #[test]
    fn history_popover_toggles_and_dismisses_on_escape_or_session_pick() {
        let mut st = UnifiedSidebarState::default();
        st.sessions = vec![AiChatSession {
            id: "sess-1".into(),
            title: "when is my united flight".into(),
            preview: "Your next United flight is UA 5...".into(),
            created_ms: 1000,
            updated_ms: 2000,
            message_count: 2,
            scope: AiChatScope::AllMail,
        }];
        st.open_chat(None);
        assert!(!st.history_open);

        // Toggle open & closed in AiChat mode.
        assert!(st.toggle_history());
        assert!(st.history_open);
        assert!(!st.toggle_history());
        assert!(!st.history_open);

        // Esc dismisses open history popover without cancelling or leaving chat.
        assert!(st.toggle_history());
        assert_eq!(st.handle_escape(), EscOutcome::DismissedPopover);
        assert!(!st.history_open);
        assert_eq!(st.mode, SidebarMode::AiChat);
        assert!(st.open);

        // Selecting a session from history switches to it and closes the popover.
        assert!(st.toggle_history());
        assert!(st.history_open);
        let _ = st.reopen_session("sess-1".into());
        assert!(!st.history_open);
        assert_eq!(st.active_session_id.as_deref(), Some("sess-1"));
        assert_eq!(st.mode, SidebarMode::AiChat);
    }
}
