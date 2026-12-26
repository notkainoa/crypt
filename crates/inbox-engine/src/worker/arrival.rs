//! Hydrate live arrivals on the reader's lane, before starting speculative work.
//! The notification deadline never cancels the download.
use super::*;
use std::collections::VecDeque;

const NOTIFY_CAP: Duration = Duration::from_millis(2250);
const BODY_SLOTS: usize = 4;

struct Gate {
    started: Instant,
    // None while the body isn't complete. An image is removed only after its atomic cache put.
    images: Option<BTreeSet<String>>,
}

struct WaitingFeed {
    request: u64,
    after: i64,
    limit: usize,
    last: i64,
    items: BTreeSet<i64>,
}

#[derive(Default)]
pub(super) struct Arrivals {
    pub(super) cursor: i64,
    queue: VecDeque<(i64, Key, String)>,
    gates: BTreeMap<i64, Gate>,
    feeds: Vec<WaitingFeed>,
}

impl Worker {
    /// Called immediately after either a sync page or a quick inbox/history check commits.
    pub(super) fn prepare_arrivals(&mut self) -> Result<()> {
        if !self.prefetch {
            return Ok(());
        }
        loop {
            let (rows, last) = self
                .store
                .inbox_arrivals(self.arrivals.cursor, 200, false)?;
            let next = rows.last().map(|r| r.seq);
            let more = rows.len() == 200 && next.is_some_and(|seq| seq < last);
            for row in rows {
                if !self.fetches(&row.account) || self.path == NetworkPath::Offline {
                    continue;
                }
                self.arrivals.gates.insert(
                    row.seq,
                    Gate {
                        started: Instant::now(),
                        images: None,
                    },
                );
                self.arrivals.queue.push_back((
                    row.seq,
                    Key::new(row.account, row.conversation),
                    row.entry,
                ));
            }
            self.arrivals.cursor = if more { next.unwrap_or(last) } else { last };
            if !more {
                break;
            }
        }
        self.meta.read_flags.has_arrival_gates.store(
            !self.arrivals.gates.is_empty(),
            std::sync::atomic::Ordering::Release,
        );
        self.start_arrival_bodies();
        Ok(())
    }

    pub(super) fn arrival_body_pending(&self, account: &str) -> bool {
        self.arrivals
            .queue
            .iter()
            .any(|(_, k, _)| k.account == account)
            || self
                .hydrating
                .iter()
                .any(|((k, _), job)| k.account == account && job.arrival.is_some())
    }

    pub(super) fn start_arrival_bodies(&mut self) {
        while !self.arrivals.queue.is_empty()
            && self
                .hydrating
                .values()
                .filter(|job| job.arrival.is_some())
                .count()
                < BODY_SLOTS
        {
            let Some((seq, key, msg)) = self.arrivals.queue.pop_front() else {
                break;
            };
            // Recheck ownership: a queued account may have moved to another server.
            if !self.accounts.contains_key(&key.account) || !self.fetches(&key.account) {
                continue;
            }
            match self.queue_single_body(
                0,
                key.clone(),
                msg.clone(),
                false,
                16 * 1024 * 1024,
                Some(seq),
            ) {
                Ok(()) if !self.hydrating.contains_key(&(key.clone(), msg.clone())) => {
                    self.arrival_body_stored(seq, &key, &msg);
                    // Read ahead before its turn came: sorted with its text all the same.
                    self.aplos_enqueue_arrivals(&key.account, &std::collections::BTreeSet::from([key.clone()]));
                }
                Ok(()) => {}
                Err(f) => crate::log::note("arrival body unavailable", f),
            }
        }
    }

    pub(super) fn arrival_body_stored(&mut self, seq: i64, key: &Key, msg: &str) {
        self.read_invitation(key, msg);
        let Some(images) =
            crate::log::ok_or_note("arrival images unavailable", self.arrival_images(key, msg))
        else {
            return;
        };
        if let Some(gate) = self.arrivals.gates.get_mut(&seq)
            && crate::log::ok_or_note(
                "check arrival body",
                self.store.arrival_body_complete(&key.account, &key.id, msg),
            ) == Some(true)
        {
            gate.images = Some(images);
        }
        self.release_arrivals();
    }

    pub(super) fn stop_waiting_for_images(&mut self) {
        for gate in self.arrivals.gates.values_mut() {
            if let Some(images) = &mut gate.images {
                images.clear();
            }
        }
        self.release_arrivals();
    }

    pub(super) fn image_stored(&mut self, url: &str) {
        for gate in self.arrivals.gates.values_mut() {
            if let Some(images) = &mut gate.images {
                images.remove(url);
            }
        }
        self.release_arrivals();
    }

    pub(super) fn arrival_deadline(&self) -> Option<Instant> {
        self.arrivals
            .gates
            .values()
            .map(|gate| gate.started + NOTIFY_CAP)
            .min()
    }

    pub(super) fn release_arrivals(&mut self) {
        self.arrivals.gates.retain(|seq, gate| {
            let ready = gate.images.as_ref().is_some_and(BTreeSet::is_empty);
            let elapsed = gate.started.elapsed();
            if !ready && elapsed < NOTIFY_CAP {
                return true;
            }
            if std::env::var_os("INBOX_METRICS").is_some() {
                eprintln!(
                    "inbox: arrival {seq} {} in {}ms",
                    if ready { "ready" } else { "notify cap" },
                    elapsed.as_millis()
                );
            }
            false
        });
        self.meta.read_flags.has_arrival_gates.store(
            !self.arrivals.gates.is_empty(),
            std::sync::atomic::Ordering::Release,
        );
        for feed in std::mem::take(&mut self.arrivals.feeds) {
            if feed
                .items
                .iter()
                .any(|seq| self.arrivals.gates.contains_key(seq))
            {
                self.arrivals.feeds.push(feed);
                continue;
            }
            // Recheck read/filing/rule status after the wait. Do not advance over later
            // arrivals: the next ask owns those and their own deadlines.
            let answer =
                crate::read::new_mail(&self.store, feed.after, feed.limit).map(|mut page| {
                    page.items.retain(|a| feed.items.contains(&a.seq));
                    page.last = feed.last;
                    Answer::Arrivals(page)
                });
            self.reply(feed.request, answer);
        }
    }

    pub(super) fn notification_feed(
        &mut self,
        request: u64,
        after: i64,
        limit: usize,
        page: &ArrivalPage,
    ) -> bool {
        if !page
            .items
            .iter()
            .any(|a| self.arrivals.gates.contains_key(&a.seq))
        {
            return false;
        }
        let items = page.items.iter().map(|a| a.seq).collect();
        self.arrivals.feeds.push(WaitingFeed {
            request,
            after,
            limit,
            last: page.last,
            items,
        });
        true
    }
}
