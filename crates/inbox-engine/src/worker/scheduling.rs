use super::*;
use source_gmail::{Gmail, LIVE_STREAM, STREAM, history_floor};
pub(super) const WARM_BYTES: usize = 8 * 1024 * 1024;
const WARM_MESSAGE: usize = 512 * 1024;
const WARM_COUNT: usize = 640;
/// List previews read on one IMAP connection, those in view first.
const SNIPPET_BATCH: usize = 20;
/// How old the last look at an account's mail is, at the least, before one goes between two changes.
const LOOK_BETWEEN: Duration = Duration::from_secs(5);
/// The longest such a look holds the changes up.
const LOOK_LIMIT: Duration = Duration::from_secs(10);
/// A look's answer, or that it took too long.
async fn within<T>(limit: Option<Duration>, look: impl Future<Output = Result<T>>) -> Result<T> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, look).await.unwrap_or(Err(Fault::Offline)),
        None => look.await,
    }
}
/// The most new messages one look at an inbox reads.
const LOOK_MAX: usize = 32;

/// Nothing says an unknown network is expensive (Linux and Windows when the system can't tell,
/// a test profile): what's fetched ahead on an unmetered one is fetched on it too.
pub(super) fn unmetered(path: NetworkPath) -> bool {
    matches!(path, NetworkPath::Unmetered | NetworkPath::Unknown)
}

/// The network costs (metered) or is asked to be spared (constrained): nothing is fetched in
/// bulk, list previews only for the rows in view.
pub(super) fn expensive(path: NetworkPath) -> bool {
    matches!(path, NetworkPath::Metered | NetworkPath::Constrained)
}

