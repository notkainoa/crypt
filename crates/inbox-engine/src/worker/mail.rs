//! Per-account write phase. A preflight read cannot authorize a write by itself:
//! the single owner must still win the durable claim against a concurrent undo.
use super::*;
use inbox_store::outbox::Job;

pub(super) struct Settlement {
    state: &'static str,
    replacement: Option<String>,
}
impl Settlement {
    fn new(state: &'static str) -> Self {
        Self {
            state,
            replacement: None,
        }
    }
}

async fn inspect(
    src: &dyn Source,
    key: &str,
) -> std::result::Result<Option<(bool, bool, Vec<String>)>, s::SourceError> {
    let ev = src
        .probe(s::ProbeRequest {
            targets: vec![s::Target {
                key: key.into(),
                revision: None,
            }],
            operation: None,
        })
        .await?;
    match ev {
        s::Evidence::Absent => Ok(None),
        s::Evidence::Present(mut c) if c.len() == 1 => match c.pop() {
            Some(s::Change::Placements {
                entry,
                unread,
                starred,
                collections,
            }) if entry == key => Ok(Some((unread, starred, collections))),
            _ => Err(s::SourceError::Protocol),
        },
        _ => Err(s::SourceError::Protocol),
    }
}
fn observed(s: &(bool, bool, Vec<String>), f: &str) -> Result<bool> {
    Ok(match f {
        "unread" => s.0,
        "starred" => s.1,
        f => {
            s.2.iter()
                .any(|b| Some(b.as_str()) == f.strip_prefix("box:"))
        }
    })
}
pub(super) fn bound(j: &Job, fields: &[(String, bool, bool)]) -> Result<s::BoundOperation> {
    let memberships = fields
        .iter()
        .filter_map(|(f, b, d)| {
            Some(s::MembershipChange {
                entry: j.entry.clone(),
                collection: f.strip_prefix("box:")?.into(),
                before: *b,
                desired: *d,
            })
        })
        .collect::<Vec<_>>();
    let action = match j.verb.as_str() {
        "flag" if fields.iter().any(|p| p.0 == "unread") => s::Action::SetRead(
            !fields
                .iter()
                .find(|p| p.0 == "unread")
                .ok_or(Fault::Invalid)?
                .2,
        ),
        "flag" => s::Action::SetStar(
            fields
                .iter()
                .find(|p| p.0 == "starred")
                .ok_or(Fault::Invalid)?
                .2,
        ),
        "trash" => s::Action::Trash,
        "untrash" => s::Action::Restore,
        "labels" => {
            let m = memberships.first().ok_or(Fault::Invalid)?;
            if m.desired {
                s::Action::AddMembership(m.collection.clone())
            } else {
                s::Action::RemoveMembership(m.collection.clone())
            }
        }
        "move" => s::Action::Move {
            from: memberships
                .iter()
                .find(|m| !m.desired)
                .ok_or(Fault::Invalid)?
                .collection
                .clone(),
            to: j.dest.clone(),
        },
        _ => return Err(Fault::Invalid),
    };
    Ok(s::BoundOperation {
        id: j.id.to_string(),
        action,
        memberships,
        targets: vec![s::Target {
            key: j.entry.clone(),
            revision: None,
        }],
    })
}
async fn perform(
    src: &dyn Source,
    j: &Job,
    epoch: u64,
    send: mpsc::Sender<Push>,
) -> Result<Settlement> {
    // A move's witness is kept before the move is sent. Without one it never was (the connection failed
    // first), and it is made now like a new one: called changed elsewhere, what the person did was lost.
    let tried = j.state == "uncertain" && !(j.verb == "move" && j.witness.is_none());
    if tried && j.verb == "move" && let Some(w) = &j.witness {
        match src.locate_move(&j.entry, &j.dest, w).await? {
            s::MoveLocation::Destination(k) => {
                return Ok(Settlement {
                    state: "applied",
                    replacement: Some(k),
                });
            }
            s::MoveLocation::Ambiguous => return Ok(Settlement::new("conflict")),
            s::MoveLocation::Original => (),
        }
    }
    let Some(base) = inspect(src, &j.entry).await? else {
        return Ok(Settlement::new(
            if j.verb == "move" && tried {
                "conflict"
            } else {
                "gone"
            },
        ));
    };
    let mut intent = j.patches.clone();
    if j.verb == "trash" && j.state == "queued" {
        let inbox = format!("box:{}:g:l:INBOX", j.a);
        if !intent.iter().any(|f| f.0 == inbox) && observed(&base, &inbox)? {
            intent.push((inbox, true, false));
        }
    }
    let mut needs = vec![];
    for (f, _, d) in &intent {
        let v = observed(&base, f)?;
        if v != *d {
            needs.push((f.clone(), v, *d));
        }
    }
    if needs.is_empty() {
        return Ok(Settlement::new(if tried {
            "applied"
        } else {
            "satisfied"
        }));
    }
    if j.state == "uncertain" && j.undo_requested && needs.len() == intent.len() {
        return Ok(Settlement::new("canceled"));
    }
    // (Half as asked already is somebody else's doing, but where this undo had begun: Gmail by IMAP puts
    // labels on and takes them off in two steps. The rest of it is done now.)
    if j.inverse.is_some() && !tried && needs.len() != intent.len() {
        return Ok(Settlement::new("conflict"));
    }
    let fields = if tried {
        &j.patches
    } else {
        &needs
    };
    let op = bound(j, fields)?;
    let (ack, reply) = oneshot::channel();
    let witness = if j.verb == "move" && j.witness.is_none() {
        Some(src.move_witness(&j.entry, &j.dest).await?)
    } else {
        None
    };
    send.send(Push::Claim {
        job: j.clone(),
        epoch,
        fields: fields.clone(),
        witness: witness.clone(),
        ack,
    })
    .await
    .map_err(|_| Fault::Closed)?;
    if !reply.await.map_err(|_| Fault::Closed)?? {
        return Ok(Settlement::new("canceled"));
    }
    for attempt in 0..2 {
        let res = match src.apply(op.clone()).await {
            Err(s::SourceError::Uncertain) => return Err(Fault::Offline),
            Err(e) if e.not_found() => {
                if inspect(src, &j.entry).await?.is_none() {
                    return Ok(Settlement::new("gone"));
                }
                return Err(Fault::Provider(s::ProviderFailure::local(
                    s::FailureKind::Refused,
                    "actionTargetRefused",
                )));
            }
            other => other?,
        };
        let [target] = res.targets.as_slice() else {
            return Err(Fault::Invalid);
        };
        if target.key != j.entry {
            return Err(Fault::Invalid);
        }
        // Round 13: copied, unconfirmed (no MOVE, no COPYUID): the source was left; said so.
        if matches!(target.outcome, s::Outcome::CopiedUnconfirmed) {
            return Ok(Settlement::new("copied-unconfirmed"));
        }
        let mut replacement = target.replacement.clone();
        // Moved, where to not said (no COPYUID): found by its witness.
        if matches!(target.outcome, s::Outcome::Uncertain)
            && j.verb == "move"
            && let Some(w) = witness.as_ref().or(j.witness.as_ref())
            && let s::MoveLocation::Destination(k) = src.locate_move(&j.entry, &j.dest, w).await?
        {
            replacement = Some(k);
        }
        let key = replacement.as_deref().unwrap_or(&j.entry);
        let Some(now) = inspect(src, key).await? else {
            return Ok(Settlement::new("gone"));
        };
        if fields.iter().all(|(f, _, d)| observed(&now, f) == Ok(*d)) {
            return Ok(Settlement {
                state: "applied",
                replacement,
            });
        }
        if attempt == 1 || j.inverse.is_some() || j.verb == "move" {
            return Ok(Settlement::new("conflict"));
        }
    }
    Err(Fault::Invalid)
}

