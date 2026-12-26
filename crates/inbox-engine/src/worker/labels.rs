//! Gmail labels: create, rename (nested labels move with their parent), delete (said first by
//! LabelImpact), each undoable from the journal (inbox_store::labels).
use super::*;

pub(super) enum LabelJob {
    Create { name: String },
    Rename { label: String, before: String, after: String, nested: Vec<(String, String, String)> },
    Delete { label: String, name: String },
    Undo { group: i64, changes: Vec<inbox_store::labels::LabelChange> },
}
pub(super) enum LabelDone {
    Created(String),
    Renamed,
    Deleted,
    /// Undone; for an undone delete, the label made again.
    Undone(Option<String>),
}
impl Worker {
    fn gmail_for(&mut self, a: &str) -> Result<source_gmail::Gmail> {
        self.require_mail_writes(a)?;
        match self.remote(a)? {
            google::Remote::Google(c, api) => Ok(source_gmail::Gmail::new(api, c.id, Some(c.email), vec![])),
            // IMAP folders: real IMAP writes are off; not built this round.
            _ => Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "labelsGmailOnly"))),
        }
    }
    pub(super) fn label_command(&mut self, id: u64, a: String, job: LabelJob) -> Result<()> {
        let g = self.gmail_for(&a)?;
        self.jobs.spawn(async move {
            let result = caught("label", async {
                Lane::new(Priority::Interactive)
                .run(async {
                    Ok(match &job {
                        LabelJob::Create { name } => LabelDone::Created(g.create_label(name).await?),
                        LabelJob::Rename { label, after, nested, .. } => {
                            g.rename_label(label, after).await?;
                            for (k, _, to) in nested {
                                g.rename_label(k, to).await?;
                            }
                            LabelDone::Renamed
                        }
                        LabelJob::Delete { label, .. } => {
                            g.delete_label(label).await?;
                            LabelDone::Deleted
                        }
                        LabelJob::Undo { changes, .. } => {
                            let mut made = None;
                            for c in changes {
                                match c.kind.as_str() {
                                    "create" => g.delete_label(&c.label).await?,
                                    "rename" => g.rename_label(&c.label, c.before.as_deref().unwrap_or_default()).await?,
                                    _ => made = Some(g.create_label(c.before.as_deref().unwrap_or_default()).await?),
                                }
                            }
                            LabelDone::Undone(made)
                        }
                    })
                })
                .await
                .map_err(|e: s::SourceError| Fault::from(e))
            })
            .await;
            Done::Label { id, a, job, result }
        });
        Ok(())
    }
    pub(super) fn finish_label(&mut self, id: u64, a: String, job: LabelJob, result: Result<LabelDone>) {
        let now = submission::now();
        let r = result.and_then(|done| -> Result<Answer> {
            let answer = match (job, done) {
                (LabelJob::Create { name }, LabelDone::Created(key)) => {
                    let undo = self.store.label_created(&a, &key, &name, None, now)?;
                    Answer::Label { undo, label: key }
                }
                (LabelJob::Rename { label, before, after, nested }, LabelDone::Renamed) => {
                    let undo = self.store.label_renamed(&a, &label, &before, &after, None, now)?;
                    for (k, from, to) in nested {
                        self.store.label_renamed(&a, &k, &from, &to, Some(undo), now)?;
                    }
                    Answer::Label { undo, label }
                }
                (LabelJob::Delete { label, name }, LabelDone::Deleted) => {
                    let undo = self.store.label_deleted(&a, &label, &name, now)?;
                    Answer::Label { undo, label }
                }
                (LabelJob::Undo { group, changes }, LabelDone::Undone(made)) => {
                    self.store.label_undone(group)?;
                    let mut label = String::new();
                    for c in &changes {
                        label = c.label.clone();
                        match c.kind.as_str() {
                            "create" => {
                                let g = self.store.label_deleted(&a, &c.label, c.after.as_deref().unwrap_or_default(), now)?;
                                self.store.label_undone(g)?;
                            }
                            "rename" => {
                                let g = self.store.label_renamed(&a, &c.label, c.after.as_deref().unwrap_or_default(), c.before.as_deref().unwrap_or_default(), None, now)?;
                                self.store.label_undone(g)?;
                            }
                            _ => {
                                // The label again (a new id), and on the messages that had it.
                                let key = made.clone().ok_or(Fault::Invalid)?;
                                let g = self.store.label_created(&a, &key, c.before.as_deref().unwrap_or_default(), None, now)?;
                                self.store.label_undone(g)?;
                                let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
                                for m in &c.members {
                                    if let Some(conv) = self.store.conversation_for(&a, m)? {
                                        by.entry(conv).or_default().push(m.clone());
                                    }
                                }
                                let targets: Vec<(String, Vec<String>)> = by.into_iter().collect();
                                if self.store.queue_mail_many(&a, &targets, &inbox_store::outbox::MailAction::Label { collection: key.clone(), apply: true }, now)?.is_some() {
                                    self.schedule_mail(&a)?;
                                }
                                label = key;
                            }
                        }
                    }
                    Answer::Label { undo: group, label }
                }
                _ => return Err(Fault::Invalid),
            };
            self.changed(vec![a.clone()], vec![], true, true, false, true)?;
            Ok(answer)
        });
        // A label a snooze made (round 11): its snoozes go on.
        if id == super::later::LABEL_FOR_SNOOZE {
            return self.snooze_label_made(&a, &r);
        }
        if id == super::autopilot::LABEL_FOR_RULE {
            crate::log::ok_or_note("rule label not made", r);
            return;
        }
        self.reply(id, r);
    }
}