impl Worker {
    pub(super) fn restore_warm(&self) -> Result<()> {
        // The path as warm() reads it, so the status doesn't flip between the two.
        let path = if unmetered(self.path) { NetworkPath::Unmetered } else { self.path };
        for c in self.store.imap_accounts()? {
            let (st, _) = self.snippet_plan(&c.name, path)?;
            self.meta
                .warm
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(c.name, st);
        }
        for c in self.store.google_accounts()? {
            let targets = self.store.warm_threads(&c.id, "@inboxes")?;
            let (messages, bytes) = self.store.warm_usage(&c.id)?;
            let mut ready = 0;
            for t in &targets {
                ready += usize::from(self.store.next_google_body(&c.id, t)?.is_none());
            }
            self.meta
                .warm
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    c.id,
                    PrefetchStatus {
                        path: self.path,
                        targets: targets.len(),
                        ready,
                        messages,
                        bytes,
                        ..Default::default()
                    },
                );
        }
        Ok(())
    }
    pub(super) fn close_eager(&mut self) -> Result<()> {
        let Some(old) = self.opened.take() else {
            return Ok(());
        };
        let abandoned = self
            .hydrating
            .iter()
            .filter(|((k, _), j)| k == &old && !j.spec && j.arrival.is_none() && j.wait.is_empty())
            .map(|(k, _)| k.clone())
            .collect::<Vec<_>>();
        let changed = !abandoned.is_empty();
        for k in abandoned {
            if let Some(j) = self.hydrating.remove(&k) {
                j.abort.abort();
                self.meta
                    .body
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&k);
            }
        }
        if changed {
            self.changed(
                vec![old.account.clone()],
                vec![old],
                false,
                false,
                true,
                false,
            )?;
        }
        Ok(())
    }
    pub(super) fn open_google(&mut self, key: Key) -> Result<()> {
        self.meta
            .body
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(k, _), v| k != &key || !matches!(v, ContentState::Failed(_)));
        if self.opened.as_ref() != Some(&key) {
            self.close_eager()?;
        }
        self.opened = Some(key.clone());
        if let Some(client) = self.google_clients.get(&key.account) {
            for ((k, _), job) in &mut self.hydrating {
                if k == &key && job.spec {
                    job.spec = false;
                    client.api.promote(&job.lane);
                }
            }
        }
        if self.store.pin_google_thread(&key.account, &key.id)? > 0 {
            let (messages, bytes) = self.store.warm_usage(&key.account)?;
            let retry = {
                let mut meta = self.meta.warm.write().unwrap_or_else(|e| e.into_inner());
                meta.get_mut(&key.account).is_some_and(|st| {
                    st.messages = messages;
                    st.bytes = bytes;
                    st.capped
                })
            };
            if retry && unmetered(self.path) {
                self.warm(&key.account)?;
            }
            self.changed(vec![key.account.clone()], vec![], true, false, false, false)?;
        }
        self.advance_open(&key)
    }
    pub(super) fn advance_open(&mut self, key: &Key) -> Result<()> {
        loop {
            let msg = {
                let body = self.meta.body.read().unwrap_or_else(|e| e.into_inner());
                let failed = body
                    .iter()
                    .filter(|((k, _), s)| k == key && matches!(s, ContentState::Failed(_)))
                    .count();
                self.store
                    .missing_google_bodies(&key.account, &key.id, failed + 1)?
                    .into_iter()
                    .find(|m| {
                        !matches!(
                            body.get(&(key.clone(), m.clone())),
                            Some(ContentState::Failed(_))
                        )
                    })
            };
            let Some(msg) = msg else {
                break;
            };
            if self.path != NetworkPath::Offline
                && let Err(f) = self.hydrate(0, key.clone(), msg.clone())
            {
                self.meta
                    .body
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert((key.clone(), msg), ContentState::Failed(reconnect::plainly(f)));
                self.changed(
                    vec![key.account.clone()],
                    vec![key.clone()],
                    false,
                    false,
                    true,
                    false,
                )?;
                continue;
            }
            break;
        }
        Ok(())
    }
    pub(super) fn cancel_snippet(&mut self, a: &str) {
        if let Some((_, j)) = self.snippets.remove(a) {
            j.abort();
        }
    }
    pub(super) fn cancel_spec(&mut self, a: &str) {
        self.cancel_snippet(a);
        let keys = self
            .hydrating
            .iter()
            .filter(|((k, _), j)| k.account == a && j.spec)
            .map(|(k, _)| k.clone())
            .collect::<Vec<_>>();
        for k in keys {
            if let Some(j) = self.hydrating.remove(&k) {
                j.abort.abort();
                self.meta
                    .body
                    .write()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&k);
                crate::log::ok_or_note("change not announced", self.changed(vec![a.into()], vec![k.0], true, false, true, false));
            }
        }
    }
    pub(super) fn pause_warm(&mut self, a: &str) {
        self.down.insert(a.into());
        self.cancel_spec(a);
        self.cancel_repair(a);
        crate::log::ok_or_note("warm failed", self.warm(a));
    }
    pub(super) fn cancel_account_reads(&mut self, a: &str) {
        self.cancel_spec(a);
        self.cancel_repair(a);
        let obsolete = self
            .hydrating
            .keys()
            .filter(|(k, _)| k.account == a)
            .cloned()
            .collect::<Vec<_>>();
        for k in obsolete {
            if let Some(j) = self.hydrating.remove(&k) {
                j.abort.abort();
                self.meta
                    .body
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&k);
                for id in j.wait {
                    self.reply(id, Err(Fault::Stale));
                }
            }
        }
        self.drop_head(a);
        if self.opened.as_ref().is_some_and(|k| k.account == a) {
            self.opened = None;
            self.open_request = None;
        }
        self.scopes.remove(a);
        self.skips.remove(a);
        self.down.remove(a);
        self.meta
            .warm
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(a);
    }
    pub(super) fn set_network(&mut self, path: NetworkPath) -> Result<()> {
        let back = self.path == NetworkPath::Offline && path != NetworkPath::Offline;
        self.real_path = path;
        if self.peers.is_some() {
            self.mesh_network();
        }
        let told = super::read::path_code(path);
        let news = self.meta.told_path.swap(told, std::sync::atomic::Ordering::Relaxed) != told;
        let path = if self.anyway && matches!(path, NetworkPath::Metered | NetworkPath::Constrained) { NetworkPath::Unmetered } else { path };
        // Another path, another pace: the estimate is measured afresh on it.
        let became_metered = self.path != path && matches!(path, NetworkPath::Metered | NetworkPath::Constrained);
        if self.path != path {
            self.meta.pace.write().unwrap_or_else(|p| p.into_inner()).clear();
        }
        self.path = path;
        self.meta.path.store(super::read::path_code(path), std::sync::atomic::Ordering::Relaxed);
        if path == NetworkPath::Unmetered {
            // Backfill that waited for this path goes on now.
            let paused: Vec<String> = std::mem::take(&mut *self.meta.paused.write().unwrap_or_else(|p| p.into_inner())).into_iter().collect();
            for a in paused {
                if let Some(w) = self.accounts.get_mut(&a)
                    && w.job.is_none()
                    && w.state == SyncState::Idle
                {
                    w.due = Instant::now();
                }
            }
        }
        if path == NetworkPath::Unmetered {
            self.down.clear();
        }
        for a in self.accounts.keys().cloned().collect::<Vec<_>>() {
            if !unmetered(path) {
                self.cancel_spec(&a);
            }
            if path != NetworkPath::Unmetered {
                self.cancel_repair(&a);
            }
            if became_metered && let Some(w) = self.accounts.get_mut(&a)
                && !w.writing && w.deep && let Some(job) = w.job.take()
            {
                job.abort();
                w.run = 0;
                let prior = w.delta.clone();
                let (request, limit) = (w.request.take(), w.limit);
                match self.start_sync(&a, request, limit.map(|n| n.saturating_sub(prior.pages))) {
                    Ok(()) => if let Some(w) = self.accounts.get_mut(&a) { w.delta = prior; w.limit = limit; },
                    Err(f) => {
                        if let Some(w) = self.accounts.get_mut(&a) { w.request = request; }
                        self.sync_end(&a, Err(f));
                    }
                }
            }
            if path == NetworkPath::Offline {
                self.stop_idlers(Some(&a));
                if let Some(h) = self.heads.remove(&a) {
                    h.abort.abort();
                    for id in h.wait {
                        self.reply(id, Err(Fault::Offline));
                    }
                }
                if let Some(w) = self.accounts.get_mut(&a)
                    && let Some(h) = w.job.take()
                {
                    h.abort();
                    w.run = 0;
                    w.writing = false;
                    self.withdraw_sends(Some(&a));
                    self.store.interrupt_writes(&a)?;
                    self.sync_end(&a, Err(Fault::Offline));
                }
            } else {
                if back {
                    self.stop_idlers(Some(&a));
                    if let Some(w) = self.accounts.get_mut(&a) {
                        w.sends.clear();
                        w.changes.clear();
                    }
                }
                if self.auto
                    && let Some(w) = self.accounts.get_mut(&a)
                    && matches!(&w.state, SyncState::Retry { cause, .. } if cause.unavailable() && cause.code() != signin::UNSURE)
                {
                    if back {
                        w.attempt = 0;
                    }
                    w.due = Instant::now();
                }
            }
            if path != NetworkPath::Offline
                && let Some(k) = self.opened.clone().filter(|k| k.account == a)
            {
                self.advance_open(&k)?;
            }
            self.warm(&a)?;
            if self.peers.is_none() || self.fetches(&a) && !self.mesh_rests() {
                crate::log::ok_or_note("repair failed", self.repair(&a));
            }
        }
        if unmetered(self.real_path) {
            self.prefetch_images(false);
        } else {
            self.image_prefetch.cancel();
            self.stop_waiting_for_images();
        }
        // Back online: what came meanwhile, now (IMAP's IDLE went with the connection).
        if back {
            self.freshen("network");
            self.triage_kick();
            self.emit_triage_progress(true, None);
        }
        // Whoever shows the accounts hears of it, also where nothing else changed: a network that
        // was back for seconds, and no account had synced meanwhile.
        if news {
            let accounts: Vec<String> = self.accounts.keys().cloned().collect();
            for a in &accounts {
                self.publish_account(a);
            }
            self.changed(accounts, vec![], true, false, false, false)?;
        }
        Ok(())
    }
    fn warm_state(&mut self, a: &str, next: PrefetchStatus) -> Result<()> {
        let changed = {
            let mut m = self.meta.warm.write().unwrap_or_else(|p| p.into_inner());
            if m.get(a) == Some(&next) {
                false
            } else {
                m.insert(a.into(), next);
                true
            }
        };
        if changed {
            self.changed(vec![a.into()], vec![], true, false, false, false)?;
        }
        Ok(())
    }
    pub(super) fn warm(&mut self, a: &str) -> Result<()> {
        // A one-shot process reads what's stored (Options::prefetch).
        if !self.prefetch || self.arrival_body_pending(a) {
            return Ok(());
        }
        // Another server's to fetch ahead, or nobody's while this one is alone.
        if self.peers.is_some() && (!self.fetches(a) || self.mesh_rests()) {
            return Ok(());
        }
        let imap = !self.google_clients.contains_key(a) && self.google_config(a)?.is_none();
        let path = if self.down.contains(a) {
            NetworkPath::Offline
        } else if unmetered(self.path) {
            NetworkPath::Unmetered
        } else {
            self.path
        };
        // On an expensive or constrained network, a row's preview (one short read) only for the
        // rows on screen and the next screenful; nothing else. Offline, none.
        if imap
            && expensive(path)
            && !matches!(self.accounts.get(a).map(|w| &w.state), Some(SyncState::SignInNeeded))
        {
            self.warm_imap(a, path, true)?;
            return Ok(());
        }
        if path != NetworkPath::Unmetered {
            let mut s = self
                .meta
                .warm
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .get(a)
                .cloned()
                .unwrap_or_default();
            s.path = path;
            s.active = false;
            return self.warm_state(a, s);
        }
        // (Nor while a refused password is waited out: the answer to a fetch would be that, and whoever
        // asked for this, the network's change or an email closed, would stop at it.)
        if self.waits_out(a)
            || matches!(
                self.accounts.get(a).map(|w| &w.state),
                Some(SyncState::SignInNeeded)
            )
        {
            return Ok(());
        }
        if imap {
            // Previews first; then the newest conversations' whole text, as for Gmail, so they
            // open at once and read offline. Only report snippet status while previews hold the
            // slot, so warm() doesn't flip-flop warm_state between snippets and bodies on every call.
            if self.warm_imap(a, path, false)? {
                return Ok(());
            }
        }
        let threads = self.store.warm_threads(
            a,
            self.scopes.get(a).map(String::as_str).unwrap_or("@inboxes"),
        )?;

        if self
            .hydrating
            .iter()
            .any(|((k, _), j)| k.account == a && j.spec && !threads.contains(&k.id))
        {
            self.cancel_spec(a);
        }
        let evicted = self.store.trim_google_warm(a, &threads)?;
        if !evicted.is_empty() {
            self.changed(
                vec![a.into()],
                evicted.into_iter().map(|t| Key::new(a, t)).collect(),
                true,
                true,
                true,
                false,
            )?;
        }
        let (messages, bytes) = self.store.warm_usage(a)?;
        let cap = WARM_BYTES.saturating_sub(bytes).min(WARM_MESSAGE);
        let too_big = self.store.size_deferred(a, cap)?;
        let mut status = PrefetchStatus {
            path,
            targets: threads.len(),
            messages,
            bytes,
            ..Default::default()
        };
        status.active = self
            .hydrating
            .iter()
            .any(|((k, _), j)| k.account == a && j.spec);
        let mut next = None;
        let mut retained = BTreeSet::new();
        for t in threads {
            let missing = self.store.missing_google_bodies(a, &t, WARM_COUNT + 1)?;
            if missing.is_empty() {
                status.ready += 1;
                continue;
            }
            let k = Key::new(a, t);
            for m in missing {
                if too_big.contains(&m) {
                    status.capped = true;
                    continue;
                }
                if self.skips.get(a).is_some_and(|v| v.contains(&m)) {
                    retained.insert(m);
                    status.capped = true;
                    continue;
                }
                if next.is_none()
                    && self.opened.as_ref() != Some(&k)
                    && !self.hydrating.contains_key(&(k.clone(), m.clone()))
                {
                    next = Some((k.clone(), m));
                }
            }
        }
        if retained.is_empty() {
            self.skips.remove(a);
        } else {
            self.skips.insert(a.into(), retained);
        }
        if messages >= WARM_COUNT
            || bytes >= WARM_BYTES
            || self.skips.get(a).map_or(0, |v| v.len()) + too_big.len() >= WARM_COUNT
        {
            status.capped = status.ready < status.targets;
        } else if !status.active
            && let Some((k, m)) = next
        {
            self.queue_body(0, k, m, true, cap)?;
            status.active = true;
        }
        self.warm_state(a, status)
    }
    /// The conversations whose list preview is wanted: those in view first (on screen and the
    /// next screenful), then, unless the network is expensive or constrained, the newest of the
    /// place in view.
    #[allow(clippy::type_complexity, reason = "rows as the store gives them, read once")]
    fn snippet_targets(&self, a: &str, path: NetworkPath) -> Result<Vec<(String, String, Option<String>, bool)>> {
        let mut targets = self.store.snippet_targets_in(a, self.in_view.get(a).map_or(&[][..], Vec::as_slice))?;
        if !expensive(path) {
            let scope = self.scopes.get(a).map(String::as_str).unwrap_or("@inboxes");
            for t in self.store.snippet_targets(a, scope)? {
                if !targets.iter().any(|x| x.0 == t.0) {
                    targets.push(t);
                }
            }
        }
        Ok(targets)
    }
    #[allow(clippy::type_complexity, reason = "one result, read once by its caller")]
    fn snippet_plan(
        &self,
        a: &str,
        path: NetworkPath,
    ) -> Result<(PrefetchStatus, Vec<(Key, String, String)>)> {
        let targets = self.snippet_targets(a, path)?;
        let (messages, bytes) = self.store.snippet_usage(a)?;
        let mut st = PrefetchStatus {
            path,
            targets: targets.len(),
            messages,
            bytes,
            ..Default::default()
        };
        let mut todo = vec![];
        for (thread, msg, part, ready) in targets {
            if ready || part.is_none() {
                st.ready += 1;
            } else if self.skips.get(a).is_some_and(|v| v.contains(&msg)) {
                st.capped = true;
            } else if let Some(part) = part {
                todo.push((Key::new(a, thread), msg, part));
            }
        }
        Ok((st, todo))
    }
    fn warm_imap(&mut self, a: &str, path: NetworkPath, report_when_idle: bool) -> Result<bool> {
        // A batch under way runs to its end, in view or not (its reads are kept): one let go
        // when the rows in view or the list moved under it was read again and again.
        let (mut st, todo) = self.snippet_plan(a, path)?;
        if !self.snippets.contains_key(a)
            && !self.waits_out(a)
            && !self.hydrating.keys().any(|(k, _)| k.account == a)
            && self.accounts.get(a).is_some_and(|w| w.request.is_none())
            && !todo.is_empty()
        {
            let c = self.config(a)?;
            let dir = self.dir.clone();
            let fixture = self.fixture;
            self.epoch += 1;
            let serial = self.epoch;
            let a1 = a.to_owned();
            // A sign-in and a round trip cost more than the reads: the previews in view on one
            // connection, a folder's together in one fetch.
            let batch: Vec<(Key, String, String)> = todo.into_iter().take(SNIPPET_BATCH).collect();
            // On the background readers' shared clock: after a read the person is waiting for, and
            // its bytes counted (without holding its answer back), so fetching ahead never fills
            // the connection.
            let pace = pacing::Backfill::new(self.link.clone(), false);
            let job = self.jobs.spawn(async move {
                let result = caught("preview", Lane::new(Priority::Prefetch)
                    .run(async {
                        s::download::Download::wait(&pace, 0).await;
                        let imap = connect(c, dir, fixture, vec![], true).await?;
                        let items: Vec<(String, String)> = batch.iter().map(|(_, m, part)| (m.clone(), part.clone())).collect();
                        let read = imap.snippets(&items).await;
                        pace.charge(items.len() * 4096);
                        Ok(batch.into_iter().zip(read).map(|((key, m, _), r)| (key, m, r.map_err(Fault::from))).collect::<Vec<_>>())
                    }))
                .await;
                Done::Snippet {
                    a: a1,
                    serial,
                    result,
                }
            });
            self.snippets.insert(a.into(), (serial, job));
        }
        st.active = self.snippets.contains_key(a);
        let holding = st.active || self.accounts.get(a).is_some_and(|w| w.request.is_some());
        if report_when_idle || holding {
            self.warm_state(a, st)?;
        }
        Ok(holding)
    }
    pub(super) fn finish_snippet(
        &mut self,
        a: String,
        serial: u64,
        result: Result<Vec<(Key, String, Result<String>)>>,
    ) {
        if !self.snippets.get(&a).is_some_and(|(n, _)| *n == serial) {
            return;
        }
        self.snippets.remove(&a);
        // No connection (or no sign-in) for any of them: the account rests until its next sync
        // goes through, rather than its rows in view being let be one by one.
        let Ok(read) = result else {
            self.pause_warm(&a);
            return;
        };
        let mut saved = vec![];
        let mut failed = vec![];
        let mut paused = false;
        for (key, msg, r) in read {
            match r.and_then(|t| Ok(self.store.save_snippet(&a, &msg, &t)?)) {
                Ok(()) => saved.push(key),
                Err(f) if f.unavailable() || f == Fault::AuthRequired => paused = true,
                Err(_) => failed.push(msg),
            }
        }
        if !saved.is_empty() {
            crate::log::ok_or_note("change not announced", self.changed(vec![a.clone()], saved, false, true, true, false));
        }
        if paused {
            self.pause_warm(&a);
            return;
        }
        if !failed.is_empty() {
            let skips = self.skips.entry(a.clone()).or_default();
            skips.extend(failed);
            if skips.len() > 20 {
                let path = if unmetered(self.path) { NetworkPath::Unmetered } else { self.path };
                if let Ok(targets) = self.snippet_targets(&a, path)
                    && let Some(skips) = self.skips.get_mut(&a)
                {
                    skips.retain(|m| targets.iter().any(|(_, id, _, _)| m == id));
                }
            }
        }
        crate::log::ok_or_note("warm failed", self.warm(&a));
    }
    /// A look for new mail under way stops, its askers told to ask again: a write is about to
    /// change what it would read.
    pub(super) fn drop_head(&mut self, a: &str) {
        if let Some(h) = self.heads.remove(a) {
            h.abort.abort();
            // Between two changes it had the account's job: free again, and tried soon.
            if let Some(w) = self.accounts.get_mut(a)
                && w.between.take().is_some_and(|run| run == w.run && w.writing)
            {
                w.writing = false;
                w.job = None;
                w.run = 0;
                w.due = Instant::now();
            }
            for id in h.wait {
                self.reply(id, Err(Fault::Stale));
            }
        }
    }
    /// The front of an account's first pass is still to be walked, or the history since to be
    /// followed to its end.
    pub(super) fn fronting(&self, a: &str) -> Result<bool> {
        let main = self.store.progress(a, STREAM)?;
        let front = self.store.progress(a, source_gmail::FRONT_STREAM)?;
        Ok(source_gmail::front_start(&main, &front).is_some()
            && (self.accounts.get(a).is_some_and(|w| w.front_due) || !source_gmail::front_settled(&main, &front, &self.store.progress(a, LIVE_STREAM)?)))
    }
    pub(super) fn check_head(&mut self, a: &str, id: Option<u64>) -> Result<()> {
        if self.path == NetworkPath::Offline {
            return Err(Fault::Offline);
        }
        if self.peers.is_some() && !self.fetches(a) {
            return if self.waits_out(a) { self.start_sync(a, id, None) } else { self.follow(a, id) };
        }
        if self.accounts.get(a).is_some_and(|w| !w.cooldown.lock().unwrap_or_else(|p| p.into_inner()).remaining().is_zero()) {
            if let Some(id) = id { self.reply(id, Ok(Answer::Synced(Delta::default()))); }
            return Ok(());
        }
        if self.accounts.get(a).is_some_and(|w| w.writing) {
            return Err(Fault::Full);
        }
        if let Some(h) = self.heads.get_mut(a) {
            if let Some(id) = id {
                h.wait.push(id);
                if let Some(c) = self.google_clients.get(a) {
                    c.api.promote(&h.lane);
                }
            }
            return Ok(());
        }
        if self.google_config(a)?.is_none() {
            if !self.accounts.get(a).is_some_and(|w| w.job.is_some()) {
                return self.start_sync(a, id, None);
            }
            return self.look_inbox(a, id, None);
        }
        self.look_history(a, id, None)
    }
    /// One look for new mail between two changes, where the last is too old: changes go first, and
    /// while one kept coming after another no new mail did. True: it began, and the next change
    /// follows it. Never beside a change: an answer asked for before a change, coming after it,
    /// could take it back (tests/hostile.rs, an_answer_from_before_a_star_does_not_take_it_away).
    pub(super) fn look_between(&mut self, a: &str) -> Result<bool> {
        let gmail = self.google_clients.contains_key(a);
        let old = live::interval(self.poll, self.foreground || self.watched(a), self.idlers.contains_key(a), gmail).max(LOOK_BETWEEN);
        let Some(w) = self.accounts.get(a).filter(|w| w.after_change) else { return Ok(false) };
        let due = w.news || match w.checked {
            Some(t) => t.elapsed() >= old,
            // Not on this run: where there is mail here from an earlier one.
            None => self.store.last_sync_ms(a)?.is_some(),
        };
        if !due
            || self.path == NetworkPath::Offline
            || self.heads.contains_key(a)
            || !w.cooldown.lock().unwrap_or_else(|p| p.into_inner()).remaining().is_zero()
            || self.store.next_write(a, 0)?.is_none()
        {
            return Ok(false);
        }
        if self.google_config(a)?.is_none() {
            self.look_inbox(a, None, Some(LOOK_LIMIT))?;
        } else {
            self.look_history(a, None, Some(LOOK_LIMIT))?;
        }
        let Some(job) = self.heads.get(a).map(|h| h.abort.clone()) else { return Ok(false) };
        self.epoch += 1;
        let run = self.epoch;
        let w = self.accounts.get_mut(a).ok_or(Fault::Invalid)?;
        w.run = run;
        w.job = Some(job);
        w.writing = true;
        w.between = Some(run);
        w.after_change = false;
        w.news = false;
        // Also where it fails: the changes go on, and the next look is as long after it.
        w.checked = Some(Instant::now());
        Ok(true)
    }
    /// IMAP: the inbox's new mail only, on a connection of its own: the UIDs above the
    /// snapshot's high one, 32 at most (a round reads the rest). A fresh connection checks the
    /// snapshot's high UID. It never advances the historical cursor; a concurrent page can safely
    /// observe the same entry. The caller has checked the account is not cooling down, writing
    /// or already looking.
    pub(super) fn look_inbox(&mut self, a: &str, id: Option<u64>, limit: Option<Duration>) -> Result<()> {
        let remote = self.remote(a)?;
        let dir = self.dir.clone();
        let account = a.to_owned();
        let epoch = self.accounts[a].epoch;
        let abort = self.jobs.spawn(async move {
            let result = caught("newMail", within(limit, source_imap::INVENTORY_READ.scope(None, async {
                let (src, _, discovery, _, loader_fault) = remote.open(&dir, true).await?;
                let stream = discovery.collections.iter().find(|c| c.role == s::Role::Inbox).ok_or(Fault::Invalid)?.key.clone();
                let progress = Store::open(&dir, false)?.progress(&account, &stream)?;
                let page = match src.pull(s::PullRequest { new_only: true, stream, progress, page_size: LOOK_MAX }).await {
                    Ok(page) => page,
                    Err(e) => return Err(loader_fault.take().unwrap_or_else(|| Fault::from(e))),
                };
                let _closed = src.close().await;
                if let s::PageEnd::Deferred(f) = page.end { return Err(Fault::Provider(f)) }
                Ok(page)
            })))
            .await;
            Done::Head { a: account, epoch, result }
        });
        self.heads.insert(a.into(), HeadWatch { behind: true, wait: id.into_iter().collect(), lane: Lane::new(Priority::Fresh), abort });
        Ok(())
    }
    /// Gmail: the history since the last look (one history.list, 2 units), or the newest inbox
    /// mail while a backlog downloads.
    fn look_history(&mut self, a: &str, id: Option<u64>, limit: Option<Duration>) -> Result<()> {
        self.store
            .mark_check(a, jiff::Timestamp::now().as_millisecond())?;
        let google::Remote::Google(c, api) = self.remote(a)? else {
            return Err(Fault::Invalid);
        };
        let main = self.store.progress(a, STREAM)?;
        let live = self.store.progress(a, LIVE_STREAM)?;
        let floor = history_floor(&main);
        let p = if history_floor(&live)
            .and_then(|v| v.parse::<u64>().ok())
            .zip(floor.as_ref().and_then(|v| v.parse::<u64>().ok()))
            .is_some_and(|(l, m)| l >= m)
        {
            live
        } else {
            s::Progress {
                checkpoint: floor,
                continuation: None,
            }
        };
        let lane = Lane::new(if id.is_some() {
            Priority::Interactive
        } else {
            Priority::Fresh
        });
        let run = lane.clone();
        let epoch = self.accounts[a].epoch;
        // Downloading a backlog: look at the newest inbox mail only (history is oldest first). A
        // first pass whose front was walked has none: its new mail comes by the history.
        let pass = source_gmail::inventory_pending(&main);
        let behind = self.accounts[a].job.is_some() && main.continuation.is_some() && (!pass || self.fronting(a)?);
        let dir = self.dir.clone();
        let a1 = a.to_string();
        let handle = self.jobs.spawn(async move {
            let result = caught("newMail", within(limit, run
                .run(async {
                    let load = |ids: Vec<String>| -> s::Call<'static, Vec<s::ReplicaEntry>> {
                        let a = a1.clone();
                        let dir = dir.clone();
                        Box::pin(async move {
                            tokio::task::spawn_blocking(move || {
                                Store::open(&dir, false)?.google_subset(&a, &ids)
                            })
                            .await
                            .map_err(|_| s::SourceError::Offline)?
                            .map_err(|_| s::SourceError::Protocol)
                        })
                    };
                    Ok(Gmail::new(api, c.id, Some(c.email), vec![])
                        .check_visible(p, &load, behind, pass)
                        .await?)
                })))
            .await;
            Done::Head {
                a: a1,
                epoch,
                result,
            }
        });
        self.heads.insert(
            a.into(),
            HeadWatch {
                behind,
                wait: id.into_iter().collect(),
                lane,
                abort: handle,
            },
        );
        Ok(())
    }
    /// A request for this account just succeeded: if it is waiting out a failure with a send
    /// waiting, its next round (which sends first) is now.
    pub(super) fn reachable(&mut self, a: &str) {
        let waiting_send = self.store.next_hold(a).ok().flatten().is_some();
        if let Some(w) = self.accounts.get_mut(a)
            && w.job.is_none()
            // (A refused password is waited out all the same: what succeeded was signed in before.)
            && matches!(&w.state, SyncState::Retry { cause, .. } if (waiting_send || cause.unavailable()) && cause.code() != signin::UNSURE)
        {
            w.due = Instant::now();
        }
    }
    /// A look for new mail ended. Two minutes or more since the one before (a sleep) during a
    /// first pass: more may have come than a look takes, so its front is walked again.
    fn looked(&mut self, a: &str) -> Result<()> {
        let now = submission::now();
        let Some(w) = self.accounts.get_mut(a) else { return Ok(()) };
        let last = std::mem::replace(&mut w.head_ms, now);
        if last == 0 || now - last < 120_000 || !source_gmail::inventory_pending(&self.store.progress(a, STREAM)?) {
            return Ok(());
        }
        // Nor is a sleep its pace.
        super::read::forget_pace(&self.meta, a);
        let Some(w) = self.accounts.get_mut(a) else { return Ok(()) };
        w.front_due = true;
        if !w.writing
            && let Some(h) = w.job.take()
        {
            h.abort();
            w.run = 0;
            let (req, limit) = (w.request.take(), w.limit);
            if let Err(f) = self.start_sync(a, req, limit) {
                self.sync_end(a, Err(f));
            }
        }
        Ok(())
    }
    pub(super) async fn finish_head(&mut self, a: String, epoch: u64, result: Result<s::ChangePage>) {
        if !self.accounts.get(&a).is_some_and(|w| w.epoch == epoch) {
            return;
        }
        let Some(head) = self.heads.remove(&a) else {
            return;
        };
        let result = async {
            let mut page = result?;
            let mut delta = Delta {
                visible_check: true,
                pages: 1,
                complete: matches!(page.end, s::PageEnd::Complete(_)),
                ..Default::default()
            };
            // New mail is read by OpenCode when the person connected it; the page waits for the
            // answer before the list (its text is what the app's own read-ahead caches).
            let hold_after = self.open.since().unwrap_or(i64::MAX);
            let mut fresh = false;
            // IMAP: a look brings new mail in and nothing else. What a round has read meanwhile it
            // may know better: the look's read mark can be the older one, and the round has gone on
            // from there, so nothing would put it right again.
            if !self.google_clients.contains_key(&a) {
                page.changes = only_new(page.changes, |e| Ok(self.store.conversation_for(&a, e)?.is_some()))?;
            }
            // A scan may have just committed one of the IDs while the history GET was in flight.
            for ch in &mut page.changes {
                match ch {
                    s::Change::Entry(e) => {
                        fresh |= e.date_ms >= hold_after;
                        if self.store.conversation_for(&a, &e.key)?.is_some() {
                            *ch = s::Change::Placements {
                                entry: e.key.clone(),
                                collections: e.collections.clone(),
                                unread: e.unread,
                                starred: e.starred,
                            };
                        } else {
                            delta.added += 1;
                        }
                    }
                    s::Change::RemoveEntry(e) => {
                        delta.removed += usize::from(self.store.conversation_for(&a, e)?.is_some())
                    }
                    s::Change::Placements { .. } => delta.labels += 1,
                    _ => (),
                }
            }
            if !self.google_clients.contains_key(&a) {
                // More new mail than one look reads: a round for the rest, now.
                if (matches!(page.end, s::PageEnd::More(_)) || delta.added >= LOOK_MAX)
                    && let Some(w) = self.accounts.get_mut(&a)
                    && w.job.is_none()
                {
                    w.due = Instant::now();
                }
                if !page.changes.is_empty() {
                    self.store.ingest_target(&a, page.changes)?;
                    // As a round's new mail: the person's rules, the screener, then the list,
                    // and the read-ahead for its previews (else they wait for the next round).
                    self.autopilot_turn();
                    crate::log::ok_or_note("sync expired signin sweep", self.sweep_expired_signin().map(|_| ()));
                    crate::log::ok_or_note("prepare arrivals", self.prepare_arrivals());
                    if self.fetches(&a) {
                        self.screen_turn();
                    }
                    self.changed(vec![a.clone()], vec![], true, true, true, false)?;
                    if self.fetches(&a) {
                        self.down.remove(&a);
                        self.warm(&a)?;
                        self.prefetch_images(false);
                    }
                }
                delta.complete = true;
                return Ok(delta);
            }
            let main = self.store.progress(&a, STREAM)?;
            if self.accounts[&a].job.is_none()
                && main.continuation.is_none()
                && let s::PageEnd::Complete(ref h) = page.end
                && main
                    .checkpoint
                    .as_deref()
                    .and_then(|v| v.parse::<u64>().ok())
                    .zip(h.parse::<u64>().ok())
                    .is_some_and(|(current, seen)| current > seen)
            {
                return Ok(Delta {
                    visible_check: true,
                    complete: true,
                    ..Default::default()
                });
            }
            // Label history may say only what is already so here: then nothing changed.
            let other = page.changes.iter().any(|c| !matches!(c, s::Change::Labels { .. }));
            let stream = if self.accounts[&a].job.is_none()
                && main.continuation.is_none()
                && main.checkpoint.is_some()
            {
                STREAM
            } else {
                LIVE_STREAM
            };
            let old = self.store.progress(&a, stream)?;
            // It followed no history: the sync job may have, meanwhile.
            if head.behind {
                match (&old.continuation, &old.checkpoint) {
                    (Some(c), _) => page.end = s::PageEnd::More(c.clone()),
                    (None, Some(h)) => page.end = s::PageEnd::Complete(h.clone()),
                    (None, None) => {}
                }
            }
            let mut changed = other;
            if !page.changes.is_empty()
                || !matches!(&page.end,s::PageEnd::Complete(h) if old.checkpoint.as_ref()==Some(h)&&old.continuation.is_none())
            {
                let (_, moved) = self.store.ingest_page(&a, stream, page)?;
                delta.labels += moved.len();
                changed |= !moved.is_empty();
            }
            if changed {
                // The list waits at most 400 ms for a verdict on the new mail; one that comes
                // later is kept, and never moves a row on screen.
                // Only where this Mac fetches the account (P4's roles), as in the sync page.
                // New mail meets the person's rules first, OpenCode or not.
                self.autopilot_turn();
                crate::log::ok_or_note("sync expired signin sweep", self.sweep_expired_signin().map(|_| ()));
                crate::log::ok_or_note("prepare arrivals", self.prepare_arrivals());
                if fresh && self.fetches(&a) {
                    self.down.remove(&a);
                    self.warm(&a)?;
                    self.prefetch_images(false);
                    // The wait is for text that is on its way (the read-ahead just asked for it):
                    // with none under way no answer can come, so the list is not held for it.
                    self.open_turn(self.reading_ahead(&a).then_some(super::opencode::ON_ARRIVAL), true).await;
                }
                if self.fetches(&a) {
                    self.screen_turn();
                }
                self.changed(vec![a.clone()], vec![], true, true, true, true)?;
                // Discard only uncommitted observations made against the previous base. Epochs
                // reject late pages. Resume with exactly the durable suffix and saved page bound.
                // (Not while a first pass's front is walked: it reads the same newest mail.)
                let fronting = self.fronting(&a)?;
                let w = self.accounts.get_mut(&a).ok_or(Fault::Stale)?;
                if let Some(h) = w.job.take_if(|_| !fronting) {
                    h.abort();
                    w.run = 0;
                    let req = w.request.take();
                    let limit = w.limit;
                    let prior = w.delta.clone();
                    if let Err(f) =
                        self.start_sync(&a, req, limit.map(|n| n.saturating_sub(prior.pages)))
                    {
                        if let Some(w) = self.accounts.get_mut(&a) {
                            w.request = req;
                        }
                        self.sync_end(&a, Err(f));
                        return Err(f);
                    }
                    let w = self.accounts.get_mut(&a).ok_or(Fault::Stale)?;
                    w.delta = prior;
                    w.limit = limit;
                }
                self.down.remove(&a);
                if let Some(k) = self.opened.clone().filter(|k| k.account == a) {
                    self.advance_open(&k)?;
                }
                self.warm(&a)?;
            }
            self.notice(Notice::Account {
                account: a.clone(),
                state: self.accounts[&a].state.clone(),
                delta: delta.clone(),
            });
            Ok(delta)
        }
        .await;
        // The server answered: a send waiting on this account goes now, not at the backoff's
        // next try.
        if result.is_ok() {
            self.reachable(&a);
            if self.peers.is_some() {
                self.provider_answered(&a);
            }
            crate::log::ok_or_note("looked after a pause", self.looked(&a));
        }
        // The history followed to its end (not only the newest looked at): the provider is read.
        if self.peers.is_some() && !head.behind && result.as_ref().is_ok_and(|d| d.complete) {
            self.read_to_its_end(&a);
        }
        let result = result.and_then(|d| {
            self.store
                .record_sync_time(&a, jiff::Timestamp::now().as_millisecond())?;
            Ok(d)
        });
        let every = self.pass_head_interval();
        if let Some(w) = self.accounts.get_mut(&a) {
            // Schedule the next periodic head check after this one finishes, not from when it
            // started: a head check slower than `every` would otherwise re-fire immediately and
            // hold `link.busy` true across `Backfill::wait`, starving deep sync progress.
            w.next_head = Instant::now() + every;
            if result.is_ok() {
                w.fresh_ms = submission::now();
                w.checked = Some(Instant::now());
            }
        }
        if let Err(f) = result {
            if f.unavailable() || f == Fault::AuthRequired {
                self.pause_warm(&a);
            }
            crate::log::ok_or_note("grant_error failed", self.grant_error(&a, f));
        }
        for id in head.wait {
            self.reply(id, result.clone().map(Answer::Synced));
        }
    }
}

