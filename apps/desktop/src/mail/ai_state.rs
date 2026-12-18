//! Aplos: what the app holds of the engine's AI pushes, between the engine and the views: triage's
//! progress, the newest triage revision (a row cache's key part: `parts/list.rs` memo keys and
//! `virtual_rows_version`), and a running chat turn's events in order. Wave A keeps the contract;
//! the views read it (Wave B3 rows, B4 reader, B5 chat sidebar).
use inbox_api::{
    AiChatEvent, AiChatMessage, AiChatRequest, AiChatSession, AiChatStarted, AiConfigPatch, AiConfigView, AiDraft, AiProviderId, AiProviderTestResult, Answer, Command, Fault, Key, SearchPage, TriageFeedback, TriageProgress, TriageStatus,
};
use std::collections::VecDeque;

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
    Status,
    Retriage { keys: Vec<Key>, force: bool },
    Feedback(TriageFeedback),
    Signal { key: Key, signal: String },
    DismissAction { key: Key, action_id: String },
    MarkExecuted { key: Key, action_id: String },
    ChatSend(AiChatRequest),
    ChatCancel { run_id: String },
    ChatSessions,
    ChatLoad { session_id: String },
    ChatDelete { session_id: String },
    DraftReply { key: Key, instruction: Option<String>, tone: Option<String> },
    UnifiedSearch { query: String, limit: usize },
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
            AiReq::Status => Command::TriageStatus,
            AiReq::Retriage { keys, force } => Command::TriageRetriage { thread_keys: keys, force },
            AiReq::Feedback(f) => Command::TriageFeedback(f),
            AiReq::Signal { key, signal } => Command::TriageRecordSignal { thread_key: key, signal },
            AiReq::DismissAction { key, action_id } => Command::TriageDismissAction { thread_key: key, action_id },
            AiReq::MarkExecuted { key, action_id } => Command::TriageMarkActionExecuted { thread_key: key, action_id },
            AiReq::ChatSend(r) => Command::AiChatSend(r),
            AiReq::ChatCancel { run_id } => Command::AiChatCancel { run_id },
            AiReq::ChatSessions => Command::AiChatSessions,
            AiReq::ChatLoad { session_id } => Command::AiChatLoad { session_id },
            AiReq::ChatDelete { session_id } => Command::AiChatDelete { session_id },
            AiReq::DraftReply { key, instruction, tone } => Command::AiDraftReply { thread_key: key, instruction, tone },
            AiReq::UnifiedSearch { query, limit } => Command::AiUnifiedSearch { query, limit },
        }
    }
}

/// The most chat events kept unread before the oldest go (a view drains them every frame).
const CHAT_BACKLOG: usize = 4096;

#[derive(Default)]
pub struct AiState {
    /// Triage's last progress (None before any).
    pub progress: Option<TriageProgress>,
    /// The newest triage revision heard (Notice::Triage or progress): bump row caches on change.
    pub triage_rev: u64,
    /// Conversations whose triage changed since a view last took them.
    pub updated: Vec<Key>,
    /// Chat events not yet taken by the sidebar: (run id, event), in order.
    chat: VecDeque<(String, AiChatEvent)>,
    /// Requests views asked, not yet handed to the engine (`take_asks`).
    asks: Vec<AiReq>,
    /// The latest answers, as the engine gave them (None before any).
    pub config: Option<AiConfigView>,
    pub status: Option<TriageStatus>,
    pub test: Option<AiProviderTestResult>,
    pub sessions: Option<Vec<AiChatSession>>,
    /// A loaded chat: its id and turns.
    pub messages: Option<(String, Vec<AiChatMessage>)>,
    /// The running chat turn, once started.
    pub started: Option<AiChatStarted>,
    /// The last AI-written reply, and the conversation it is for.
    pub draft: Option<(Key, AiDraft)>,
    /// The last unified search: its words and page.
    pub search: Option<(String, SearchPage)>,
    /// The last request that failed, and why (a view says so and clears it).
    pub fault: Option<Fault>,
    /// Bumped whenever an answer lands (a view's memo key part).
    pub rev: u64,
}

impl std::fmt::Debug for AiReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        f.write_str(match self {
            AiReq::KeySet { .. } => "AiReq::KeySet",
            _ => "AiReq",
        })
    }
}

impl AiState {
    /// Triage's progress, as the engine said it.
    pub fn progress(&mut self, p: TriageProgress) {
        self.triage_rev = self.triage_rev.max(p.triage_rev);
        self.progress = Some(p);
    }

    /// Triage changed these rows at `rev` (Notice::Triage).
    pub fn triage(&mut self, rev: u64, updated: Vec<Key>) {
        self.triage_rev = self.triage_rev.max(rev);
        for k in updated {
            if !self.updated.contains(&k) {
                self.updated.push(k);
            }
        }
        if self.updated.len() > 512 {
            self.updated.drain(..self.updated.len() - 512);
        }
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

    /// Ask the engine (sent with the app's next requests).
    pub fn ask(&mut self, r: AiReq) {
        self.asks.push(r);
    }

    /// The requests to send now.
    pub fn take_asks(&mut self) -> Vec<AiReq> {
        std::mem::take(&mut self.asks)
    }

    /// A request that couldn't be sent: asked again with the next ones (a key is never kept).
    pub fn unsent(&mut self, r: AiReq) {
        if !matches!(r, AiReq::KeySet { .. } | AiReq::ChatSend(_)) {
            self.asks.push(r);
        }
    }

    /// The engine's answer to one request.
    pub fn answered(&mut self, req: AiReq, result: Result<Answer, Fault>) {
        self.rev += 1;
        let answer = match result {
            Ok(a) => a,
            Err(f) => {
                self.fault = Some(f);
                return;
            }
        };
        match (req, answer) {
            (_, Answer::AiConfig(c)) => self.config = Some(c),
            (_, Answer::TriageStatus(s)) => self.status = Some(s),
            (_, Answer::AiTestResult(t)) => self.test = Some(t),
            (_, Answer::AiChatSessions(s)) => self.sessions = Some(s),
            (AiReq::ChatLoad { session_id }, Answer::AiChatMessages(m)) => self.messages = Some((session_id, m)),
            (_, Answer::AiChatStarted(s)) => self.started = Some(s),
            (AiReq::DraftReply { key, .. }, Answer::AiDraft(d)) => self.draft = Some((key, d)),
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
        s.answered(AiReq::ConfigGet, Ok(Answer::AiConfig(AiConfigView::default())));
        assert!(s.config.is_some() && s.rev == 1);
        assert!(matches!(AiReq::Status.command(), Command::TriageStatus));
    }
}
