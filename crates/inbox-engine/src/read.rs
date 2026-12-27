//! Independent WAL reader. It never needs the writer's connection to serve an existing view.
use super::*;
use inbox_store::Store;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, RwLock, mpsc},
};
type Result<T> = std::result::Result<T, Fault>;
/// Lock-free flags shared with `Engine` so read-only commands bypass the writer thread whenever
/// no writer-side settlement or arrival gate is active.
pub(super) struct ReadFlags {
    pub has_followups: std::sync::atomic::AtomicBool,
    pub has_arrival_gates: std::sync::atomic::AtomicBool,
}
impl Default for ReadFlags {
    fn default() -> Self {
        Self {
            // Conservative until startup inspects the followups table.
            has_followups: std::sync::atomic::AtomicBool::new(true),
            has_arrival_gates: std::sync::atomic::AtomicBool::new(false),
        }
    }
}
/// How many rounds in a row a non-Inbox IMAP folder failed, and when it may be tried again.
#[derive(Clone, Copy)]
pub(super) struct FolderWait {
    pub rounds: u8,
    pub due: std::time::Instant,
}
#[derive(Default)]
pub(super) struct Meta {
    pub states: RwLock<BTreeMap<String, SyncState>>,
    /// A cancelled or finished job cannot publish over its replacement or leave a live wait.
    pub history: RwLock<BTreeMap<String, std::sync::Weak<inbox_source::download::Progress>>>,
    pub warm: RwLock<BTreeMap<String, PrefetchStatus>>,
    pub body: RwLock<HashMap<(Key, String), ContentState>>,
    pub repairing: RwLock<std::collections::BTreeSet<String>>,
    pub trouble: RwLock<BTreeMap<String, Trouble>>,
    /// Non-Inbox IMAP folders that failed to sync, with their consecutive failure count and retry pause.
    pub refused: RwLock<BTreeMap<String, BTreeMap<String, FolderWait>>>,
    /// The repair count can be reused for five seconds. Inventory uses the committed tally.
    pub counts: RwLock<BTreeMap<String, (usize, std::time::Instant)>>,
    /// Per account: (UTC ms, messages here) seen while the directory was read, the last five
    /// minutes, for the backfill pace.
    pub pace: RwLock<BTreeMap<String, std::collections::VecDeque<(i64, usize)>>>,
    /// The path as told (Download anyway aside), for DirectoryPage.network.
    pub told_path: std::sync::atomic::AtomicU8,
    /// The network path now (NetworkPath as path_code), for sync jobs already running.
    pub path: std::sync::atomic::AtomicU8,
    /// Download anyway is on (this session).
    pub anyway: std::sync::atomic::AtomicBool,
    /// The background/MCP queries thread's own read-only store: taken away while the worker
    /// repairs the file (damage met in this session), then given back.
    pub store: std::sync::Mutex<Option<Store>>,
    /// The interactive UI queries thread's dedicated WAL read-only store, isolated from MCP
    /// InboxSplits, Search, Directory, passive views, and people-index rebuilds.
    pub store_ui: std::sync::Mutex<Option<Store>>,
    /// Bumped whenever the interactive lane resets retained freshness; hashed into InboxSplits cursors.
    pub fresh_epoch: std::sync::atomic::AtomicU64,
    /// A repair is running: the directory answers the last good page marked repairing.
    pub store_repairing: std::sync::atomic::AtomicBool,
    pub last_directory: std::sync::Mutex<Option<DirectoryPage>>,
    /// The profile's failed sign-in record (DirectoryPage.failed_sign_in), kept by the worker.
    pub failed_sign_in: std::sync::Mutex<Option<FailedSignIn>>,
    /// Accounts whose backfill stopped for a metered or low-data path.
    pub paused: RwLock<std::collections::BTreeSet<String>>,
    /// Lock-free freshness reset handoff: the WAL reader increments `fresh_requested`, updates
    /// `fresh_target`, and notifies the writer without blocking; reads treat `fresh_old` as empty
    /// while `fresh_applied < fresh_requested`.
    pub fresh_requested: std::sync::atomic::AtomicU64,
    pub fresh_applied: std::sync::atomic::AtomicU64,
    pub fresh_target: std::sync::Mutex<Option<String>>,
    pub fresh_notify: tokio::sync::Notify,
    /// Shared with Engine to route FollowUps and NewMail directly to the WAL reader when safe.
    pub read_flags: Arc<ReadFlags>,
    /// Shared search people/intent cache warmed on the background lane so interactive searches on
    /// `inbox-queries-ui` don't scan the mailbox cold or hold a duplicate copy in memory.
    pub people: std::sync::Mutex<inbox_store::intent::Cache>,
}
fn path_from(code: u8) -> NetworkPath {
    match code {
        1 => NetworkPath::Offline,
        2 => NetworkPath::Metered,
        3 => NetworkPath::Constrained,
        4 => NetworkPath::Unmetered,
        _ => NetworkPath::Unknown,
    }
}
pub(super) fn path_code(p: NetworkPath) -> u8 {
    match p {
        NetworkPath::Unknown => 0,
        NetworkPath::Offline => 1,
        NetworkPath::Metered => 2,
        NetworkPath::Constrained => 3,
        NetworkPath::Unmetered => 4,
    }
}
/// Why backfill waits on this path: a metered (expensive) one or Low Data Mode.
pub(super) fn backfill_pause(code: u8) -> Option<&'static str> {
    match code {
        2 => Some("meteredNetwork"),
        3 => Some("lowDataMode"),
        _ => None,
    }
}
/// Combine the live job's observations with the scheduler's durable state. A visible
/// new-mail check can update the sync time without having run any historical work.
fn history_activity(sync: &SyncState, trouble: Option<Trouble>, paused: Option<&'static str>, offline: bool,
                    job: Option<inbox_source::download::Observation>) -> HistoryActivity {
    use HistoryState::*;
    let mut activity = HistoryActivity { state: Waiting, stage: "scheduler", position: None, reason: None,
        retry_at_ms: trouble.and_then(|t| t.next_attempt_ms) };
    activity.reason = Some(match (sync, paused, job) {
        (SyncState::SignInNeeded, _, _) => { activity.state = Stopped; "signInNeeded" }
        (SyncState::Retry { cause: Fault::Provider(p), .. }, _, _) if let Some(stage) = p.at() => {
            activity.state = Stopped;
            activity.stage = stage;
            p.reason
        }
        _ if offline => "offline",
        (SyncState::Retry { cause, .. }, _, _) if cause.trouble_kind() == TroubleKind::RateLimited => "serverSlowdown",
        (SyncState::Retry { .. }, _, _) => "retryTime",
        (_, Some(path), _) => path,
        (SyncState::Syncing { .. }, _, Some(job)) => {
            activity.stage = job.stage;
            activity.position = job.position;
            activity.reason = job.waiting();
            activity.state = if activity.reason.is_some() { Waiting } else { Running };
            if let Some(remaining) = job.slow_until.and_then(|t| t.checked_duration_since(std::time::Instant::now())) {
                activity.retry_at_ms = Some(jiff::Timestamp::now().as_millisecond().saturating_add(remaining.as_millis() as i64));
            }
            return activity;
        }
        (SyncState::Syncing { .. }, _, None) => "accountWork",
        _ => "nextRound",
    });
    activity
}
impl Meta {
    /// A round asked for a non-Inbox folder: whether it failed (`Deferred`), with growing pauses
    /// so a broken folder isn't hammered on every round.
    pub(super) fn folder_asked(&self, a: &str, folder: &str, failed: bool, poll: std::time::Duration) {
        let mut all = self.refused.write().unwrap_or_else(|p| p.into_inner());
        if failed {
            let now = std::time::Instant::now();
            let entry = all
                .entry(a.to_owned())
                .or_default()
                .entry(folder.to_owned())
                .or_insert(FolderWait { rounds: 0, due: now });
            entry.rounds = entry.rounds.saturating_add(1);
            let pause = (poll * 2u32.pow(u32::from(entry.rounds.clamp(1, 6) - 1)))
                .min(std::time::Duration::from_secs(30 * 60));
            entry.due = now + pause;
        } else if let Some(folders) = all.get_mut(a) {
            folders.remove(folder);
        }
    }
    /// Whether a previously failed non-Inbox folder is still in its retry pause.
    pub(super) fn folder_waiting(&self, a: &str, folder: &str, now: std::time::Instant) -> bool {
        self.refused
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(a)
            .and_then(|folders| folders.get(folder))
            .is_some_and(|w| w.due > now)
    }
    /// Let an explicit CheckNow / Try again retry deferred folders right away without clearing
    /// their visible status before the retry succeeds. Returns true if the account had any
    /// deferred folders.
    pub(super) fn clear_folder_waits(&self, a: &str) -> bool {
        let now = std::time::Instant::now();
        let mut refused = self.refused.write().unwrap_or_else(|p| p.into_inner());
        let Some(folders) = refused.get_mut(a) else {
            return false;
        };
        for w in folders.values_mut() {
            w.due = now;
        }
        !folders.is_empty()
    }
    /// Whether any deferred non-Inbox folder is ready to retry now (e.g. Try again cleared its
    /// pause after a round already under way had passed that folder).
    pub(super) fn has_ready_folder_waits(&self, a: &str, now: std::time::Instant) -> bool {
        self.refused
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(a)
            .is_some_and(|folders| folders.values().any(|w| w.due <= now))
    }
    /// The folders an account has now: what was known of others is forgotten.
    pub(super) fn folders_listed(&self, a: &str, folders: &[String]) {
        if let Some(refused) = self.refused.write().unwrap_or_else(|p| p.into_inner()).get_mut(a) {
            refused.retain(|folder, _| folders.contains(folder));
        }
    }
    /// An IMAP account's folders: how many, begun and whole. One the server won't open isn't
    /// waited for: it kept the account in its first download for good, its unread counts hidden and
    /// an empty inbox "Syncing…". The inbox is always waited for: a server that said no to it once,
    /// as a busy one may, would otherwise leave an account that looks whole and empty. (Another
    /// folder counts as closed from its first "no": what is known of it starts anew with the app,
    /// and the counts would be hidden for a while at every start.)
    pub(super) fn folders(&self, store: &Store, a: &str) -> inbox_store::Result<(usize, usize, usize)> {
        let (n, started, done) = store.imap_inventory(a, false)?;
        if done >= n {
            return Ok((n, started, done));
        }
        let refused: Vec<String> = self.refused.read().unwrap_or_else(|p| p.into_inner()).get(a).into_iter().flatten().map(|(folder, _)| folder.clone()).collect();
        let inbox = store.account_inbox(a)?;
        let mut closed = 0;
        for folder in refused.into_iter().filter(|f| Some(f) != inbox.as_ref()) {
            let p = store.progress(a, &folder)?;
            closed += usize::from(p.checkpoint.is_none() || p.continuation.is_some());
        }
        Ok((n.saturating_sub(closed).max(done), started, done))
    }
    /// The non-Inbox folders an account couldn't sync: failed twice running, so that one passing
    /// hiccup says nothing.
    pub(super) fn refused_in(&self, a: &str) -> std::collections::BTreeSet<String> {
        let all = self.refused.read().unwrap_or_else(|p| p.into_inner());
        all.get(a).into_iter().flatten().filter(|(_, w)| w.rounds > 1).map(|(folder, _)| folder.clone()).collect()
    }
}
/// Forget an account's pace (a pause or an absence is not pace): measured afresh from the
/// next download.
pub(super) fn forget_pace(meta: &Meta, a: &str) {
    meta.pace.write().unwrap_or_else(|p| p.into_inner()).remove(a);
}
/// Backfill time left from what remains and the pace seen while downloading (or the quota's,
/// at first). None while nothing downloads (`partial` false: done, paused or offline), and the
/// pace seen so far is dropped then, so minutes spent waiting never count as pace.
fn gmail_eta(meta: &Meta, a: &str, partial: bool, messages: usize, of_about: Option<usize>) -> Option<crate::api::BackfillEta> {
    let now = jiff::Timestamp::now().as_millisecond();
    let mut pace = meta.pace.write().unwrap_or_else(|p| p.into_inner());
    let s = pace.entry(a.to_owned()).or_default();
    if s.back().is_none_or(|(t, m)| *m != messages || now - t >= 2_000) {
        s.push_back((now, messages));
    }
    while s.len() > 200 || s.front().is_some_and(|(t, _)| now - t > 300_000) {
        s.pop_front();
    }
    if !partial {
        s.clear();
        return None;
    }
    let left = of_about?.saturating_sub(messages) as u64;
    if left == 0 {
        return None;
    }
    let measured = match (s.front(), s.back()) {
        (Some((t0, m0)), Some((t1, m1))) if t1 - t0 >= 20_000 && m1 > m0 => Some((m1 - m0) as f64 * 1000.0 / (t1 - t0) as f64),
        _ => None,
    };
    let rate = measured.unwrap_or(95.0 / 20.0);
    Some(crate::api::BackfillEta { seconds: (left as f64 / rate).ceil() as u64, messages_left: left, units_left: left * 20, updated_ms: now, measured: measured.is_some() })
}
pub(super) type Request = Option<(u64, Command)>;
pub(super) fn run(
    rx: mpsc::Receiver<Request>,
    internal: tokio::sync::mpsc::Sender<worker::Push>,
    ev: mpsc::Sender<Event>,
    wake: Arc<dyn Fn() + Send + Sync>,
    meta: Arc<Meta>,
    // Each list asks for "now" afresh (`LocalClock::now`), so headings follow midnight.
    _clock: LocalClock,
    ui_lane: bool,
) {
    let mut context = None;
    let mut snaps = list::Snapshots::default();
    let mut rested = false;
    let mut urgent: std::collections::VecDeque<(u64, Command)> = std::collections::VecDeque::new();
    let mut normal: std::collections::VecDeque<(u64, Command)> = std::collections::VecDeque::new();
    let mut stopping = false;
    let enqueue = |req: Request,
                   urgent: &mut std::collections::VecDeque<(u64, Command)>,
                   normal: &mut std::collections::VecDeque<(u64, Command)>,
                   stopping: &mut bool| {
        match req {
            Some((id, c)) => {
                let is_urgent = c.is_ui_read();
                if is_urgent {
                    urgent.push_back((id, c));
                } else {
                    normal.push_back((id, c));
                }
            }
            None => *stopping = true,
        }
    };
    loop {
        while let Ok(req) = rx.try_recv() {
            enqueue(req, &mut urgent, &mut normal, &mut stopping);
        }
        let next = urgent.pop_front().or_else(|| normal.pop_front());
        let (id, c) = match next {
            Some(pair) => {
                rested = false;
                pair
            }
            None if stopping => break,
            None if ui_lane || rested => match rx.recv() {
                Ok(req) => {
                    enqueue(req, &mut urgent, &mut normal, &mut stopping);
                    continue;
                }
                Err(_) => break,
            },
            None => match rx.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(req) => {
                    enqueue(req, &mut urgent, &mut normal, &mut stopping);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let guard = meta.store.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(st) = guard.as_ref().filter(|_| !meta.store_repairing.load(std::sync::atomic::Ordering::Relaxed)) {
                        let now = LocalClock::now().now_ms;
                        let full = meta.people.lock().unwrap_or_else(|p| p.into_inner()).needs_full_rebuild(now);
                        if full {
                            // Build outside the lock so UI searches don't block on a 30-min rebuild.
                            let mut fresh = inbox_store::intent::Cache::default();
                            if crate::log::ok_or_note("search people index failed", st.snapshot(|st, _| fresh.rebuild_if_old(st, now))).is_some() {
                                *meta.people.lock().unwrap_or_else(|p| p.into_inner()) = fresh;
                            }
                        } else {
                            let mut people = meta.people.lock().unwrap_or_else(|p| p.into_inner());
                            crate::log::ok_or_note("search people index failed", st.snapshot(|st, _| people.rebuild_if_old(st, now)));
                        }
                        rested = true;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
        };
        let is_directory = matches!(c, Command::Directory);
        let answer = || {
            // While the worker repairs the file there is no store to read: the directory says
            // so (the last good page, marked repairing; never an empty set), the rest waits.
            let guard = if ui_lane {
                meta.store_ui.lock().unwrap_or_else(|p| p.into_inner())
            } else {
                meta.store.lock().unwrap_or_else(|p| p.into_inner())
            };
            let st = match guard.as_ref() {
                Some(st) if !meta.store_repairing.load(std::sync::atomic::Ordering::Relaxed) => st,
                _ => {
                    return match c {
                        Command::Directory => Ok(Answer::Directory(repairing_page(&meta))),
                        _ => Err(Fault::Full),
                    };
                }
            };
            if let Command::View(q) | Command::StackPreview { view: q, .. } = &c && !q.passive {
                let next = (q.epoch, q.preset, q.route.scope.clone(), q.route.tab);
                if context.as_ref() != Some(&next) {
                    // What was unread as the list was first read stays with its section while the
                    // person is on it: Editorial's new mail, and the inbox's Feed.
                    // Never block the WAL reader on the writer worker: skip when fresh_old is
                    // already empty and current_scope already matches; otherwise request an async
                    // reset on the writer and serve reads with ignore_fresh=true until applied.
                    if matches!(q.preset, PresetId::Editorial | PresetId::Splits) {
                        let target = list::scope(q);
                        let pending = meta.fresh_applied.load(std::sync::atomic::Ordering::Acquire)
                            < meta.fresh_requested.load(std::sync::atomic::Ordering::Acquire);
                        if pending || st.fresh_needs_reset(target)? {
                            *meta.fresh_target.lock().unwrap_or_else(|p| p.into_inner()) = Some(target.to_owned());
                            meta.fresh_requested.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                            meta.fresh_notify.notify_one();
                            meta.fresh_epoch.fetch_add(1, std::sync::atomic::Ordering::Release);
                        }
                    }
                    context = Some(next);
                }
            }
            let ignore_fresh = meta.fresh_applied.load(std::sync::atomic::Ordering::Acquire)
                < meta.fresh_requested.load(std::sync::atomic::Ordering::Acquire);
            st.snapshot(|st, rev| {
                Ok(match c {
                    Command::People {
                        account,
                        query,
                        limit,
                    } => Answer::People(st.people(account.as_deref(), &query, limit)?),
                    Command::SuggestedAddresses { account } => {
                        let a = st.find_account(&account)?.ok_or(Fault::Invalid)?;
                        Answer::SuggestedAddresses(st.suggested_addresses(&a)?)
                    }
                    Command::Directory => {
                        let page = directory(st, rev, &meta)?;
                        *meta.last_directory.lock().unwrap_or_else(|p| p.into_inner()) = Some(page.clone());
                        Answer::Directory(page)
                    }
                    Command::StackPreview { view, stack, limit } => {
                        list::preview(st, &view, &stack, limit, rev, ignore_fresh)?
                    }
                    Command::InboxSplits { mailbox, saved, read } => list::splits::inspect(st, &mailbox, &saved, read, LocalClock::now(), rev, meta.fresh_epoch.load(std::sync::atomic::Ordering::Acquire), ignore_fresh)?,
                    Command::View(q) => Answer::View(list::view(st, &q, LocalClock::now(), rev, ignore_fresh)?),
                    Command::Reader { key, after } => {
                        Answer::Reader(reader(st, rev, &meta, key, after.as_deref())?)
                    }
                    Command::ConversationTriage { keys } => {
                        if keys.len() > 200 { return Err(Fault::Invalid); }
                        Answer::ConversationTriage(st.conversation_triage(&keys, LocalClock::now().now_ms)?)
                    }
                    Command::FoundAmong { text, keys } => {
                        if text.trim().is_empty() || text.len() > 1024 || keys.len() > 500 {
                            return Err(Fault::Invalid);
                        }
                        let clock = LocalClock::now();
                        let p = inbox_store::search::parse(&text, clock.now_ms, i64::from(clock.offset_s) * 1000);
                        Answer::FoundAmong(st.found_among(&p, &keys, clock.now_ms)?)
                    }
                    Command::Summaries { scope, keys } => Answer::Summaries(list::summaries(st, &scope, &keys)?),
                    Command::TriageHeroFacts { thread_keys } => {
                        if thread_keys.len() > 512 {
                            return Err(Fault::Invalid);
                        }
                        let pairs: Vec<(String, String)> = thread_keys.into_iter().map(|k| (k.account, k.id)).collect();
                        Answer::TriageHeroFacts(st.triage_hero_facts(&pairs)?)
                    }
                    Command::MonthCounts { scope } => {
                        let clock = LocalClock::now();
                        Answer::MonthCounts(st.month_counts(st.list_scope(&scope, clock.now_ms)?, i64::from(clock.offset_s) * 1000)?)
                    }
                    Command::ListChanges { scope, since, limit } => {
                        let feed = st.slot_changes(&scope, since, limit.clamp(1, 5000))?.filter(|(_, _, whole)| *whole).map(|(revision, v, _)| ChangeFeed {
                            rows: vec![],

                        revision,
                        changes: v
                            .into_iter()
                            .map(|(a, id, kind, date, old)| RowChange {
                                key: Key::new(a, id),
                                kind: match kind.as_str() {
                                    "appeared" => RowChangeKind::Appeared,
                                    "left" => RowChangeKind::Left,
                                    "moved" => RowChangeKind::Moved,
                                    _ => RowChangeKind::Changed,
                                },
                                date_ms: date,
                                old_date_ms: old,
                            })
                            .collect(),
                    });
                        // The rows as they are now, for the ones still in the mailbox: patch in place.
                        Answer::Changes(match feed {
                            Some(mut f) => {
                                let keys: Vec<Key> = f.changes.iter().filter(|c| c.kind != RowChangeKind::Left).map(|c| c.key.clone()).collect();
                                f.rows = list::summaries(st, &scope, &keys)?;
                                Some(f)
                            }
                            None => None,
                        })
                    }
                    Command::FindInConversation { key, text } => {
                        if text.trim().is_empty() || text.len() > 1024 {
                            return Err(Fault::Invalid);
                        }
                        let p = inbox_store::search::parse(&text, 0, 0);
                        Answer::ConversationMatches(st.conversation_find(&key.account, &key.id, &p)?.into_iter().map(|(message, sender, text, loaded)| crate::api::MessageMatch { message, sender, text, loaded }).collect())
                    }
                    Command::ReaderTail { key } => Answer::Reader(reader_tail(st, rev, &meta, key, None, TAIL)?),
                    Command::ReaderEarlier { key, before } => Answer::Reader(reader_tail(st, rev, &meta, key, Some(&before), 200)?),
                    Command::ReaderWithBodies { key, after, bodies, .. } => {
                        let focus = if after.is_none() && st.is_google(&key.account).unwrap_or(false) {
                            st.google_focus(&key.account, &key.id)?
                        } else {
                            None
                        };
                        let cursor = after.as_deref().or_else(|| focus.as_ref().and_then(|v| v.1.as_deref()));
                        let mut page = reader(st, rev, &meta, key.clone(), cursor)?;
                        if let Some((focus_id, _)) = focus {
                            page.focus = Some(focus_id);
                        }
                        let want: Vec<String> = match bodies {
                            Some(v) => v.into_iter().filter(|m| page.messages.iter().any(|x| &x.header.id == m)).collect(),
                            None => {
                                let newest = page.messages.last().map(|m| m.header.id.clone());
                                let focused = page.focus.as_deref();
                                page.messages
                                    .iter()
                                    .filter(|m| {
                                        m.header.unread
                                            || Some(&m.header.id) == newest.as_ref()
                                            || focused == Some(m.header.id.as_str())
                                    })
                                    .map(|m| m.header.id.clone())
                                    .collect()
                            }
                        };
                        let first = page.focus.clone().or_else(|| page.messages.last().map(|m| m.header.id.clone()));
                        // A body not here yet is None, as RichBody answers it.
                        let bodies = pack(want, first.as_deref(), |m| st.html_bundle(&key.account, &key.id, m, true).unwrap_or(None));
                        Answer::ReaderWithBodies { page, bodies }
                    }
                    Command::RichBody { key, message, .. } => {
                        Answer::RichBody(st.html_bundle(&key.account, &key.id, &message, true)?)
                    }
                    Command::Body { key, message } => {
                        Answer::Body(st.html_original(&key.account, &key.id, &message)?)
                    }
                    Command::Locate(id) => Answer::Located(Key::new(st.thread_owner(&id)?, id)),
                    Command::DraftRows { account, limit } => {
                        Answer::DraftRows(st.draft_rows(account.as_deref(), limit.clamp(1, 500))?)
                    }
                    Command::WatchEvents { after, limit, account, types } => {
                        let (events, cursor, has_more) = st.watch_events(after, limit.clamp(1, 100), account.as_deref(), &types)?;
                        Answer::WatchEvents { events, cursor, has_more }
                    }
                    Command::SearchMessages { text, scope, remote_hits, after, limit, conversations, split, saved } => {
                        let clock = LocalClock::now();
                        let parsed = inbox_store::search::parse(&text, clock.now_ms, i64::from(clock.offset_s) * 1000);
                        let within = split.as_deref()
                            .map(|id| list::splits::message_scope(st, &scope, id, &saved, clock, ignore_fresh))
                            .transpose()?;
                        let (messages, total) = st.message_hits(&parsed, &scope, clock.now_ms, &remote_hits, within.as_deref(),
                            after, limit.clamp(1, 201), conversations)?;
                        let rows = if conversations {
                            let keys = messages.iter().map(|m| inbox_store::search::Hit {
                                account: m.account.clone(), conversation: m.conversation_id.clone(),
                            }).collect::<Vec<_>>();
                            list::hit_rows(st, &keys)?
                        } else { vec![] };
                        Answer::MessageHits { messages, total, rows, indexing: st.search_backlog()? }
                    }
                    Command::Search(q) => {
                        let mut people = meta.people.lock().unwrap_or_else(|p| p.into_inner());
                        Answer::Search(list::search(st, &mut people, &q, LocalClock::now())?)
                    }
                    Command::SearchMail { text, scope, limit, after } => {
                        let mut people = meta.people.lock().unwrap_or_else(|p| p.into_inner());
                        crate::break_on_purpose("question", &text);
                        Answer::SearchPage(list::search_page(st, &mut snaps, &mut people, &text, &scope, limit, after.as_deref(), LocalClock::now(), rev)?)
                    }
                    Command::Know(k) => Answer::Know(crate::knowing::read(st, k, meta.path.load(std::sync::atomic::Ordering::Relaxed) == path_code(NetworkPath::Offline))?),
                    // Aplos: the unified sidebar's live search (mail search plus the triage index).
                    Command::AiUnifiedSearch { query, limit } => {
                        let mut people = meta.people.lock().unwrap_or_else(|p| p.into_inner());
                        crate::break_on_purpose("question", &query);
                        Answer::SearchPage(list::unified_search(st, &mut snaps, &mut people, &query, limit, LocalClock::now(), rev)?)
                    }
                    Command::TriageListRules => {
                        Answer::TriageRules(st.list_triage_sender_rules()?)
                    }
                    Command::AiRecentSearches => {
                        Answer::AiRecentSearches(st.list_recent_searches(12)?)
                    }
                    Command::Files { text, scope, conversation, after, limit } => {
                        if text.len() > 1024 {
                            return Err(Fault::Invalid);
                        }
                        let clock = LocalClock::now();
                        let p = inbox_store::search::parse(&text, clock.now_ms, i64::from(clock.offset_s) * 1000);
                        let within = conversation.as_ref().map(|k| (k.account.as_str(), k.id.as_str()));
                        Answer::FilePage(st.files_page(&p, &scope, within, after.as_deref(), limit.clamp(1, 200), after.is_none())?)
                    }
                    // Cleanup's groups (inbox_store::senders).
                    Command::SenderGroups => Answer::SenderGroups(crate::ahead::sender_groups(st, SENDER_GROUPS, &LocalClock::now())?),
                    Command::NewsletterReading => Answer::NewsletterReading(st.newsletter_reading(LocalClock::now().now_ms, NEWSLETTERS)?),
                    Command::Recommendations { account, limit } => {
                        Answer::Recommendations(st.recommendations(account.as_deref(), limit.clamp(1, 100), LocalClock::now().now_ms)?)
                    }
                    Command::SenderInsights { account, sender, limit } => {
                        Answer::SenderInsights(st.sender_insights(account.as_deref(), sender.as_deref(), limit.clamp(1, 200), LocalClock::now().now_ms)?)
                    }
                    Command::Quiet => Answer::Quiet(st.quiet()?),
                    Command::Pinned => Answer::Pinned(st.pinned_keys()?.into_iter().map(|(a, id)| Key::new(a, id)).collect()),
                    Command::WatchedThreads => Answer::Watched(st.watched_keys()?.into_iter().map(|(a, id)| Key::new(a, id)).collect()),
                    Command::Snoozes(account) => Answer::Snoozes(st.snoozes(account.as_deref())?),
                    Command::FollowUps(account) => Answer::FollowUps(st.followups(account.as_deref())?),
                    Command::NewMail { after, limit, .. } => Answer::Arrivals(new_mail(st, after, limit)?),
                    _ => return Err(Fault::Invalid),
                })
            })
        };
        // The second wall, behind the nets each email is read in: a fault nobody thought of ends this one
        // question, and the thread goes on with the next. (The panic itself is in the crash report.)
        let mut result = inbox_core::caught::caught(answer).unwrap_or_else(|| {
            crate::log::note("a question broke", if ui_lane { "one the window waits for" } else { "one in the background" });
            // What it may have left half changed is made again.
            snaps = list::Snapshots::default();
            if let Err(p) = meta.people.lock() {
                *p.into_inner() = inbox_store::intent::Cache::default();
                meta.people.clear_poison();
            }
            Err(Fault::Provider(inbox_source::ProviderFailure::local(inbox_source::FailureKind::InvalidResponse, "questionBroke")))
        });
        // Damage met by a read: the worker repairs now, in this session; the directory never
        // answers an empty set meanwhile.
        if result.is_err() && crate::api::DAMAGED.load(std::sync::atomic::Ordering::Relaxed) {
            meta.store_repairing.store(true, std::sync::atomic::Ordering::Relaxed);
            // Nothing to do if the other side has gone: no one waits for this.
            let _unheard = internal.try_send(worker::Push::Damaged);
            if is_directory {
                result = Ok(Answer::Directory(repairing_page(&meta)));
            }
        }
        if ev.send(Event::Reply { id, result }).is_err() {
            break;
        }
        wake();
    }
}
/// The directory while a repair runs: the last good page (or an empty one before any), marked
/// repairing, so the app holds on it rather than showing no accounts.
fn repairing_page(meta: &Meta) -> DirectoryPage {
    let mut p = meta.last_directory.lock().unwrap_or_else(|p| p.into_inner()).clone().unwrap_or_else(|| DirectoryPage {
        repairing: true,
        network: path_from(meta.told_path.load(std::sync::atomic::Ordering::Relaxed)),
        download_anyway: false,
        leaves_replies: true,
        disk_full: false,
        damaged: true,
        repaired: None,
        failed_sign_in: meta.failed_sign_in.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        revision: 0,
        accounts: vec![],
        boxes: vec![],
        unified: vec![],
        inbox: Default::default(),
        provider_inbox: None,
        needs_you: vec![],
        provider_starred: None,
        starred: Default::default(),
    });
    p.repairing = true;
    p.damaged = true;
    p
}
pub(super) fn directory(store: &Store, revision: u64, meta: &Meta) -> Result<DirectoryPage> {
    let cat = store.catalog()?;
    let configs = store.imap_accounts()?;
    let times = store.sync_times()?;
    let accounts = cat
        .accounts
        .into_iter()
        .map(|info| -> Result<Account> {
            let perm = if info.kind == "synthetic" {
                Authority::LocalOnly
            } else {
                Authority::Refused
            };
            let writes = store.write_rights(&info.id)?;
            let authority = |yes| if yes { Authority::Remote } else { perm };
            let server = if info.kind == "google" {
                vec![
                    if writes.read {
                        "gmail.modify"
                    } else {
                        "gmail.readonly"
                    }
                    .into(),
                    "labels".into(),
                    "native-threads".into(),
                    "history".into(),
                ]
            } else {
                configs
                    .iter()
                    .find(|x| x.name == info.id)
                    .map(|x| x.caps.split_whitespace().map(String::from).collect())
                    .unwrap_or_default()
            };
            let sync = meta
                .states
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .get(&info.id)
                .cloned()
                .unwrap_or(SyncState::Idle);
            let prefetch = meta
                .warm
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&info.id)
                .cloned()
                .unwrap_or_default();
            let backfill = match info.kind.as_str() {
                "google" => {
                    let p = store.progress(&info.id, source_gmail::STREAM)?;
                    if p.checkpoint.is_none() && p.continuation.is_none() {
                        BackfillState::NotStarted
                    } else if source_gmail::inventory_pending(&p) {
                        BackfillState::Partial
                    } else {
                        BackfillState::Complete
                    }
                }
                "imap" => {
                    let (n, started, done) = meta.folders(store, &info.id)?;
                    if started == 0 {
                        BackfillState::NotStarted
                    } else if done == n {
                        BackfillState::Complete
                    } else {
                        BackfillState::Partial
                    }
                }
                _ => BackfillState::Local,
            };
            let cached = meta.counts.read().unwrap_or_else(|p| p.into_inner()).get(&info.id).copied().filter(|c| c.1.elapsed() < std::time::Duration::from_secs(5));
            let pending = match cached {
                Some((p, _)) => p,
                None => {
                    let v = store.repair_pending(&info.id)?;
                    meta.counts.write().unwrap_or_else(|p| p.into_inner()).insert(info.id.clone(), (v, std::time::Instant::now()));
                    v
                }
            };
            let (messages, of_about) = store.inventory(&info.id)?;
            let repair = RepairStatus {
                pending,
                active: meta.repairing.read().unwrap_or_else(|p| p.into_inner()).contains(&info.id),
            };
            let mut identities = store.identities(&info.id)?;
            for i in &mut identities {
                if !i.signature_html.is_empty() {
                    i.signature = inbox_core::html_to_text(&i.signature_html).trim().to_owned();
                }
            }
            let identity_facts = store.identity_facts(&info.id)?;
            let can_send = crate::api::PROFILE_COPY.lock().unwrap_or_else(|p| p.into_inner()).is_none() && store.transport_ready(&info.id)?;
            let trouble = meta.trouble.read().unwrap_or_else(|p| p.into_inner()).get(&info.id).copied();
            let pending_changes = store.pending_changes(&info.id)?;
            // Round 13: a Microsoft account is said as one, with its registration's name.
            let microsoft_registration = store.ms_registration_of(&info.id)?;
            let mut info = info;
            if microsoft_registration.is_some() {
                info.kind = "microsoft".into();
            }
            let step_check = store.step_check(&info.id)?.map(|(at, ok, rows)| {
                let names: std::collections::HashMap<String, String> = cat.boxes.iter().filter(|b| b.account == info.id).map(|b| (b.id.clone(), b.name.clone())).collect();
                crate::api::step_from(at, ok, rows, &names)
            });
            let job = meta.history.read().unwrap_or_else(|p| p.into_inner()).get(&info.id).and_then(std::sync::Weak::upgrade).map(|p| p.snapshot());
            let path = meta.path.load(std::sync::atomic::Ordering::Relaxed);
            let paused = backfill_pause(path).filter(|_| meta.paused.read().unwrap_or_else(|p| p.into_inner()).contains(&info.id));
            let activity = matches!(backfill, BackfillState::Partial | BackfillState::NotStarted)
                .then(|| history_activity(&sync, trouble, paused, path == path_code(NetworkPath::Offline), job));
            let of_about = job.and_then(|p| p.estimate).or(of_about);
            let downloading = activity.is_some_and(|a| a.state == HistoryState::Running || a.reason == Some("budget"));
            let eta = if info.kind == "google" {
                gmail_eta(meta, &info.id, downloading, messages, of_about)
            } else if downloading {
                job.and_then(|p| p.stage_seconds_left()).map(|seconds| crate::api::BackfillEta {
                    seconds, messages_left: of_about.unwrap_or(messages).saturating_sub(messages) as u64,
                    units_left: 0, measured: true, updated_ms: jiff::Timestamp::now().as_millisecond(),
                })
            } else { None };
            Ok(Account {
                step_check,
                client_adoption: store.adoption(&info.id)?.filter(|a| a.state != "done").map(|a| crate::api::ClientAdoption { trying: a.state == "trying", reason: a.reason, tries: a.tries.clamp(0, u32::MAX as i64) as u32 }),
                old_grant: store.revoke_offer(&info.id)?.map(|o| crate::api::OldGrant { client: o.old_config.strip_prefix(inbox_store::google_clients::CLIENT_PREFIX).and_then(|id| store.google_client(id).ok().flatten()).map(|c| c.name), since_ms: o.at_ms }),
                google_client: store.client_name_of(&info.id)?,
                google_built_in: store.on_built_in_client(&info.id)?,
                microsoft_registration,
                server: store.imap_host(&info.id)?,
                pending_changes,
                send_limit: store.send_limits(&info.id)?.map(|v| v.0),
                trouble,
                inventory: Inventory {
                    activity,
                    messages,
                    of_about: of_about.map(|v| v.max(messages)),
                    eta,
                    paused,
                    missing_since: if info.kind == "google" && backfill == BackfillState::Partial {
                        source_gmail::front_missing(&store.progress(&info.id, source_gmail::STREAM)?, &store.progress(&info.id, source_gmail::FRONT_STREAM)?)
                    } else {
                        None
                    },
                },
                repair,
                identities,
                identity_facts,
                backfill,
                last_checked_ms: store
                    .last_check(&info.id)?
                    .or_else(|| times.get(&info.id).copied()),
                last_synced_ms: times.get(&info.id).copied(),
                info,
                prefetch,
                sync,
                rights: Capabilities {
                    can_send,
                    open: true,
                    mark: authority(writes.read),
                    star: authority(writes.star),
                    archive: authority(writes.archive.is_some()),
                    trash: authority(writes.trash.is_some()),
                    remote_writes: writes.read || writes.star || !writes.folders.is_empty(),
                    server,
                },
                write_rights: writes,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // Per mailbox: can older mail still arrive? Gmail and the demo answer per account, IMAP per
    // folder from its own checkpoint. Sent and Drafts never count unread.
    use inbox_store::projection::BoxBackfill as F;
    let mut boxes = cat.boxes;
    let assigned = store.assigned_roles()?;
    let suggestions: Vec<(String, &'static str, String)> = boxes
        .iter()
        .filter(|b| b.role == "custom" && accounts.iter().any(|a| a.info.id == b.account && matches!(a.info.kind.as_str(), "imap" | "microsoft")))
        .filter_map(|b| inbox_store::roles::suggest(&b.name).map(|r| (b.account.clone(), r, b.id.clone())))
        .filter(|(a, r, _)| !boxes.iter().any(|x| &x.account == a && x.role == *r))
        .collect();
    for b in &mut boxes {
        b.assigned = assigned.iter().any(|(a, x)| *a == b.account && *x == b.id);
        b.suggested_role = suggestions.iter().find(|(a, _, x)| *a == b.account && *x == b.id).map(|(_, r, _)| r.to_string());
        let Some(a) = accounts.iter().find(|a| a.info.id == b.account) else { continue };
        let mut was_synced = false;
        b.backfill = match (a.info.kind.as_str(), a.backfill) {
            (_, BackfillState::Local) => F::Complete,
            ("imap" | "microsoft", _) => {
                let p = store.progress(&b.account, &b.id)?;
                was_synced = imap_folder_was_synced(p.checkpoint.as_deref());
                match (was_synced, p.continuation.is_some()) {
                    (true, false) => F::Complete,
                    (false, false) if a.last_synced_ms.is_none() => F::Unknown,
                    (false, false) if a.backfill == BackfillState::Complete => F::Complete,
                    _ => F::Pending,
                }
            }
            (_, BackfillState::Complete) => F::Complete,
            (_, BackfillState::NotStarted) if a.last_synced_ms.is_none() => F::Unknown,
            _ => F::Pending,
        };
        b.refused = meta.refused_in(&b.account).contains(&b.id);
        if b.refused {
            b.backfill = if was_synced { F::Pending } else { F::Unknown };
        }
        if matches!(b.role.as_str(), "sent" | "drafts") {
            b.count.unread = 0;
        }
        // Round 12: the provider's figure only while older mail is still to come.
        if b.backfill == F::Complete {
            (b.provider, b.provider_unit) = (None, None);
        }
        if (b.role == "drafts" || b.role == "sent")
            && let Some(p) = &mut b.provider
        {
            p.unread = 0;
        }
    }
    let mut unified = cat.unified;
    for u in &mut unified {
        let members: Vec<F> = if u.role == "all" || u.role == "inbox" || u.role == "flagged" || u.role == "bucket" {
            accounts.iter().map(|a| match a.backfill {
                BackfillState::Local | BackfillState::Complete => F::Complete,
                BackfillState::NotStarted if a.last_synced_ms.is_none() => F::Unknown,
                _ => F::Pending,
            }).collect()
        } else {
            // (One that can't be opened says so itself, and has no more to come.)
            boxes.iter().filter(|b| b.role == u.role).map(|b| if b.refused { F::Complete } else { b.backfill }).collect()
        };
        u.backfill = if members.contains(&F::Pending) {
            F::Pending
        } else if members.iter().all(|m| *m == F::Complete) {
            F::Complete
        } else {
            F::Unknown
        };
        // Round 12: across accounts, the provider's figure where a pass runs and the local one
        // elsewhere; given only when some account's pass gives one.
        if u.backfill == F::Pending && matches!(u.role.as_str(), "inbox" | "flagged" | "all" | "junk" | "trash") {
            let members: Vec<&BoxInfo> = boxes.iter().filter(|b| b.role == u.role && !b.account.is_empty()).collect();
            if members.iter().any(|b| b.provider.is_some()) {
                let total = members.iter().map(|b| b.provider.as_ref().map_or(b.count.total, |p| p.total)).sum();
                let unread = members.iter().map(|b| b.provider.as_ref().map_or(b.count.unread, |p| p.unread)).sum();
                let units: std::collections::BTreeSet<&str> = members.iter().filter_map(|b| b.provider_unit).collect();
                u.provider = Some(Count { total, unread });
                u.provider_unit = Some(if units.len() == 1 { units.into_iter().next().unwrap_or("conversations") } else { "mixed" });
            }
        }
        if matches!(u.role.as_str(), "sent" | "drafts") {
            u.count.unread = 0;
        }
    }
    let place = |role: &str| unified.iter().find(|u| u.role == role).and_then(|u| u.provider.clone());
    let (provider_inbox, provider_starred) = (place("inbox"), place("flagged"));
    let now_ms = inbox_core::time::now_ms();
    let needs_you = std::iter::once(inbox_store::projection::INBOXES)
        .chain(boxes.iter().filter(|b| b.role == "inbox").map(|b| b.id.as_str()))
        .map(|inbox| Ok((inbox.to_owned(), crate::list::needs_you(store, inbox, now_ms)?)))
        .collect::<Result<Vec<_>>>()?;
    Ok(DirectoryPage {
        repairing: false,
        network: path_from(meta.told_path.load(std::sync::atomic::Ordering::Relaxed)),
        disk_full: crate::api::DISK_FULL.load(std::sync::atomic::Ordering::Relaxed),
        download_anyway: meta.anyway.load(std::sync::atomic::Ordering::Relaxed),
        leaves_replies: true,
        damaged: crate::api::DAMAGED.load(std::sync::atomic::Ordering::Relaxed),
        repaired: store.last_repair()?,
        failed_sign_in: meta.failed_sign_in.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        revision,
        accounts,
        boxes,
        unified,
        provider_inbox,
        needs_you,
        provider_starred,
        inbox: cat.inbox,
        starred: cat.starred,
    })
}
/// Messages a Reader page holds (a 5,000-message conversation was 313 pages of 16).
const READER_PAGE: usize = 200;
/// The newest messages ReaderTail shows first.
pub(super) const TAIL: usize = 50;
/// The most formatted text and pictures one page brings with it (a third more as they travel, and
/// a frame carries 32 MB): no less than one message may have, so the first always comes.
const PACKED: usize = 16 * 1024 * 1024;

/// The formatted bodies that go with a page, in `want`'s order: `first` (the one the reader opens
/// on) before any other, and the rest while they fit. Several unread mails full of photos made an
/// answer no window would take, and the conversation never opened; one left out here isn't in the
/// list, and is asked for by itself (`RichBody`).
fn pack(want: Vec<String>, first: Option<&str>, mut body: impl FnMut(&str) -> Option<crate::api::HtmlBody>) -> Vec<(String, Option<crate::api::HtmlBody>)> {
    let mut order: Vec<usize> = (0..want.len()).collect();
    order.sort_by_key(|&i| first != Some(want[i].as_str()));
    let mut got: Vec<Option<Option<crate::api::HtmlBody>>> = want.iter().map(|_| None).collect();
    let mut used = 0;
    for i in order {
        let b = body(&want[i]);
        let size = b.as_ref().map_or(0, |b| b.html.len() + b.inline_images.iter().map(|p| p.bytes.len()).sum::<usize>());
        if used > 0 && used + size > PACKED {
            break;
        }
        used += size;
        got[i] = Some(b);
    }
    want.into_iter().zip(got).filter_map(|(id, b)| b.map(|b| (id, b))).collect()
}

pub(super) fn reader(
    store: &Store,
    revision: u64,
    meta: &Meta,
    key: Key,
    after: Option<&str>,
) -> Result<ReaderPage> {
    let (title, total, headers) = store.message_page(&key.account, &key.id, after, READER_PAGE)?;
    let next = if headers.len() == READER_PAGE {
        headers.last().map(|h| h.id.clone())
    } else {
        None
    };
    reader_page(store, revision, meta, key, title, total, headers, next, after.map(str::to_owned))
}
/// The newest `size` messages before `before` (None: the conversation's end), and `earlier`:
/// the cursor for the ones before them (ReaderEarlier), None at the start.
pub(super) fn reader_tail(store: &Store, revision: u64, meta: &Meta, key: Key, before: Option<&str>, size: usize) -> Result<ReaderPage> {
    let (title, total, headers, more) = store.message_page_tail(&key.account, &key.id, before, size)?;
    let earlier = if more { headers.first().map(|h| h.id.clone()) } else { None };
    let mut page = reader_page(store, revision, meta, key, title, total, headers, None, None)?;
    page.earlier = earlier;
    Ok(page)
}
/// One message's header as the reader reads it (its preview cut, its names cleaned), the sender's
/// name exactly as the message gave it, and the impostor guard's verdict on it.
fn guarded(store: &Store, a: &str, mut header: Header, owners: &[String]) -> (Header, String, Option<Impostor>) {
    let from_raw = cleaned(&mut header);
    let impostor = crate::impostor::check(store, a, &header, &from_raw, owners);
    (header, from_raw, impostor)
}
/// A header as the reader reads it; the sender's name as the message gave it.
fn cleaned(header: &mut Header) -> String {
    header.preview = inbox_store::text::preview(&header.preview, 300);
    let from_raw = header.from.name.clone();
    let clean = |p: &mut inbox_store::projection::Person| {
        if let Some(n) = inbox_store::text::clean_name(&p.name, p.address.as_deref()) {
            p.name = n;
        }
    };
    clean(&mut header.from);
    header.to.iter_mut().for_each(clean);
    header.cc.iter_mut().for_each(clean);
    from_raw
}
/// The impostor guard's verdict on a conversation's newest message, read as the reader reads it
/// (its stored text, its cleaned names, its List-Unsubscribe); a store error goes back to the
/// caller, and fails the list as any other read does.
pub(crate) fn newest_impostor(store: &Store, a: &str, c: &str, owners: &[String]) -> inbox_store::Result<Option<Impostor>> {
    Ok(store.newest_message(a, c)?.and_then(|m| impostor_in(store, a, m, owners)))
}
/// How much of a message is here: what broke on a part of it may be read well once the rest has come
/// (`caught::once`).
pub(crate) fn seen(store: &Store, a: &str, id: &str) -> Option<(usize, Option<usize>, bool)> {
    let m = store.message_start(a, id.to_owned()).ok()??;
    Some((m.preview.len(), m.text.map(|t| t.len()), store.words_are_here(a, id).unwrap_or(false)))
}
/// `seen`, of a conversation's newest message.
pub(crate) fn seen_newest(store: &Store, a: &str, c: &str) -> Option<(usize, Option<usize>, bool)> {
    seen(store, a, &store.newest_message(a, c).ok()??.id)
}
/// The guard's verdict on one message.
pub(crate) fn impostor_in(store: &Store, a: &str, m: inbox_store::projection::NewestMessage, owners: &[String]) -> Option<Impostor> {
    // impostor::check reads these and no others: from (its address and its cleaned name), the
    // List-Unsubscribe, the message's ID, and its text (or, with none stored, its preview); the
    // sender's name exactly as the message gave it is from_raw. The rest is default for the type.
    let header = Header {
        automated: None,
        images_allowed: false,
        unsubscribe: m.unsubscribe,
        problem: None,
        arrived_at: None,
        starred: false,
        size_estimate: None,
        unread: false,
        parts: vec![],
        mailboxes: vec![],
        id: m.id,
        date: 0,
        from: m.from,
        to: vec![],
        cc: vec![],
        preview: m.preview,
        quoted: None,
        invite: None,
        attachments: vec![],
        mime: None,
        fetchable: false,
        text: m.text,
        clipped: false,
    };
    guarded(store, a, header, owners).2
}
/// The sign-in a conversation's newest message holds (inbox_core::signin): its link, from its
/// original HTML or its text, and when it says it stops working (date: the message's). None when
/// it holds neither a link, a time nor a code. Of one that asks for a device code, or that can't be read,
/// only that.
pub(crate) fn newest_signin(store: &Store, a: &str, c: &str, subject: &str, preview: &str, date: i64) -> inbox_store::Result<Option<SignInFacts>> {
    let held_back = || Ok(Some(SignInFacts { held_back: true, ..SignInFacts::default() }));
    inbox_core::caught::once(|| ("row", a, c, subject, preview, date, seen_newest(store, a, c)), || signin_facts(store, a, c, subject, preview, date)).unwrap_or_else(held_back)
}
fn signin_facts(store: &Store, a: &str, c: &str, subject: &str, preview: &str, date: i64) -> inbox_store::Result<Option<SignInFacts>> {
    let Some(m) = store.newest_message(a, c)? else { return Ok(None) };
    let text = m.text.as_deref().unwrap_or(&m.preview);
    crate::break_on_purpose("row", text);
    // HTML the reader itself would refuse (over its limit, unreadable) gives no link; the row
    // stands, and the text may still have one.
    let html = store.html_original(a, c, &m.id);
    let is_whole = is_whole(store, a, &m.id, &html)?;
    let html = html.ok().flatten();
    let html = html.as_deref().map(|b| String::from_utf8_lossy(&b[..b.len().min(HTML_MAX)]));
    let in_html = html.as_deref().map(inbox_core::html_to_text);
    if [Some(text), in_html.as_deref()].into_iter().flatten().any(|t| {
        inbox_core::signin::asks_for_device_code(subject, t)
            || m.subject.as_deref().is_some_and(|s| inbox_core::signin::asks_for_device_code(s, t))
    }) {
        return Ok(Some(SignInFacts { device_code: true, ..SignInFacts::default() }));
    }
    let alert = [Some(text), in_html.as_deref()].into_iter().flatten().any(|t| {
        inbox_core::signin::is_security_warning(subject, t)
            || m.subject.as_deref().is_some_and(|s| inbox_core::signin::is_security_warning(s, t))
    });
    let link = if alert { None } else { inbox_core::signin::link(html.as_deref(), text, m.from.address.as_deref()) };
    // Its HTML may say what its text leaves out.
    let life = inbox_core::signin::life(text);
    let told = match (life.stops, in_html.as_deref()) {
        (inbox_core::signin::Stops::Unsaid, Some(html)) => inbox_core::signin::lasts(html),
        _ => life.told,
    };
    // The card's, by stricter rules and from anywhere in it: a preview or a part that was cut can end in the
    // middle of one, and what isn't here yet can hold another or say that it's a device's.
    // Never of one that warns by its subject, as the notification has it: "New sign-in to Harbor".
    let warns = [Some(subject), m.subject.as_deref()].into_iter().flatten().any(inbox_core::signin::is_security_warning_subject);
    let proven = store.authenticated_domain(a, &m.id)?;
    let msg_subject = m.subject.as_deref().filter(|s| !s.trim().is_empty());
    let code = (is_whole && !warns && (m.text.is_some() || html.is_some()))
        .then(|| {
            // Its own subject, or none: fail closed when missing so thread titles never hide "Re:" or vetoes.
            let msg_subject = msg_subject?;
            inbox_core::login_code::popup_code(&inbox_core::login_code::Input {
                subject: msg_subject,
                text: m.text.as_deref().unwrap_or_default(),
                html: html.as_deref(),
                // The guard's verdict is the caller's: it doesn't ask about mail that's flagged.
                impostor: false,
                from_name: Some(&m.from.name),
                from_addr: m.from.address.as_deref(),
                authenticated_domain: proven.as_deref(),
            })
        })
        .flatten();
    let glance_subject = m.subject.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(subject);
    let code_to_copy = if !warns {
        match code.clone() {
            Some(c) => Some(c),
            None => completed_code(store, a, c, &m, glance_subject, preview)?,
        }
    } else {
        None
    };
    let security_alert = alert && code_to_copy.is_none() && code.is_none();
    let expires = (!security_alert).then_some(told).flatten().map(|ms| date + ms);
    let facts = SignInFacts { link, expires, security_alert, code_to_copy, code, ..SignInFacts::default() };
    Ok((facts != SignInFacts::default()).then_some(facts))
}
/// The most of a message's HTML read for its link and its code.
const HTML_MAX: usize = 512 * 1024;
/// Whether a message is read whole: its text and its HTML (as `Store::html_original` gave it). Everything
/// that offers a code asks this.
pub(crate) fn is_whole<T, E>(store: &Store, a: &str, id: &str, html: &std::result::Result<T, E>) -> inbox_store::Result<bool> {
    Ok(html.is_ok() && store.words_are_here(a, id)?)
}
/// The code a row or a notification offers: what its own subject and preview show of one, completed from all
/// of the message (`glance::completed`).
fn completed_code(store: &Store, a: &str, c: &str, m: &inbox_store::projection::NewestMessage, subject: &str, preview: &str) -> inbox_store::Result<Option<String>> {
    if crate::ai::glance::code(subject, preview).is_none() {
        return Ok(None);
    }
    Ok(whole_words(store, a, c, &m.id, m.text.as_deref())?.and_then(|(text, html)| crate::ai::glance::completed(subject, preview, &text, html.as_deref())))
}
/// The code an open message offers.
#[allow(clippy::too_many_arguments)]
fn open_code(
    store: &Store,
    a: &str,
    c: &str,
    id: &str,
    title: &str,
    msg_subject: Option<&str>,
    text: Option<&str>,
    from_name: &str,
    from_addr: Option<&str>,
    authenticated_domain: Option<&str>,
    impostor: bool,
) -> inbox_store::Result<Option<String>> {
    let warns = [Some(title), msg_subject].into_iter().flatten().any(inbox_core::signin::is_security_warning_subject);
    if impostor || warns {
        return Ok(None);
    }
    let Some((whole_text, html)) = whole_words(store, a, c, id, text)? else {
        return Ok(None);
    };
    let in_html = html.as_deref().map(inbox_core::html_to_text);
    if [Some(whole_text.as_str()), in_html.as_deref()].into_iter().flatten().any(|t| {
        inbox_core::signin::asks_for_device_code(title, t)
            || msg_subject.is_some_and(|s| inbox_core::signin::asks_for_device_code(s, t))
    }) {
        return Ok(None);
    }
    if let Some(msg_subject) = msg_subject.filter(|s| !s.trim().is_empty())
        && let Some(code) = inbox_core::login_code::popup_code(&inbox_core::login_code::Input {
            subject: msg_subject,
            text: text.unwrap_or_default(),
            html: html.as_deref(),
            impostor: false,
            from_name: Some(from_name),
            from_addr,
            authenticated_domain,
        })
    {
        return Ok(Some(code));
    }
    let glance_subject = msg_subject.filter(|s| !s.trim().is_empty()).unwrap_or(title);
    Ok(crate::ai::glance::code_to_copy(glance_subject, &whole_text, html.as_deref()))
}
/// A message's text and HTML, and only once it is whole: its start can end inside a number, and what isn't
/// here yet can hold another, or say that it's a device's.
fn whole_words(store: &Store, a: &str, c: &str, id: &str, text: Option<&str>) -> inbox_store::Result<Option<(String, Option<String>)>> {
    let html = store.html_original(a, c, id);
    if !is_whole(store, a, id, &html)? {
        return Ok(None);
    }
    let html = html.ok().flatten().map(|h| String::from_utf8_lossy(&h).into_owned());
    let text = text.unwrap_or_default();
    // A plain part can be there and empty.
    let of_html = html.as_deref().filter(|_| text.trim().is_empty()).map(inbox_core::html_to_text);
    let text = of_html.unwrap_or_else(|| text.to_owned());
    Ok((text.len() <= crate::ai::glance::TEXT_MAX).then_some((text, html)))
}
#[allow(clippy::too_many_arguments)]
fn reader_page(
    store: &Store,
    revision: u64,
    meta: &Meta,
    key: Key,
    title: String,
    total: usize,
    headers: Vec<inbox_store::projection::Header>,
    next: Option<String>,
    start: Option<String>,
) -> Result<ReaderPage> {
    let mut owners = store
        .identities(&key.account)?
        .into_iter()
        .map(|i| i.address)
        .collect::<Vec<_>>();
    owners.extend(store.own_address(&key.account)?);
    let messages = headers
        .into_iter()
        .map(|header| {
            let k = (key.clone(), header.id.clone());
            let content = if header.text.is_some() || header.mime.is_none() {
                ContentState::Loaded
            } else if !header.fetchable {
                ContentState::Failed(Fault::Invalid)
            } else {
                meta.body
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&k)
                    .cloned()
                    .unwrap_or(ContentState::NotLoaded)
            };
            let text = if header.text.is_some() {
                TextState::Here
            } else if header.mime.is_none() {
                TextState::NoText
            } else {
                // Gmail's metadata-only placeholder stands for the whole message.
                TextState::NotFetched { parts_known: header.mime.as_deref() != Some("message/rfc822") }
            };
            let text_cut = store.text_cut(&key.account, &header.id).ok().flatten().map(|(part, shown_bytes, total_bytes)| TextCut { part, shown_bytes, total_bytes });
            let authenticated_domain = store.authenticated_domain(&key.account, &header.id).ok().flatten();
            let markup = store.markup(&key.account, &header.id).unwrap_or_default().into_iter().map(|f| crate::api::Markup {
                sender_match: f.domain.as_ref().and_then(|d| authenticated_domain.as_ref().map(|a| a == d)),
                kind: f.kind,
                name: f.name,
                target: f.target,
                domain: f.domain,
            }).collect();
            let mut header = header;
            let from_raw = cleaned(&mut header);
            let headers = store.message_headers(&key.account, &header.id)?;
            let from_me = !inbox_store::text::relayed(&from_raw)
                && header
                    .from
                    .address
                    .as_deref()
                    .is_some_and(|a| owners.iter().any(|b| a.eq_ignore_ascii_case(b)));
            // The title or message subject can say it alone ("482913 is your Harbor login code"),
            // or the HTML where the plain part is empty, or an ordinary sign-in sentence without "code".
            let said = header.text.as_deref();
            let msg_subject = headers.subject.as_deref();
            let speaks = !headers.unsent
                && !from_me
                && (crate::list::says_code(&title)
                    || msg_subject.is_some_and(crate::list::says_code)
                    || said.is_some_and(|t| crate::list::says_code(t) || t.trim().is_empty())
                    || inbox_core::signin::intent(&title, said.unwrap_or_default())
                    || msg_subject.is_some_and(|s| inbox_core::signin::intent(s, said.unwrap_or_default()))
                    || inbox_core::login_code::may_hold(&title, said.unwrap_or_default())
                    || msg_subject.is_some_and(|s| inbox_core::login_code::may_hold(s, said.unwrap_or_default())));
            // One that can't be read is shown as it is, and nothing is said of it.
            let (impostor, code_to_copy) = inbox_core::caught::once(|| ("open", &key.account, &header.id, said), || {
                crate::break_on_purpose("open", said.unwrap_or_default());
                let impostor = crate::impostor::check(store, &key.account, &header, &from_raw, &owners);
                let code = if speaks {
                    open_code(
                        store,
                        &key.account,
                        &key.id,
                        &header.id,
                        &title,
                        msg_subject,
                        said,
                        &header.from.name,
                        header.from.address.as_deref(),
                        authenticated_domain.as_deref(),
                        impostor.is_some(),
                    )?
                } else {
                    None
                };
                Ok::<_, inbox_store::Error>((impostor, code))
            }).unwrap_or(Ok((None, None)))?;
            Ok(ReaderMessage {
                code_to_copy,
                headers,
                text,
                from_me,
                header,
                content,
                from_raw,
                text_cut,
                markup,
                authenticated_domain,
                impostor,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let states = meta.body.read().unwrap_or_else(|e| e.into_inner());
    let mut failures = states.iter().filter_map(|((k, _), s)| match s {
        ContentState::Failed(f) if k == &key => Some(*f),
        _ => None,
    });
    let failure = failures.next();
    let failed = usize::from(failure.is_some()) + failures.count();
    // Aplos: the conversation's triage (summary, reader actions, quick replies).
    let mut triage = store.thread_triage(&key.account, &key.id)?;
    if let Some(t) = &mut triage {
        crate::impostor::pay_in_mail(store, &key.account, &key.id, &mut t.reader_actions);
        crate::impostor::pay_on_row(store, &key.account, &key.id, &mut t.row.row_actions);
        let now = LocalClock::now().now_ms;
        crate::impostor::rsvp_on_row(store, &key.account, &key.id, &mut t.reader_actions, now, true);
        crate::impostor::rsvp_on_row(store, &key.account, &key.id, &mut t.row.row_actions, now, false);
    }
    Ok(ReaderPage {
        failed,
        failure,
        ready: store.reader_ready(&key.account, &key.id)?,
        start,
        earlier: None,
        focus: None,
        key,
        title,
        revision,
        total,
        messages,
        next,
        triage,
    })
}

/// How many of the inbox's senders Cleanup lists at most.
const SENDER_GROUPS: usize = 200;
/// The most newsletters counted.
const NEWSLETTERS: usize = 400;

/// What's new in the arrivals feed after `after`. The worker answers it, not this pool: between
/// new mail's storing and the rules' and the screener's look at it nothing else is answered there,
/// so no notification, hook or count ever has mail they take out of the inbox.
pub(super) fn new_mail(st: &Store, after: i64, limit: usize) -> Result<ArrivalPage> {
    let limit = limit.clamp(1, 500);
    let now_ms = inbox_api::LocalClock::now().now_ms;
    let mut cursor = after;
    let mut own: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut items = vec![];
    let last = loop {
        let remaining = limit - items.len();
        let (rows, newest) = st.arrivals(cursor, remaining)?;
        let complete = rows.len() < remaining || rows.last().is_none_or(|row| row.seq >= newest);
        if let Some(row) = rows.last() {
            cursor = row.seq;
        }
        for v in rows {
            if !own.contains_key(&v.account) {
                own.insert(v.account.clone(), st.own_addresses(&v.account)?);
            }
            let mine = v.endpoint.as_deref().is_some_and(|e| own[&v.account].iter().any(|o| o.eq_ignore_ascii_case(e)));
            if mine {
                continue;
            }
            let preview = inbox_store::text::preview(&v.preview, 200);
            // Asked as the row asks it: of mail that just came and could hold one, and with the guard.
            let (held_back, code_to_copy, code_verified, security_alert, body_incomplete) = if crate::list::may_hold_a_code(&v.subject, &v.preview, v.date_ms, now_ms) {
                let read = || {
                    crate::break_on_purpose("notice", &v.preview);
                    let Some(m) = st.message_start(&v.account, v.entry.clone())? else {
                        return Ok((false, None, false, inbox_core::signin::is_security_warning(&v.subject, &v.preview), false));
                    };
                    let text = m.text.as_deref().unwrap_or(&m.preview);
                    let html_res = st.html_original(&v.account, &v.conversation, &m.id);
                    let whole = is_whole(st, &v.account, &m.id, &html_res)?;
                    let html = html_res.ok().flatten();
                    let html_str = html.as_deref().map(|b| String::from_utf8_lossy(&b[..b.len().min(HTML_MAX)]));
                    let in_html = html_str.as_deref().map(inbox_core::html_to_text);
                    let device = [Some(text), in_html.as_deref()].into_iter().flatten().any(|t| {
                        inbox_core::signin::asks_for_device_code(&v.subject, t)
                            || m.subject.as_deref().is_some_and(|s| inbox_core::signin::asks_for_device_code(s, t))
                    });
                    let alert = [Some(text), in_html.as_deref()].into_iter().flatten().any(|t| {
                        inbox_core::signin::is_security_warning(&v.subject, t)
                            || m.subject.as_deref().is_some_and(|s| inbox_core::signin::is_security_warning(s, t))
                    });
                    let warns = [Some(v.subject.as_str()), m.subject.as_deref()].into_iter().flatten().any(inbox_core::signin::is_security_warning_subject);
                    let glance_subject = m.subject.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(&v.subject);
                    let mut code = if whole
                        && !warns
                        && !device
                        && (m.text.is_some() || html_str.is_some())
                        && let Some(msg_subject) = m.subject.as_deref().filter(|s| !s.trim().is_empty())
                    {
                        let proven = st.authenticated_domain(&v.account, &m.id)?;
                        inbox_core::login_code::popup_code(&inbox_core::login_code::Input {
                            subject: msg_subject,
                            text: m.text.as_deref().unwrap_or_default(),
                            html: html_str.as_deref(),
                            impostor: false,
                            from_name: Some(&m.from.name),
                            from_addr: m.from.address.as_deref(),
                            authenticated_domain: proven.as_deref(),
                        })
                    } else {
                        None
                    };
                    let mut code_verified = code.is_some();
                    if code.is_none() && !warns && !device {
                        code = completed_code(st, &v.account, &v.conversation, &m, glance_subject, &preview)?;
                    }
                    let held_back = crate::list::guard_holds(st, &v.account, m, &v.subject, v.date_ms, now_ms, &own[&v.account]);
                    if held_back {
                        code = None;
                        code_verified = false;
                    }
                    Ok::<_, inbox_store::Error>((held_back, code, code_verified, alert, false))
                };
                // One that couldn't be read has no code, and no link either: not all of it was seen.
                inbox_core::caught::once(|| ("notice", &v.account, &v.entry, &v.preview, seen(st, &v.account, &v.entry)), read).unwrap_or(Ok((true, None, false, false, true)))?
            } else {
                (false, None, false, false, false)
            };
            items.push(Arrival {
                code_to_copy,
                code_verified,
                held_back,
                security_alert,
                body_incomplete,
                seq: v.seq,
                from: inbox_store::text::best_name(&v.author, v.endpoint.as_deref()),
                address: v.endpoint,
                key: Key::new(v.account, v.conversation),
                message: v.entry,
                subject: v.subject,
                preview,
                arrived_ms: v.at_ms,
                date_ms: v.date_ms,
                watched: v.watched,
            });
        }
        if complete || items.len() == limit {
            break newest;
        }
    };
    Ok(ArrivalPage { items, last })
}

/// Whether an IMAP folder's saved checkpoint records real sync progress (a numeric UIDVALIDITY
/// cursor or a `"partial:..."` window) rather than leftover error text written by older builds.
fn imap_folder_was_synced(checkpoint: Option<&str>) -> bool {
    checkpoint.is_some_and(|c| {
        c.starts_with("partial:") || c.as_bytes().first().is_some_and(u8::is_ascii_digit)
    })
}

#[cfg(test)]
mod pack_tests {
    use super::*;

    #[test]
    fn refused_folder_backfill_ignores_old_error_checkpoints_and_handles_microsoft_imap() {
        use inbox_source as s;
        use inbox_store::ImapAccount;
        use inbox_store::projection::BoxBackfill as F;

        assert!(imap_folder_was_synced(Some("1:4:10")));
        assert!(imap_folder_was_synced(Some("partial:1:4:0")));
        assert!(!imap_folder_was_synced(Some("folderRefused at IMAP EXAMINE Shared")));
        assert!(!imap_folder_was_synced(Some("")));
        assert!(!imap_folder_was_synced(None));

        let dir = std::env::temp_dir().join(format!(
            "aplos-read-refused-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::create(&dir, None, true).unwrap();
        store.init_credentials().unwrap();
        store.init_google().unwrap();
        store.init_outbox().unwrap();
        store.init_submissions().unwrap();
        store.init_attachments().unwrap();
        store.init_search().unwrap();
        store.init_local_journal().unwrap();
        store.enable_projection(0).unwrap();

        let mk_discovery = |acct: &str, extra_name: &str, extra_id: &str| s::Discovery {
            account: acct.into(),
            name: acct.into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: acct.into(), endpoint: Some(format!("{acct}@example.test")) },
            mark_hue: 0.0,
            filing: s::Filing::Folders,
            collections: vec![
                s::Collection { key: format!("{acct}:box:inbox"), name: "INBOX".into(), role: s::Role::Inbox },
                s::Collection { key: extra_id.into(), name: extra_name.into(), role: s::Role::Custom },
            ],
            capabilities: vec![],
            stream: String::new(),
            label_colors: vec![],
        };
        let mk_acct = |name: &str, oauth: Option<String>| ImapAccount {
            name: name.into(),
            display: name.into(),
            host: "127.0.0.1".into(),
            port: 993,
            tls: "tls".into(),
            user: format!("{name}@example.test"),
            ca: None,
            credential: format!("cred-{name}"),
            file: true,
            caps: String::new(),
            oauth,
            writes: false,
            imap_public: false,
            smtp_public: false,
        };

        // 1. Plain IMAP account with an old-version error string saved in checkpoints.checkpoint
        //    (never really synced) plus a previously synced folder.
        let shared = "imap1:box:shared";
        let receipts = "imap1:box:receipts";
        let mut disc = mk_discovery("imap1", "Shared", shared);
        disc.collections.push(s::Collection { key: receipts.into(), name: "Receipts".into(), role: s::Role::Custom });
        store.add_imap(&mk_acct("imap1", None), &disc).unwrap();
        store.ingest("imap1", shared, s::ChangePage { changes: vec![], end: s::PageEnd::Complete("folderRefused at IMAP EXAMINE Shared".into()) }).unwrap();
        store.ingest("imap1", receipts, s::ChangePage { changes: vec![], end: s::PageEnd::Complete("1:4:10".into()) }).unwrap();

        // 2. Microsoft-over-IMAP account (info.kind rewritten to "microsoft") with a previously
        //    synced folder that later fails.
        let ms_work = "ms1:box:work";
        store.add_imap(
            &mk_acct("ms1", Some(r#"{"app":"12345678","tenant":"common"}"#.into())),
            &mk_discovery("ms1", "Work", ms_work),
        ).unwrap();
        store.ingest("ms1", ms_work, s::ChangePage { changes: vec![], end: s::PageEnd::Complete("1:9:20".into()) }).unwrap();

        let meta = Meta::default();
        let poll = std::time::Duration::from_secs(60);
        for _ in 0..2 {
            meta.folder_asked("imap1", shared, true, poll);
            meta.folder_asked("imap1", receipts, true, poll);
            meta.folder_asked("ms1", ms_work, true, poll);
        }

        let page = directory(&store, 1, &meta).unwrap();
        let find = |id: &str| page.boxes.iter().find(|b| b.id == id).expect("box exists");
        assert!(find(shared).refused);
        assert_eq!(find(shared).backfill, F::Unknown, "old error checkpoint text must not count as previously synced");
        assert!(find(receipts).refused);
        assert_eq!(find(receipts).backfill, F::Pending, "real numeric checkpoint must count as previously synced");
        assert_eq!(page.accounts.iter().find(|a| a.info.id == "ms1").unwrap().info.kind, "microsoft");
        assert!(find(ms_work).refused);
        assert_eq!(find(ms_work).backfill, F::Pending, "previously synced Microsoft-over-IMAP folder must count as stopped");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_page_brings_the_pictures_that_fit_and_the_one_it_opens_on_always() {
        const MB: usize = 1024 * 1024;
        let mail = |mb: usize| Some(crate::api::HtmlBody { html: "<p>Hi</p>".into(), inline_images: vec![crate::api::InlineImage { content_id: "a".into(), mime: "image/jpeg".into(), bytes: vec![0; mb * MB] }], legacy_metadata: false });
        let ids = |v: Vec<(String, Option<crate::api::HtmlBody>)>| v.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        let want = |n: usize| (0..n).map(|i| format!("m{i}")).collect::<Vec<_>>();
        // Six unread mails of 5 MB: the newest, then as many as fit, in the page's order.
        assert_eq!(ids(pack(want(6), Some("m5"), |_| mail(5))), ["m0", "m1", "m5"]);
        // One as large as a message may be still comes, and nothing with it.
        assert_eq!(ids(pack(want(2), Some("m1"), |m| mail(if m == "m1" { 16 } else { 1 }))), ["m1"]);
        // Ordinary mail all comes, with those whose text isn't here told so.
        let all = pack(want(3), None, |m| if m == "m1" { None } else { mail(0) });
        assert_eq!(all.iter().map(|(_, b)| b.is_some()).collect::<Vec<_>>(), [true, false, true]);
    }
}
