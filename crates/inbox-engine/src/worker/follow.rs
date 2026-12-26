//! A copy of an account another server fetches: its feed applied here, and this server's own given.
use super::*;
use crate::mesh::{Page, PeerError};
use inbox_store::repl::Item;
use roles::Part;

/// How long a server is asked to wait for something new,
const WAIT: Duration = Duration::from_secs(25);
/// and how long its answer is waited for before the call is given up.
pub(super) const PATIENCE: Duration = Duration::from_secs(35);
/// A body the person opened: how long the lead has to give it.
const OPENING: Duration = Duration::from_secs(10);
/// A page's size, about.
const PAGE_BYTES: usize = 2 * 1024 * 1024;

/// A page of this server's feed someone waits for.
pub(super) struct Held {
    pub(super) a: String,
    after: u64,
    /// A first copy's place: held while the lead wasn't caught up, it is answered from there.
    seed: Option<String>,
    max_bytes: usize,
    pub(super) until: Instant,
    pub(super) answer: oneshot::Sender<Result<Page>>,
}
/// A message's text asked of the lead.
pub(super) struct Opening {
    wait: Vec<u64>,
    pub(super) until: Instant,
}
/// What the lead answered.
pub(super) enum Came {
    Page {
        a: String,
        lead: String,
        serial: u64,
        after: u64,
        result: std::result::Result<Page, PeerError>,
    },
    Body {
        key: Key,
        msg: String,
        result: std::result::Result<(), PeerError>,
    },
    File {
        id: u64,
        key: Key,
        message: String,
        part: String,
        save: Option<(PathBuf, bool)>,
        result: std::result::Result<Vec<u8>, PeerError>,
    },
    /// A file for another server, here now (or not).
    Given {
        path: Result<PathBuf>,
        answer: oneshot::Sender<Result<Vec<u8>>>,
    },
    /// A message's text for another server.
    Read {
        a: String,
        entry: String,
        part: String,
        result: Result<()>,
        answer: oneshot::Sender<Result<Vec<u8>>>,
    },
}
fn fault(e: &PeerError) -> Fault {
    match e {
        PeerError::Unreachable => Fault::Offline,
        PeerError::NotLead { .. } | PeerError::Behind => Fault::Stale,
        PeerError::Refused => Fault::ServerRefused,
        PeerError::Invalid => Fault::Invalid,
    }
}
impl Worker {
    /// A sync of an account another server fetches (roles::fetches is false): its feed instead. A
    /// request is answered by the next page, or by the decision who fetches.
    pub(super) fn follow(&mut self, a: &str, id: Option<u64>) -> Result<()> {
        if let Some(w) = self.accounts.get_mut(a) {
            // Nothing here comes of it being due: the feed has its own time.
            w.due = Instant::now() + Duration::from_secs(60);
        }
        self.settle_begun(a)?;
        self.hand(a);
        let level = self.mesh.sides.get(a).is_some_and(|s| {
            matches!(s.part, Part::Follow { .. }) && s.poll.is_some() && s.level && s.tries == 0
        });
        let Some(id) = id else { return Ok(()) };
        match self.mesh.side(a) {
            // In step, and the lead says at once what is new.
            Some(_) if level => self.reply(
                id,
                Ok(Answer::Synced(Delta {
                    complete: true,
                    ..Default::default()
                })),
            ),
            Some(s) => s.asked.push(id),
            None => return Err(Fault::Offline),
        }
        Ok(())
    }
    /// What this server began as the lead and doesn't know the end of, it ends itself.
    fn settle_begun(&mut self, a: &str) -> Result<()> {
        if !self.signed_in(a) || self.accounts.get(a).is_none_or(|w| w.job.is_some()) {
            return Ok(());
        }
        let mut after = 0;
        while let Some(j) = self.store.next_write(a, after)? {
            if j.state == "uncertain" {
                return self.start_write(j, None, None);
            }
            after = j.id;
        }
        Ok(())
    }
    pub(super) fn stop_following(&mut self, a: &str) {
        if let Some(s) = self.mesh.side(a) {
            if let Some((_, _, job)) = s.poll.take() {
                job.abort();
            }
            s.handing = false;
        }
        let gone: Vec<(Key, String)> = self
            .mesh
            .opening
            .keys()
            .filter(|(k, _)| k.account == a)
            .cloned()
            .collect();
        for k in gone {
            self.read_direct(k);
        }
    }
    /// Asks for the next page when none is asked for.
    pub(super) fn drive_follow(&mut self, a: &str) {
        let Some(peers) = self.peers.clone() else {
            return;
        };
        self.mesh.serial += 1;
        let serial = self.mesh.serial;
        let Some(s) = self.mesh.side(a) else { return };
        let Part::Follow { lead, .. } = &s.part else {
            return;
        };
        if s.poll.is_some() || s.next_poll > Instant::now() {
            return;
        }
        // Another lead's feed has numbers of its own: its copy begins anew, over what is here.
        let place = s.copy.as_ref().filter(|p| p.server == *lead);
        let (after, seed) = place.map_or((0, None), |p| (p.seq, p.seed.clone()));
        let (lead, account) = (lead.clone(), a.to_owned());
        let job = self.jobs.spawn(async move {
            let result =
                tokio::time::timeout(PATIENCE, caught_or("server", peers.changes(&lead, &account, after, seed, WAIT), || Err(PeerError::Invalid)))
                    .await
                    .unwrap_or(Err(PeerError::Unreachable));
            Done::Mesh(roles::Came::Page(Came::Page {
                a: account,
                lead,
                serial,
                after,
                result,
            }))
        });
        if let Some(s) = self.mesh.side(a) {
            s.poll = Some((serial, Instant::now(), job));
        }
    }
    pub(super) fn page_came(&mut self, came: Came) {
        match came {
            Came::Page {
                a,
                lead,
                serial,
                after,
                result,
            } => {
                let Some(s) = self.mesh.side(&a) else { return };
                if s.poll.as_ref().is_none_or(|p| p.0 != serial) {
                    return;
                }
                s.poll = None;
                let term = match &s.part {
                    Part::Follow { lead: l, term } if *l == lead => *term,
                    _ => return,
                };
                let r = result.map_err(|e| {
                    if let PeerError::NotLead { lead, term } = &e {
                        self.said_to_lead(&a, lead.as_deref(), *term);
                    }
                    fault(&e)
                });
                if let Err(f) = r.and_then(|page| self.take_page(&a, &lead, term, after, page))
                    && let Some(s) = self.mesh.side(&a)
                {
                    s.tries = s.tries.saturating_add(1);
                    s.next_poll = Instant::now() + Duration::from_secs(1 << s.tries.min(4));
                    if s.tries == 3 {
                        crate::log::note("mesh", format!("{a}: {lead}'s feed isn't had: {f:?}"));
                    }
                    for id in std::mem::take(&mut s.asked) {
                        self.reply(id, Err(f));
                    }
                }
            }
            Came::Body { key, msg, result } => {
                let k = (key, msg);
                // Given: the feed brings it, whole. Not given: the provider, where this server may ask it.
                if result.is_err() && self.mesh.opening.contains_key(&k) {
                    self.read_direct(k);
                }
            }
            Came::File {
                id,
                key,
                message,
                part,
                save,
                result,
            } => {
                let r = result
                    .map_err(|e| fault(&e))
                    .and_then(|bytes| self.keep_file(&key, &message, &part, &bytes))
                    .and_then(|()| self.attachment(id, key, message, part, save));
                if let Err(f) = r {
                    self.reply(id, Err(f));
                }
            }
            Came::Given { path, answer } => {
                let _unheard =
                    answer.send(path.and_then(|p| std::fs::read(p).map_err(|_| Fault::Storage)));
            }
            Came::Read {
                a,
                entry,
                part,
                result,
                answer,
            } => {
                let r =
                    result.and_then(|()| self.part_here(&a, &entry, &part)?.ok_or(Fault::Stale));
                let _unheard = answer.send(r);
            }
        }
    }
    fn take_page(&mut self, a: &str, lead: &str, term: u64, after: u64, page: Page) -> Result<()> {
        // From before the lead's own last claim, or by one whose term is over.
        if page.after != after || page.term < term {
            return Err(Fault::Stale);
        }
        // What it has may be older than what is here: nothing is taken until it has read the provider.
        let empty = page.items.is_empty() && page.seed.is_none() && page.to == page.after;
        if !page.caught_up {
            // The lead holds a poll until it is (give_page); one that answered at once is asked again
            // soon: 50 ms, doubling to 800 ms.
            if let Some(s) = self.mesh.side(a) {
                s.next_poll = Instant::now() + Duration::from_millis(50 << s.unread.min(4));
                s.unread = s.unread.saturating_add(1);
            }
            return Ok(());
        }
        if page.after == 0 && page.resume.is_none() && !self.same_mailbox(a, &page)? {
            crate::log::note(
                "mesh",
                format!("{a}: {lead} has another mailbox by this name"),
            );
            if let Some(s) = self.mesh.side(a) {
                s.apart.insert(lead.to_owned());
                s.part = Part::Wait;
            }
            return Ok(());
        }
        let (head, to, more) = (page.head, page.to, page.seed.is_some());
        let known = self
            .mesh
            .sides
            .get(a)
            .and_then(|s| s.copy.as_ref())
            .is_some_and(|p| p.server == lead && p.term == page.term);
        if !(empty && known) {
            let applied = self.store.repl_apply(a, &self.mesh.me, lead, page)?;
            let keys: Vec<Key> = applied.threads.iter().map(|t| Key::new(a, t)).collect();
            let whole = keys.is_empty() && applied.accounts_changed;
            if applied.accounts_changed {
                self.note_mailbox(a);
            }
            // A relayed message's end changes the outgoing list.
            self.changed(
                vec![a.to_owned()],
                keys,
                applied.accounts_changed || applied.sends,
                true,
                true,
                whole,
            )?;
            self.sure_round(a);
        }
        let copy = self.store.repl_position(a)?;
        let now = submission::now();
        let level = !more && to >= head;
        let Some(s) = self.mesh.side(a) else {
            return Ok(());
        };
        s.copy = copy;
        s.tries = 0;
        s.unread = 0;
        s.next_poll = Instant::now();
        let seen = s
            .fed_head
            .as_ref()
            .filter(|(l, _)| l == lead)
            .map_or(0, |h| h.1);
        s.fed_head = Some((lead.to_owned(), seen.max(head)));
        if level {
            s.whole = true;
            s.level = true;
            s.level_ms = now;
        }
        let asked = if level {
            std::mem::take(&mut s.asked)
        } else {
            vec![]
        };
        for id in asked {
            self.reply(
                id,
                Ok(Answer::Synced(Delta {
                    complete: true,
                    ..Default::default()
                })),
            );
        }
        self.drive_opening();
        Ok(())
    }
    /// The account here and the feed's are one mailbox: the same kind, and the same address. A copy's
    /// first page says which it is.
    fn same_mailbox(&self, a: &str, page: &Page) -> Result<bool> {
        let Some(c) = page.items.iter().find_map(|i| {
            if let Item::Catalog(c) = i {
                Some(c)
            } else {
                None
            }
        }) else {
            // An empty feed names nothing, and changes nothing.
            return Ok(page.items.is_empty());
        };
        let Some(here) = self
            .store
            .catalog()?
            .accounts
            .into_iter()
            .find(|i| i.id == a)
        else {
            return Ok(true);
        };
        if here.kind != c.kind {
            return Ok(false);
        }
        Ok(match (self.store.own_address(a)?, &c.endpoint) {
            (Some(x), Some(y)) if c.kind == "google" => google::same_google_address(&x, y),
            (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
            _ => true,
        })
    }
    /// This server has a place of its own in the account's history: it fetched it before, every
    /// folder (the app's reminder folder too: another Mac's, with mail, isn't read here yet).
    pub(super) fn own_place(&self, a: &str) -> bool {
        self.store
            .progress(a, source_gmail::STREAM)
            .is_ok_and(|p| p.checkpoint.is_some())
            || self
                .store
                .imap_inventory(a, true)
                .is_ok_and(|(n, _, done)| n > 0 && done == n)
    }
    /// The feed's newest seq.
    pub(super) fn feed_head(&self, a: &str) -> u64 {
        let seen = self.mesh.sides.get(a).map_or(0, |s| s.head);
        // Past the end there is nothing to say but where it is.
        self.store
            .repl_page(a, seen.max(1), None, 1, &|_, _| true)
            .map_or(seen, |p| p.head)
    }
    #[allow(clippy::too_many_arguments, reason = "the ask's own fields")]
    pub(super) fn give_page(
        &mut self,
        a: &str,
        after: u64,
        seed: Option<String>,
        wait: Duration,
        max_bytes: usize,
        answer: oneshot::Sender<Result<Page>>,
    ) {
        // Its term's last page is still given by one that is leaving.
        let gives = self
            .mesh
            .sides
            .get(a)
            .is_some_and(|s| matches!(s.part, Part::Lead { .. } | Part::Left { .. }));
        if !gives {
            let _unheard = answer.send(Err(Fault::Stale));
            return;
        }
        let max_bytes = max_bytes.min(PAGE_BYTES);
        let page = self.page_now(a, after, seed.as_deref(), max_bytes);
        // Nothing new, or nothing that may be taken yet (the provider not read in this term): held,
        // and answered as soon as there is (feed_held, also when it is read: read_to_its_end).
        let nothing = page.as_ref().is_ok_and(|p| {
            !p.caught_up || p.items.is_empty() && p.seed.is_none() && p.to == p.after
        });
        if nothing && !wait.is_zero() {
            self.mesh.held.push(Held {
                a: a.to_owned(),
                after,
                seed,
                max_bytes,
                until: Instant::now() + wait.min(WAIT),
                answer,
            });
            return;
        }
        let _unheard = answer.send(page);
    }
    fn page_now(
        &mut self,
        a: &str,
        after: u64,
        seed: Option<&str>,
        max_bytes: usize,
    ) -> Result<Page> {
        let mut page = self
            .store
            .repl_page(a, after, seed, max_bytes, &|_, _| false)?;
        if let Some(s) = self.mesh.side(a) {
            s.head = page.head;
            page.caught_up = s.caught_up || matches!(s.part, Part::Left { .. });
        }
        Ok(page)
    }
    /// Gives the waiting what came meanwhile, or at their time the nothing that did.
    pub(super) fn feed_held(&mut self) {
        if self.mesh.held.is_empty() {
            return;
        }
        let version = self.store.version().unwrap_or(0);
        let news = std::mem::replace(&mut self.mesh.held_at, version) != version
            || self.mesh.held.iter().any(|h| h.until <= Instant::now());
        // A leave flushes all of them; so does a role that ended.
        let given = |m: &roles::Mesh, a: &str| {
            m.sides
                .get(a)
                .is_some_and(|s| matches!(s.part, Part::Lead { .. }))
        };
        if !news && self.mesh.held.iter().all(|h| given(&self.mesh, &h.a)) {
            return;
        }
        for h in std::mem::take(&mut self.mesh.held) {
            if h.answer.is_closed() {
                continue;
            }
            let part = self.mesh.sides.get(&h.a).map(|s| s.part.clone());
            if !matches!(part, Some(Part::Lead { .. } | Part::Left { .. })) {
                let _unheard = h.answer.send(Err(Fault::Stale));
                continue;
            }
            let page = self.page_now(&h.a, h.after, h.seed.as_deref(), h.max_bytes);
            let nothing = page.as_ref().is_ok_and(|p| {
                !p.caught_up || p.items.is_empty() && p.seed.is_none() && p.to == p.after
            });
            if nothing && h.until > Instant::now() && matches!(part, Some(Part::Lead { .. })) {
                self.mesh.held.push(h);
            } else {
                let _unheard = h.answer.send(page);
            }
        }
    }
    /// A part's bytes, where they are here.
    fn part_here(&self, a: &str, entry: &str, part: &str) -> Result<Option<Vec<u8>>> {
        let (Some(c), Some(date)) = (
            self.store.entry_conversation(a, entry)?,
            self.store.entry_date(a, entry)?,
        ) else {
            return Ok(None);
        };
        let page = self.store.reader(a, &c, Some((date, "")), 32)?;
        Ok(page
            .into_iter()
            .find(|e| e.id == entry)
            .and_then(|e| e.parts.into_iter().find(|p| p.part == part))
            .and_then(|p| p.original))
    }
    pub(super) fn give_body(
        &mut self,
        a: &str,
        entry: &str,
        part: &str,
        opened: bool,
        answer: oneshot::Sender<Result<Vec<u8>>>,
    ) {
        let here = self.part_here(a, entry, part);
        let conversation = match (&here, self.store.entry_conversation(a, entry)) {
            (Ok(None), Ok(Some(c))) if opened && self.fetches(a) => c,
            (Ok(None), Ok(Some(_))) => {
                let _unheard = answer.send(Err(Fault::Offline));
                return;
            }
            (Ok(None), _) => {
                let _unheard = answer.send(Err(Fault::Invalid));
                return;
            }
            _ => {
                let _unheard = answer.send(here.and_then(|b| b.ok_or(Fault::Offline)));
                return;
            }
        };
        // The person opened it there: read as if they had here.
        let key = Key::new(a, conversation);
        let (tx, rx) = oneshot::channel();
        let step = self.step_id;
        self.step_id += 1;
        self.check_steps
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(step, tx);
        let (a, entry, part) = (a.to_owned(), entry.to_owned(), part.to_owned());
        if self
            .store
            .attachment_part(&a, &key.id, &entry, &part)
            .is_ok()
        {
            if let Err(f) = self.attachment(step, key, entry, part, None) {
                self.reply(step, Err(f));
            }
            self.jobs.spawn(async move {
                let path = match rx.await.unwrap_or(Err(Fault::Closed)) {
                    Ok(Answer::Attachment(f)) => Ok(f.path),
                    Ok(_) => Err(Fault::Invalid),
                    Err(f) => Err(f),
                };
                Done::Mesh(roles::Came::Page(Came::Given { path, answer }))
            });
            return;
        }
        if let Err(f) = self.hydrate(step, key, entry.clone()) {
            self.reply(step, Err(f));
        }
        self.jobs.spawn(async move {
            let result = rx.await.unwrap_or(Err(Fault::Closed)).map(|_| ());
            Done::Mesh(roles::Came::Page(Came::Read {
                a,
                entry,
                part,
                result,
                answer,
            }))
        });
    }
    /// A message's text in an account another server fetches. The person's own opens come through the
    /// lead, or from the provider where the lead can't be asked; nothing else is fetched. True: taken.
    pub(super) fn read_through_lead(
        &mut self,
        id: u64,
        key: &Key,
        msg: &str,
        spec: bool,
    ) -> Result<bool> {
        if spec {
            return Ok(true);
        }
        let k = (key.clone(), msg.to_owned());
        if self.mesh.direct.contains(&k) {
            return Ok(false);
        }
        let Some(peers) = self.peers.clone() else {
            return Ok(false);
        };
        let Some(part) = self
            .store
            .missing_parts(&key.account, &key.id, msg)?
            .into_iter()
            .next()
        else {
            self.reply(id, Ok(Answer::Hydrated));
            return Ok(true);
        };
        if let Some(o) = self.mesh.opening.get_mut(&k) {
            o.wait.extend((id != 0).then_some(id));
            return Ok(true);
        }
        let Some(lead) = self.mesh.lead_of(&key.account).map(str::to_owned) else {
            // Nobody fetches it just now.
            return if self.has_sign_in(&key.account) {
                Ok(false)
            } else {
                Err(Fault::Offline)
            };
        };
        self.mesh.opening.insert(
            k,
            Opening {
                wait: (id != 0).then_some(id).into_iter().collect(),
                until: Instant::now() + OPENING,
            },
        );
        self.meta
            .body
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert((key.clone(), msg.to_owned()), ContentState::Loading);
        self.changed(
            vec![key.account.clone()],
            vec![key.clone()],
            false,
            false,
            true,
            false,
        )?;
        let (key, msg) = (key.clone(), msg.to_owned());
        self.jobs.spawn(async move {
            let asked = caught_or("server", peers.body(&lead, &key.account, &msg, &part, true), || Err(PeerError::Invalid));
            let result = tokio::time::timeout(OPENING, asked)
                .await
                .unwrap_or(Err(PeerError::Unreachable))
                .map(|_| ());
            Done::Mesh(roles::Came::Page(Came::Body { key, msg, result }))
        });
        Ok(true)
    }
    /// What was asked of the lead and has come, or hasn't in its time.
    pub(super) fn drive_opening(&mut self) {
        for k in self.mesh.opening.keys().cloned().collect::<Vec<_>>() {
            let (key, msg) = &k;
            if self
                .store
                .missing_parts(&key.account, &key.id, msg)
                .is_ok_and(|m| m.is_empty())
            {
                let Some(o) = self.mesh.opening.remove(&k) else {
                    continue;
                };
                self.meta
                    .body
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&k);
                crate::log::ok_or_note(
                    "change not announced",
                    self.changed(
                        vec![key.account.clone()],
                        vec![key.clone()],
                        false,
                        true,
                        true,
                        false,
                    ),
                );
                for id in o.wait {
                    self.reply(id, Ok(Answer::Hydrated));
                }
                if self.opened.as_ref() == Some(key) {
                    crate::log::ok_or_note("advance_open failed", self.advance_open(&k.0));
                }
            } else if self
                .mesh
                .opening
                .get(&k)
                .is_some_and(|o| o.until <= Instant::now())
            {
                self.read_direct(k);
            }
        }
    }
    /// The lead didn't give it: the provider, where this server has a sign-in.
    fn read_direct(&mut self, k: (Key, String)) {
        let Some(o) = self.mesh.opening.remove(&k) else {
            return;
        };
        self.meta
            .body
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&k);
        let mut r = Err(Fault::Offline);
        if self.has_sign_in(&k.0.account) {
            self.mesh.direct.insert(k.clone());
            r = Ok(());
            let mut ids = o.wait.clone();
            if ids.is_empty() {
                ids.push(0);
            }
            for id in ids {
                if let Err(f) =
                    self.queue_body(id, k.0.clone(), k.1.clone(), false, 16 * 1024 * 1024)
                {
                    self.reply(id, Err(f));
                }
            }
            self.mesh.direct.remove(&k);
        }
        if let Err(f) = r {
            self.meta
                .body
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .insert(k.clone(), ContentState::Failed(f));
            crate::log::ok_or_note(
                "change not announced",
                self.changed(
                    vec![k.0.account.clone()],
                    vec![k.0.clone()],
                    false,
                    false,
                    true,
                    false,
                ),
            );
            for id in o.wait {
                self.reply(id, Err(f));
            }
        }
    }
    /// A file of an account this server has no sign-in for, through the lead. True: taken.
    pub(super) fn file_through_lead(
        &mut self,
        id: u64,
        key: &Key,
        message: &str,
        part: &str,
        save: Option<(PathBuf, bool)>,
    ) -> Result<bool> {
        if self.fetches(&key.account)
            || self.has_sign_in(&key.account)
            || self
                .store
                .cached_attachment(&self.dir, &key.account, message, part)?
                .is_some()
        {
            return Ok(false);
        }
        let (Some(peers), Some(lead)) = (
            self.peers.clone(),
            self.mesh.lead_of(&key.account).map(str::to_owned),
        ) else {
            return Ok(false);
        };
        self.store
            .attachment_part(&key.account, &key.id, message, part)
            .map_err(|_| Fault::Stale)?;
        let (key, message, part) = (key.clone(), message.to_owned(), part.to_owned());
        self.jobs.spawn(async move {
            let result = tokio::time::timeout(
                Duration::from_secs(300),
                caught_or("server", peers.body(&lead, &key.account, &message, &part, true), || Err(PeerError::Invalid)),
            )
            .await
            .unwrap_or(Err(PeerError::Unreachable));
            Done::Mesh(roles::Came::Page(Came::File {
                id,
                key,
                message,
                part,
                save,
                result,
            }))
        });
        Ok(true)
    }
    fn keep_file(&mut self, key: &Key, message: &str, part: &str, bytes: &[u8]) -> Result<()> {
        if bytes.len() as u64 > inbox_store::attach::ATTACHMENT_LIMIT {
            return Err(Fault::Provider(s::ProviderFailure::local(
                s::FailureKind::Limit,
                "attachmentTooLarge",
            )));
        }
        let (mime, _, _) = self
            .store
            .attachment_part(&key.account, &key.id, message, part)
            .map_err(|_| Fault::Stale)?;
        let folder = self.dir.join("attachments");
        std::fs::create_dir_all(&folder).map_err(|_| Fault::Storage)?;
        let file = format!("{}.bin", uuid::Uuid::new_v4());
        std::fs::write(folder.join(&file), bytes).map_err(|_| Fault::Storage)?;
        let detected = inbox_store::attach::sniff(&bytes[..bytes.len().min(4096)], &mime);
        self.store.remember_attachment(
            &self.dir,
            &key.account,
            message,
            part,
            &file,
            bytes.len() as u64,
            detected,
        )?;
        Ok(())
    }
}
