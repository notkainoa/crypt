//! The existing five-account fixture, exposed through the same account-bound source as real data,
//! enriched with realistic mail headers (`List-Unsubscribe`, `Signals`, DKIM auth), downloadable
//! PDF/CSV/ICS/JPEG attachments, and cohesive Aplos RAG showcase clusters.
mod attachments;
mod loud;
mod showcase;

use inbox_core::{LocalClock, data, model as m};
use inbox_source as s;
use s::{Call, Source, SourceError};

pub struct Synthetic {
    account: m::Account,
    boxes: Vec<m::Mailbox>,
    threads: Vec<m::Thread>,
}

pub fn accounts(seed: u32, epoch_ms: i64, offset_seconds: i32, scale: usize) -> Vec<Synthetic> {
    let clock = LocalClock::new(epoch_ms, offset_seconds);
    let data = data::generate(clock, seed, scale);
    let mut extra = if scale == 1 {
        showcase::threads(&clock, &data.accounts)
    } else {
        Vec::new()
    };
    if let Some(n) = s::lab_var!("INBOX_DEMO_LOUD").ok().and_then(|v| v.parse::<usize>().ok()) {
        extra.extend(loud::threads(&clock, &data.accounts, n.min(50_000)));
    }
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
    for thread in data.threads.into_iter().chain(extra) {
        if let Some(source) = sources.iter_mut().find(|s| s.account.id == thread.account) {
            source.threads.push(thread);
        }
    }
    for source in &mut sources {
        source.threads.sort_by_key(|t| std::cmp::Reverse(t.last_ms));
    }
    sources
}

