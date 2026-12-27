//! Embedded on-device backend. The handle neither opens files nor waits for the worker.
mod ahead;
pub mod ai;
pub mod announced;
mod api;
pub mod hooks;
mod knowing;
mod known;
mod list;
mod log;
pub mod mesh;
pub use log::{LogLine, mirror_to_stderr, mirrored, recent_log};
mod read;
mod worker;
/// This computer's own OpenCode, when it runs and is itself: where it listens, and its password.
pub async fn opencode_here() -> Option<(String, zeroize::Zeroizing<String>)> {
    worker::opencode::live().await
}
mod impostor;
mod shown;

use inbox_store::break_on_purpose;
pub use api::*;
pub use worker::same_server;
/// The test-only environment readers (inbox-source), for the app.
pub use inbox_source::{lab_var, lab_var_os};
pub use inbox_store::image_cache;
pub use inbox_store::private_folder;
pub use source_gmail::oauth::client_callback;
/// What an address is, from the app's own table and nothing looked up: the first run's try-out.
#[cfg(feature = "lab")]
pub use source_gmail::discover::offline as known_provider;
#[cfg(target_os = "linux")]
pub use source_imap::secrets::{enable_file_credentials, has_secret_service};
/// One secret of this program's, wherever this system keeps them (inbox-server's push key).
pub use source_imap::secrets::{SecretStore, open_in as open_secret};
/// Whether this build has the test mode (the `lab` feature): test profiles, loopback servers,
/// file credentials and the INBOX_TEST_* switches. The release is built without it.
pub const LAB: bool = cfg!(feature = "lab");
/// Round 11: what this process may do with the credential store, and the calls it made.
pub use source_imap::secrets::{Policy as CredentialPolicy, calls as credential_calls, list_items as keychain_items, TAG_PREFIX as KEYCHAIN_TAG_PREFIX, policy as credential_policy, reason as credential_reason, set_policy as set_credential_policy, signed_release_helper, without_prompts};
#[cfg(all(target_os = "macos", not(debug_assertions), not(feature = "lab")))]
pub use source_imap::secrets::{MailItemAccess, signed_transition_helper, transition_mail_item};
/// Remove one item of this app's service (round 11: keychain-orphans --remove), governed and
/// counted as every credential-store call.
pub fn remove_keychain_item(account: &str) -> Result<(), &'static str> {
    source_imap::secrets::without_prompts(|| source_imap::secrets::open(std::path::Path::new("/"), account, "", false, false).and_then(|v| v.remove())).map_err(|e| source_imap::secrets::reason(&*e))
}
use std::{
    collections::BTreeSet,
    sync::{Arc, mpsc},
    thread,
};
use tokio::sync::{broadcast, mpsc as tm, watch};
pub type OutgoingSubscription = broadcast::Receiver<OutgoingChange>;
pub type SendCheckSubscription = broadcast::Receiver<CheckProgress>;
pub type TransferSubscription = broadcast::Receiver<TransferProgress>;
pub type SignInSubscription = broadcast::Receiver<SignInProgress>;
pub type DraftSubscription = broadcast::Receiver<DraftChange>;
pub type RepairSubscription = broadcast::Receiver<RepairProgress>;
pub use tokio::sync::broadcast::error::TryRecvError as SubscriptionError;
pub const NOTICE_CAPACITY: usize = 128;
pub struct Engine {
    tx: tm::Sender<(u64, Command, Asker, Option<RequestKey>)>,
    reads_ui: mpsc::SyncSender<read::Request>,
    reads_bg: mpsc::SyncSender<read::Request>,
    read_flags: Arc<read::ReadFlags>,
    rx: mpsc::Receiver<Event>,
    notices: broadcast::Receiver<Notice>,
    checks: broadcast::Sender<CheckProgress>,
    outgoing: broadcast::Sender<OutgoingChange>,
    transfers: broadcast::Sender<TransferProgress>,
    sign_in: broadcast::Sender<SignInProgress>,
    drafts: broadcast::Sender<DraftChange>,
    repairs: broadcast::Sender<RepairProgress>,
    /// The repair under way (round 11): a subscriber that comes after it began still hears it.
    repair_now: Arc<std::sync::Mutex<Option<RepairProgress>>>,
    stop: watch::Sender<bool>,
    join: Option<thread::JoinHandle<()>>,
    pending: BTreeSet<u64>,
    serial: u64,
    wake_pending: Arc<std::sync::atomic::AtomicBool>,
    mesh: mesh::MeshHandle,
    ending: bool,
    stopped: bool,
}
impl Engine {
    /// Returns immediately; Ready or StartupFailed reports profile opening and exclusive ownership.
    pub fn start(options: Options, wake: impl Fn() + Send + Sync + 'static) -> Result<Self, Fault> {
        let (tx, commands) = tm::channel(MAX_REQUESTS);
        let (ev, rx) = mpsc::channel();
        let (reads_ui, read_ui_rx) = mpsc::sync_channel(MAX_REQUESTS);
        let (reads_bg, read_bg_rx) = mpsc::sync_channel(MAX_REQUESTS);
        let read_pipe = ((reads_ui.clone(), read_ui_rx), (reads_bg.clone(), read_bg_rx));
        let (notes, notices) = broadcast::channel(NOTICE_CAPACITY);
        let (checks, _) = broadcast::channel(NOTICE_CAPACITY);
        let ck = checks.clone();
        let (outgoing, _) = broadcast::channel(NOTICE_CAPACITY);
        let out_tx = outgoing.clone();
        let (transfers, _) = broadcast::channel(NOTICE_CAPACITY * 4);
        let tr_tx = transfers.clone();
        let (sign_in, _) = broadcast::channel(NOTICE_CAPACITY);
        let si_tx = sign_in.clone();
        let (drafts, _) = broadcast::channel(NOTICE_CAPACITY * 4);
        let dr_tx = drafts.clone();
        let (repairs, _) = broadcast::channel(16);
        let repair_now = Arc::new(std::sync::Mutex::new(None));
        let rp_tx = RepairSignal { tx: repairs.clone(), now: repair_now.clone() };
        let (stop, closing) = watch::channel(false);
        let wake_pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // With no peers nothing asks, and the worker listens to nobody.
        let (asking, asks) = tm::channel(mesh::ASKS);
        let told = Arc::new(mesh::Told::default());
        let read_flags = Arc::new(read::ReadFlags::default());
        let worker_flags = read_flags.clone();
        let handle = mesh::MeshHandle::new(options.peers.is_some().then_some(asking), told.clone());
        let edge = wake_pending.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if !edge.swap(true, std::sync::atomic::Ordering::AcqRel) {
                wake();
            }
        });
        let join = thread::Builder::new()
            .name("inbox-owner".into())
            // Reads what strangers wrote (a message's HTML, its JSON): more room than the usual 2 MB.
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                if let Err(f) = worker::run(
                    options,
                    commands,
                    closing,
                    ev.clone(),
                    notes,
                    wake.clone(),
                    read_pipe,
                    out_tx,
                    ck,
                    tr_tx,
                    si_tx,
                    dr_tx,
                    rp_tx,
                    asks,
                    told,
                    worker_flags,
                )
                    && ev.send(Event::StartupFailed(f)).is_ok() {
                        wake();
                    }
                if ev.send(Event::Stopped).is_ok() {
                    wake();
                }
            })
            .map_err(|_| Fault::Closed)?;
        Ok(Self {
            tx,
            reads_ui,
            reads_bg,
            read_flags,
            rx,
            notices,
            outgoing,
            checks,
            transfers,
            sign_in,
            drafts,
            repairs,
            repair_now,
            stop,
            join: Some(join),
            pending: BTreeSet::new(),
            serial: 0,
            wake_pending,
            mesh: handle,
            ending: false,
            stopped: false,
        })
    }
    /// Subscribe before RunSendCheck and match progress by request ID.
    pub fn subscribe_send_checks(&self) -> SendCheckSubscription {
        self.checks.subscribe()
    }
    /// Subscribe before Attachment / SaveAttachment and match progress by request ID.
    pub fn subscribe_transfers(&self) -> TransferSubscription {
        self.transfers.subscribe()
    }
    /// Subscribe before Add / AuthorizeGoogleModify (Google) and match by request ID: Finishing
    /// once the browser has come back and the code is being exchanged.
    pub fn subscribe_sign_in(&self) -> SignInSubscription {
        self.sign_in.subscribe()
    }
    /// Repairs of the mail store: Repairing, then Repaired or Refused. Subscribe right after
    /// start; a repair finished before that shows as DirectoryPage.repaired (or StartupFailed
    /// with start_failure).
    pub fn subscribe_repair(&self) -> RepairSubscription {
        let rx = self.repairs.subscribe();
        // Round 11: a repair that began before this subscription (a start that met damage
        // reports it at once, often before the app subscribes) is said again, so the new
        // subscriber sees it (the first list waited 5.1 s with no "Repairing" shown).
        let now = self.repair_now.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(p) = now {
            let _resent = self.repairs.send(p);
        }
        rx
    }
    /// Drafts saved to the account: each change of a draft's DraftServer, by draft ID.
    pub fn subscribe_drafts(&self) -> DraftSubscription {
        self.drafts.subscribe()
    }
    /// Subscribe before ListOutgoing. On lag re-list; no polling or extra writer.
    pub fn subscribe_outgoing(&self) -> OutgoingSubscription {
        self.outgoing.subscribe()
    }
    pub fn submit(&mut self, c: Command) -> Result<u64, Fault> {
        self.submit_from(c, Asker::ThisComputer)
    }
    /// submit, saying who asks.
    pub fn submit_from(&mut self, c: Command, asker: Asker) -> Result<u64, Fault> {
        self.submit_keyed(c, asker, None)
    }
    /// submit_from, with the client's key for it: asked again with the same one, it is answered and
    /// not done again. A read needs none.
    pub fn submit_keyed(&mut self, c: Command, asker: Asker, key: Option<RequestKey>) -> Result<u64, Fault> {
        if self.ending || *self.stop.borrow() {
            return Err(Fault::Closed);
        }
        if self.pending.len() >= MAX_REQUESTS {
            return Err(Fault::Full);
        }
        self.serial += 1;
        let id = self.serial;
        let ui_read = c.is_ui_read();
        let bg_read = !ui_read
            && (c.is_read()
                || (matches!(c, Command::FollowUps(_))
                    && !self.read_flags.has_followups.load(std::sync::atomic::Ordering::Acquire))
                || (matches!(c, Command::NewMail { for_notification: true, .. })
                    && !self.read_flags.has_arrival_gates.load(std::sync::atomic::Ordering::Acquire)));
        if ui_read {
            self.reads_ui.try_send(Some((id, c))).map_err(|e| match e {
                mpsc::TrySendError::Full(_) => Fault::Full,
                _ => Fault::Closed,
            })?;
        } else if bg_read {
            self.reads_bg.try_send(Some((id, c))).map_err(|e| match e {
                mpsc::TrySendError::Full(_) => Fault::Full,
                _ => Fault::Closed,
            })?;
        } else {
            self.tx.try_send((id, c, asker, key)).map_err(|e| match e {
                tm::error::TrySendError::Full(_) => Fault::Full,
                _ => Fault::Closed,
            })?;
        }
        self.pending.insert(id);
        Ok(id)
    }
    /// Nonblocking. Results have priority and cannot be lost to notification overflow.
    pub fn try_event(&mut self) -> Option<Event> {
        // Rearm before inspecting the queues: a racing publish is either drained or wakes us.
        self.wake_pending
            .store(false, std::sync::atomic::Ordering::Release);
        if !self.ending {
            match self.rx.try_recv() {
                Ok(Event::Stopped) | Err(mpsc::TryRecvError::Disconnected) => self.ending = true,
                Ok(e) => {
                    if let Event::Reply { id, .. } = &e {
                        self.pending.remove(id);
                    }
                    return Some(e);
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.ending {
            if let Some(id) = self.pending.pop_first() {
                return Some(Event::Reply {
                    id,
                    result: Err(Fault::Closed),
                });
            }
            if !self.stopped {
                self.stopped = true;
                return Some(Event::Stopped);
            }
            return None;
        }
        match self.notices.try_recv() {
            Ok(n) => Some(Event::Notice(n)),
            Err(broadcast::error::TryRecvError::Lagged(n)) => {
                let missed = n + self.notices.len() as u64;
                self.notices = self.notices.resubscribe();
                Some(Event::RefreshRequired { missed })
            }
            _ => None,
        }
    }
    /// What the server's mesh routes ask; answers Invalid in an engine with no peers.
    pub fn mesh(&self) -> mesh::MeshHandle {
        self.mesh.clone()
    }
    /// Signal only. Stopped means all network tasks finished/canceled and the profile lock was released.
    pub fn shutdown(&self) {
        self.stop.send_replace(true);
    }
    /// For a host's quit path (AppKit's applicationWillTerminate, a window-close handler that
    /// ends the process): signal shutdown and wait up to `limit` for the owner to stop network
    /// work, checkpoint the database and release the profile. True when it stopped in time.
    /// Replies still queued are dropped. Blocks the calling thread, so call it only when the
    /// process is about to exit.
    pub fn stop_within(&mut self, limit: std::time::Duration) -> bool {
        self.shutdown();
        let end = std::time::Instant::now() + limit;
        while !(self.stopped || self.ending) {
            match self.rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
                Ok(Event::Stopped) | Err(mpsc::RecvTimeoutError::Disconnected) => self.ending = true,
                Ok(_) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => return false,
            }
        }
        // (After a fault it says so before its last jobs have ended: within the limit too.)
        while self.join.as_ref().is_some_and(|t| !t.is_finished()) && std::time::Instant::now() < end {
            thread::sleep(std::time::Duration::from_millis(2));
        }
        self.join.as_ref().is_none_or(|t| t.is_finished())
    }
    /// Blocking join for CLI hosts, never for a Rune callback.
    pub fn join(mut self) {
        self.shutdown();
        if let Some(t) = self.join.take() {
            let _result = t.join();
        }
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}
/// Held by a thread that the engine can't do without: when a fault ends it, the host is told that the engine
/// has stopped. Nothing else would say so: the other threads live on, and requests would wait for ever.
pub(crate) struct SaysItsEnd {
    pub(crate) ev: mpsc::Sender<Event>,
    pub(crate) wake: Arc<dyn Fn() + Send + Sync>,
}
impl Drop for SaysItsEnd {
    fn drop(&mut self) {
        if thread::panicking() && self.ev.send(Event::Stopped).is_ok() {
            (self.wake)();
        }
    }
}
/// A test build's engine ends by a fault half a second after it is ready, as often as the file that
/// INBOX_TEST_ENGINE_ENDS names says ("2"), or takes the whole program with it ("2 abort").
pub(crate) fn ends_for_a_test() {
    let Some(file) = inbox_source::lab_var_os!("INBOX_TEST_ENGINE_ENDS") else { return };
    let said = std::fs::read_to_string(&file).unwrap_or_default();
    let mut words = said.split_whitespace();
    let Some(left) = words.next().and_then(|n| n.parse::<u32>().ok()).filter(|n| *n > 0) else { return };
    let whole = words.next();
    let _written = std::fs::write(&file, format!("{} {}", left - 1, whole.unwrap_or("")));
    thread::sleep(std::time::Duration::from_millis(500));
    if whole.is_some() {
        std::process::abort();
    }
    panic!("the engine ends, as a test asked");
}
#[cfg(test)]
mod end_tests {
    use super::*;

    /// A thread that ends as it should says nothing here; one that a fault ends is heard.
    #[test]
    fn a_thread_that_a_fault_ends_is_heard() {
        for fails in [false, true] {
            let (ev, heard) = mpsc::channel();
            let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let wakes = woken.clone();
            let thread = thread::spawn(move || {
                let _said = SaysItsEnd { ev, wake: Arc::new(move || drop(wakes.fetch_add(1, std::sync::atomic::Ordering::SeqCst))) };
                assert!(!fails, "as the test asks");
            });
            assert_eq!(thread.join().is_err(), fails);
            assert_eq!(matches!(heard.try_recv(), Ok(Event::Stopped)), fails);
            assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), usize::from(fails));
        }
    }
}
/// Where repair progress goes (round 11): the broadcast, and the repair under way kept for a
/// subscriber that comes later (cleared when it ends; a finished repair is in
/// DirectoryPage.repaired).
#[derive(Clone)]
pub(crate) struct RepairSignal {
    tx: broadcast::Sender<RepairProgress>,
    now: Arc<std::sync::Mutex<Option<RepairProgress>>>,
}
impl RepairSignal {
    pub(crate) fn send(&self, p: RepairProgress) -> Result<usize, broadcast::error::SendError<RepairProgress>> {
        *self.now.lock().unwrap_or_else(|e| e.into_inner()) = matches!(p, RepairProgress::Repairing).then(|| p.clone());
        self.tx.send(p)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod adaptive_tests {
    use super::*;
    use inbox_source as s;
    use inbox_store::Store;

    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            // Counted: a Mac's clock can give two threads the same number.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "inbox-engine-adaptive-{name}-{}-{stamp}-{n}",
                std::process::id()
            )))
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn seed_writable_google_account(dir: &Path) -> Store {
        let mut st = Store::create(dir, None, true).expect("create");
        st.init_credentials().expect("creds");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");

        let d = s::Discovery {
            account: "acct1".into(),
            name: "Work".into(),
            source_kind: "google".into(),
            identity: s::Actor {
                name: "Test Owner".into(),
                endpoint: Some("owner@example.test".into()),
            },
            mark_hue: 0.4,
            filing: s::Filing::Labels,
            capabilities: vec![
                (s::Feature::Archive, s::Support::Native),
                (s::Feature::Trash, s::Support::Native),
                (s::Feature::Read, s::Support::Native),
                (s::Feature::Star, s::Support::Native),
            ],
            stream: "main".into(),
            collections: vec![
                s::Collection {
                    key: "acct1:g:l:INBOX".into(),
                    name: "Inbox".into(),
                    role: s::Role::Inbox,
                },
                s::Collection {
                    key: "acct1:g:l:ALL".into(),
                    name: "All Mail".into(),
                    role: s::Role::All,
                },
                s::Collection {
                    key: "acct1:g:l:TRASH".into(),
                    name: "Trash".into(),
                    role: s::Role::Trash,
                },
                s::Collection {
                    key: "acct1:g:l:SENT".into(),
                    name: "Sent".into(),
                    role: s::Role::Sent,
                },
                s::Collection {
                    key: "acct1:g:l:CATEGORY_UPDATES".into(),
                    name: "Updates".into(),
                    role: s::Role::Category,
                },
            ],
            label_colors: vec![],
        };
        let acct = inbox_store::GoogleAccount {
            modify: true,
            writes_enabled: true,
            id: "acct1".into(),
            name: "Work".into(),
            email: "owner@example.test".into(),
            config: "".into(),
            base: None,
            credential: "cred-test".into(),
            needs_auth: false,
            sign_in_reason: None,
            not_before: 0,
        };
        let aliases = vec![s::SendAs {
            address: "owner@example.test".into(),
            name: "Test Owner".into(),
            default: true,
            verified: true,
            signature_html: String::new(),
            signature: String::new(),
        }];
        let now = LocalClock::now().now_ms;
        st.save_google(&acct, &d, None, &aliases, now)
            .expect("save_google");
        st
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest(
        st: &mut Store,
        conv: &str,
        entry: &str,
        from_name: &str,
        from_addr: &str,
        category: &str,
        date_ms: i64,
        unread: bool,
        headers: Option<s::MailHeaders>,
    ) {
        let mut collections = vec!["acct1:g:l:INBOX".into()];
        if category == "Notifications" {
            collections.push("acct1:g:l:CATEGORY_UPDATES".into());
        } else if category == "Promotions" {
            collections.push("acct1:g:l:CATEGORY_PROMOTIONS".into());
        }
        let page = s::ChangePage {
            changes: vec![
                s::Change::Conversation(s::Conversation {
                    key: conv.into(),
                    title: format!("Mail {conv}"),
                    last_ms: date_ms,
                    category: category.into(),
                    team: false,
                }),
                s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: entry.into(),
                    conversation: conv.into(),
                    author: s::Actor {
                        name: from_name.into(),
                        endpoint: Some(from_addr.into()),
                    },
                    to: vec![s::Actor {
                        name: "Test Owner".into(),
                        endpoint: Some("owner@example.test".into()),
                    }],
                    cc: vec![],
                    date_ms,
                    preview: "Message body".into(),
                    unread,
                    starred: false,
                    collections,
                    parts: vec![s::Part {
                        charset: Some("utf-8".into()),
                        cid: None,
                        key: "p1".into(),
                        media_type: "text/plain".into(),
                        filename: None,
                        bytes: 12,
                        size_estimated: false,
                        downloadable: true,
                    }],
                    quoted: None,
                    invite: None,
                }),
            ],
            end: s::PageEnd::Complete("1".into()),
        };
        st.ingest("acct1", "main", page).expect("ingest");
        st.cache_message_parts(
            "acct1",
            entry,
            Some(vec![s::Part {
                charset: Some("utf-8".into()),
                cid: None,
                key: "p1".into(),
                media_type: "text/plain".into(),
                filename: None,
                bytes: 12,
                size_estimated: false,
                downloadable: true,
            }]),
            vec![("p1".into(), b"Message body".to_vec(), Some("Message body".into()))],
            None,
            false,
        )
        .expect("cache part");
        if let Some(h) = headers {
            st.remember_headers("acct1", entry, &h)
                .expect("remember_headers");
        }
    }

    fn start_engine(dir: &Path) -> Engine {
        let mut opts = Options::new(dir.to_path_buf());
        opts.fixture = true;
        opts.automatic_sync = false;
        let mut e = Engine::start(opts, || {}).expect("start");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < deadline, "engine startup timed out");
            match e.try_event() {
                Some(Event::Ready) => return e,
                Some(Event::StartupFailed(f)) => panic!("startup failed: {f:?}"),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    fn ask(e: &mut Engine, cmd: Command) -> Answer {
        let id = e.submit(cmd).expect("submit");
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(Instant::now() < deadline, "command timed out");
            match e.try_event() {
                Some(Event::Reply { id: rid, result }) if rid == id => {
                    return result.expect("command ok");
                }
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    fn revision(e: &mut Engine) -> u64 {
        match ask(e, Command::Directory) {
            Answer::Directory(d) => d.revision,
            other => panic!("expected Directory, got {other:?}"),
        }
    }

    fn split_of(e: &mut Engine, conv: &str) -> String {
        split_member(e, conv).expect("member present")
    }

    /// The Home tab a conversation is in; None for one filed into a sidebar bucket.
    fn split_member(e: &mut Engine, conv: &str) -> Option<String> {
        match ask(
            e,
            Command::InboxSplits {
                mailbox: "@inboxes".into(),
                saved: vec![],
                read: SplitRead::Members(vec![Key::new("acct1", conv)]),
            },
        ) {
            Answer::SplitMembers(ms) => ms.into_iter().find(|m| m.key.id == conv).map(|m| m.split),
            other => panic!("expected SplitMembers, got {other:?}"),
        }
    }

    #[test]
    fn engine_four_unopened_archives_demote_dismiss_and_route_future_mail() {
        let prof = Profile::new("demote");
        let now = LocalClock::now().now_ms;
        {
            let mut st = seed_writable_google_account(&prof.0);
            for i in 1..=4 {
                ingest(
                    &mut st,
                    &format!("imp-{i}"),
                    &format!("imp-e-{i}"),
                    "Acme Digest",
                    "digest@acme.test",
                    "People",
                    now - (10 - i) * 60_000,
                    true,
                    Some(s::MailHeaders {
                        unsubscribe: Some("<https://acme.test/unsub>".into()),
                        unsubscribe_post: true,
                        bcc: vec![],
                        delivery_addresses: Default::default(),
                        mid: format!("<imp-{i}@acme.test>"),
                        refs: vec![],
                        reply_to: vec![],
                        subject: format!("Digest #{i}"),
                        signals: s::Signals {
                            known: true,
                            ..Default::default()
                        },
                        authenticated: None,
                    }),
                );
            }
            st.checkpoint().expect("checkpoint");
        }

        let mut e = start_engine(&prof.0);
        // Confirm all 4 start in Home's Needs you before archiving.
        assert_eq!(split_of(&mut e, "imp-1"), "needs_you");

        // Interactively archive all 4 WITHOUT opening them.
        for i in 1..=4 {
            let rev = revision(&mut e);
            let ans = ask(
                &mut e,
                Command::SubmitMail {
                    key: Key::new("acct1", format!("imp-{i}")),
                    scope: "@inboxes".into(),
                    revision: rev,
                    action: MailAction::Archive,
                    seen: vec![],
                },
            );
            assert!(matches!(ans, Answer::Action(_)));
        }

        // Recommendation surfaces with exact count and reason.
        let recs = match ask(
            &mut e,
            Command::Recommendations {
                account: Some("acct1".into()),
                limit: 10,
            },
        ) {
            Answer::Recommendations(r) => r,
            other => panic!("expected Recommendations, got {other:?}"),
        };
        assert_eq!(recs.len(), 1);
        let rec = &recs[0];
        assert_eq!(rec.kind, RecommendationKind::DemoteToFeed);
        assert_eq!(rec.archived_unopened, 4);
        assert_eq!(rec.opened, 0);
        assert!(
            rec.reason
                .contains("You archived 4 emails from Acme Digest without opening them.")
        );

        // Dismissing suppresses it cleanly.
        assert!(matches!(
            ask(&mut e, Command::DismissRecommendation { id: rec.id.clone() }),
            Answer::Configured
        ));
        let after_dismiss = match ask(
            &mut e,
            Command::Recommendations {
                account: Some("acct1".into()),
                limit: 10,
            },
        ) {
            Answer::Recommendations(r) => r,
            other => panic!("expected Recommendations, got {other:?}"),
        };
        assert!(after_dismiss.is_empty());

        // Accepting MoveToFeed writes sender_choice and routes the next arrival to Feed.
        assert!(matches!(
            ask(
                &mut e,
                Command::ApplyRecommendation {
                    id: rec.id.clone(),
                    action: RecommendationAction::MoveToFeed,
                }
            ),
            Answer::Configured
        ));
        assert!(e.stop_within(Duration::from_secs(10)));

        // Simulate a 5th email arriving from digest@acme.test (even without bulk headers!).
        {
            let mut st = Store::open(&prof.0, true).expect("reopen");
            st.enable_projection(0).expect("projection");
            assert_eq!(
                st.sender_choice("acct1", "digest@acme.test")
                    .expect("choice"),
                Some(SenderChoiceKind::Feed)
            );
            ingest(
                &mut st,
                "imp-5",
                "imp-e-5",
                "Acme Digest",
                "digest@acme.test",
                "People",
                now + 60_000,
                true,
                None,
            );
            st.checkpoint().expect("checkpoint");
        }
        let mut e2 = start_engine(&prof.0);
        // Feed is the Newsletters bucket now: filed out of Home, in no tab.
        assert_eq!(split_member(&mut e2, "imp-5"), None);
        assert!(e2.stop_within(Duration::from_secs(10)));
    }

    #[test]
    fn engine_four_opens_and_reply_in_other_promote_to_important() {
        let prof = Profile::new("promote");
        let now = LocalClock::now().now_ms;
        {
            let mut st = seed_writable_google_account(&prof.0);
            for i in 1..=4 {
                ingest(
                    &mut st,
                    &format!("oth-{i}"),
                    &format!("oth-e-{i}"),
                    "Founder Updates",
                    "updates@startup.test",
                    "Notifications",
                    now - (10 - i) * 60_000,
                    true,
                    Some(s::MailHeaders {
                        unsubscribe: None,
                        unsubscribe_post: false,
                        bcc: vec![],
                        delivery_addresses: Default::default(),
                        mid: format!("<oth-{i}@startup.test>"),
                        refs: vec![],
                        reply_to: vec![],
                        subject: format!("Update #{i}"),
                        signals: s::Signals {
                            known: true,
                            auto: true,
                            ..Default::default()
                        },
                        authenticated: None,
                    }),
                );
            }
            st.checkpoint().expect("checkpoint");
        }

        let mut e = start_engine(&prof.0);
        assert_eq!(split_of(&mut e, "oth-1"), "updates");

        // Open all 4 interactively.
        for i in 1..=4 {
            let rev = revision(&mut e);
            let ans = ask(
                &mut e,
                Command::Open {
                    key: Key::new("acct1", format!("oth-{i}")),
                    view: ViewQuery::new(PresetId::Splits),
                    revision: rev,
                },
            );
            assert!(matches!(ans, Answer::Opened { .. }));
        }

        // Send 1 reply on oth-4.
        let draft = match ask(
            &mut e,
            Command::BeginDraft {
                from: None,
                account: "acct1".into(),
                mode: ComposeMode::Reply,
                parent: Some("oth-e-4".into()),
                id: None,
                went: false,
            },
        ) {
            Answer::Draft(d) => d,
            other => panic!("expected Draft, got {other:?}"),
        };
        let mut fields = draft.fields.clone();
        if fields.to.is_empty() {
            fields.to = vec!["updates@startup.test".into()];
        }
        fields.body = "Thanks, looks great!".into();
        let saved = match ask(
            &mut e,
            Command::SaveDraft {
                from: draft.from.clone(),
                id: draft.id.clone(),
                revision: draft.revision,
                fields,
            },
        ) {
            Answer::Draft(d) => d,
            other => panic!("expected saved Draft, got {other:?}"),
        };
        assert!(matches!(
            ask(
                &mut e,
                Command::SendDraft {
                    id: saved.id,
                    revision: saved.revision,
                }
            ),
            Answer::Submission(_)
        ));

        // Promote recommendation appears with 4 opens + 1 reply.
        let recs = match ask(
            &mut e,
            Command::Recommendations {
                account: Some("acct1".into()),
                limit: 10,
            },
        ) {
            Answer::Recommendations(r) => r,
            other => panic!("expected Recommendations, got {other:?}"),
        };
        assert_eq!(recs.len(), 1);
        let rec = &recs[0];
        assert_eq!(rec.kind, RecommendationKind::PromoteToImportant);
        assert_eq!(rec.opened, 4);
        assert_eq!(rec.replied, 1);
        assert!(
            rec.reason
                .contains("You opened 4 emails and replied to Founder Updates.")
        );

        // Accept MoveToImportant -> 5th arrival routes into Important even with Notifications headers!
        assert!(matches!(
            ask(
                &mut e,
                Command::ApplyRecommendation {
                    id: rec.id.clone(),
                    action: RecommendationAction::MoveToImportant,
                }
            ),
            Answer::Configured
        ));
        assert!(e.stop_within(Duration::from_secs(10)));

        {
            let mut st = Store::open(&prof.0, true).expect("reopen");
            st.enable_projection(0).expect("projection");
            ingest(
                &mut st,
                "oth-5",
                "oth-e-5",
                "Founder Updates",
                "updates@startup.test",
                "Notifications",
                now + 60_000,
                true,
                None,
            );
            st.checkpoint().expect("checkpoint");
        }
        let mut e2 = start_engine(&prof.0);
        assert_eq!(split_of(&mut e2, "oth-5"), "needs_you");
        assert!(e2.stop_within(Duration::from_secs(10)));
    }

    #[test]
    fn engine_bulk_agent_wipe_does_not_poison_engagement_stats() {
        let prof = Profile::new("bulk-guard");
        let now = LocalClock::now().now_ms;
        let mut batch_ids = Vec::new();
        {
            let mut st = seed_writable_google_account(&prof.0);
            for i in 1..=55 {
                let cid = format!("bulk-{i}");
                ingest(
                    &mut st,
                    &cid,
                    &format!("bulk-e-{i}"),
                    "Teammate",
                    "teammate@company.test",
                    "People",
                    now - (100 - i) * 60_000,
                    true,
                    None,
                );
                batch_ids.push(cid);
            }
            for i in 1..=10 {
                ingest(
                    &mut st,
                    &format!("all-{i}"),
                    &format!("all-e-{i}"),
                    "Friend",
                    "friend@personal.test",
                    "People",
                    now - (20 - i) * 60_000,
                    true,
                    None,
                );
            }
            st.checkpoint().expect("checkpoint");
        }

        let mut e = start_engine(&prof.0);

        // 55-conversation MCP batch archive (SubmitMailBatch).
        let res = ask(
            &mut e,
            Command::SubmitMailBatch {
                preview: false,
                scope: "@inboxes".into(),
                conversations: batch_ids,
                action: Some(MailAction::Archive),
                seen: vec![],
            },
        );
        match res {
            Answer::MailBatch(outcomes) => {
                assert_eq!(outcomes.len(), 55);
                assert!(
                    outcomes
                        .iter()
                        .all(|o| matches!(o, MailBatchOutcome::Done(_)))
                );
            }
            other => panic!("expected MailBatch, got {other:?}"),
        }

        // Whole-mailbox sweep (SubmitMailAll).
        let rev = revision(&mut e);
        assert!(matches!(
            ask(
                &mut e,
                Command::SubmitMailAll {
                    scope: "@inboxes".into(),
                    revision: rev,
                    action: MailAction::Archive,
                    except: vec![],
                }
            ),
            Answer::Bulk { conversations: 10, .. }
        ));

        // Zero signals recorded, zero recommendations generated!
        let insights = match ask(
            &mut e,
            Command::SenderInsights {
                account: Some("acct1".into()),
                sender: None,
                limit: 50,
            },
        ) {
            Answer::SenderInsights(v) => v,
            other => panic!("expected SenderInsights, got {other:?}"),
        };
        assert!(insights.is_empty(), "bulk wipe poisoned stats: {insights:?}");

        let recs = match ask(
            &mut e,
            Command::Recommendations {
                account: Some("acct1".into()),
                limit: 20,
            },
        ) {
            Answer::Recommendations(r) => r,
            other => panic!("expected Recommendations, got {other:?}"),
        };
        assert!(recs.is_empty(), "bulk wipe created false recs: {recs:?}");

        assert!(e.stop_within(Duration::from_secs(10)));
    }

    #[test]
    fn submit_mail_batch_leaves_conversations_with_unseen_replies_alone() {
        let prof = Profile::new("batch-came-meanwhile");
        let now = LocalClock::now().now_ms;
        let t0 = now - 60_000;
        let t1 = now - 10_000;
        {
            let mut st = seed_writable_google_account(&prof.0);
            // Two inbox conversations: c1 will get a newer unread reply, c2 stays as seen.
            ingest(&mut st, "c1", "e1", "Ana", "ana@example.test", "People", t0, true, None);
            ingest(&mut st, "c2", "e2", "Ben", "ben@example.test", "People", t0, true, None);
            // Newer unread reply arrives on c1 after caller saw 1 message at t0.
            ingest(&mut st, "c1", "e1-reply", "Ana", "ana@example.test", "People", t1, true, None);
            st.checkpoint().expect("checkpoint");
        }

        let mut e = start_engine(&prof.0);
        let seen = vec![
            inbox_api::Shown {
                key: Key::new("acct1", "c1"),
                messages: Some(1),
                date_ms: t0,
                stays: false,
            },
            inbox_api::Shown {
                key: Key::new("acct1", "c2"),
                messages: Some(1),
                date_ms: t0,
                stays: false,
            },
        ];

        // 1. Batch Archive: c1 must be refused with `cameMeanwhile`, while c2 archives cleanly.
        let res = ask(
            &mut e,
            Command::SubmitMailBatch {
                preview: false,
                scope: "@inboxes".into(),
                conversations: vec!["c1".into(), "c2".into()],
                action: Some(MailAction::Archive),
                seen,
            },
        );
        match res {
            Answer::MailBatch(outcomes) => {
                assert_eq!(outcomes.len(), 2);
                assert!(
                    matches!(&outcomes[0], MailBatchOutcome::Failed(Fault::Provider(p)) if p.reason == "cameMeanwhile"),
                    "conversation with unseen reply must be refused with cameMeanwhile, got {:?}",
                    outcomes[0]
                );
                assert!(
                    matches!(outcomes[1], MailBatchOutcome::Done(_)),
                    "untouched conversation must still archive cleanly, got {:?}",
                    outcomes[1]
                );
            }
            other => panic!("expected MailBatch, got {other:?}"),
        }

        // 2. Batch Read(true) with `stays: true`: marks original e1 read but leaves newer unread
        //    reply e1-reply unread.
        let seen_read = vec![inbox_api::Shown {
            key: Key::new("acct1", "c1"),
            messages: Some(1),
            date_ms: t0,
            stays: true,
        }];
        let res_read = ask(
            &mut e,
            Command::SubmitMailBatch {
                preview: false,
                scope: "@inboxes".into(),
                conversations: vec!["c1".into()],
                action: Some(MailAction::Read(true)),
                seen: seen_read,
            },
        );
        assert!(matches!(res_read, Answer::MailBatch(ref v) if matches!(v.as_slice(), [MailBatchOutcome::Done(_)])));
        let page = match ask(
            &mut e,
            Command::Reader {
                key: Key::new("acct1", "c1"),
                after: None,
            },
        ) {
            Answer::Reader(p) => p,
            other => panic!("expected Reader, got {other:?}"),
        };
        let orig = page.messages.iter().find(|m| m.header.id == "e1").expect("e1");
        let reply = page.messages.iter().find(|m| m.header.id == "e1-reply").expect("e1-reply");
        assert!(!orig.header.unread, "seen message should be marked read");
        assert!(reply.header.unread, "newer unread reply must stay unread");

        assert!(e.stop_within(Duration::from_secs(10)));
    }

    #[test]
    fn removing_account_clears_refused_folder_backoffs() {
        let prof = Profile::new("remove-clears-refused");
        {
            let mut st = Store::create(&prof.0, None, true).expect("create");
            st.init_credentials().expect("creds");
            st.init_google().expect("google");
            st.init_outbox().expect("outbox");
            st.init_submissions().expect("submissions");
            st.init_attachments().expect("attachments");
            st.init_search().expect("search");
            st.enable_projection(0).expect("projection");
            source_imap::secrets::open(&prof.0, "11111111-1111-4111-8111-111111111111", "127.0.0.1", true, true)
                .expect("open secret")
                .put("pw")
                .expect("put secret");
            let d = s::Discovery {
                account: "imap1".into(),
                name: "iCloud".into(),
                source_kind: "imap".into(),
                identity: s::Actor { name: "Owner".into(), endpoint: Some("owner@icloud.test".into()) },
                mark_hue: 0.2,
                filing: s::Filing::Folders,
                capabilities: vec![],
                stream: "imap1:INBOX".into(),
                collections: vec![
                    s::Collection { key: "imap1:INBOX".into(), name: "Inbox".into(), role: s::Role::Inbox },
                    s::Collection { key: "imap1:Archive".into(), name: "Archive".into(), role: s::Role::All },
                ],
                label_colors: vec![],
            };
            let acct = inbox_store::ImapAccount {
                name: "imap1".into(),
                display: "iCloud".into(),
                host: "127.0.0.1".into(),
                port: 1143,
                tls: "starttls".into(),
                user: "owner@icloud.test".into(),
                ca: None,
                credential: "11111111-1111-4111-8111-111111111111".into(),
                file: true,
                caps: String::new(),
                oauth: None,
                writes: true,
                imap_public: false,
                smtp_public: false,
            };
            st.add_imap(&acct, &d).expect("add_imap");
            st.checkpoint().expect("checkpoint");
        }

        let mut e = start_engine(&prof.0);
        // A concurrent engine on another profile must not steal this profile's meta handle.
        let other = Profile::new("remove-clears-refused-other");
        let mut e2 = start_engine(&other.0);
        let meta = crate::worker::test_meta(&prof.0);
        let poll = Duration::from_secs(60);
        meta.folder_asked("imap1", "imap1:Archive", true, poll);
        meta.folder_asked("imap1", "imap1:Archive", true, poll);
        assert!(meta.folder_waiting("imap1", "imap1:Archive", Instant::now()));
        assert!(meta.refused_in("imap1").contains("imap1:Archive"));

        let res = ask(&mut e, Command::Remove("imap1".into()));
        assert!(matches!(res, Answer::Removed), "expected Removed, got {res:?}");
        assert!(
            meta.refused_in("imap1").is_empty(),
            "removing an account must clear its refused folders"
        );
        assert!(
            !meta.folder_waiting("imap1", "imap1:Archive", Instant::now()),
            "removing an account must clear its folder backoff timers"
        );
        assert!(e2.stop_within(Duration::from_secs(10)));
        assert!(e.stop_within(Duration::from_secs(10)));
    }
}