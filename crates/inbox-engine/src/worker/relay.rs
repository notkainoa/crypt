//! Messages of an account this server has no sign-in for, sent by one that has.
use super::*;
use crate::mesh::{PeerError, RelayAck, RelayedSend};

const PATIENCE: Duration = Duration::from_secs(60);

/// A message given to another server, whose answer isn't here: that server alone is asked again.
pub(super) struct Relay {
    a: String,
    to: String,
    asking: bool,
    next: Instant,
    tries: u32,
    /// A try went unanswered: the message may be there, and may have been sent. It goes nowhere else
    /// and is never said to be refused; what isn't taken by that server is the person's to decide.
    ambiguous: bool,
}
/// Its answer.
pub(super) struct Came {
    op: i64,
    result: std::result::Result<RelayAck, PeerError>,
}
impl Worker {
    /// Whether another server sends this message, or it waits for what the others say (start_delivery
    /// goes no further): never, with no other server.
    pub(super) fn relays(&mut self, op: i64) -> Result<bool> {
        if !self.mesh.on && !self.mesh_starting() {
            return Ok(false);
        }
        let o = self.store.outgoing(op)?;
        // Due before this start: the others may know the profile for an old one.
        if self.mesh_starting() && o.state == "held" && o.due_ms < self.mesh.began_ms {
            self.wait_to_send(&o.account, Duration::from_secs(1));
            return Ok(true);
        }
        if !self.mesh.on {
            return Ok(false);
        }
        if self.has_sign_in(&o.account) {
            return Ok(false);
        }
        match o.state.as_str() {
            // Given before a restart, and to whom isn't known: it may have gone.
            "uncertain" if !self.mesh.relays.contains_key(&op) => {
                self.store.doubt(op, "unconfirmed")?;
                self.changed(vec![o.account.clone()], vec![], true, false, false, false)?;
            }
            // It may have gone from elsewhere already: asked here, before it's given to another.
            "held" if let inbox_store::submission::Copies { anyway: false, went: Some(entry), .. } = self.store.submission_copies(op)? => {
                self.store.refuse_maybe_sent(op, Some(entry.as_str()).filter(|e| !e.is_empty()))?;
                self.changed(vec![o.account.clone()], vec![], true, false, false, false)?;
                return Ok(true);
            }
            "held" if !self.mesh.relays.contains_key(&op) => {
                let lead = self.mesh.lead_of(&o.account).map(str::to_owned);
                let near = lead.filter(|l| {
                    self.peers
                        .as_ref()
                        .is_some_and(|p| p.roster().iter().any(|s| s.server == *l && s.reachable))
                });
                match near {
                    // Kept as on its way first: it can't be taken back once it may have arrived.
                    Some(to) if self.store.claim_submission(op, submission::now())? => {
                        self.mesh.relays.insert(
                            op,
                            Relay {
                                a: o.account.clone(),
                                to,
                                asking: false,
                                next: Instant::now(),
                                tries: 0,
                                ambiguous: false,
                            },
                        );
                        self.drive_relays();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        self.wait_to_send(&o.account, Duration::from_secs(15));
        Ok(true)
    }
    /// What waits to be sent is looked at again after this.
    fn wait_to_send(&mut self, a: &str, delay: Duration) {
        if let Some(w) = self.accounts.get_mut(a) {
            w.due = Instant::now() + delay;
            w.state = SyncState::Retry {
                cause: Fault::Offline,
                delay,
            };
            w.fail_since.get_or_insert(submission::now());
        }
        self.notify_account(a);
    }
    pub(super) fn drive_relays(&mut self) {
        let Some(peers) = self.peers.clone() else {
            return;
        };
        for op in self.mesh.relays.keys().copied().collect::<Vec<_>>() {
            let Some(r) = self.mesh.relays.get_mut(&op) else {
                continue;
            };
            if r.asking || r.next > Instant::now() {
                continue;
            }
            let Some(p) = crate::log::ok_or_note("store: payload failed", self.store.payload(op))
            else {
                self.mesh.relays.remove(&op);
                continue;
            };
            r.asking = true;
            let (peers, to) = (peers.clone(), r.to.clone());
            let send = RelayedSend {
                mid: p.status.mid,
                account: p.status.account,
                raw: p.raw,
                envelope: p.envelope,
                from: p.from,
                name: p.name,
                draft: p.draft,
            };
            self.jobs.spawn(async move {
                let result = tokio::time::timeout(PATIENCE, caught_or("server", peers.relay(&to, send), || Err(PeerError::Unreachable)))
                    .await
                    .unwrap_or(Err(PeerError::Unreachable));
                Done::Mesh(roles::Came::Relay(Came { op, result }))
            });
        }
    }
    pub(super) fn relay_came(&mut self, came: Came) {
        let Came { op, result } = came;
        let Some(r) = self.mesh.relays.get_mut(&op) else {
            return;
        };
        r.asking = false;
        let (a, to, ambiguous) = (r.a.clone(), r.to.clone(), r.ambiguous);
        // The other server's word came by the feed first: it is settled.
        let settled = self
            .store
            .outgoing(op)
            .is_ok_and(|o| o.state != "submitting");
        let r = match result {
            _ if settled => {
                self.mesh.relays.remove(&op);
                Ok(())
            }
            // Taken: never sent from here. Relayed is its end here as a send; what the other server
            // made of it comes back by the feed (accepted, rejected, unconfirmed).
            Ok(_) => {
                self.mesh.relays.remove(&op);
                self.store.mark_relayed(op, &to)
            }
            // Refused, or not to be had there, by a server that never had it: it may go another way.
            Err(PeerError::Refused | PeerError::Invalid) if !ambiguous => {
                self.mesh.relays.remove(&op);
                self.refuse_submission(op, &s::SendFailure::SenderNotAllowed)
            }
            Err(PeerError::NotLead { .. } | PeerError::Behind) if !ambiguous => {
                self.mesh.relays.remove(&op);
                self.store.requeue_send(op, submission::now())
            }
            // An earlier try may have arrived and been sent: neither another server nor "refused".
            Err(
                e @ (PeerError::Refused
                | PeerError::Invalid
                | PeerError::NotLead { .. }
                | PeerError::Behind),
            ) => {
                self.mesh.relays.remove(&op);
                crate::log::note(
                    "mesh",
                    format!(
                        "a message relayed to {to} may have been sent ({e:?} after no answer): unconfirmed"
                    ),
                );
                self.store.doubt(op, "unconfirmed")
            }
            // It may be there: that server alone, again.
            Err(PeerError::Unreachable) => {
                r.ambiguous = true;
                r.tries = r.tries.saturating_add(1);
                r.next = Instant::now() + Duration::from_secs(1 << r.tries.min(5));
                Ok(())
            }
        };
        crate::log::ok_or_note("a relayed message", r);
        if !self.mesh.relays.contains_key(&op)
            && let Some(w) = self.accounts.get_mut(&a)
            && matches!(
                w.state,
                SyncState::Retry {
                    cause: Fault::Offline,
                    ..
                }
            )
        {
            w.state = SyncState::Idle;
            w.fail_since = None;
            w.due = Instant::now();
            self.publish_account(&a);
        }
        crate::log::ok_or_note(
            "change not announced",
            self.changed(vec![a], vec![], true, true, false, false),
        );
    }
    /// Whether a message of this account goes through another server: this one has no sign-in for it.
    pub(super) fn sends_elsewhere(&self, a: &str) -> bool {
        self.peers.is_some()
            && self.mesh.on
            && !self.has_sign_in(a)
            && self.mesh.lead_of(a).is_some()
    }
    pub(super) fn take_send(
        &mut self,
        origin: &str,
        mut send: RelayedSend,
        answer: oneshot::Sender<Result<RelayAck>>,
    ) {
        let r = (|| -> Result<RelayAck> {
            let a = send.account.clone();
            if !self.has_sign_in(&a) {
                return Err(Fault::Stale);
            }
            // What start_delivery would refuse it for, while its server can still tell the person.
            if self.google_config(&a)?.is_some() {
                self.require_mail_writes(&a).map_err(|_| Fault::Invalid)?;
            }
            self.store
                .select_from(&a, Some(&send.from), &[])
                .map_err(|_| Fault::Invalid)?;
            if !self.store.transport_ready(&a)? {
                return Err(Fault::Invalid);
            }
            // Its draft is the other server's: what becomes of the message here (refused, sent elsewhere)
            // must not touch a draft or a message of this one's.
            let own = |w: &Worker| -> Result<bool> {
                let d = send.draft.id.as_str();
                let sent = w
                    .store
                    .outgoing_list(&a)?
                    .iter()
                    .any(|o| o.draft.id == d && o.mid != send.mid);
                Ok(sent || w.store.draft(d).is_ok() || w.store.draft_remote(d)?.is_some())
            };
            if own(self)? {
                send.draft.id = uuid::Uuid::new_v4().to_string();
            }
            let id = self.store.accept_send(origin, &send, submission::now())?;
            let state = self.store.outgoing(id)?.state;
            crate::log::ok_or_note("schedule_mail failed", self.schedule_mail(&a));
            self.changed(vec![a], vec![], true, false, false, false)?;
            Ok(RelayAck {
                mid: send.mid,
                state,
            })
        })();
        let _unheard = answer.send(r);
    }
}