/// Beside the mailbox once its folders have been compared whole.
const COMPARED: &str = "folders-compared-1";
impl Worker {
    /// The build of Dec 24 could lose sight of a mail whose move lost its answer (finish_in in
    /// store/outbox.rs), and no later round noticed. One whole look at each folder brings it back.
    pub(super) fn compare_folders_once(&self) {
        let done = self.dir.join(COMPARED);
        if !self.auto || done.exists() {
            return;
        }
        if crate::log::ok_or_note("folders not marked to be compared", self.store.compare_folders_whole()).is_some() {
            crate::log::ok_or_note("folders compared again at the next start", std::fs::write(&done, b"1"));
        }
    }
    pub(super) fn require_mail_writes(&self, a: &str) -> Result<()> {
        let r = self.store.write_rights(a)?;
        if r.upgrade {
            return Err(Fault::Provider(s::ProviderFailure::local(
                s::FailureKind::Permission,
                "modifyScopeRequired",
            )));
        }
        if !self.fixture && !r.read {
            return Err(Fault::ReadOnly);
        }
        Ok(())
    }

    /// An exact Gmail message binding, never a conversation ID or an RFC Message-ID.
    fn checked_google_member(&self, account: &str, message: &str) -> Result<(Key, String)> {
        let c = self.google_config(account)?.ok_or(Fault::Invalid)?;
        self.require_mail_writes(&c.id)?;
        if self.store.mail_pending(&c.id)? {
            return Err(Fault::Provider(s::ProviderFailure::local(
                s::FailureKind::InvalidRequest,
                "pendingMailActions",
            )));
        }
        let prefix = format!("{}:g:m:", c.id);
        let native = message.strip_prefix(&prefix).unwrap_or(message);
        if native.is_empty()
            || native.len() > 512
            || !native
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(Fault::Invalid);
        }
        let entry = format!("{prefix}{native}");
        let thread = self
            .store
            .conversation_for(&c.id, &entry)?
            .ok_or(Fault::Invalid)?;
        Ok((Key::new(c.id, thread), entry))
    }
    pub(super) fn star_google_message(&mut self, a: &str, m: &str) -> Result<Answer> {
        let (k, entry) = self.checked_google_member(a, m)?;
        let Some(op) = self.store.queue_mail(
            &k.account,
            &k.id,
            &[entry],
            &MailAction::Star(true),
            jiff::Timestamp::now().as_millisecond(),
        )?
        else {
            return Ok(Answer::NoChange);
        };
        self.schedule_mail(&k.account)?;
        self.changed(vec![k.account.clone()], vec![k], true, true, true, false)?;
        Ok(Answer::Action(op))
    }
    pub(super) fn compare_google_star(&mut self, id: u64, a: &str, m: &str) -> Result<()> {
        let (key, entry) = self.checked_google_member(a, m)?;
        let local = self.store.entry_flags(&key.account, &entry)?.1;
        let epoch = self.accounts.get(&key.account).ok_or(Fault::Invalid)?.epoch;
        let remote = self.remote(&key.account)?;
        let dir = self.dir.clone();
        self.jobs.spawn(async move {
            let result = caught("look", async {
                let (src, _, _) = remote.open_source(&dir, false).await?;
                let (_, server, _) = inspect(&*src, &entry).await?.ok_or(Fault::Stale)?;
                Ok(Answer::GoogleStar { local, server })
            })
            .await;
            Done::Probe {
                id,
                a: key.account,
                epoch,
                result,
            }
        });
        Ok(())
    }
    pub(super) fn schedule_mail(&mut self, a: &str) -> Result<()> {
        if self.path == NetworkPath::Offline {
            return Ok(());
        }
        // A look between two changes changes nothing, and a server that is slow to answer it would
        // keep a mail waiting whose time has come.
        if self.accounts.get(a).is_some_and(|w| w.between.is_some() && w.sends.ready()) && self.store.next_hold(a)?.is_some_and(|due| due <= submission::now()) {
            self.drop_head(a);
        }
        // Never interrupt a claimed writer. A normal scan can resume from committed cursors.
        let w = self.accounts.get_mut(a).ok_or(Fault::Invalid)?;
        if w.writing {
            return Ok(());
        }
        if let Some(h) = w.job.take() {
            h.abort();
            w.run = 0;
        }
        let req = w.request.take();
        let limit = w.limit.take();
        self.drop_head(a);
        self.cancel_spec(a);
        if (self.auto || req.is_some())
            && let Err(f) = self.start_sync(a, req, limit) {
                let poll = self.poll;
                if let Some(w) = self.accounts.get_mut(a) {
                    w.request = req;
                    // The other accounts have every place just now: in a moment, not a failure.
                    if f == Fault::Full && req.is_none() {
                        w.sends.pause(poll.min(Duration::from_secs(1)));
                        w.due = Instant::now();
                        return Ok(());
                    }
                }
                self.sync_end(a, Err(f));
            }
        Ok(())
    }
    pub(super) fn start_write(
        &mut self,
        j: Job,
        req: Option<u64>,
        limit: Option<usize>,
    ) -> Result<()> {
        let remote = self.remote(&j.a)?;
        // What it read before this write must not be taken as after it.
        self.drop_head(&j.a);
        let dir = self.dir.clone();
        let send = self.push.clone();
        self.epoch += 1;
        let epoch = self.epoch;
        let w = self.accounts.get_mut(&j.a).ok_or(Fault::Invalid)?;
        w.run = epoch;
        w.deep = false;
        w.writing = true;
        w.request = req;
        w.limit = limit;
        w.state = SyncState::Syncing { pages: 0 };
        w.job = Some(self.jobs.spawn(async move {
            let result = caught("change", Lane::new(Priority::Interactive)
                .run(async {
                    let (src, _, _) = remote.open_source(&dir, false).await?;
                    perform(&*src, &j, epoch, send).await
                }))
            .await;
            Done::Write {
                job: j,
                epoch,
                result,
            }
        }));
        Ok(())
    }
    pub(super) fn finish_mail(&mut self, job: Job, epoch: u64, result: Result<Settlement>) {
        let a = &job.a;
        if !self.accounts.get(a).is_some_and(|w| w.run == epoch) {
            return;
        }
        let result = (|| {
            // Refused by the server: the reason it gave, kept with the job.
            let rejected: Option<&'static str> = match &result {
                Err(Fault::ServerRefused) => Some("serverRefused"),
                Err(Fault::Provider(p)) if matches!(p.kind, s::FailureKind::Permission | s::FailureKind::InvalidRequest | s::FailureKind::Refused) => Some(p.reason),
                _ => None,
            };
            let settlement = match result {
                Ok(v) => v,
                Err(Fault::Stale) if job.verb != "move" => Settlement::new("gone"),
                Err(Fault::Stale | Fault::Invalid | Fault::ServerRefused)
                | Err(Fault::Provider(s::ProviderFailure {
                    kind:
                        s::FailureKind::Permission
                        | s::FailureKind::InvalidRequest
                        | s::FailureKind::Refused,
                    ..
                })) => Settlement::new("conflict"),
                Err(f) => {
                    self.store.interrupt_writes(a)?;
                    return Err(f);
                }
            };
            let latest = self.store.job(job.id)?;
            self.store.finish_write_reason(
                &latest,
                settlement.state,
                settlement.replacement.as_deref(),
                rejected,
            )?;
            self.changed(
                vec![a.clone()],
                vec![Key::new(a, &job.thread)],
                true,
                true,
                true,
                false,
            )?;
            Ok(())
        })();
        let Some(w) = self.accounts.get_mut(a) else { crate::log::note("account removed while its job ran", "finish"); return; };
        w.writing = false;
        w.job = None;
        w.after_change = true;
        match result {
            Ok(()) => {
                w.changes.clear();
                w.batch_max = w.batch_max.saturating_mul(4).min(batch::MOST);
            }
            // It goes again in its own time; the mail is looked at meanwhile.
            Err(f) if self.auto && !outgoing::of_the_account(&f) => w.changes.failed(self.poll, f),
            Err(f) => {
                self.sync_end(a, Err(f));
                return;
            }
        }
        let req = w.request;
        let limit = w.limit;
        if let Err(f) = self.start_sync(a, req, limit) {
            self.sync_end(a, Err(f))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    /// One mail on a server that puts labels on and takes them off in two steps, as Gmail does by IMAP.
    struct Labels(Mutex<BTreeSet<String>>);
    impl Source for Labels {
        fn discover(&self) -> s::Call<'_, s::Discovery> {
            Box::pin(async { Err(s::SourceError::Unsupported) })
        }
        fn pull(&self, _: s::PullRequest) -> s::Call<'_, s::ChangePage> {
            Box::pin(async { Err(s::SourceError::Unsupported) })
        }
        fn hydrate<'a>(&'a self, _: s::PartRequest, _: &'a mut dyn s::PartSink) -> s::Call<'a, s::PartReceipt> {
            Box::pin(async { Err(s::SourceError::Unsupported) })
        }
        fn apply(&self, op: s::BoundOperation) -> s::Call<'_, s::ApplyReport> {
            Box::pin(async move {
                let mut on = self.0.lock().unwrap_or_else(|p| p.into_inner());
                for m in &op.memberships {
                    if m.desired { on.insert(m.collection.clone()); } else { on.remove(&m.collection); }
                }
                Ok(s::ApplyReport { targets: op.targets.into_iter().map(|t| s::TargetResult { key: t.key, outcome: s::Outcome::Changed, replacement: None }).collect() })
            })
        }
        fn probe(&self, _: s::ProbeRequest) -> s::Call<'_, s::Evidence> {
            Box::pin(async {
                let collections = self.0.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect();
                Ok(s::Evidence::Present(vec![s::Change::Placements { entry: "g:gm:1".into(), collections, unread: false, starred: false }]))
            })
        }
    }
    /// How the undo of a delete ends that finds the mail under these labels, and where the mail is then.
    fn undo(state: &str, labels: &[&str]) -> (&'static str, Vec<String>) {
        let job = Job {
            id: 2,
            op: 2,
            a: "g".into(),
            entry: "g:gm:1".into(),
            thread: "t".into(),
            verb: "labels".into(),
            dest: String::new(),
            state: state.into(),
            inverse: Some(1),
            patches: vec![("box:inbox".into(), false, true), ("box:trash".into(), true, false)],
            witness: None,
            undo_requested: false,
            reason: None,
            detail: None,
        };
        let server = Labels(Mutex::new(labels.iter().map(|l| (*l).to_owned()).collect()));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let ended = runtime.block_on(async {
            let (send, mut heard) = mpsc::channel(4);
            let owner = tokio::spawn(async move {
                while let Some(p) = heard.recv().await {
                    if let Push::Claim { ack, .. } = p {
                        let _taken = ack.send(Ok(true));
                    }
                }
            });
            let ended = perform(&server, &job, 1, send).await.expect("settled").state;
            owner.abort();
            ended
        });
        (ended, server.0.into_inner().unwrap_or_else(|p| p.into_inner()).into_iter().collect())
    }

    /// The connection went after Inbox was put back on and before Trash came off: the rest is done at
    /// the next try. It was taken for a change made elsewhere, and the mail stayed in the Trash, which
    /// Gmail empties.
    #[test]
    fn an_undo_cut_short_is_finished() {
        assert_eq!(undo("uncertain", &["inbox", "trash"]), ("applied", vec!["inbox".to_owned()]));
        assert_eq!(undo("uncertain", &["trash"]), ("applied", vec!["inbox".to_owned()]));
        // Not begun yet, and half as it was already: somebody else's doing, and left alone.
        assert_eq!(undo("queued", &["inbox", "trash"]).0, "conflict");
    }
}
