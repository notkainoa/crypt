//! The existing five-account fixture, exposed through the same account-bound source as real data.
use inbox_core::{LocalClock, data, model as m};
use inbox_source as s;
use s::{Call, Source, SourceError};

pub struct Synthetic {
    account: m::Account,
    boxes: Vec<m::Mailbox>,
    threads: Vec<m::Thread>,
}


pub fn accounts(seed: u32, epoch_ms: i64, offset_seconds: i32, scale: usize) -> Vec<Synthetic> {
    let data = data::generate(LocalClock::new(epoch_ms, offset_seconds), seed, scale);
    let mut sources: Vec<_> = data
        .accounts
        .into_iter()
        .map(|account| Synthetic {
            boxes: data
                .mailboxes
                .iter()
                .filter(|b| b.account == account.id)
                .cloned()
                .collect(),
            account,
            threads: vec![],
        })
        .collect();
    for thread in data.threads {
        if let Some(source) = sources.iter_mut().find(|s| s.account.id == thread.account) {
            source.threads.push(thread);
        }
    }
    sources
}

/// The demo's photos that have pixels behind them (invented, made for the demo): a file's name,
/// its type and its bytes. Every other demo file is a name and a size only.
const PHOTOS: [(&str, &str, &[u8]); 4] = [
    ("IMG_2041.jpeg", "image/jpeg", include_bytes!("../photos/shopfront.jpg")),
    ("IMG_2042.jpeg", "image/jpeg", include_bytes!("../photos/bracket.jpg")),
    ("IMG_2043.jpeg", "image/jpeg", include_bytes!("../photos/oldsign.jpg")),
    ("IMG_2047.jpeg", "image/jpeg", include_bytes!("../photos/dusk.jpg")),
];

fn photo(name: &str) -> Option<(&'static str, &'static [u8])> {
    PHOTOS.iter().find(|(n, ..)| *n == name).map(|(_, mime, bytes)| (*mime, *bytes))
}

/// The demo mailbox's source for one account, by its id.
pub fn account(seed: u32, epoch_ms: i64, offset_seconds: i32, scale: usize, id: &str) -> Option<Synthetic> {
    accounts(seed, epoch_ms, offset_seconds, scale).into_iter().find(|s| s.account.id.as_str() == id)
}

fn actor(a: &m::Address) -> s::Actor {
    s::Actor {
        name: a.name.clone(),
        endpoint: Some(a.email.clone()),
    }
}
fn body(m: &m::Message) -> (&str, &str) {
    match &m.body {
        m::Body::Plain(x) => ("text/plain", x),
        m::Body::Html(x) => ("text/html", x),
    }
}
/// `new`: one of an unread conversation's messages since the person last wrote in it (every one,
/// where they never did; its newest, where they wrote last), so a demo conversation can have one
/// new message or several.
fn entry(t: &m::Thread, m: &m::Message, newest: bool, new: bool) -> s::Entry {
    let (mime, raw) = body(m);
    let mut parts = vec![s::Part {
                   charset:None,cid:None,
        key: format!("{}/body", m.id),
        media_type: mime.into(),
        filename: None,
        bytes: raw.len() as u64,
        size_estimated: false,
        downloadable: true,
    }];
    parts.extend(m.attachments.iter().map(|p| {
        let real = photo(&p.name);
        s::Part {
            charset: None,
            cid: None,
            key: p.id.clone(),
            media_type: real.map_or("application/octet-stream", |(mime, _)| mime).into(),
            filename: Some(p.name.clone()),
            bytes: real.map_or(p.size, |(_, b)| b.len() as u64),
            size_estimated: false,
            downloadable: real.is_some(),
        }
    }));
    s::Entry {
        size_estimate: None,
        key: m.id.to_string(),
        conversation: t.id.to_string(),
        author: actor(&m.from),
        to: m.to.iter().map(actor).collect(),
        cc: m.cc.iter().map(actor).collect(),
        date_ms: m.date_ms,
        preview: m.preview.clone(),
        unread: new && t.unread,
        starred: newest && t.starred,
        collections: t.mailboxes.iter().map(ToString::to_string).collect(),
        parts,
        quoted: m
            .quoted
            .as_ref()
            .map(|q| (q.attribution.clone(), q.text.clone())),
        invite: m.invite.as_ref().map(|i| s::Invite {
            title: i.title.clone(),
            start_ms: i.start_ms,
            end_ms: i.end_ms,
            location: i.location.clone(),
        }),
    }
}