/// The demo mailbox's source for one account, by its id.
pub fn account(
    seed: u32,
    epoch_ms: i64,
    offset_seconds: i32,
    scale: usize,
    id: &str,
) -> Option<Synthetic> {
    accounts(seed, epoch_ms, offset_seconds, scale)
        .into_iter()
        .find(|s| s.account.id.as_str() == id)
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

fn email_domain(email: &str) -> &str {
    email.split_once('@').map_or("example", |(_, d)| d)
}

fn is_impostor_sender(email: &str) -> bool {
    let lower = email.to_ascii_lowercase();
    lower.ends_with("@p0stbox.example") || lower == "ana.ruiz.desk@quickpost.example"
}

fn mail_headers(t: &m::Thread, idx: usize) -> s::MailHeaders {
    let m = &t.messages[idx];
    let domain = email_domain(&m.from.email);
    let mid = format!("<{}@{domain}>", m.id);
    let refs = t.messages[..idx]
        .iter()
        .map(|prev| format!("<{}@{}>", prev.id, email_domain(&prev.from.email)))
        .collect();
    let has_unsub = matches!(
        t.category,
        m::Category::Newsletters | m::Category::Promotions | m::Category::Social
    );
    let unsubscribe = has_unsub.then(|| {
        format!(
            "<https://{domain}/unsubscribe/{}>, <mailto:unsubscribe@{domain}?subject=unsubscribe>",
            m.id
        )
    });
    let is_forge = m.from.email.eq_ignore_ascii_case("notifications@forgeline.example");
    let reply_to = if is_forge {
        vec!["reply+AB98F21C77E04D12A9@reply.forgeline.example".into()]
    } else {
        Vec::new()
    };
    let is_auto = matches!(
        t.category,
        m::Category::Receipts | m::Category::Deliveries | m::Category::Notifications
    );
    let is_bulk = matches!(
        t.category,
        m::Category::Newsletters | m::Category::Promotions | m::Category::Social
    );
    let signals = s::Signals {
        known: true,
        list: t.category == m::Category::Newsletters || is_forge,
        unsubscribe: has_unsub,
        bulk: is_bulk,
        auto: is_auto,
        campaign: t.category == m::Category::Promotions,
        reply_token: is_forge,
        mixed: !m.attachments.is_empty(),
        draft: false,
    };
    // Impostor / homograph phishing threads stay unauthenticated so Crypt's impostor guard fires.
    let authenticated = (!is_impostor_sender(&m.from.email)).then(|| domain.to_owned());
    s::MailHeaders {
        unsubscribe,
        unsubscribe_post: has_unsub,
        bcc: Vec::new(),
        delivery_addresses: s::DeliveryHeaders::default(),
        mid,
        refs,
        reply_to,
        subject: t.subject.clone(),
        signals,
        authenticated,
    }
}

/// `new`: one of an unread conversation's messages since the person last wrote in it (every one,
/// where they never did; its newest, where they wrote last), so a demo conversation can have one
/// new message or several.
fn entry(t: &m::Thread, m: &m::Message, newest: bool, new: bool) -> s::Entry {
    let (mime, raw) = body(m);
    let mut parts = vec![s::Part {
        charset: None,
        cid: None,
        key: format!("{}/body", m.id),
        media_type: mime.into(),
        filename: None,
        bytes: raw.len() as u64,
        size_estimated: false,
        downloadable: true,
    }];
    parts.extend(m.attachments.iter().map(|p| {
        let real = attachments::materialize(&p.name, t, m);
        s::Part {
            charset: None,
            cid: None,
            key: p.id.clone(),
            media_type: real
                .as_ref()
                .map_or("application/octet-stream", |(mime, _)| *mime)
                .into(),
            filename: Some(p.name.clone()),
            bytes: real.as_ref().map_or(p.size, |(_, b)| b.len() as u64),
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
                let first_new = t
                    .messages
                    .iter()
                    .rposition(|m| m.from.email.eq_ignore_ascii_case(me))
                    .map_or(0, |i| i + 1)
                    .min(t.messages.len().saturating_sub(1));
                for (i, m) in t.messages.iter().enumerate() {
                    changes.push(s::Change::Entry(entry(
                        t,
                        m,
                        i + 1 == t.messages.len(),
                        i >= first_new,
                    )));
                    changes.push(s::Change::MailHeaders {
                        entry: m.id.to_string(),
                        headers: mail_headers(t, i),
                    });
                }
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
    /// Demo files backed by real bytes: embedded JPEGs plus deterministic PDF, CSV, and ICS files.
    fn fetch_part<'a>(
        &'a self,
        r: s::PartRequest,
        sink: &'a mut dyn s::PartSink,
    ) -> Call<'a, s::PartReceipt> {
        Box::pin(async move {
            let (t, m) = self
                .threads
                .iter()
                .find_map(|t| {
                    t.messages
                        .iter()
                        .find(|m| m.id.as_str() == r.entry)
                        .map(|m| (t, m))
                })
                .ok_or(SourceError::Gone)?;
            let a = m
                .attachments
                .iter()
                .find(|a| a.id == r.part)
                .ok_or(SourceError::Unsupported)?;
            let (_, bytes) =
                attachments::materialize(&a.name, t, m).ok_or(SourceError::Unsupported)?;
            if bytes.len() > r.max_bytes {
                return Err(SourceError::Limit);
            }
            sink.write(&bytes).await?;
            Ok(s::PartReceipt {
                bytes: bytes.len(),
                readable_text: None,
                truncated: false,
            })
        })
    }
    fn apply(&self, op: s::BoundOperation) -> Call<'_, s::ApplyReport> {
        Box::pin(async move {
            if !matches!(
                op.action,
                s::Action::Archive
                    | s::Action::Restore
                    | s::Action::Trash
                    | s::Action::SetRead(_)
                    | s::Action::SetStar(_)
                    | s::Action::AddMembership(_)
                    | s::Action::RemoveMembership(_)
                    | s::Action::Move { .. }
            ) {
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

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};

    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: Arc<Self>) {}
    }
    fn block_on<F: Future>(f: F) -> F::Output {
        let mut f = pin!(f);
        let waker = Waker::from(Arc::new(NoopWake));
        let mut cx = Context::from_waker(&waker);
        match f.as_mut().poll(&mut cx) {
            Poll::Ready(v) => v,
            Poll::Pending => panic!("synthetic source futures are immediately ready"),
        }
    }

    struct BufSink(Vec<u8>);
    impl s::PartSink for BufSink {
        fn write<'a>(&'a mut self, bytes: &'a [u8]) -> Call<'a, ()> {
            Box::pin(async move {
                self.0.extend_from_slice(bytes);
                Ok(())
            })
        }
    }

    #[test]
    fn pull_emits_headers_with_unsubscribe_signals_and_impostor_unauth() {
        let sources = accounts(data::SEED, 1_797_537_600_000, -28_800, 1);
        assert_eq!(sources.len(), 5);
        let mut headers_count = 0usize;
        let mut unsub_count = 0usize;
        let mut unauth_count = 0usize;
        let mut showcase_ids = Vec::new();
        for src in &sources {
            let mut progress = s::Progress::default();
            loop {
                let page = block_on(src.pull(s::PullRequest {
                    stream: STREAM.into(),
                    progress: progress.clone(),
                    page_size: 64,
                    new_only: false,
                }))
                .expect("pull");
                for ch in page.changes {
                    match ch {
                        s::Change::Conversation(c) if c.key.starts_with("aplos-") => {
                            showcase_ids.push(c.key);
                        }
                        s::Change::MailHeaders { headers, .. } => {
                            headers_count += 1;
                            assert!(headers.signals.known);
                            if headers.unsubscribe.is_some() && headers.unsubscribe_post {
                                unsub_count += 1;
                            }
                            if headers.authenticated.is_none() {
                                unauth_count += 1;
                            }
                        }
                        _ => {}
                    }
                }
                match page.end {
                    s::PageEnd::More(next) => progress.continuation = Some(next),
                    s::PageEnd::Complete(_) => break,
                    _ => panic!("unexpected page end"),
                }
            }
        }
        assert!(headers_count >= 269, "headers_count={headers_count}");
        assert!(unsub_count >= 80, "unsub_count={unsub_count}");
        assert_eq!(unauth_count, 2, "both impostor/phish threads must be unauthenticated");
        assert!(showcase_ids.contains(&"aplos-tokyo-flight".to_owned()));
        assert!(showcase_ids.contains(&"aplos-tokyo-hotel".to_owned()));
        assert!(showcase_ids.contains(&"aplos-stratus-invoice".to_owned()));
        assert!(showcase_ids.contains(&"aplos-espresso-delivery".to_owned()));
    }

    #[test]
    fn fetch_part_serves_real_pdf_csv_ics_and_jpeg_bytes() {
        let work = account(data::SEED, 1_797_537_600_000, -28_800, 1, "work").expect("work");
        let mut pdf = BufSink(Vec::new());
        let r = block_on(work.fetch_part(
            s::PartRequest {
                entry: "aplos-stratus-invoice-m0".into(),
                part: "aplos-stratus-invoice-m0-a0".into(),
                max_bytes: 1024 * 1024,
            },
            &mut pdf,
        ))
        .expect("pdf");
        assert!(r.bytes > 200);
        assert!(pdf.0.starts_with(b"%PDF-1.4\n"));
        assert!(pdf.0.ends_with(b"%%EOF\n"));

        let mut csv = BufSink(Vec::new());
        block_on(work.fetch_part(
            s::PartRequest {
                entry: "aplos-q3-budget-m2".into(),
                part: "aplos-q3-budget-m2-a0".into(),
                max_bytes: 1024 * 1024,
            },
            &mut csv,
        ))
        .expect("csv");
        let csv_text = String::from_utf8(csv.0).expect("utf8 csv");
        assert!(csv_text.contains("Stratus Cloud"));
        assert!(csv_text.contains("4800.00"));

        let mut ics = BufSink(Vec::new());
        block_on(work.fetch_part(
            s::PartRequest {
                entry: "t0010-m0".into(),
                part: "t0010-m0-ics".into(),
                max_bytes: 1024 * 1024,
            },
            &mut ics,
        ))
        .expect("ics");
        let ics_text = String::from_utf8(ics.0).expect("utf8 ics");
        assert!(ics_text.contains("BEGIN:VCALENDAR"));
        assert!(ics_text.contains("METHOD:REQUEST"));
    }
}
