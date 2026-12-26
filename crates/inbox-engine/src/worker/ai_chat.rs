//! Aplos: the AI chat sidebar's commands, streaming off-actor runs, cancellation, and
//! persistence (`ai_chat_sessions`, `ai_chat_messages`).
//!
//! Runs both:
//! - Live multi-provider streaming LLM mode (when a provider key or local Ollama is configured)
//! - Live `DemoAiChatBackend` (when no API key is configured): runs real local SQLite FTS5
//!   (`mail_fts`) + `triage_fts` + active/pinned scope retrieval and streams grounded answers
//!   with clickable `[1]`/`[2]`/`[3]` `AiCitation`s and tainted-checked `AiProposedAction`s.

use super::*;
use crate::ai::{
    chat_engine::{self, ChatRunParams, ChatRunSettlement},
    provider::{self, CancelToken},
};

/// Maximum concurrent active AI chat runs tracked by the worker.
const MAX_ACTIVE_CHAT_RUNS: usize = 8;

impl Worker {
    /// Start a streaming multi-turn AI chat turn off the actor.
    pub(super) fn aplos_chat_send(&mut self, id: u64, req: AiChatRequest) -> Result<()> {
        let text = req.text.trim();
        if text.is_empty() || text.len() > 16 * 1024 {
            return Err(Fault::Invalid);
        }
        if self.chat_runs.len() >= MAX_ACTIVE_CHAT_RUNS {
            return Err(Fault::Full);
        }

        let now = submission::now();
        // Resolve config & reserve interactive tokens BEFORE inserting into `chat_runs` or
        // replying `AiChatStarted`, so any store error returns cleanly with zero leaked runs and
        // zero double-reply.
        let cfg = self.store.ai_config()?;
        let live_target = if self.path == NetworkPath::Offline
            && !matches!(cfg.provider, AiProviderId::Ollama | AiProviderId::OpenCode)
        {
            None
        } else {
            self.ai_target(&cfg, None, true, true)
                .ok()
                .flatten()
        };

        let mut budget_denied = false;
        let (target, reserved_tokens) = match live_target {
            Some(t) => {
                // Interactive lane gets a 25% headroom reserve above the daily background cap.
                let est = provider::estimate_tokens(text).saturating_add(2_500);
                let interactive_cap = cfg
                    .daily_token_cap
                    .saturating_add(cfg.daily_token_cap / 4);
                if self
                    .store
                    .reserve_ai_tokens(now, "interactive", est, interactive_cap)?
                {
                    (Some(t), est)
                } else {
                    budget_denied = true;
                    (None, 0)
                }
            }
            None => (None, 0),
        };

        let session_id = match req.session_id {
            Some(s) if !s.trim().is_empty() => s,
            _ => {
                let s = uuid::Uuid::new_v4().to_string();
                let title: String = text.chars().take(60).collect();
                self.store.create_chat_session(&s, &title, &req.scope, now)?;
                s
            }
        };

        // Persist user turn.
        self.store.put_chat_message(&AiChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            role: AiChatRole::User,
            text: text.to_owned(),
            scope: req.scope.clone(),
            status: AiChatMessageStatus::Done,
            created_ms: now,
            ..AiChatMessage::default()
        })?;

        // Load multi-turn history before inserting the new streaming placeholder.
        let history = self.store.chat_messages_to_send(&session_id)?;

        let assistant_msg_id = uuid::Uuid::new_v4().to_string();
        let run_id = uuid::Uuid::new_v4().to_string();

        if budget_denied {
            // Daily budget exhausted -> persist failed turn, reply started, emit terminal error.
            self.store.put_chat_message(&AiChatMessage {
                id: assistant_msg_id,
                session_id: session_id.clone(),
                role: AiChatRole::Assistant,
                text: String::new(),
                scope: req.scope,
                status: AiChatMessageStatus::Failed,
                created_ms: now + 1,
                ..AiChatMessage::default()
            })?;
            self.reply(
                id,
                Ok(Answer::AiChatStarted(AiChatStarted {
                    run_id: run_id.clone(),
                    session_id,
                })),
            );
            self.event(Event::AiChat {
                run_id,
                event: AiChatEvent::Error {
                    seq: 0,
                    code: "budget".into(),
                    message: "Daily AI token limit reached. Raise the limit in Settings › Sorting and AI."
                        .into(),
                },
            });
            return Ok(());
        }