const STREAM: &str = "seed/v1";
impl Source for Synthetic {
    fn discover(&self) -> Call<'_, s::Discovery> {
        Box::pin(async {
            let a = &self.account;
            let labels = a.filing == m::Filing::Labels;
            Ok(s::Discovery {
                account: a.id.to_string(),
                name: a.name.clone(),
                source_kind: "synthetic".into(),
                identity: s::Actor {
                    name: a.owner_name.clone(),
                    endpoint: Some(a.address.clone()),
                },
                mark_hue: a.mark_hue,
                filing: if labels {
                    s::Filing::Labels
                } else {
                    s::Filing::Folders
                },
                collections: self
                    .boxes
                    .iter()
                    .map(|b| s::Collection {
                        key: b.id.to_string(),
                        name: b.name.clone(),
                        role: match b.role {
                            m::MailboxRole::Inbox => s::Role::Inbox,
                            m::MailboxRole::Trash => s::Role::Trash,
                            m::MailboxRole::Archive if labels => s::Role::All,
                            m::MailboxRole::Archive => s::Role::Archive,
                            m::MailboxRole::Custom => s::Role::Custom,
                        },
                    })
                    .collect(),
                capabilities: vec![
                    (s::Feature::Threads, s::Support::Native),
                    (s::Feature::Archive, s::Support::LocalOnly),
                    (s::Feature::Parts, s::Support::Native),
                ],
                stream: STREAM.into(),
                label_colors: vec![],
            })
        })
    }
    fn pull(&self, r: s::PullRequest) -> Call<'_, s::ChangePage> {
        Box::pin(async move {
            if r.stream != STREAM || r.page_size == 0 {
                return Err(SourceError::InvalidCheckpoint);
            }
            if let Some(checkpoint) = r.progress.checkpoint {
                if checkpoint != STREAM || r.progress.continuation.is_some() {
                    return Err(SourceError::InvalidCheckpoint);
                }
                return Ok(s::ChangePage {
                    changes: vec![],
                    end: s::PageEnd::Complete(checkpoint),
                });
            }
            let from: usize = r
                .progress
                .continuation
                .map(|c| c.parse())
                .transpose()
                .map_err(|_| SourceError::InvalidCheckpoint)?
                .unwrap_or(0);
            let rest = self
                .threads
                .get(from..)
                .ok_or(SourceError::InvalidCheckpoint)?;
            let num = rest.len().min(r.page_size.min(100));
            let mut changes = vec![];
            for t in &rest[..num] {
                changes.push(s::Change::Conversation(s::Conversation {
                    key: t.id.to_string(),
                    title: t.subject.clone(),
                    last_ms: t.last_ms,
                    category: format!("{:?}", t.category),
                    team: t.team,
                }));
                let me = &self.account.address;
                let first_new = t.messages.iter().rposition(|m| m.from.email.eq_ignore_ascii_case(me)).map_or(0, |i| i + 1).min(t.messages.len().saturating_sub(1));
                changes.extend(
                    t.messages
                        .iter()
                        .enumerate()
                        .map(|(i, m)| s::Change::Entry(entry(t, m, i + 1 == t.messages.len(), i >= first_new))),
                );
            }
            let next = from + num;
            let end = if next == self.threads.len() {
                s::PageEnd::Complete(STREAM.into())
            } else {
                s::PageEnd::More(next.to_string())
            };
            Ok(s::ChangePage { changes, end })
        })
    }
    fn hydrate<'a>(
        &'a self,
        r: s::PartRequest,
        sink: &'a mut dyn s::PartSink,
    ) -> Call<'a, s::PartReceipt> {
        Box::pin(async move {
            let m = self
                .threads
                .iter()
                .flat_map(|t| t.messages.iter())
                .find(|m| m.id.as_str() == r.entry)
                .ok_or(SourceError::Gone)?;
            if r.part != format!("{}/body", m.id) {
                return Err(SourceError::Unsupported);
            }
            let bytes = body(m).1.as_bytes();
            if bytes.len() > r.max_bytes {
                return Err(SourceError::Limit);
            }
            sink.write(bytes).await?;
            Ok(s::PartReceipt {
                bytes: bytes.len(),
                readable_text: Some(m.text.clone()),
                truncated: false,
            })
        })
    }
    /// A demo file with pixels behind it (`PHOTOS`); the rest have none.
    fn fetch_part<'a>(&'a self, r: s::PartRequest, sink: &'a mut dyn s::PartSink) -> Call<'a, s::PartReceipt> {
        Box::pin(async move {
            let m = self.threads.iter().flat_map(|t| t.messages.iter()).find(|m| m.id.as_str() == r.entry).ok_or(SourceError::Gone)?;
            let a = m.attachments.iter().find(|a| a.id == r.part).ok_or(SourceError::Unsupported)?;
            let (_, bytes) = photo(&a.name).ok_or(SourceError::Unsupported)?;
            if bytes.len() > r.max_bytes {
                return Err(SourceError::Limit);
            }
            sink.write(bytes).await?;
            Ok(s::PartReceipt { bytes: bytes.len(), readable_text: None, truncated: false })
        })
    }
    fn apply(&self, op: s::BoundOperation) -> Call<'_, s::ApplyReport> {
        Box::pin(async move {
            if !matches!(op.action, s::Action::Archive | s::Action::Restore) {
                return Err(SourceError::Unsupported);
            }
            if op.memberships.iter().any(|edit| {
                edit.before == edit.desired
                    || !op.targets.iter().any(|t| t.key == edit.entry)
                    || !self.boxes.iter().any(|b| b.id.as_str() == edit.collection)
            }) {
                return Err(SourceError::Unsupported);
            }
            // The committed store receipt is the authoritative state for this local-only source.
            Ok(s::ApplyReport {
                targets: op
                    .targets
                    .into_iter()
                    .map(|t| s::TargetResult {
                        outcome: if self
                            .threads
                            .iter()
                            .flat_map(|c| c.messages.iter())
                            .any(|m| m.id.as_str() == t.key)
                        {
                            s::Outcome::Changed
                        } else {
                            s::Outcome::Gone
                        },
                        key: t.key,
                        replacement: None,
                    })
                    .collect(),
            })
        })
    }
}
