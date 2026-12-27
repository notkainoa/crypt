//! Knowing the mail, the worker's part: what the model of the OpenCode server the person connected
//! (Settings › OpenCode) writes or reads: a question's answer from the passages already found,
//! and a search that found nothing read as filters. Only what each says is sent, only when asked.
use super::*;
use crate::ai::provider::{TokenUsage, estimate_tokens};
use inbox_api::know::{Know, KnowAnswer};
use std::sync::atomic::Ordering;

/// The tokens a search's reading may take, set aside with the question.
const READING: u64 = 200;

impl Worker {
    /// A request of the knowing kind that isn't only a read.
    pub(super) fn know(&mut self, id: u64, k: Know) -> Result<()> {
        match k {
            Know::Write { mut asked } => {
                let off = asked.sources.iter().any(|s| self.ai_off_for(&s.row.key.account));
                let client = if asked.can_write && !asked.sources.is_empty() && !off { self.open_writer() } else { None };
                let Some(client) = client else {
                    // No connection to write with: the mail's own answer, and nothing to wait for.
                    asked.can_write = false;
                    self.reply(id, Ok(Answer::Know(KnowAnswer::Asked(asked))));
                    return Ok(());
                };
                let subjects: Vec<String> = asked.sources.iter().map(|s| self.store.mail_page_tail(&s.row.key.account, &s.row.key.id, 1).map(|(subject, ..)| subject).unwrap_or_default()).collect();
                let prompt = crate::knowing::prompt(&asked, &subjects);
                let model = self.open_writes_with().unwrap_or_default();
                let mine = self.open.generation.load(Ordering::SeqCst);
                let generation = self.open.generation.clone();
                self.jobs.spawn(async move {
                    let reply = caught_or("answer", opencode::write_text(&client, &prompt, &model), || None).await;
                    // Connected or disconnected since it was asked: the mail's own answer.
                    let reply = if generation.load(Ordering::SeqCst) == mine { reply } else { None };
                    Done::Asked { id, asked, reply }
                });
            }
            Know::Interpret { text } => {
                let text = text.trim().to_owned();
                let client = if text.is_empty() || text.len() > 512 || !self.reads_searches() { None } else { self.open_writer() };
                let prompt = crate::knowing::interpret_prompt(&text);
                // Within the day's limit, as sorting is.
                let tokens_in = estimate_tokens(&prompt);
                let reserved = tokens_in.saturating_add(READING);
                let cap = self.store.ai_config()?.daily_token_cap;
                let client = match client {
                    Some(c) if self.store.reserve_ai_tokens(submission::now(), "background", reserved, cap)? => c,
                    _ => {
                        self.reply(id, Ok(Answer::Know(KnowAnswer::Interpreted { text, query: None, read: false })));
                        return Ok(());
                    }
                };
                let model = self.open_writes_with().unwrap_or_default();
                let mine = self.open.generation.load(Ordering::SeqCst);
                let generation = self.open.generation.clone();
                self.jobs.spawn(async move {
                    let reply = caught_or("answer", opencode::write_text(&client, &prompt, &model), || None).await;
                    // (OpenCode doesn't say what it took.)
                    let usage = reply.as_deref().map_or_else(TokenUsage::default, |r| TokenUsage { tokens_in, tokens_out: estimate_tokens(r) });
                    // Connected or disconnected since it was asked: no reading, as when not connected.
                    let read = generation.load(Ordering::SeqCst) == mine;
                    let query = caught_or("answer", async { reply.as_deref().filter(|_| read).and_then(|r| crate::knowing::interpreted(&text, r)) }, || None).await;
                    Done::Interpreted { id, answer: KnowAnswer::Interpreted { text, query, read }, reserved, model, usage }
                });
            }
            // Reads: the read pool's, answered here too when they come this way.
            Know::PromiseDone { key, quote, done } => {
                self.store.promise_done(&key.account, &key.id, &quote, done, submission::now())?;
                // The other windows' and Macs' lists of them are read again.
                self.changed(vec![key.account.clone()], vec![key], false, false, true, false)?;
                self.reply(id, crate::knowing::read(&self.store, Know::Promises, false).map(Answer::Know));
            }
            k @ (Know::Ask { .. } | Know::Morning { .. } | Know::Promises | Know::Between { .. } | Know::Tender { .. }) => self.reply(id, crate::knowing::read(&self.store, k, self.path == NetworkPath::Offline).map(Answer::Know)),
        }
        Ok(())
    }
    /// Whether a search that found nothing may go to OpenCode. Return in a search asks no AI by name, so
    /// this needs what everything does that Aplos does by itself: OpenCode chosen and sorting with it on,
    /// no pause it asked for, and the AI on for some account.
    fn reads_searches(&self) -> bool {
        let paused = self.open.link.until_ms.is_some_and(|t| t > submission::now()) || Instant::now() < self.open.retry_at;
        self.open_by_itself() && !paused && self.store.ai_off_everywhere().is_ok_and(|off| !off)
    }
    /// The model's answer, or the mail's own when it gave none.
    pub(super) fn finish_asked(&mut self, id: u64, mut asked: inbox_api::know::Asked, reply: Option<String>) {
        if let Some((text, cites)) = reply.as_deref().and_then(|r| crate::knowing::written(&asked, r)) {
            asked.answer = Some(text);
            asked.cites = cites;
            asked.written = true;
            asked.known = false;
        }
        asked.can_write = false;
        self.reply(id, Ok(Answer::Know(KnowAnswer::Asked(asked))));
    }
}