        // Persist streaming assistant placeholder so a crash/restart settles it cleanly (Wave 4A O5).
        self.store.put_chat_message(&AiChatMessage {
            id: assistant_msg_id.clone(),
            session_id: session_id.clone(),
            role: AiChatRole::Assistant,
            text: String::new(),
            scope: req.scope.clone(),
            status: AiChatMessageStatus::Streaming,
            created_ms: now + 1,
            ..AiChatMessage::default()
        })?;

        let cancel = CancelToken::new();
        self.chat_runs
            .insert(run_id.clone(), (session_id.clone(), cancel.clone()));

        // Answer `AiChatStarted` immediately without blocking on retrieval or LLM I/O.
        // No fallible `?` operations remain after this point.
        self.reply(
            id,
            Ok(Answer::AiChatStarted(AiChatStarted {
                run_id: run_id.clone(),
                session_id: session_id.clone(),
            })),
        );

        let params = ChatRunParams {
            dir: self.dir.clone(),
            run_id,
            session_id,
            assistant_msg_id,
            query: text.to_owned(),
            scope: req.scope,
            history,
            target,
            clock: LocalClock::now(),
            events: self.events.clone(),
            wake: self.wake.clone(),
            cancel,
        };
        let push = self.push.clone();
        tokio::spawn(async move {
            let settlement = chat_engine::run_chat(params).await;
            let _sent = push
                .send(Push::ChatSettle {
                    reserved_tokens,
                    settlement,
                })
                .await;
        });

        Ok(())
    }

    /// Settle a finished/cancelled/failed off-actor chat turn back on the single writer actor.
    pub(super) fn aplos_chat_settle(
        &mut self,
        reserved_tokens: u64,
        settlement: ChatRunSettlement,
    ) {
        self.chat_runs.remove(&settlement.run_id);
        let now = submission::now();
        if let Some(p) = settlement.provider
            && (reserved_tokens > 0 || settlement.usage.total() > 0)
        {
            let model = settlement.model.as_deref().unwrap_or("");
            let cost = provider::estimate_cost_microusd(
                p,
                model,
                settlement.usage.tokens_in,
                settlement.usage.tokens_out,
            );
            crate::log::ok_or_note(
                "settle chat tokens",
                self.store.settle_ai_tokens(
                    now,
                    "interactive",
                    p.slug(),
                    model,
                    reserved_tokens,
                    settlement.usage.tokens_in,
                    settlement.usage.tokens_out,
                    cost,
                ),
            );
        }
        crate::log::ok_or_note(
            "persist chat message",
            self.store.put_chat_message(&settlement.message),
        );
    }

    /// Stop an active streaming chat run via its `CancelToken`.
    pub(super) fn aplos_chat_cancel(&mut self, run_id: String) -> Result<Answer> {
        if run_id.is_empty() {
            return Err(Fault::Invalid);
        }
        if let Some((_, tok)) = self.chat_runs.get(&run_id) {
            tok.cancel();
        }
        Ok(Answer::Configured)
    }

    /// Every answer being written ends where it is, and asks nothing more.
    pub(super) fn stop_chats(&self) {
        for (_, stop) in self.chat_runs.values() {
            stop.cancel();
        }
    }

    /// Cancel all active chat runs cleanly during engine shutdown.
    pub(super) fn cancel_all_chats(&mut self) {
        for (_, tok) in self.chat_runs.values() {
            tok.cancel();
        }
        self.chat_runs.clear();
    }

    pub(super) fn aplos_chat_sessions(&self) -> Result<Answer> {
        Ok(Answer::AiChatSessions(self.store.chat_sessions(200)?))
    }

    pub(super) fn aplos_chat_load(&self, session_id: &str) -> Result<Answer> {
        Ok(Answer::AiChatMessages(self.store.chat_messages(session_id)?))
    }

    pub(super) fn aplos_chat_delete(&mut self, session_id: &str) -> Result<Answer> {
        self.chat_runs.retain(|_, (sess, tok)| {
            if sess == session_id {
                tok.cancel();
                false
            } else {
                true
            }
        });
        self.store.delete_chat_session(session_id)?;
        Ok(Answer::Configured)
    }
}
