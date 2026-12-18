//! Aplos: the triage and AI-settings commands, as the worker answers them.
//!
//! Wave A (contracts): everything the store keeps is answered for real here: settings, the
//! person's moves, learning signals, suggested actions' state, re-triage requests (queued) and
//! status. What needs a model or the keychain is a clean stub that Wave B1 replaces in this file
//! (the multi-provider engine in `crate::ai`, keys under `AI_SERVICE` with UUIDv4 handles):
//! `aplos_key_set`, `aplos_test_provider`, `aplos_draft_reply`, and the triage pipeline that
//! drains `triage_queue` (off the actor; commits via `Store::put_thread_triage` with its fences).
use super::*;

/// The keychain service AI provider keys are kept under (never the mail accounts' own).
pub(super) const AI_SERVICE: &str = "ly.anoma.inbox.ai";

impl Worker {
    /// The AI settings as any client may read them: a key from the provider's environment
    /// variable counts as one (Env), when no keychain key is kept.
    pub(super) fn aplos_config_view(&self) -> Result<AiConfigView> {
        let c = self.store.ai_config()?;
        let mut v = c.view(self.store.ai_tokens_today(submission::now())?);
        if v.key_source == KeySource::None && c.provider.env_var().is_some_and(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty())) {
            v.key_source = KeySource::Env;
        }
        Ok(v)
    }

    pub(super) fn aplos_config_set(&mut self, patch: AiConfigPatch) -> Result<Answer> {
        if patch.daily_token_cap.is_some_and(|c| c > 100_000_000) {
            return Err(Fault::Invalid);
        }
        self.store.patch_ai_config(&patch, submission::now())?;
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// Wave B1: keep `key` in the keychain (`AI_SERVICE`, a UUIDv4 handle recorded with
    /// `Store::set_ai_key_source`). Until then nothing is kept and the credential store is said
    /// to be unavailable; the key is dropped (zeroed) here.
    pub(super) fn aplos_key_set(&mut self, provider: AiProviderId, key: zeroize::Zeroizing<String>) -> Result<Answer> {
        let _ = (provider, AI_SERVICE);
        if key.trim().is_empty() || key.len() > 4096 {
            return Err(Fault::Invalid);
        }
        drop(key);
        Err(Fault::Credentials)
    }

    /// Forget a provider's key: its record here goes (Wave B1 also deletes the keychain item).
    pub(super) fn aplos_key_clear(&mut self, provider: AiProviderId) -> Result<Answer> {
        self.store.set_ai_key_source(provider, None, KeySource::None, submission::now())?;
        Ok(Answer::AiConfig(self.aplos_config_view()?))
    }

    /// Wave B1: one small request to the provider. Until then: not connected, and why.
    pub(super) fn aplos_test_provider(&mut self, provider: AiProviderId) -> Result<Answer> {
        Ok(Answer::AiTestResult(AiProviderTestResult { provider, ok: false, model: None, latency_ms: None, message: "notAvailable".into() }))
    }

    /// Wave B1: a reply in the person's voice from the chat model. Until then: no words, and why.
    pub(super) fn aplos_draft_reply(&mut self, key: Key, instruction: Option<String>, tone: Option<String>) -> Result<Answer> {
        let _ = (key, instruction, tone);
        Ok(Answer::AiDraft(AiDraft { text: String::new(), model: None, problem: Some("notConfigured".into()) }))
    }

    pub(super) fn aplos_status(&self) -> Result<Answer> {
        let (pending, done) = self.store.triage_counts()?;
        let c = self.store.ai_config()?;
        let used = self.store.ai_tokens_today(submission::now())?;
        Ok(Answer::TriageStatus(TriageStatus {
            // Wave B1: true while its pipeline runs.
            active: false,
            pending_count: pending,
            completed_count: done,
            paused: !c.auto_triage || used >= c.daily_token_cap,
            daily_tokens_used: used,
            daily_token_cap: c.daily_token_cap,
        }))
    }

    /// Queue conversations for triage now (the first lane); `force` marks their decisions stale
    /// so they are decided again even when nothing changed.
    pub(super) fn aplos_retriage(&mut self, keys: Vec<Key>, force: bool) -> Result<Answer> {
        if keys.is_empty() || keys.len() > MAX_RETRIAGE_KEYS {
            return Err(Fault::Invalid);
        }
        let pairs: Vec<(String, String)> = keys.iter().map(|k| (k.account.clone(), k.id.clone())).collect();
        let now = submission::now();
        if force {
            self.store.mark_triage_stale(&pairs, now)?;
        }
        self.store.enqueue_triage(&pairs, 0, if force { "forced" } else { "asked" }, now)?;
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
        self.store.record_triage_signal(&key.account, &key.id, &signal, submission::now())?;
        Ok(Answer::Configured)
    }

    /// A suggested action dismissed or done. Stale when the conversation no longer offers it (a
    /// re-triage replaced it).
    pub(super) fn aplos_action(&mut self, key: Key, action_id: String, executed: bool) -> Result<Answer> {
        if !self.store.mark_triage_action(&key.account, &key.id, &action_id, executed, submission::now())? {
            return Err(Fault::Stale);
        }
        self.aplos_changed(vec![key])?;
        Ok(Answer::Configured)
    }

    /// Rows whose triage changed: the list and reader read them again, and connections that
    /// asked (AiSubscribe) hear `Notice::Triage`.
    pub(super) fn aplos_changed(&mut self, keys: Vec<Key>) -> Result<()> {
        let accounts: Vec<String> = keys.iter().map(|k| k.account.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        self.changed(accounts, keys.clone(), false, true, true, false)?;
        let rev = self.store.triage_rev()?;
        self.notice(Notice::Triage { rev, updated: keys });
        Ok(())
    }
}
