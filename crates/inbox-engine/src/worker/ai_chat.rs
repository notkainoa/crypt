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

/// Why a question went to no AI, and what the person can do about it.
fn nobody_to_ask(why: &str) -> &'static str {
    match why {
        "offline" => "You're offline, so the AI can't be asked. Try again when you're connected.",
        "notConfigured" => "Connect an AI in Settings › Sorting and AI to ask about your mail.",
        "appleDoesNotAnswer" => inbox_api::APPLE_ANSWERS_NOT,
        "openCodeAway" => "OpenCode isn't running. Start it in Settings › Sorting and AI.",
        "budget" => "Today's AI limit is used up. You can raise it in Settings › Sorting and AI.",
        "auth" => "The AI key was refused. Check it in Settings › Sorting and AI.",
        _ => "The AI can't be reached. Check its address in Settings › Sorting and AI.",
    }
}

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
        let live_target = if !cfg.off && !crate::ai::apple::may_answer(cfg.provider) {
            Err("appleDoesNotAnswer")
        } else if self.path == NetworkPath::Offline
            && !cfg.provider.answers_here()
        {
            Err("offline")
        } else {
            match self.ai_target(&cfg, None, true, true) {
                Ok(Some(t)) => Ok(t),
                Ok(None) if cfg.provider == AiProviderId::OpenCode && self.open.link.on && !cfg.chat_model.is_empty() => Err("openCodeAway"),
                Ok(None) => Err("notConfigured"),
                Err(e) => Err(e.code()),
            }
        };

        // Why nobody can be asked. Only the demo answers all the same, from its made-up mail.
        let mut denied: Option<&'static str> = None;
        let mut room = chat_engine::Room::default();
        let (target, reserved_tokens) = match live_target {
            Ok(t) => {
                // What was said before in the chat goes along, also with the second request.
                let before = req.session_id.as_deref().filter(|s| !s.trim().is_empty()).map(|s| self.store.chat_messages_to_send(s)).transpose()?.unwrap_or_default();
                let before = chat_engine::history_tokens(&before);
                let est = cfg.to_reserve(provider::estimate_tokens(text).saturating_add(2_500).saturating_add(before));
                // Interactive lane gets a 25% headroom reserve above the daily background cap.
                let interactive_cap = cfg.cap_today().saturating_add(cfg.cap_today() / 4);
                // Set aside for reading more, where who answers takes that in; without it, the least.
                let most = est.saturating_add(chat_engine::MORE_TOKENS).saturating_add(before);
                if chat_engine::Room::of(t.provider, true) == chat_engine::Room::More
                    && self.store.reserve_ai_tokens(now, "interactive", most, interactive_cap)?
                {
                    room = chat_engine::Room::More;
                    (Some(t), most)
                } else if self
                    .store
                    .reserve_ai_tokens(now, "interactive", est, interactive_cap)?
                {
                    room = chat_engine::Room::of(t.provider, false);
                    (Some(t), est)
                } else {
                    denied = Some("budget");
                    (None, 0)
                }
            }
            Err(why) => {
                denied = (!self.stock_words_allowed()).then_some(why);
                (None, 0)
            }
        };

        let (session_id, history, assistant_msg_id) = match self.chat_begin(req.session_id, text, &req.scope, now, denied.is_some()) {
            Ok(begun) => begun,
            Err(e) => {
                crate::log::ok_or_note("release chat tokens", self.store.release_ai_tokens(now, "interactive", reserved_tokens));
                return Err(e);
            }
        };
        let run_id = uuid::Uuid::new_v4().to_string();

        if let Some(why) = denied {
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
                    code: why.into(),
                    message: nobody_to_ask(why).into(),
                },
            });
            return Ok(());
        }

        let cancel = CancelToken::new();
        self.chat_runs
            .insert(run_id.clone(), (session_id.clone(), cancel.clone()));
        if let Some(t) = &target {
            self.chat_asks.insert(run_id.clone(), (t.provider, t.base_url.clone()));
        }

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
            room,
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

    /// Keeps the question and an empty answer to it (a failed one when nobody can be asked, else
    /// one being written, so that a crash or restart settles it). Answers the chat, what was said in it
    /// up to and with this question, and the answer's id.
    fn chat_begin(&mut self, session: Option<String>, text: &str, scope: &AiChatScope, now: i64, denied: bool) -> Result<(String, Vec<AiChatMessage>, String)> {
        let session_id = match session {
            Some(s) if !s.trim().is_empty() => s,
            _ => {
                let s = uuid::Uuid::new_v4().to_string();
                let title: String = text.chars().take(60).collect();
                self.store.create_chat_session(&s, &title, scope, now)?;
                s
            }
        };
        self.store.put_chat_message(&AiChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            role: AiChatRole::User,
            text: text.to_owned(),
            scope: scope.clone(),
            status: AiChatMessageStatus::Done,
            created_ms: now,
            ..AiChatMessage::default()
        })?;
        let history = self.store.chat_messages_to_send(&session_id)?;
        let answer = uuid::Uuid::new_v4().to_string();
        self.store.put_chat_message(&AiChatMessage {
            id: answer.clone(),
            session_id: session_id.clone(),
            role: AiChatRole::Assistant,
            scope: scope.clone(),
            status: if denied { AiChatMessageStatus::Failed } else { AiChatMessageStatus::Streaming },
            created_ms: now + 1,
            ..AiChatMessage::default()
        })?;
        Ok((session_id, history, answer))
    }

    /// Every answer being written at one of these ends where it is, and asks nothing more.
    pub(super) fn stop_chats_at(&self, which: impl Fn(AiProviderId, &str) -> bool) {
        for (run, (_, stop)) in &self.chat_runs {
            if self.chat_asks.get(run).is_some_and(|(provider, base)| which(*provider, base)) {
                stop.cancel();
            }
        }
    }

    /// Settle a finished/cancelled/failed off-actor chat turn back on the single writer actor.
    pub(super) fn aplos_chat_settle(
        &mut self,
        reserved_tokens: u64,
        settlement: ChatRunSettlement,
    ) {
        self.chat_runs.remove(&settlement.run_id);
        self.chat_asks.remove(&settlement.run_id);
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
        } else if reserved_tokens > 0 {
            crate::log::ok_or_note("release chat tokens", self.store.release_ai_tokens(now, "interactive", reserved_tokens));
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
