//! Aplos: the AI chat sidebar's commands, as the worker answers them.
//!
//! Wave A (contracts): kept chats are answered from the store (`ai_chat_sessions`,
//! `ai_chat_messages`). Wave B2 replaces `aplos_chat_send` / `aplos_chat_cancel` here with the
//! real run: retrieval, streaming off the actor, citations, proposals behind the taint gate. A
//! run's events go out as `Event::AiChat { run_id, event }` (the service routes them to the
//! connection that sent the turn alone).
use super::*;

impl Worker {
    /// Wave B2: start a real run. Until then the turn is kept (a new chat when none is named), and
    /// a run answers at once with one `Error { code: "notConfigured" }` event, so the app's whole
    /// path (started, events, end) works.
    pub(super) fn aplos_chat_send(&mut self, id: u64, req: AiChatRequest) -> Result<()> {
        let text = req.text.trim();
        if text.is_empty() || text.len() > 16 * 1024 {
            return Err(Fault::Invalid);
        }
        let now = submission::now();
        let session_id = match req.session_id {
            Some(s) => s,
            None => {
                let s = uuid::Uuid::new_v4().to_string();
                let title: String = text.chars().take(60).collect();
                self.store.create_chat_session(&s, &title, &req.scope, now)?;
                s
            }
        };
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
        let run_id = uuid::Uuid::new_v4().to_string();
        self.reply(id, Ok(Answer::AiChatStarted(AiChatStarted { run_id: run_id.clone(), session_id })));
        self.event(Event::AiChat { run_id, event: AiChatEvent::Error { seq: 0, code: "notConfigured".into(), message: "The assistant isn't set up yet.".into() } });
        Ok(())
    }

    /// Wave B2: stop the run (its last event `Cancelled`). Until then no run outlives its start.
    pub(super) fn aplos_chat_cancel(&mut self, run_id: String) -> Result<Answer> {
        if run_id.is_empty() {
            return Err(Fault::Invalid);
        }
        Ok(Answer::Configured)
    }

    pub(super) fn aplos_chat_sessions(&self) -> Result<Answer> {
        Ok(Answer::AiChatSessions(self.store.chat_sessions(200)?))
    }

    pub(super) fn aplos_chat_load(&self, session_id: &str) -> Result<Answer> {
        Ok(Answer::AiChatMessages(self.store.chat_messages(session_id)?))
    }

    pub(super) fn aplos_chat_delete(&mut self, session_id: &str) -> Result<Answer> {
        self.store.delete_chat_session(session_id)?;
        Ok(Answer::Configured)
    }
}
