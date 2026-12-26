//! The app's side of autopilot rules: what the mail model asks of the engine sent with
//! `Pending::Rule`, and the answers handed back to it (`mail/rules.rs` has the rest).

use inbox_api::{Answer, Fault};

use super::App;
use crate::backend::Pending;
use crate::mail::Overlay;
use crate::mail::rules::Ask;

impl App {
    /// Sends what the rules asked for; news held back for its second goes too once it's up.
    pub(super) fn pump_rules(&mut self) {
        let settings = *self.mail.overlay() == Overlay::Settings;
        let now = inbox_core::time::now_ms();
        self.mail.rules_mut().catch_up(settings, now);
        self.mail.rule_model_tick(now);
        for (command, ask) in self.mail.rules_mut().take_asks() {
            if self.submit(command, Pending::Rule(ask.clone())).is_none() {
                self.rule_answer(ask, Err(Fault::Closed));
            }
        }
    }

    /// Scenes only: this app's OpenCode connected to a typed server, as Settings › OpenCode
    /// does it ("Use another server…", the address and password, Connect), waiting for the
    /// engine's answer.
    pub(crate) fn scene_connect_opencode(&mut self, address: &str, password: &str) {
        let state = self.mail.opencode_mut();
        state.remote = true;
        state.address = rune::TextEdit::new(address);
        state.password = rune::TextEdit::new(password).secure();
        state.busy = true;
        let command = inbox_api::Command::ConnectOpenCode {
            address: Some(address.to_owned()),
            password: Some(zeroize::Zeroizing::new(password.to_owned())),
        };
        if self.submit(command, Pending::OpenCode).is_none() {
            self.mail.opencode_mut().busy = false;
        }
        let started = std::time::Instant::now();
        while self.mail.opencode().busy && started.elapsed() < std::time::Duration::from_secs(10) {
            self.drain(0.0, None);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Scenes only: OpenCode chosen, and mail let go to it by itself, for what it does unasked.
    pub(crate) fn scene_sort_with_opencode(&mut self, writes: &str) {
        use crate::mail::ai_state::AiReq;
        let patch = inbox_api::AiConfigPatch { provider: Some(inbox_api::AiProviderId::OpenCode), chat_model: Some(writes.to_owned()), auto_triage: Some(true), ..Default::default() };
        self.mail.ai.ask(AiReq::ConfigSet(patch));
        self.pump();
        let started = std::time::Instant::now();
        while !self.mail.ai.config.as_ref().is_some_and(|c| c.auto_triage) && started.elapsed() < std::time::Duration::from_secs(5) {
            self.drain(0.0, None);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// Scenes only: OpenCode chosen as the AI provider, as Settings' menu does it, and what the
    /// open sheet asked for landed.
    pub(crate) fn scene_choose_opencode(&mut self, sorts: &str, writes: &str) {
        use crate::mail::ai_state::AiReq;
        let id = inbox_api::AiProviderId::OpenCode;
        self.mail.ai.ask(AiReq::ConfigSet(inbox_api::AiConfigPatch { provider: Some(id), triage_model: Some(sorts.to_owned()), chat_model: Some(writes.to_owned()), ..Default::default() }));
        self.mail.ai.ask(AiReq::FetchModels { provider: id, force_refresh: false });
        self.pump();
        let started = std::time::Instant::now();
        let landed = |s: &Self| s.mail.ai.config.as_ref().is_some_and(|c| c.provider == id) && s.mail.ai.models.contains_key(&id) && s.mail.opencode().status.is_some();
        // (And a moment longer: the sheet asked for some of it as it opened, too.)
        let mut since = None;
        while started.elapsed() < std::time::Duration::from_secs(5) {
            if landed(self) && self.mail.ai.models_loading.is_empty() {
                if since.get_or_insert_with(std::time::Instant::now).elapsed() > std::time::Duration::from_millis(300) {
                    break;
                }
            } else {
                since = None;
            }
            self.drain(0.0, None);
            self.pump();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// The engine answered a rule command: the sheet closes on a kept rule, its notice shows,
    /// and what follows from it (a RunRule, a dry run's rows) is asked for at once.
    pub(super) fn rule_answer(&mut self, ask: Ask, result: Result<Answer, Fault>) {
        let before = self.mail.overlay().clone();
        let now = self.mail.last_now();
        let fx = self.mail.rule_answer(ask, result, now);
        self.run(fx, None);
        if *self.mail.overlay() != before {
            self.overlay_moved(&before);
        }
        self.pump_rules();
        self.sync_notice();
    }
}
