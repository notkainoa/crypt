//! Changes made here to mail another server fetches, handed to it; and the others', taken.
use super::*;
use crate::mesh::{HandedJob, PeerError};
use roles::Part;

/// Jobs handed at once.
const AT_ONCE: usize = 200;
/// How long the lead's answer is waited for.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long a folder or label that jobs handed here name is looked for.
const LOOKED: Duration = Duration::from_secs(30);

/// The lead's answer to jobs handed.
pub(super) struct Came {
    a: String,
    lead: String,
    term: u64,
    jobs: Vec<HandedJob>,
    result: std::result::Result<Vec<i64>, PeerError>,
}
impl Worker {
    /// Hands the lead what is queued here, in its order. A job is marked before it is sent, so that an
    /// undo meanwhile is a change behind it and not a job taken back that the lead may have; one that
    /// may not have arrived is handed again, which the lead knows it by.
    pub(super) fn hand(&mut self, a: &str) {
        let Some(peers) = self.peers.clone() else {
            return;
        };
        let Some(s) = self.mesh.side(a) else { return };
        let Part::Follow { lead, term } = s.part.clone() else {
            return;
        };
        if s.handing || s.next_hand > Instant::now() {
            return;
        }
        if std::mem::take(&mut s.rehand)
            && crate::log::ok_or_note("store: unhand failed", self.store.unhand(a, term)).is_none()
        {
            return;
        }
        let Some(jobs) = crate::log::ok_or_note(
            "store: jobs_to_hand failed",
            self.store.jobs_to_hand(a, AT_ONCE),
        ) else {
            return;
        };
        // The store's own word for the term: a lead not yet kept is handed nothing.
        if jobs.is_empty() || jobs.iter().any(|j| j.term != term) {
            return;
        }
        let ids: Vec<i64> = jobs.iter().map(|j| j.j).collect();
        if crate::log::ok_or_note(
            "store: mark_handed failed",
            self.store.mark_handed(&ids, term),
        )
        .is_none()
        {
            return;
        }
        if let Some(s) = self.mesh.side(a) {
            s.handing = true;
        }
        let a = a.to_owned();
        self.jobs.spawn(async move {
            let result = tokio::time::timeout(PATIENCE, caught_or("server", peers.hand(&lead, &a, jobs.clone()), || Err(PeerError::Unreachable)))
                .await
                .unwrap_or(Err(PeerError::Unreachable));
            Done::Mesh(roles::Came::Hand(Came {
                a,
                lead,
                term,
                jobs,
                result,
            }))
        });
    }
    pub(super) fn hand_came(&mut self, came: Came) {
        let Came {
            a,
            lead,
            term,
            jobs,
            result,
        } = came;
        let Some(s) = self.mesh.side(&a) else { return };
        s.handing = false;
        let same = matches!(&s.part, Part::Follow { lead: l, .. } if *l == lead);
        let taken = |r: &std::result::Result<Vec<i64>, PeerError>| {
            r.as_ref()
                .is_ok_and(|ids| jobs.iter().all(|j| ids.contains(&j.j)))
        };
        if taken(&result) {
            s.next_hand = Instant::now();
            if same {
                // What was queued meanwhile.
                self.hand(&a);
            }
            return;
        }
        // Lost, refused or taken in part: handed again, all of it, in its order.
        s.rehand = true;
        s.next_hand = Instant::now() + Duration::from_secs(2);
        match result {
            Err(PeerError::NotLead { lead, term }) => self.said_to_lead(&a, lead.as_deref(), term),
            // One the lead won't have (its message has gone there): it alone ends, and the rest go.
            Err(PeerError::Invalid | PeerError::Refused) if same && jobs.len() == 1 => {
                self.not_taken(&a, term, &jobs[0])
            }
            Err(PeerError::Invalid | PeerError::Refused) if same => {
                self.hand_singly(&a, &lead, term, jobs)
            }
            _ => {}
        }
    }
    /// A batch the lead refused: one at a time, so the one it won't have is found.
    fn hand_singly(&mut self, a: &str, lead: &str, term: u64, jobs: Vec<HandedJob>) {
        let Some(peers) = self.peers.clone() else {
            return;
        };
        if let Some(s) = self.mesh.side(a) {
            s.handing = true;
        }
        let (a, lead) = (a.to_owned(), lead.to_owned());
        self.jobs.spawn(async move {
            for j in jobs {
                let one = vec![j];
                let result = tokio::time::timeout(PATIENCE, caught_or("server", peers.hand(&lead, &a, one.clone()), || Err(PeerError::Unreachable)))
                    .await
                    .unwrap_or(Err(PeerError::Unreachable));
                if result.is_err() {
                    return Done::Mesh(roles::Came::Hand(Came {
                        a,
                        lead,
                        term,
                        jobs: one,
                        result,
                    }));
                }
            }
            Done::Mesh(roles::Came::Hand(Came {
                a,
                lead,
                term,
                jobs: vec![],
                result: Ok(vec![]),
            }))
        });
    }
    fn not_taken(&mut self, a: &str, term: u64, job: &HandedJob) {
        let r = (|| -> Result<()> {
            self.store.unhand(a, term)?;
            let j = self.store.job(job.j)?;
            if matches!(j.state.as_str(), "queued" | "waiting") {
                self.store.finish_write(&j, "conflict", None)?;
                self.changed(
                    vec![a.to_owned()],
                    vec![Key::new(a, &j.thread)],
                    true,
                    true,
                    true,
                    false,
                )?;
            }
            Ok(())
        })();
        crate::log::ok_or_note("a change the lead refused", r);
    }
    /// Whether these jobs wait for a folder or label this server hasn't seen: one just made on the
    /// other (the first reminder there makes "Later"). The account is looked at, and they are asked
    /// again meanwhile; refused at once, the mail stayed where it was and its reminder was gone.
    /// Not found within `LOOKED`, it isn't there.
    fn look_for_box(&mut self, a: &str, jobs: &[HandedJob]) -> bool {
        let Some(Some(b)) = crate::log::ok_or_note("store: unknown_box failed", self.store.unknown_box(a, jobs)) else {
            return false;
        };
        let since = *self.mesh.looked_for.entry((a.to_owned(), b)).or_insert_with(Instant::now);
        if since.elapsed() >= LOOKED {
            return false;
        }
        let resting = self.accounts.get(a).is_none_or(|w| !w.cooldown.lock().unwrap_or_else(|p| p.into_inner()).remaining().is_zero());
        // (Gmail's labels are kept for ten minutes: those are the ones without it.)
        if !resting && let Ok(google::Remote::Google(_, api)) = self.remote(a) {
            api.forget_catalog();
        }
        if !resting
            && let Err(f) = self.start_sync(a, None, None)
            && f != Fault::Full
        {
            self.sync_end(a, Err(f));
        }
        true
    }
    pub(super) fn take_jobs(
        &mut self,
        origin: &str,
        a: &str,
        jobs: Vec<HandedJob>,
        answer: oneshot::Sender<Result<Vec<i64>>>,
    ) {
        if !self.fetches(a) || origin == self.mesh.me {
            let _unheard = answer.send(Err(Fault::Stale));
            return;
        }
        // Handed in another term of this server's: asked again in this one, not refused.
        if !jobs
            .iter()
            .all(|j| Part::Lead { term: j.term } == self.mesh.sides[a].part)
        {
            let _unheard = answer.send(Err(Fault::Stale));
            return;
        }
        if self.look_for_box(a, &jobs) {
            let _unheard = answer.send(Err(Fault::Stale));
            return;
        }
        let r = self
            .store
            .accept_jobs(a, origin, &jobs, submission::now())
            .map_err(Fault::from);
        if r.is_ok() {
            self.mesh.origins.insert((a.to_owned(), origin.to_owned()));
        }
        let begun = r.is_ok();
        let _unheard = answer.send(r);
        if begun {
            crate::log::ok_or_note("schedule_mail failed", self.schedule_mail(a));
            let keys = jobs
                .iter()
                .map(|j| Key::new(a, &j.thread))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            crate::log::ok_or_note(
                "change not announced",
                self.changed(vec![a.to_owned()], keys, true, true, true, false),
            );
        }
    }
}
