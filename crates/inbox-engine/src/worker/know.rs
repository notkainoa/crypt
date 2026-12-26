//! Knowing the mail, the worker's part: what the model of the OpenCode server the person connected
//! (Settings › OpenCode) writes or reads: a question's answer from the passages already found,
//! and a search that found nothing read as filters. Only what each says is sent, only when asked.
use super::*;
use inbox_api::know::{Know, KnowAnswer};
use std::sync::atomic::Ordering;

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
                let prompt = crate::knowing::prompt(&asked);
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
                let client = if text.is_empty() || text.len() > 512 { None } else { self.open_writer() };
                let Some(client) = client else {
                    self.reply(id, Ok(Answer::Know(KnowAnswer::Interpreted { text, query: None, read: false })));
                    return Ok(());
                };
                let prompt = crate::knowing::interpret_prompt(&text);
                let model = self.open_writes_with().unwrap_or_default();
                let mine = self.open.generation.load(Ordering::SeqCst);
                let generation = self.open.generation.clone();
                self.jobs.spawn(async move {
                    let reply = caught_or("answer", opencode::write_text(&client, &prompt, &model), || None).await;
                    // Connected or disconnected since it was asked: no reading, as when not connected.
                    if generation.load(Ordering::SeqCst) != mine {
                        return Done::FinishedCheck {
                            request: id,
                            result: Ok(Answer::Know(KnowAnswer::Interpreted { text, query: None, read: false })),
                        };
                    }
                    let query = caught_or("answer", async { reply.as_deref().and_then(|r| crate::knowing::interpreted(&text, r)) }, || None).await;
                    Done::Interpreted { id, text, query }
                });
            }
            // Reads: the read pool's, answered here too when they come this way.
            Know::PromiseDone { key, quote, done } => {
                self.store.promise_done(&key.account, &key.id, &quote, done, submission::now())?;
                // The other windows' and Macs' lists of them are read again.
                self.changed(vec![key.account.clone()], vec![key], false, false, true, false)?;
                self.reply(id, crate::knowing::read(&self.store, Know::Promises).map(Answer::Know));
            }
            k @ (Know::Ask { .. } | Know::Morning { .. } | Know::Promises | Know::Between { .. }) => self.reply(id, crate::knowing::read(&self.store, k).map(Answer::Know)),
        }
        Ok(())
    }
    /// The model's answer, or the mail's own when it gave none.
    pub(super) fn finish_asked(&mut self, id: u64, mut asked: inbox_api::know::Asked, reply: Option<String>) {
        if let Some((text, cites)) = reply.as_deref().and_then(|r| crate::knowing::written(&asked, r)) {
            asked.answer = Some(text);
            asked.cites = cites;
            asked.written = true;
        }
        asked.can_write = false;
        self.reply(id, Ok(Answer::Know(KnowAnswer::Asked(asked))));
    }
}