/// What a look brought of mail that isn't here yet. Gmail by IMAP says how a mail stands apart from the
/// mail itself: of one that is here, that is left out too.
fn only_new(changes: Vec<s::Change>, known: impl Fn(&str) -> Result<bool>) -> Result<Vec<s::Change>> {
    let mut new = Vec::with_capacity(changes.len());
    for ch in changes {
        let of = match &ch {
            s::Change::Entry(e) => Some(&e.key),
            s::Change::Placements { entry, .. } | s::Change::Flags { entry, .. } | s::Change::ImapLocation { entry, .. } => Some(entry),
            _ => None,
        };
        if !of.map_or(Ok(false), |e| known(e))? {
            new.push(ch);
        }
    }
    Ok(new)
}

#[cfg(test)]
mod look_tests {
    use super::*;

    /// Gmail over IMAP says a mail twice: the mail, and how it stands (its labels, read, starred). A
    /// late look at one a round has read meanwhile says neither: it would put the older mark back.
    #[test]
    fn a_late_look_says_nothing_of_mail_that_is_here() -> Result<()> {
        let mail = |key: &str| {
            [
                s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: key.into(),
                    conversation: "t".into(),
                    author: s::Actor { name: "Robin".into(), endpoint: None },
                    to: vec![],
                    cc: vec![],
                    date_ms: 1,
                    preview: String::new(),
                    unread: true,
                    starred: false,
                    collections: vec!["inbox".into()],
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }),
                s::Change::Placements { entry: key.into(), collections: vec!["inbox".into()], unread: true, starred: false },
                s::Change::ImapLocation { entry: key.into(), folder: "inbox".into(), location: "inbox:1:1".into() },
            ]
        };
        let page: Vec<s::Change> = mail("here").into_iter().chain(mail("new")).collect();
        let kept: Vec<String> = only_new(page, |e| Ok(e == "here"))?
            .iter()
            .map(|c| match c {
                s::Change::Entry(e) => format!("mail {}", e.key),
                s::Change::Placements { entry, .. } => format!("marks {entry}"),
                s::Change::ImapLocation { entry, .. } => format!("place {entry}"),
                _ => "?".into(),
            })
            .collect();
        assert_eq!(kept, ["mail new", "marks new", "place new"]);
        Ok(())
    }
}
